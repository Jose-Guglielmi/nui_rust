//! Restauración a través de bytes, con `App`, `Navigator`, `view!` y editores
//! reales. Nada pasa de una generación a otra salvo un `Vec<u8>`. Corre igual en
//! debug y en release.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::tree::{WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{
    self, Channel, Config, DecodeError, Limits, LoadError, RestorationRegistry, SaveError,
    Snapshot, StableKey,
};
use ui::{Scope, UiContext};

const SECRET: &str = "QA_SECRET_013D_ÑÁ🔑";

/// La cola de notificaciones es global: las pruebas no la comparten.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    registry: RestorationRegistry,
    scope: Scope,
}

fn config() -> Config {
    Config::new("pedidos").version("1.0.0").owner("cuenta-17")
}

impl Gen {
    fn new(
        config: Config,
        bytes: Option<&[u8]>,
        root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
    ) -> Self {
        let registry = RestorationRegistry::new(config);
        if let Some(bytes) = bytes {
            registry.load_bytes(bytes).unwrap();
        }
        Self::with(registry, root)
    }

    fn with(
        registry: RestorationRegistry,
        root: impl for<'a> FnOnce(&mut UiContext<'a>) + 'static,
    ) -> Self {
        let scope = Rc::new(RefCell::new(None));
        let out = Rc::clone(&scope);
        let app = App::new("Pedidos").root(move |ui| {
            *out.borrow_mut() = Some(ui.scope().clone());
            root(ui);
        });
        let mut config = ui::app::config(app.restoration(registry.clone()));
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let scope = scope.take().unwrap();
        Self {
            config,
            tree,
            registry,
            scope,
        }
    }

    fn frame(&mut self) {
        self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    /// Guarda y destruye la app entera.
    fn finish(mut self) -> Vec<u8> {
        let bytes = self.registry.save_bytes().unwrap();
        self.scope.dismount(&mut self.tree);
        bytes
    }
}

/// Textos registrados por la generación actual. Solo los ve la prueba.
#[derive(Clone, Default)]
struct Form(Rc<RefCell<BTreeMap<&'static str, Signal<String>>>>);

impl Form {
    fn set(&self, name: &str, value: &str) {
        self.0.borrow()[name].set(value.to_string());
    }

    fn get(&self, name: &str) -> String {
        self.0.borrow()[name].get()
    }

    /// Registra un campo de texto por nombre.
    fn build(&self, names: &'static [&'static str]) -> impl FnOnce(&mut UiContext<'_>) + 'static {
        let form = self.clone();
        move |ui| {
            for name in names {
                let signal = Signal::new(String::new());
                restore::value(ui, name, &signal);
                form.0.borrow_mut().insert(name, signal);
            }
        }
    }
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}

#[derive(Clone, PartialEq)]
struct Producto {
    id: u32,
    uuid: String,
}

thread_local! {
    static ROWS: RefCell<Vec<Signal<i32>>> = const { RefCell::new(Vec::new()) };
}

#[ui::component]
fn Fila(ui: &mut UiContext<'_>) -> WidgetId {
    let cantidad = Signal::new(0);
    restore::value(ui, "cantidad", &cantidad);
    ROWS.with(|rows| rows.borrow_mut().push(cantidad));
    ui::view!(ui => Text { key: "fila", text: "Fila" })
}

fn productos(ids: std::ops::Range<u32>) -> Signal<Vec<Producto>> {
    Signal::new(
        ids.map(|id| Producto {
            id,
            uuid: format!("0000-ñ/{id}"),
        })
        .collect(),
    )
}

/// Tres listas hermanas con las mismas claves; la última, textuales.
fn listas(ui: &mut UiContext<'_>) {
    let (disponibles, reservados, otros) = (productos(0..20), productos(0..20), productos(0..20));
    let _ = ui::view!(ui => Column {
        key: "inventario",
        for p in disponibles, key = p.id { Fila { key: "fila" } }
        for p in reservados, key = p.id { Fila { key: "fila" } }
        for p in otros, key = StableKey::new(p.uuid.as_str()) { Fila { key: "fila" } }
    });
}

#[test]
fn las_listas_hermanas_conservan_su_identidad_en_los_bytes() {
    let _lock = lock();
    ROWS.with(RefCell::take);
    let origin = Gen::new(config(), None, listas);
    let rows = ROWS.with(RefCell::take);
    assert_eq!(rows.len(), 60);
    for (n, row) in rows.iter().enumerate() {
        row.set(1000 + n as i32);
    }
    let bytes = origin.finish();
    drop(rows);

    let mut next = Gen::new(config(), Some(&bytes), listas);
    next.frame();
    let rows = ROWS.with(RefCell::take);
    let values: Vec<_> = rows.iter().map(Signal::get).collect();
    assert_eq!(values, (1000..1060).collect::<Vec<_>>());
    // La misma interfaz con los mismos valores produce los mismos bytes.
    assert_eq!(next.finish(), bytes);
}

#[test]
fn el_orden_de_registro_no_cambia_los_bytes() {
    let _lock = lock();
    let save = |names: &'static [&'static str]| {
        let form = Form::default();
        let app = Gen::new(config(), None, form.build(names));
        for name in names {
            form.set(name, &format!("valor de {name}"));
        }
        app.finish()
    };
    let bytes = save(&["a", "b", "c", "ñ", "aa"]);
    assert_eq!(bytes, save(&["ñ", "aa", "c", "a", "b"]));
    assert_eq!(bytes, save(&["c", "a", "ñ", "b", "aa"]));
}

#[test]
fn los_campos_sensibles_no_llegan_a_los_bytes() {
    let _lock = lock();
    let form = Form::default();
    let names = &["publico", "marcado", "seguro", "privado", "tarde"];
    let build = form.build(names);
    let editors = form.clone();
    let mut origin = Gen::new(config(), None, move |ui| {
        build(ui);
        editors.0.borrow()["marcado"].mark_sensitive();
        let seguro = editors.0.borrow()["seguro"].clone();
        let privado = editors.0.borrow()["privado"].clone();
        let _ = ui::view!(ui => Column {
            key: "formulario",
            TextField { key: "seguro", secure: true, text: bind(seguro) }
            TextField { key: "privado", sensitive: true, text: bind(privado) }
        });
    });
    for name in names.iter().skip(1) {
        // Desde un clon: la marca pertenece a la señal.
        let clone = form.0.borrow()[name].clone();
        clone.set(SECRET.to_string());
    }
    form.set("publico", "visible");
    form.0.borrow()["tarde"].clone().mark_sensitive();
    origin.frame();
    let bytes = origin.registry.save_bytes().unwrap();
    assert!(contains(&bytes, "visible"));
    assert!(!contains(&bytes, "QA_SECRET"));
    assert_eq!(
        Snapshot::decode(&bytes, &Limits::default()).unwrap().len(),
        1
    );
    assert!(origin.registry.stats().sensitive >= 4);
}

/// Un campo normal que la versión siguiente protege, en una pantalla que nadie
/// volvió a abrir.
#[test]
fn un_campo_que_pasa_a_ser_sensible_no_sigue_viajando() {
    let _lock = lock();
    let form = Form::default();
    let origin = Gen::new(config(), None, form.build(&["nota"]));
    form.set("nota", SECRET);
    let bytes = origin.finish();
    assert!(contains(&bytes, SECRET));

    // Otra versión de la app, u otro esquema: no entra nada.
    let updated = RestorationRegistry::new(config().version("1.1.0"));
    assert_eq!(updated.load_bytes(&bytes), Err(LoadError::OtherVersion));
    let updated = RestorationRegistry::new(config().schema(1));
    assert_eq!(updated.load_bytes(&bytes), Err(LoadError::OtherSchema));
    assert!(!contains(&updated.save_bytes().unwrap(), SECRET));

    // Si la app no avisa del cambio, el campo protegido lo elimina al montarse.
    let form = Form::default();
    let mounted = form.clone();
    let mut next = Gen::new(config(), Some(&bytes), move |ui| {
        let nota = Signal::new(String::new());
        nota.mark_sensitive();
        restore::value(ui, "nota", &nota);
        mounted.0.borrow_mut().insert("nota", nota);
    });
    next.frame();
    assert_eq!(form.get("nota"), "");
    assert!(!contains(&next.finish(), SECRET));

    // Y si nunca se monta, desaparece tras un número fijo de generaciones.
    let mut bytes = bytes;
    for _ in 0..=restore::MAX_CARRIES {
        assert!(contains(&bytes, SECRET));
        bytes = Gen::new(config(), Some(&bytes), |_| {}).finish();
    }
    assert!(!contains(&bytes, SECRET));
}

#[test]
fn el_estado_de_una_cuenta_nunca_llega_a_otra() {
    let _lock = lock();
    let save = |config: Config| {
        let form = Form::default();
        let app = Gen::new(config, None, form.build(&["nota"]));
        form.set("nota", "borrador de A");
        app.finish()
    };
    let of_a = save(config().owner("cuenta-a"));
    let anonymous = save(config().owner(""));
    for (owner, bytes) in [
        ("cuenta-b", &of_a),
        ("", &of_a),
        ("CUENTA-A", &of_a),
        ("cuenta-a", &anonymous),
    ] {
        let registry = RestorationRegistry::new(config().owner(owner));
        assert_eq!(registry.load_bytes(bytes), Err(LoadError::OtherOwner));
        let form = Form::default();
        let mut app = Gen::with(registry, form.build(&["nota"]));
        app.frame();
        assert_eq!(form.get("nota"), "", "dueño «{owner}»");
        assert!(!contains(&app.finish(), "borrador"));
    }

    let refused = |config: Config| RestorationRegistry::new(config).load_bytes(&of_a);
    let a = || config().owner("cuenta-a");
    let development = a().channel(Channel::Development);
    assert_eq!(refused(development.clone()), Err(LoadError::OtherChannel));
    let dev = save(development);
    let production = RestorationRegistry::new(a());
    assert_eq!(production.load_bytes(&dev), Err(LoadError::OtherChannel));
    let other = Config::new("otra").version("1.0.0").owner("cuenta-a");
    assert_eq!(refused(other), Err(LoadError::OtherApp));
    assert_eq!(refused(a()), Ok(()));
}

/// La app arranca sin saber quién es el usuario: conserva los bytes y los
/// entrega cuando la sesión está confirmada.
#[test]
fn el_dueno_puede_conocerse_despues_de_arrancar() {
    let _lock = lock();
    let form = Form::default();
    let origin = Gen::new(config().owner("cuenta-a"), None, form.build(&["nota"]));
    form.set("nota", "borrador de A");
    let bytes = origin.finish();

    let start = |owner: &str| {
        let registry = RestorationRegistry::new(config().owner(""));
        assert_eq!(registry.load_bytes(&bytes), Err(LoadError::OtherOwner));
        registry.change_owner(owner);
        let loaded = registry.load_bytes(&bytes);
        let form = Form::default();
        let mut app = Gen::with(registry, form.build(&["nota"]));
        app.frame();
        (loaded, form.get("nota"))
    };
    assert_eq!(start("cuenta-a"), (Ok(()), "borrador de A".to_string()));
    let refused = Err(LoadError::OtherOwner);
    assert_eq!(start("cuenta-b"), (refused, String::new()));
}

#[test]
fn cambiar_de_dueno_descarta_lo_cargado_y_lo_vivo() {
    let _lock = lock();
    let form = Form::default();
    let origin = Gen::new(config(), None, form.build(&["nota"]));
    form.set("nota", "borrador de A");
    let bytes = origin.finish();

    // Cargado y todavía sin aplicar.
    let registry = RestorationRegistry::new(config());
    registry.load_bytes(&bytes).unwrap();
    registry.change_owner("cuenta-b");
    let form = Form::default();
    let mut app = Gen::with(registry.clone(), form.build(&["nota"]));
    app.frame();
    assert_eq!(form.get("nota"), "");

    // Vivo: lo que aún se ve es del dueño anterior.
    form.set("nota", "borrador de B");
    registry.change_owner("cuenta-c");
    let saved = registry.save_bytes().unwrap();
    assert!(!contains(&saved, "borrador"));
    assert!(contains(&saved, "cuenta-c"));
}

/// Una edición hecha antes de aplicar gana a los bytes.
#[test]
fn lo_que_escribe_el_usuario_gana_a_lo_guardado() {
    let _lock = lock();
    let form = Form::default();
    let origin = Gen::new(config(), None, form.build(&["nota", "otra"]));
    form.set("nota", "guardado");
    form.set("otra", "guardado");
    let bytes = origin.finish();

    let form = Form::default();
    let mut app = Gen::new(config(), None, form.build(&["nota", "otra"]));
    form.set("nota", "escrito ahora");
    app.registry.load_bytes(&bytes).unwrap();
    app.frame();
    assert_eq!(form.get("nota"), "escrito ahora");
    assert_eq!(form.get("otra"), "guardado");
}

/// Unos bytes dañados dejan arrancar la app con su estado inicial.
#[test]
fn una_captura_danada_no_impide_arrancar() {
    let _lock = lock();
    let form = Form::default();
    let origin = Gen::new(config(), None, form.build(&["nota"]));
    form.set("nota", "guardado");
    let mut bytes = origin.finish();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x10;

    let registry = RestorationRegistry::new(config());
    assert_eq!(
        registry.load_bytes(&bytes),
        Err(LoadError::Invalid(DecodeError::InvalidIntegrity))
    );
    let form = Form::default();
    let mut app = Gen::with(registry, form.build(&["nota"]));
    app.frame();
    assert_eq!(form.get("nota"), "");
    form.set("nota", "sigue funcionando");
    assert!(contains(&app.finish(), "sigue funcionando"));
}

#[test]
fn un_texto_enorme_no_impide_guardar_el_resto() {
    let _lock = lock();
    let form = Form::default();
    let app = Gen::new(config(), None, form.build(&["a", "b", "enorme"]));
    form.set("a", "uno");
    form.set("b", "dos");
    form.0.borrow()["enorme"].set("x".repeat(10 << 20));
    let bytes = app.registry.save_bytes().unwrap();
    assert!(bytes.len() < 200);
    let stats = app.registry.stats();
    assert_eq!((stats.captured, stats.oversized), (2, 1));
    assert_eq!(stats.saved_bytes, bytes.len());
    // Solo cuando la app lo pide se admite algo mayor.
    let wide = Limits::default()
        .total(16 << 20)
        .text(16 << 20)
        .memory(32 << 20);
    let all = app.registry.capture_within(&wide).unwrap();
    assert_eq!(all.encode(&wide).unwrap().entries, 3);
}

/// La captura no retiene la app y se puede serializar en otro hilo.
#[test]
fn codificar_en_otro_hilo_da_los_mismos_bytes() {
    let _lock = lock();
    let form = Form::default();
    let app = Gen::new(config(), None, form.build(&["a", "b"]));
    form.set("a", "uno");
    let limits = Limits::default();
    let snapshot = app.registry.capture_within(&limits).unwrap();
    let there = std::thread::spawn(move || snapshot.encode(&limits).unwrap().bytes);
    assert_eq!(there.join().unwrap(), app.registry.save_bytes().unwrap());
}

type Pages = Vec<(String, String, u64)>;

/// App con una página por pedido. Reconstruir la pila es tarea de la prueba: el
/// motor todavía no la restaura.
fn pedidos(bytes: Option<&[u8]>, pages: Pages) -> (Gen, Navigator, Rc<RefCell<Vec<Signal<i32>>>>) {
    let (nav, notes) = (Navigator::new(), Rc::new(RefCell::new(Vec::new())));
    let opened = Rc::clone(&notes);
    nav.route("pedido", move |ui, _| {
        let nota = Signal::new(0);
        restore::value(ui, "nota", &nota);
        opened.borrow_mut().push(nota);
    });
    nav.restore_pages(pages);
    let registry = RestorationRegistry::new(config());
    if let Some(bytes) = bytes {
        registry.load_bytes(bytes).unwrap();
    }
    let app = App::new("Pedidos").navigator(nav.clone());
    let mut config = ui::app::config(app.restoration(registry.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let scope = Scope::new();
    let mut app = Gen {
        config,
        tree,
        registry,
        scope,
    };
    app.frame();
    (app, nav, notes)
}

fn values(notes: &Rc<RefCell<Vec<Signal<i32>>>>) -> Vec<i32> {
    notes.borrow().iter().map(Signal::get).collect()
}

#[test]
fn una_pagina_cerrada_no_resucita_desde_los_bytes() {
    let _lock = lock();
    let page = |instance| ("pedido".to_string(), "7".to_string(), instance);
    let pages = vec![page(11), page(12), page(13)];
    let (app, _nav, notes) = pedidos(None, pages.clone());
    for (n, nota) in notes.borrow().iter().enumerate() {
        nota.set(1 + n as i32);
    }
    let bytes = app.registry.save_bytes().unwrap();
    drop((app, notes));

    // Vuelven las tres, y la última se cierra antes de guardar otra vez. La
    // segunda ni siquiera se abre en la generación siguiente: sigue esperando.
    let (mut app, nav, notes) = pedidos(Some(&bytes), pages.clone());
    assert_eq!(values(&notes), [1, 2, 3]);
    assert!(nav.pop());
    app.frame();
    let bytes = app.registry.save_bytes().unwrap();
    drop((app, notes));
    let (app, _nav, notes) = pedidos(Some(&bytes), pages[..1].to_vec());
    assert_eq!(values(&notes), [1]);
    let bytes = app.registry.save_bytes().unwrap();
    drop((app, notes));
    let (_app, _nav, notes) = pedidos(Some(&bytes), pages);
    assert_eq!(values(&notes), [1, 2, 0]);
}

/// Lo que ya se aplicó, se olvidó o se descartó no vuelve a salir.
#[test]
fn lo_consumido_y_lo_olvidado_no_se_duplica() {
    let _lock = lock();
    let form = Form::default();
    let origin = Gen::new(config(), None, form.build(&["nota", "otra"]));
    form.set("nota", "uno");
    form.set("otra", "espera");
    let bytes = origin.finish();

    let form = Form::default();
    let mut app = Gen::new(config(), Some(&bytes), form.build(&["nota"]));
    app.frame();
    form.set("nota", "editado");
    let saved = app.registry.save_bytes().unwrap();
    assert!(contains(&saved, "editado") && !contains(&saved, "uno"));
    assert!(contains(&saved, "espera"));
    app.registry.discard_pending();
    assert!(!contains(&app.registry.save_bytes().unwrap(), "espera"));
    restore::forget(&app.scope);
    let empty = app.registry.save_bytes().unwrap();
    let empty = Snapshot::decode(&empty, &Limits::default()).unwrap();
    assert!(empty.is_empty());
    app.registry.close();
    assert_eq!(app.registry.save_bytes(), Err(SaveError::Closed));
}

// --- Debug y release --------------------------------------------------------

thread_local! {
    static LEAVES: Cell<i32> = const { Cell::new(0) };
}

#[ui::component]
fn Hoja(ui: &mut UiContext<'_>) -> WidgetId {
    // El valor es el orden de montaje.
    LEAVES.set(LEAVES.get() + 1);
    let signal = Signal::new(LEAVES.get());
    restore::value(ui, "v", &signal);
    ui.scope().on_cleanup(move || drop(signal));
    ui::view!(ui => Text { key: "hoja", text: "Hoja" })
}

/// Generado por un programa independiente a partir de las rutas esperadas.
const PROFILES: &str = "4e525331f4000000a04077e100000770656469646f7305312e302e30096375656e74612d3137080009633a6469726563746f017609000202046f7472610176090006020472616d61017609000400126b3a6d616e75616c2f633a6469726563746f017609001000236c3a227261697a2220696473235f2e696420226e6f646f222f723a372f633a68696a61017609000a1d266c3a226e6f646f2220696473235f2e6964202a226e69657461222f723a372f633a6e69657461017609000c12122a2266696c61222f723a372f633a66696c61017609000808233e2263616a612220696473235f2e6964202a2266696c61222f723a372f633a66696c61017609000e";

/// Un componente en cada sitio donde `view!` puede montarlo. Esta prueba corre
/// en los dos perfiles contra los mismos bytes: una identidad que dependiera
/// del perfil la haría fallar en uno.
#[test]
fn debug_y_release_escriben_las_mismas_rutas() {
    let _lock = lock();
    LEAVES.set(0);
    let app = Gen::new(config(), None, |ui| {
        let (ids, si, no) = (productos(7..8), Signal::new(true), Signal::new(false));
        let _ = ui::view!(ui => Column {
            key: "raiz",
            Hoja { key: "directo" }
            if si { Hoja { key: "rama" } }
            if no { Text { key: "t", text: "No" } } else { Hoja { key: "otra" } }
            for id in ids, key = id.id { Hoja { key: "fila" } }
            for id in ids, key = id.id {
                Column {
                    key: "nodo",
                    Hoja { key: "hija" }
                    for otro in ids, key = otro.id { Hoja { key: "nieta" } }
                }
            }
            Column { key: "caja", for id in ids, key = id.id { Hoja { key: "fila" } } }
        });
        let _ = ui.with_key("manual", |ui| {
            let _ = ui::view!(ui => Column { key: "raiz", Hoja { key: "directo" } });
        });
    });
    assert_eq!(LEAVES.get(), 8);
    let bytes = app.finish();
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(hex, PROFILES);
}
