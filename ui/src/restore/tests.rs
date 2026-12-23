//! Contratos internos del registro que no se observan desde una app. El ciclo
//! completo con `App`, `Navigator` y `view!` está en `tests/restoration.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetTree};

use super::{
    Channel, Config, LoadError, MAX_CARRIES, MAX_ID, Registration, RestorationRegistry, Snapshot,
    StableKey, Stats, forget,
};
use crate::Scope;

mod codec;

thread_local! {
    /// Hace coincidir el hash de todas las identidades.
    pub(super) static COLLIDE: Cell<bool> = const { Cell::new(false) };
    /// Bytes de texto copiados desde señales.
    pub(super) static COPIED: Cell<usize> = const { Cell::new(0) };
}

struct Colliding;

impl Colliding {
    fn new() -> Self {
        COLLIDE.with(|collide| collide.set(true));
        Self
    }
}

impl Drop for Colliding {
    fn drop(&mut self) {
        COLLIDE.with(|collide| collide.set(false));
    }
}

struct Fixture {
    tree: WidgetTree,
    scope: Scope,
    registry: RestorationRegistry,
}

fn config() -> Config {
    Config::new("prueba")
}

fn fixture_with(config: Config) -> Fixture {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    scope.own_in(&tree, root).unwrap();
    let registry = RestorationRegistry::new(config);
    assert!(registry.attach(&scope));
    Fixture {
        tree,
        scope,
        registry,
    }
}

fn fixture() -> Fixture {
    fixture_with(config())
}

/// Captura con un único entero en la raíz.
fn saved(id: &str, number: i32) -> Snapshot {
    saved_at(id, number, |scope| scope.clone())
}

fn saved_at(id: &str, number: i32, at: impl Fn(&Scope) -> Scope) -> Snapshot {
    let origin = fixture();
    let signal = Signal::new(number);
    origin.registry.register(&at(&origin.scope), id, &signal);
    origin.registry.capture().unwrap()
}

fn loaded(id: &str, number: i32) -> Fixture {
    let target = fixture();
    target.registry.load(saved(id, number)).unwrap();
    target
}

#[test]
fn las_colisiones_de_hash_no_mezclan_identidades() {
    let _colliding = Colliding::new();
    let origin = fixture();
    let scopes = ["a", "b", ""].map(|key| origin.scope.child_component(key));
    let signals: Vec<_> = (0..30).map(Signal::new).collect();
    for (index, signal) in signals.iter().enumerate() {
        let result = origin
            .registry
            .register(&scopes[index % 3], &format!("v{index}"), signal);
        assert_eq!(result, Registration::Registered);
    }
    let snapshot = origin.registry.capture().unwrap();
    assert_eq!(snapshot.len(), 30);

    let target = fixture();
    target.registry.load(snapshot).unwrap();
    let scopes = ["a", "b", ""].map(|key| target.scope.child_component(key));
    let restored: Vec<_> = (0..30).map(|_| Signal::new(-1)).collect();
    for (index, signal) in restored.iter().enumerate() {
        target
            .registry
            .register(&scopes[index % 3], &format!("v{index}"), signal);
    }
    target.registry.settle(&mut engine::tree::WidgetTree::new());
    let values: Vec<_> = restored.iter().map(Signal::get).collect();
    assert_eq!(values, (0..30).collect::<Vec<_>>());
}

#[test]
fn los_separadores_no_mezclan_ruta_y_nombre() {
    let origin = fixture();
    // Cada par daría el mismo texto si se concatenara sin escapar.
    let cases: [(&[&str], &str); 8] = [
        (&["a"], "b"),
        (&[], "c:a/b"),
        (&["a/c:b"], ""),
        (&["a", "b"], ""),
        (&["a"], "c:b"),
        (&["a%2fb"], "x"),
        (&["a/b"], "x"),
        (&["ñ", "🔑"], "x"),
    ];
    let signals: Vec<_> = cases
        .iter()
        .enumerate()
        .map(|(number, (path, id))| {
            let scope = path.iter().fold(origin.scope.clone(), |scope, key| {
                scope.child_component(key)
            });
            let signal = Signal::new(number);
            assert_eq!(
                origin.registry.register(&scope, id, &signal),
                Registration::Registered,
                "{path:?} {id:?}"
            );
            signal
        })
        .collect();
    assert_eq!(origin.registry.capture().unwrap().len(), signals.len());
}

#[test]
fn todos_los_tipos_van_y_vuelven_y_ninguno_se_confunde() {
    fn round<T: super::RestoreValue + std::fmt::Debug>(initial: T, stored: T) {
        let origin = fixture();
        let signal = Signal::new(stored.clone());
        origin.registry.register(&origin.scope, "v", &signal);
        let target = fixture();
        target
            .registry
            .load(origin.registry.capture().unwrap())
            .unwrap();
        let signal = Signal::new(initial);
        target.registry.register(&target.scope, "v", &signal);
        target.registry.settle(&mut engine::tree::WidgetTree::new());
        assert_eq!(signal.get(), stored);
    }
    round(false, true);
    round(0_u8, u8::MAX);
    round(0_u64, u64::MAX);
    round(0_i64, i64::MIN);
    round(0_usize, 3);
    round(0.0_f32, 0.1);
    round(0.0_f64, f64::MIN_POSITIVE);
    round(String::new(), "ñandú\n\0|/%🔑".to_string());
    round(None, Some(7_u32));
    round(Some(7_u32), None);
    round(None, Some(Some("x".to_string())));
    round(Some(Some(true)), Some(None));

    // Mismo contenido, otro tipo: se descarta.
    let target = loaded("v", 7);
    let other = Signal::new(0_i64);
    target.registry.register(&target.scope, "v", &other);
    target.registry.settle(&mut engine::tree::WidgetTree::new());
    assert_eq!(other.get(), 0);
    assert_eq!(target.registry.stats().incompatible, 1);
    assert_eq!(target.registry.stats().pending, 0);
}

#[test]
fn la_captura_no_retiene_nada_de_la_app() {
    fn autonomous<T: Send + 'static>(_: &T) {}
    let Fixture {
        mut tree,
        mut scope,
        registry,
    } = fixture();
    let (weak_scope, weak_signal, weak_registry);
    let snapshot = {
        let child = scope.child_component("c");
        let signal = Signal::new("texto".to_string());
        registry.register(&child, "v", &signal);
        weak_scope = child.downgrade();
        weak_signal = signal.downgrade();
        weak_registry = registry.downgrade();
        registry.capture().unwrap()
    };
    // `Send` descarta `Rc`, y por tanto scopes, árbol, navegador y closures.
    autonomous(&snapshot);
    assert!(weak_signal.upgrade().is_none(), "el registro no la retiene");
    scope.dismount(&mut tree);
    drop((scope, tree, registry));
    assert!(!weak_scope.is_mounted());
    assert!(weak_registry.upgrade().is_none());
    assert_eq!(snapshot.len(), 1);
}

#[test]
fn el_scope_no_retiene_el_registro_ni_al_reves() {
    let Fixture {
        mut tree,
        mut scope,
        registry,
    } = fixture();
    let signal = Signal::new(1);
    registry.register(&scope, "v", &signal);
    let weak = registry.downgrade();
    drop(registry);
    assert!(weak.upgrade().is_none());
    assert!(scope.restoration().is_none());
    // Los cleanups siguen funcionando sin registro.
    scope.dismount(&mut tree);
}

#[test]
fn desde_que_empieza_el_desmontaje_el_destino_no_cuenta() {
    let mut target = loaded("v", 9);
    let mut child = target.scope.child();
    let signal = Signal::new(0);
    target.registry.register(&child, "v", &signal);
    // Un cleanup posterior al registro corre antes que su retirada.
    let seen = Rc::new(RefCell::new(None));
    let (registry, out) = (target.registry.clone(), Rc::clone(&seen));
    child.on_cleanup(move || {
        registry.settle(&mut engine::tree::WidgetTree::new());
        *out.borrow_mut() = registry.capture().map(|snapshot| snapshot.len());
    });
    child.dismount(&mut target.tree);
    assert_eq!(signal.get(), 0, "no se aplica a un scope en desmontaje");
    assert_eq!(*seen.borrow(), Some(1), "el pendiente sigue en la captura");
    assert_eq!(target.registry.stats().pending, 1);
    assert_eq!(target.registry.stats().active, 0);
}

#[test]
fn desmontar_dos_veces_y_registrar_tarde_es_seguro() {
    let mut target = loaded("v", 9);
    let mut child = target.scope.child();
    let signal = Signal::new(0);
    target.registry.register(&child, "v", &signal);
    child.dismount(&mut target.tree);
    child.dismount(&mut target.tree);
    assert_eq!(target.registry.stats().retired, 1);
    assert_eq!(
        target.registry.register(&child, "v", &signal),
        Registration::Rejected
    );
    assert_eq!(
        target
            .registry
            .register(&target.scope, &"x".repeat(MAX_ID + 1), &signal),
        Registration::Rejected
    );
    let deep = target.scope.child_component(&"x".repeat(super::MAX_PATH));
    assert_eq!(
        target.registry.register(&deep, "v", &signal),
        Registration::Rejected
    );
    assert_eq!(target.registry.stats().rejected, 3);
    assert_eq!(target.registry.stats().active, 0);
}

#[test]
fn el_mismo_registro_no_sirve_a_dos_apps_ni_a_dos_generaciones() {
    let first = fixture();
    let other = Scope::new();
    assert!(!first.registry.attach(&other));
    assert!(other.restoration().is_none());
    first.registry.close();
    assert!(!first.registry.attach(&Scope::new()));
    assert!(first.registry.capture().is_none());
    assert_eq!(first.registry.load(saved("v", 1)), Err(LoadError::Closed));
    let signal = Signal::new(0);
    assert_eq!(
        first.registry.register(&first.scope, "v", &signal),
        Registration::Disabled
    );
    first.registry.close();
}

#[test]
fn una_captura_ajena_se_rechaza_entera() {
    let cases = [
        (Config::new("otra"), LoadError::OtherApp),
        (config().owner("b"), LoadError::OtherOwner),
        (
            config().channel(Channel::Development),
            LoadError::OtherChannel,
        ),
    ];
    for (config, expected) in cases {
        let target = fixture_with(config);
        let signal = Signal::new(0);
        target.registry.register(&target.scope, "v", &signal);
        assert_eq!(target.registry.load(saved("v", 5)), Err(expected));
        target.registry.settle(&mut engine::tree::WidgetTree::new());
        assert_eq!(signal.get(), 0);
        assert_eq!(target.registry.stats().pending, 0);
    }
    let target = loaded("v", 5);
    assert_eq!(
        target.registry.load(saved("v", 6)),
        Err(LoadError::AlreadyLoaded)
    );
}

#[test]
fn un_valor_sin_destino_viaja_un_numero_limitado_de_veces() {
    let mut snapshot = saved("v", 5);
    for _ in 0..MAX_CARRIES {
        let next = fixture();
        next.registry.load(snapshot).unwrap();
        snapshot = next.registry.capture().unwrap();
        assert_eq!(snapshot.len(), 1);
        // Capturar otra vez no lo envejece.
        assert_eq!(next.registry.capture().unwrap().entries[0].carries, {
            snapshot.entries[0].carries
        });
    }
    let last = fixture();
    last.registry.load(snapshot).unwrap();
    assert!(last.registry.capture().unwrap().is_empty());
    assert_eq!(last.registry.stats().discarded, 1);
    // Sigue disponible en esta generación.
    let signal = Signal::new(0);
    last.registry.register(&last.scope, "v", &signal);
    last.registry.settle(&mut engine::tree::WidgetTree::new());
    assert_eq!(signal.get(), 5);
}

#[test]
fn capturar_antes_de_asentar_guarda_el_valor_pendiente() {
    let target = loaded("v", 9);
    let signal = Signal::new(0);
    target.registry.register(&target.scope, "v", &signal);
    let check = |snapshot: Snapshot, expected: i32| {
        let next = fixture();
        next.registry.load(snapshot).unwrap();
        let signal = Signal::new(-1);
        next.registry.register(&next.scope, "v", &signal);
        next.registry.settle(&mut engine::tree::WidgetTree::new());
        assert_eq!(signal.get(), expected);
    };
    check(target.registry.capture().unwrap(), 9);
    // Una edición anterior a asentar manda sobre el pendiente.
    signal.set(4);
    check(target.registry.capture().unwrap(), 4);
    target.registry.settle(&mut engine::tree::WidgetTree::new());
    assert_eq!(signal.get(), 4);
    assert_eq!(target.registry.stats().superseded, 1);
}

#[test]
fn una_captura_no_incluye_senales_muertas_ni_ambiguas() {
    let origin = fixture();
    let (a, b) = (Signal::new(1), Signal::new(2));
    origin.registry.register(&origin.scope, "v", &a);
    assert_eq!(
        origin.registry.register(&origin.scope, "v", &b),
        Registration::Ambiguous
    );
    assert!(origin.registry.capture().unwrap().is_empty());
    assert_eq!((a.get(), b.get()), (1, 2));
    // Al morir una, la otra vuelve a ser inequívoca.
    drop(a);
    assert_eq!(origin.registry.capture().unwrap().len(), 1);
    // Y registrar de nuevo la misma señal no es una ambigüedad.
    assert_eq!(
        origin.registry.register(&origin.scope, "v", &b),
        Registration::Registered
    );
    assert_eq!(origin.registry.stats().ambiguous, 1);
    drop(b);
    assert!(origin.registry.capture().unwrap().is_empty());
}

#[test]
fn reemplazar_la_senal_en_el_mismo_scope_no_acumula_registros() {
    let target = fixture();
    for number in 0..100 {
        let signal = Signal::new(number);
        assert_eq!(
            target.registry.register(&target.scope, "v", &signal),
            Registration::Registered
        );
    }
    assert_eq!(target.registry.stats().active, 1);
}

#[test]
fn invalidar_durante_una_pasada_detiene_lo_que_falta() {
    let target = fixture();
    let origin = fixture();
    for id in ["a", "b", "c"] {
        origin.registry.register(&origin.scope, id, &Signal::new(1));
    }
    // Las señales murieron: la captura está vacía y nada queda pendiente.
    assert!(origin.registry.capture().unwrap().is_empty());

    let kept: Vec<_> = ["a", "b", "c"]
        .iter()
        .map(|id| {
            let signal = Signal::new(1);
            origin.registry.register(&origin.scope, id, &signal);
            signal
        })
        .collect();
    target
        .registry
        .load(origin.registry.capture().unwrap())
        .unwrap();
    drop(kept);
    let signals: Vec<_> = ["a", "b", "c"]
        .iter()
        .map(|id| {
            let signal = Signal::new(0);
            target.registry.register(&target.scope, id, &signal);
            signal
        })
        .collect();
    assert!(
        target
            .registry
            .settle_next(&mut engine::tree::WidgetTree::new())
    );
    target.registry.change_owner("otro");
    while target
        .registry
        .settle_next(&mut engine::tree::WidgetTree::new())
    {}
    let applied = signals.iter().filter(|signal| signal.get() == 1).count();
    assert_eq!(applied, 1);
    assert_eq!(target.registry.stats().pending, 0);
}

#[test]
fn asentar_no_es_reentrante_y_un_panic_no_lo_bloquea() {
    let target = loaded("v", 3);
    let signal = Signal::new(0);
    target.registry.register(&target.scope, "v", &signal);
    target.registry.0.settling.set(true);
    assert!(!target.registry.settle(&mut engine::tree::WidgetTree::new()));
    assert_eq!(signal.get(), 0);
    target.registry.0.settling.set(false);
    assert!(!target.registry.settle(&mut engine::tree::WidgetTree::new()));
    assert_eq!(signal.get(), 3);
    // Un cierre durante un préstamo (panic en medio de una operación) no
    // provoca un segundo panic.
    let inner = target.registry.0.inner.borrow_mut();
    target.registry.close();
    drop(inner);
    target.registry.close();
    assert!(target.registry.capture().is_none());
}

#[test]
fn olvidar_un_subarbol_respeta_los_limites_de_la_ruta() {
    let origin = fixture();
    let names = ["a", "ab", "a/b"];
    let signals: Vec<_> = names
        .iter()
        .flat_map(|name| {
            let scope = origin.scope.child_component(name);
            let nested = scope.child_component("dentro");
            let pair = [Signal::new(1), Signal::new(2)];
            origin.registry.register(&scope, "v", &pair[0]);
            origin.registry.register(&nested, "v", &pair[1]);
            pair
        })
        .collect();
    forget(&origin.scope.child_component("a"));
    assert_eq!(origin.registry.stats().invalidated, 2);
    assert_eq!(origin.registry.capture().unwrap().len(), 4);
    assert!(signals.iter().all(|signal| signal.get() > 0));

    let target = fixture();
    target
        .registry
        .load(origin.registry.capture().unwrap())
        .unwrap();
    forget(&target.scope.child_component("ab"));
    assert_eq!(target.registry.stats().pending, 2);
    forget(&target.scope);
    assert_eq!(target.registry.stats().pending, 0);
    assert_eq!(target.registry.stats().discarded, 4);
}

#[test]
fn las_filas_solo_participan_con_una_clave_estable() {
    let target = fixture();
    let signal = Signal::new(0);
    let register = |scope: &Scope| target.registry.register(scope, "v", &signal);
    let private = target
        .scope
        .child_row(&"persona@ejemplo.test".to_string(), || 0);
    assert_eq!(register(&private), Registration::Unstable);
    assert_eq!(
        register(&private.child_explicit("total")),
        Registration::Unstable
    );
    for scope in [
        target.scope.child_row(&7_u32, || 0),
        target.scope.child_row(&StableKey::new("7"), || 0),
        target.scope.child_row(&StableKey::new(""), || 0),
        target.scope.child_component("7"),
        target.scope.child_explicit("7"),
    ] {
        assert_eq!(register(&scope), Registration::Registered);
    }
    assert_eq!(target.registry.stats().unstable, 2);
    assert_eq!(target.registry.capture().unwrap().len(), 5);
}

/// Una lista que estuvo repetida no vuelve a participar, ni con registros ni con
/// cargas posteriores; al cerrar su página no queda rastro de ella.
#[test]
fn una_lista_repetida_queda_fuera_hasta_que_se_cierra_su_pagina() {
    let fila = |scope: &Scope| scope.child_list(Some("l")).child_row(&7, || 7);
    let previa = saved_at("v", 5, |scope| fila(&scope.child_page(3)));
    assert_eq!(previa.len(), 1);
    let mut f = fixture();
    let mut pagina = f.scope.child_page(3);
    super::forget_on_close(&pagina);
    let signal = Signal::new(1);
    let una = fila(&pagina);
    assert_eq!(
        f.registry.register(&una, "v", &signal),
        Registration::Registered
    );
    let otra = pagina.child_list(Some("l"));
    f.registry.settle(&mut engine::tree::WidgetTree::new());
    assert_eq!(f.registry.0.inner.borrow().repeated.len(), 1);

    let tardia = Signal::new(0);
    assert_eq!(
        f.registry.register(&una, "tardia", &tardia),
        Registration::Ambiguous
    );
    f.registry.load(previa).unwrap();
    assert!(!f.registry.settle(&mut engine::tree::WidgetTree::new()));
    let stats = f.registry.stats();
    assert_eq!((stats.active, stats.pending, stats.restored), (0, 0, 0));
    assert_eq!((stats.ambiguous, stats.discarded), (2, 1));
    assert_eq!(signal.get(), 1);
    assert!(f.registry.capture().unwrap().is_empty());
    // Otra lista de la página sigue participando.
    let vecina = pagina.child_list(Some("ll")).child_row(&7, || 7);
    assert_eq!(
        f.registry.register(&vecina, "v", &signal),
        Registration::Registered
    );

    drop(otra);
    pagina.bind(&f.tree).unwrap();
    pagina.dismount(&mut f.tree);
    let inner = f.registry.0.inner.borrow();
    assert!(inner.repeated.is_empty() && inner.coinciding.is_empty());
}

#[test]
fn debug_no_muestra_valores_claves_ni_dueno() {
    const MARK: &str = "QA_SECRET_013C";
    let target = fixture_with(config().owner(MARK));
    let signal = Signal::new(MARK.to_string());
    let scope = target.scope.child_row(&StableKey::new(MARK), || 0);
    let result = target.registry.register(&scope, MARK, &signal);
    let snapshot = target.registry.capture().unwrap();
    let shown = format!(
        "{:?} {:?} {:?} {:?} {:?} {:?} {}",
        target.registry,
        snapshot,
        config().owner(MARK),
        StableKey::new(MARK),
        result,
        target.registry.stats(),
        LoadError::OtherOwner,
    );
    assert!(!shown.contains(MARK), "{shown}");
}

#[test]
fn los_diagnosticos_empiezan_de_cero_en_cada_generacion() {
    let first = loaded("v", 1);
    first.registry.register(&first.scope, "v", &Signal::new(0));
    first.registry.settle(&mut engine::tree::WidgetTree::new());
    assert_ne!(first.registry.stats(), Stats::default());
    assert_eq!(fixture().registry.stats(), Stats::default());
}
