//! 2D.2 U0 — Caracterización del ciclo de vida de bajo nivel (árbol, scopes,
//! handles, foco/IME, wakes, `Fragment` y detach).
//!
//! Los tests describen el comportamiento ACTUAL (no el deseado). Cada
//! escenario separa tres categorías observables:
//!
//! * `vivos`: ids relevantes todavía presentes en el árbol, listeners aún
//!   registrados (`has_listener`) y suscriptores retenidos.
//! * `historico`: ids alguna vez registrados que ya no existen en el árbol.
//!   El contador se calcula con la lista de ids que el test registró en el
//!   scope (`ScopeStats::widgets` los sigue contando aunque el nodo haya
//!   muerto); equivale a “registrados − vivos” para esos ids.
//! * `liberados`: lo efectivamente soltado —suscriptores que vuelven a 0,
//!   cleanups ejecutados y closures de cleanup dropeadas sin ejecutarse.
//!
//! Cuando un escenario mide contra un árbol NUEVO (p. ej. tras `drop(tree)`),
//! los ids nunca existieron ahí: ese conteo se nombra `registrados_sin_arbol`
//! y NO es el histórico del árbol original.
//!
//! # Limitaciones de observabilidad
//!
//! * `Fragment` no expone su scope de contenido: no hay `ScopeStats` público
//!   del que leer `widgets`. El histórico se mide con los ids creados por el
//!   test (todos adoptados por el fragmento), no con el contador interno.
//! * `Scope` no tiene `Drop` de desmonte: soltarlo no remueve nodos ni
//!   listeners; solo libera el estado interno (y sus `Subscription` RAII) al
//!   morir el último `Rc`.
//! * Un nodo eliminado NO dispara `blur` (D-2D7): la limpieza de foco/IME es
//!   directa en `delete_subtree`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use engine::ListenerId;
use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{FocusPolicy, Paint, WidgetId, WidgetTree, WidgetTreeStats};
use ui::compose::{TextHandle, mount_text};
use ui::fragment::Fragment;
use ui::scope::{Scope, ScopeTreeError};

/// Ciclos de cada escenario normal.
const CICLOS: usize = 100;

// ---------------------------------------------------------------------------
// Métricas e instrumentos.
// ---------------------------------------------------------------------------

/// Guard que marca que una closure de cleanup fue DROPEADA (haya corrido o no).
struct DropFlag(Rc<Cell<bool>>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Liberados {
    suscriptores: usize,
    cleanups_ejecutados: usize,
    closure_dropeada: bool,
}

/// Instantánea de las tres categorías más el estado general del árbol.
#[derive(Clone, Debug, PartialEq)]
struct Metrics {
    stats: WidgetTreeStats,
    len: usize,
    pending_wakes: usize,
    focus: Option<WidgetId>,
    ime: Option<WidgetId>,
    vivos: usize,
    historico: usize,
    listeners_vivos: usize,
    liberados: Liberados,
}

/// `ids` son los ids que el test registró alguna vez en el scope modelado;
/// `historico` cuenta los que ya no están en el árbol (mismo criterio que
/// “ids de `ScopeStats::widgets` ya inexistentes”, porque todos se registraron).
fn foto(
    tree: &WidgetTree,
    ids: &[WidgetId],
    listeners: &[ListenerId],
    suscriptores: usize,
    cleanups_ejecutados: usize,
    closure_dropeada: bool,
) -> Metrics {
    Metrics {
        stats: tree.stats(),
        len: tree.len(),
        pending_wakes: tree.pending_wakes(),
        focus: tree.focused(),
        ime: tree.ime_active(),
        vivos: ids.iter().filter(|id| tree.contains(**id)).count(),
        historico: ids.iter().filter(|id| !tree.contains(**id)).count(),
        listeners_vivos: listeners
            .iter()
            .filter(|id| tree.has_listener(**id))
            .count(),
        liberados: Liberados {
            suscriptores,
            cleanups_ejecutados,
            closure_dropeada,
        },
    }
}

fn imprime_metric(
    escenario: usize,
    ciclos: usize,
    dur: Duration,
    inicial: &Metrics,
    final_m: &Metrics,
) {
    println!(
        "METRIC escenario={escenario} ciclos={ciclos} dur_ms={} inicial={inicial:?} final={final_m:?}",
        dur.as_millis()
    );
}

fn nodo(tree: &mut WidgetTree, parent: Option<WidgetId>) -> WidgetId {
    tree.create_widget(parent, Style::default(), Paint::None)
}

/// Prepara un cleanup que incrementa `ejecutados` y conserva un [`DropFlag`]
/// hasta que la closure se ejecute o se suelte sin ejecutarse.
fn cleanup_observable(scope: &Scope, ejecutados: &Rc<Cell<usize>>, dropeada: &Rc<Cell<bool>>) {
    let ejecutados = Rc::clone(ejecutados);
    let flag = DropFlag(Rc::clone(dropeada));
    scope.on_cleanup(move || {
        ejecutados.set(ejecutados.get() + 1);
        // Mantiene el guard capturado: su Drop delata que la closure murió.
        let _ = &flag;
    });
}

// ---------------------------------------------------------------------------
// U0-1 — Destrucción del árbol.
// ---------------------------------------------------------------------------

#[test]
fn u0_1a_drop_del_arbol_sin_dismount_y_rechazo_en_otro_arbol() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let owned = nodo(&mut tree, Some(root));
    let clicks = Rc::new(Cell::new(0));
    let ejecutados = Rc::new(Cell::new(0));
    let dropeada = Rc::new(Cell::new(false));

    let mut scope = Scope::new();
    scope.bind(&tree).expect("bind de test");
    let owned = scope.own_in(&tree, owned).expect("scope vinculado");
    let click_c = Rc::clone(&clicks);
    let listener = tree.add_click_listener(
        owned,
        Box::new(move |_tree, _id| click_c.set(click_c.get() + 1)),
    );
    let listener = scope
        .own_listener_in(&tree, listener)
        .expect("scope vinculado");
    let signal = Signal::new(0_i32);
    scope.own_subscription(signal.subscribe(|_value: &i32| {}));
    cleanup_observable(&scope, &ejecutados, &dropeada);

    let inicial = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(inicial.vivos, 1, "U0-1a: nodo vivo antes de destruir");
    assert_eq!(inicial.historico, 0, "U0-1a: sin histórico inicial");
    assert_eq!(inicial.listeners_vivos, 1, "U0-1a: listener invocable");
    assert_eq!(
        inicial.liberados.suscriptores, 1,
        "U0-1a: suscriptor retenido"
    );

    // (1) Drop del árbol SIN dismount: el scope sobrevive.
    drop(tree);
    assert_eq!(ejecutados.get(), 0, "U0-1a: drop(tree) no ejecuta cleanups");
    assert_eq!(
        signal.subscriber_count(),
        1,
        "U0-1a: la suscripción sigue viva mientras viva el scope"
    );
    assert!(
        !dropeada.get(),
        "U0-1a: la closure de cleanup aún no se soltó"
    );

    // (2) Dismount contra un árbol NUEVO: rechazo 2D.0, sin efectos.
    let mut tree2 = WidgetTree::new();
    assert!(
        matches!(
            scope.try_dismount(&mut tree2),
            Err(ScopeTreeError::TreeMismatch { .. })
        ),
        "U0-1a: un árbol nuevo debe rechazar el dismount"
    );
    assert!(scope.is_mounted(), "U0-1a: el rechazo no desmonta");
    assert_eq!(ejecutados.get(), 0, "U0-1a: rechazo no ejecuta cleanups");
    assert_eq!(
        signal.subscriber_count(),
        1,
        "U0-1a: rechazo no libera la suscripción"
    );
    assert!(!dropeada.get(), "U0-1a: rechazo no suelta la closure");

    // (3) Drop del scope: RAII libera suscripción y dropea la closure.
    drop(scope);
    assert_eq!(
        signal.subscriber_count(),
        0,
        "U0-1a: el último Rc cancela la suscripción"
    );
    assert!(
        dropeada.get(),
        "U0-1a: la closure de cleanup se dropea SIN ejecutarse"
    );
    assert_eq!(ejecutados.get(), 0, "U0-1a: nunca corrió el cleanup");

    let final_m = foto(
        &tree2,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(final_m.vivos, 0, "U0-1a: nada sobrevive en el árbol nuevo");
    // `tree2` es nuevo: `owned` nunca existió ahí, así que este conteo NO es
    // histórico del árbol original sino "registrado y ajeno a este árbol".
    let registrados_sin_arbol = final_m.historico;
    assert_eq!(
        registrados_sin_arbol, 1,
        "U0-1a: 1 id registrado que nunca existió en tree2"
    );
    assert_eq!(final_m.listeners_vivos, 0, "U0-1a: listener liberado");
    assert_eq!(final_m.liberados.suscriptores, 0, "U0-1a: suscriptores 0");
    assert_eq!(
        final_m.liberados.cleanups_ejecutados, 0,
        "U0-1a: cleanups ejecutados 0"
    );
    assert!(
        final_m.liberados.closure_dropeada,
        "U0-1a: closure dropeada"
    );
    imprime_metric(1, 1, inicio.elapsed(), &inicial, &final_m);
}

#[test]
fn u0_1b_handle_sobreviviente_queda_muerto_en_el_arbol_nuevo() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let ejecutados = Rc::new(Cell::new(0));
    let dropeada = Rc::new(Cell::new(false));

    let mut scope = Scope::new();
    scope.bind(&tree).expect("bind de test");
    let handle: TextHandle = mount_text(
        &mut tree,
        &scope,
        Some(root),
        "u0-1b",
        Style::default(),
        Paint::None,
    );
    let id = handle.id();
    assert!(handle.alive(&tree), "U0-1b: handle vivo antes del drop");
    let signal = Signal::new(0_i32);
    scope.own_subscription(signal.subscribe(|_value: &i32| {}));
    cleanup_observable(&scope, &ejecutados, &dropeada);

    let inicial = foto(
        &tree,
        &[id],
        &[],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );

    drop(tree);
    let mut tree2 = WidgetTree::new();
    assert!(
        !handle.alive(&tree2),
        "U0-1b: el handle no sobrevive al árbol en que nació"
    );
    assert!(
        matches!(
            scope.try_dismount(&mut tree2),
            Err(ScopeTreeError::TreeMismatch { .. })
        ),
        "U0-1b: rechazo por árbol distinto"
    );
    assert_eq!(signal.subscriber_count(), 1, "U0-1b: nada se libera aún");

    // El handle retiene un clon del scope: soltar solo `scope` no libera nada.
    drop(scope);
    assert_eq!(
        signal.subscriber_count(),
        1,
        "U0-1b: el handle mantiene vivo el scope (y su suscripción)"
    );
    drop(handle);
    assert_eq!(
        signal.subscriber_count(),
        0,
        "U0-1b: al morir el último clon se cancela la suscripción"
    );
    assert_eq!(ejecutados.get(), 0, "U0-1b: cleanup nunca ejecutado");
    assert!(dropeada.get(), "U0-1b: cleanup dropeado sin ejecutar");

    let final_m = foto(
        &tree2,
        &[id],
        &[],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(final_m.vivos, 0, "U0-1b: vivos 0 en el árbol nuevo");
    // `id` nació en `tree` (ya dropeado), no en `tree2`: es un registro ajeno.
    let registrados_sin_arbol = final_m.historico;
    assert_eq!(
        registrados_sin_arbol, 1,
        "U0-1b: 1 id registrado que nunca existió en tree2"
    );
    assert_eq!(final_m.liberados.suscriptores, 0, "U0-1b: suscriptores 0");
    imprime_metric(2, 1, inicio.elapsed(), &inicial, &final_m);
}

#[test]
fn u0_1c_arbol_destruido_sin_sobrevivientes_no_paniquea() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let child = nodo(&mut tree, Some(root));
    let scope = Scope::new();
    scope.bind(&tree).expect("bind de test");
    let owned = scope.own_in(&tree, child).expect("scope vinculado");
    let listener = tree.add_click_listener(child, Box::new(|_tree, _id| {}));
    let listener = scope
        .own_listener_in(&tree, listener)
        .expect("scope vinculado");
    let ejecutados = Rc::new(Cell::new(0));
    let dropeada = Rc::new(Cell::new(false));
    cleanup_observable(&scope, &ejecutados, &dropeada);
    let signal = Signal::new(0_i32);
    scope.own_subscription(signal.subscribe(|_value: &i32| {}));

    let inicial = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    // Sin scopes ni handles sobrevivientes: solo se comprueba que no paniquea.
    drop(scope);
    drop(tree);
    let tree2 = WidgetTree::new();
    assert_eq!(tree2.len(), 0, "U0-1c: árbol nuevo vacío");
    assert_eq!(signal.subscriber_count(), 0, "U0-1c: suscripción cancelada");
    assert_eq!(ejecutados.get(), 0, "U0-1c: cleanup sin ejecutar");
    assert!(dropeada.get(), "U0-1c: closure dropeada");
    let final_m = foto(
        &tree2,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(final_m.vivos, 0, "U0-1c: vivos 0");
    // Medido contra `tree2` (nuevo): el id nunca existió ahí.
    let registrados_sin_arbol = final_m.historico;
    assert_eq!(
        registrados_sin_arbol, 1,
        "U0-1c: 1 id registrado que nunca existió en tree2"
    );
    imprime_metric(3, 1, inicio.elapsed(), &inicial, &final_m);
}

// ---------------------------------------------------------------------------
// U0-2 — Scope soltado sin desmontar.
// ---------------------------------------------------------------------------

#[test]
fn u0_2a_ultimo_clon_soltado_deja_nodos_y_listeners_huerfanos() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let owned = nodo(&mut tree, Some(root));
    let clicks = Rc::new(Cell::new(0));
    let ejecutados = Rc::new(Cell::new(0));
    let dropeada = Rc::new(Cell::new(false));

    let scope = Scope::new();
    scope.bind(&tree).expect("bind de test");
    let owned = scope.own_in(&tree, owned).expect("scope vinculado");
    let click_c = Rc::clone(&clicks);
    let listener = tree.add_click_listener(
        owned,
        Box::new(move |_tree, _id| click_c.set(click_c.get() + 1)),
    );
    let listener = scope
        .own_listener_in(&tree, listener)
        .expect("scope vinculado");
    let signal = Signal::new(0_i32);
    scope.own_subscription(signal.subscribe(|_value: &i32| {}));
    cleanup_observable(&scope, &ejecutados, &dropeada);

    let inicial = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );

    drop(scope); // último clon, sin dismount

    assert!(
        tree.contains(owned),
        "U0-2a: el nodo queda VIVO en el árbol (huérfano)"
    );
    tree.invoke_on_click(owned);
    assert_eq!(clicks.get(), 1, "U0-2a: el listener sigue invocable");
    assert_eq!(
        signal.subscriber_count(),
        0,
        "U0-2a: la suscripción se cancela por RAII"
    );
    assert_eq!(ejecutados.get(), 0, "U0-2a: el cleanup NO se ejecuta");
    assert!(
        dropeada.get(),
        "U0-2a: la closure de cleanup se dropea sin ejecutar"
    );

    let final_m = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(final_m.vivos, 1, "U0-2a: vivos 1 (huérfano)");
    assert_eq!(final_m.historico, 0, "U0-2a: histórico 0");
    assert_eq!(final_m.listeners_vivos, 1, "U0-2a: listener vivo");
    assert_eq!(final_m.liberados.suscriptores, 0, "U0-2a: suscriptores 0");
    assert_eq!(
        final_m.liberados.cleanups_ejecutados, 0,
        "U0-2a: cleanups ejecutados 0"
    );
    imprime_metric(4, 1, inicio.elapsed(), &inicial, &final_m);
}

#[test]
fn u0_2b_soltar_un_clon_mientras_otro_vive_no_cambia_nada() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let owned = nodo(&mut tree, Some(root));
    let ejecutados = Rc::new(Cell::new(0));
    let dropeada = Rc::new(Cell::new(false));

    let scope = Scope::new();
    scope.bind(&tree).expect("bind de test");
    let owned = scope.own_in(&tree, owned).expect("scope vinculado");
    let listener = tree.add_click_listener(owned, Box::new(|_tree, _id| {}));
    let listener = scope
        .own_listener_in(&tree, listener)
        .expect("scope vinculado");
    let signal = Signal::new(0_i32);
    scope.own_subscription(signal.subscribe(|_value: &i32| {}));
    cleanup_observable(&scope, &ejecutados, &dropeada);

    let clon = scope.clone();
    let inicial = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );

    drop(clon);
    let mitad = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(
        mitad, inicial,
        "U0-2b: soltar un clon no cambia ningún observable"
    );
    assert_eq!(scope.stats().widgets, 1, "U0-2b: el registro sigue intacto");
    assert!(scope.is_mounted(), "U0-2b: el scope sigue montado");

    drop(scope);
    let final_m = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(final_m.vivos, 1, "U0-2b: nodo huérfano vivo");
    assert_eq!(final_m.historico, 0, "U0-2b: histórico 0");
    assert_eq!(final_m.liberados.suscriptores, 0, "U0-2b: suscriptores 0");
    assert_eq!(
        final_m.liberados.cleanups_ejecutados, 0,
        "U0-2b: cleanups ejecutados 0"
    );
    assert!(
        final_m.liberados.closure_dropeada,
        "U0-2b: closure dropeada"
    );
    imprime_metric(5, 1, inicio.elapsed(), &inicial, &final_m);
}

#[test]
fn u0_2c_subscope_soltado_es_retenido_por_el_padre_y_el_dismount_libera_todo() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let owned = nodo(&mut tree, Some(root));
    let ejecutados = Rc::new(Cell::new(0));
    let dropeada = Rc::new(Cell::new(false));

    let mut parent = Scope::new();
    parent.bind(&tree).expect("bind de test");
    let child = parent.child();
    let owned = child.own_in(&tree, owned).expect("scope vinculado");
    let listener = tree.add_click_listener(owned, Box::new(|_tree, _id| {}));
    let listener = child
        .own_listener_in(&tree, listener)
        .expect("scope vinculado");
    let signal = Signal::new(0_i32);
    child.own_subscription(signal.subscribe(|_value: &i32| {}));
    cleanup_observable(&child, &ejecutados, &dropeada);

    let inicial = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );

    drop(child); // el padre conserva una referencia FUERTE al subscope

    assert_eq!(
        parent.stats().children,
        1,
        "U0-2c: el padre retiene al subscope soltado por el llamador"
    );
    assert_eq!(
        parent.stats().live_children,
        1,
        "U0-2c: el subscope retenido sigue vivo"
    );
    let tras_drop = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(tras_drop, inicial, "U0-2c: soltar el handle no libera nada");

    parent.dismount(&mut tree);

    assert!(
        !tree.contains(owned),
        "U0-2c: el dismount del padre libera nodos"
    );
    assert_eq!(
        ejecutados.get(),
        1,
        "U0-2c: el cleanup del hijo corre una vez"
    );
    assert_eq!(
        signal.subscriber_count(),
        0,
        "U0-2c: la suscripción del hijo se cancela"
    );
    assert!(
        dropeada.get(),
        "U0-2c: la closure se dropea (tras ejecutarse)"
    );
    let final_m = foto(
        &tree,
        &[owned],
        &[listener],
        signal.subscriber_count(),
        ejecutados.get(),
        dropeada.get(),
    );
    assert_eq!(final_m.vivos, 0, "U0-2c: vivos 0");
    assert_eq!(final_m.historico, 1, "U0-2c: histórico 1");
    assert_eq!(final_m.listeners_vivos, 0, "U0-2c: listeners liberados");
    assert_eq!(
        final_m.liberados.cleanups_ejecutados, 1,
        "U0-2c: cleanup ejecutado 1"
    );
    imprime_metric(6, 1, inicio.elapsed(), &inicial, &final_m);
}

// ---------------------------------------------------------------------------
// U0-3 — Nodo enfocado eliminado.
// ---------------------------------------------------------------------------

#[test]
fn u0_3_nodo_enfocado_eliminado_no_dispara_blur_y_limpia_foco_ime_y_wakes() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let scope = Scope::new();
    scope.bind(&tree).expect("bind de test");
    let foco = Rc::new(Cell::new(0));
    let blur = Rc::new(Cell::new(0));
    let mut ids = Vec::new();
    let mut listeners = Vec::new();

    let inicial = foto(&tree, &[], &[], 0, 0, false);

    // CONTROL POSITIVO local: el MISMO mecanismo (listener Observer de blur +
    // handler `set_on_blur`) SÍ dispara en un movimiento de foco A→B, y NO
    // dispara al eliminar el nodo enfocado. Separa "blur no corre porque no
    // debe" de "el blur ni siquiera estaba bien instalado".
    let a = nodo(&mut tree, Some(root));
    let b = nodo(&mut tree, Some(root));
    tree.set_focus_policy(a, FocusPolicy::ALL);
    tree.set_focus_policy(b, FocusPolicy::ALL);
    let blur_obs_ctrl = Rc::new(Cell::new(0));
    let blur_hnd_ctrl = Rc::new(Cell::new(0));
    let obs_c = Rc::clone(&blur_obs_ctrl);
    let hnd_c = Rc::clone(&blur_hnd_ctrl);
    let blur_l_ctrl =
        tree.add_blur_listener(a, Box::new(move |_tree, _id| obs_c.set(obs_c.get() + 1)));
    tree.set_on_blur(a, Box::new(move |_tree, _id| hnd_c.set(hnd_c.get() + 1)));
    tree.set_focus(Some(a));
    assert_eq!(tree.focused(), Some(a), "U0-3 control: foco inicial en A");
    assert_eq!(
        blur_obs_ctrl.get(),
        0,
        "U0-3 control: ganar el foco no es blur"
    );
    tree.set_focus(Some(b));
    assert_eq!(tree.focused(), Some(b), "U0-3 control: foco movido A→B");
    assert_eq!(
        blur_obs_ctrl.get(),
        1,
        "U0-3 control: el blur Observer SÍ corre en A→B"
    );
    assert_eq!(
        blur_hnd_ctrl.get(),
        1,
        "U0-3 control: set_on_blur SÍ corre en A→B"
    );
    assert!(
        tree.has_listener(blur_l_ctrl),
        "U0-3 control: el listener de blur sigue registrado antes del remove"
    );
    tree.set_focus(Some(a));
    tree.set_ime_active(a, true);
    let deadline = tree.now() + Duration::from_secs(60);
    assert!(tree.schedule_wake(a, deadline).is_ok());
    assert_eq!(tree.pending_wakes(), 1, "U0-3 control: wake pendiente");
    tree.remove(a);
    assert_eq!(
        blur_obs_ctrl.get(),
        1,
        "U0-3 control: remove del enfocado NO dispara blur"
    );
    assert_eq!(
        blur_hnd_ctrl.get(),
        1,
        "U0-3 control: remove del enfocado NO invoca set_on_blur"
    );
    assert_eq!(tree.focused(), None, "U0-3 control: foco limpiado");
    assert_eq!(tree.ime_active(), None, "U0-3 control: IME limpiado");
    assert_eq!(tree.pending_wakes(), 0, "U0-3 control: wakes purgados");
    tree.remove(b);

    // (a) tree.remove directo.
    for _ in 0..CICLOS {
        let id = nodo(&mut tree, Some(root));
        tree.set_focus_policy(id, FocusPolicy::ALL);
        let foco_c = Rc::clone(&foco);
        let blur_c = Rc::clone(&blur);
        let focus_l =
            tree.add_focus_listener(id, Box::new(move |_tree, _id| foco_c.set(foco_c.get() + 1)));
        let blur_l =
            tree.add_blur_listener(id, Box::new(move |_tree, _id| blur_c.set(blur_c.get() + 1)));
        let focus_l = scope
            .own_listener_in(&tree, focus_l)
            .expect("scope vinculado");
        let blur_l = scope
            .own_listener_in(&tree, blur_l)
            .expect("scope vinculado");
        let owned = scope.own_in(&tree, id).expect("scope vinculado");
        ids.push(owned);
        listeners.push(focus_l);
        listeners.push(blur_l);

        tree.set_focus(Some(owned));
        assert_eq!(tree.focused(), Some(owned), "U0-3: foco aplicado");
        tree.set_ime_active(owned, true);
        assert_eq!(tree.ime_active(), Some(owned), "U0-3: IME marcado");
        let deadline = tree.now() + Duration::from_secs(60);
        assert!(
            tree.schedule_wake(owned, deadline).is_ok(),
            "U0-3: wake programado"
        );
        assert_eq!(tree.pending_wakes(), 1, "U0-3: un wake pendiente");

        assert!(
            tree.has_listener(blur_l),
            "U0-3: el listener de blur está registrado antes del remove"
        );
        tree.remove(owned);
        assert_eq!(
            blur.get(),
            0,
            "U0-3: eliminar el nodo NO dispara blur (D-2D7)"
        );
        assert_eq!(tree.focused(), None, "U0-3: foco limpiado al eliminar");
        assert_eq!(tree.ime_active(), None, "U0-3: IME limpiado al eliminar");
        assert_eq!(
            tree.pending_wakes(),
            0,
            "U0-3: los wakes del subárbol se purgan sin depender del blur"
        );
    }
    assert_eq!(foco.get(), CICLOS, "U0-3: un foco por ciclo");
    assert_eq!(blur.get(), 0, "U0-3: blur nunca disparado");

    // (b) variante: dismount de un subscope por ciclo.
    for _ in 0..CICLOS {
        let mut cs = scope.child();
        let id = nodo(&mut tree, Some(root));
        tree.set_focus_policy(id, FocusPolicy::ALL);
        let foco_c = Rc::clone(&foco);
        let blur_c = Rc::clone(&blur);
        let focus_l =
            tree.add_focus_listener(id, Box::new(move |_tree, _id| foco_c.set(foco_c.get() + 1)));
        let blur_l =
            tree.add_blur_listener(id, Box::new(move |_tree, _id| blur_c.set(blur_c.get() + 1)));
        let owned = cs.own_in(&tree, id).expect("scope vinculado");
        let focus_l = cs.own_listener_in(&tree, focus_l).expect("scope vinculado");
        let blur_l = cs.own_listener_in(&tree, blur_l).expect("scope vinculado");
        ids.push(owned);
        listeners.push(focus_l);
        listeners.push(blur_l);

        tree.set_focus(Some(owned));
        tree.set_ime_active(owned, true);
        let deadline = tree.now() + Duration::from_secs(60);
        assert!(tree.schedule_wake(owned, deadline).is_ok());
        assert_eq!(tree.pending_wakes(), 1);

        assert!(
            tree.has_listener(blur_l),
            "U0-3: el listener de blur está registrado antes del dismount"
        );
        cs.dismount(&mut tree);
        assert_eq!(blur.get(), 0, "U0-3: dismount tampoco dispara blur");
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.pending_wakes(), 0);
        assert!(!tree.contains(owned), "U0-3: nodo liberado por dismount");
    }

    assert_eq!(
        foco.get(),
        CICLOS * 2,
        "U0-3: foco disparado en ambos caminos"
    );
    assert_eq!(blur.get(), 0, "U0-3: blur sigue en 0");
    assert_eq!(
        scope.stats().widgets,
        CICLOS,
        "U0-3: el scope conserva el histórico de ids ya removidos"
    );
    assert_eq!(
        scope.stats().live_children,
        0,
        "U0-3: todos los subscopes del segundo camino quedaron desmontados"
    );
    assert_eq!(
        scope.stats().children,
        CICLOS,
        "U0-3: el padre conserva el registro de cada subscope desmontado (sin poda automática)"
    );

    let final_m = foto(&tree, &ids, &listeners, 0, 0, false);
    assert_eq!(final_m.vivos, 0, "U0-3: vivos 0");
    assert_eq!(final_m.historico, CICLOS * 2, "U0-3: histórico O(ciclos)");
    assert_eq!(final_m.listeners_vivos, 0, "U0-3: listeners liberados");
    assert_eq!(final_m.pending_wakes, 0, "U0-3: sin wakes pendientes");
    assert_eq!(final_m.focus, None, "U0-3: foco final None");
    assert_eq!(final_m.ime, None, "U0-3: IME final None");
    imprime_metric(7, CICLOS, inicio.elapsed(), &inicial, &final_m);
}

// ---------------------------------------------------------------------------
// U0-4 — Fragment (100 reemplazos).
// ---------------------------------------------------------------------------

#[test]
fn u0_4_fragment_acumula_historico_y_el_dismount_del_owner_libera_todo() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let parent = nodo(&mut tree, None);
    let mut owner = Scope::new();
    owner.bind(&tree).expect("bind de test");
    let mut fragment = Fragment::new(&owner, parent);

    let inicial = foto(&tree, &[], &[], 0, 0, false);
    let mut ids = Vec::new();
    for _ in 0..CICLOS {
        let id = nodo(&mut tree, Some(parent));
        ids.push(id);
        fragment.set_content(&mut tree, vec![id]);
        assert_eq!(fragment.len(), 1, "U0-4: un nodo vigente");
        assert_eq!(fragment.ids()[0], id, "U0-4: el id vigente es el nuevo");
        assert!(tree.contains(id), "U0-4: el nodo nuevo está en el árbol");
    }

    // LIMITACIÓN: `Fragment` no expone su scope de contenido; el histórico se
    // mide con los ids creados (todos adoptados), no con `ScopeStats.widgets`.
    let antes_dismount = foto(&tree, &ids, &[], 0, 0, false);
    assert_eq!(antes_dismount.vivos, 1, "U0-4: solo el contenido vigente");
    assert_eq!(
        antes_dismount.historico,
        CICLOS - 1,
        "U0-4: histórico crece O(reemplazos)"
    );

    owner.dismount(&mut tree);

    assert!(
        !tree.contains(fragment.ids()[0]),
        "U0-4: el dismount del owner libera el contenido (aunque ids() siga mostrando el último)"
    );
    assert_eq!(tree.len(), 1, "U0-4: solo sobrevive el padre externo");
    let final_m = foto(&tree, &ids, &[], 0, 0, false);
    assert_eq!(final_m.vivos, 0, "U0-4: vivos 0 tras dismount");
    assert_eq!(
        final_m.historico, CICLOS,
        "U0-4: todo el contenido queda histórico"
    );
    assert_eq!(tree.stats().total, 1, "U0-4: stats.total == 1 (padre)");
    imprime_metric(8, CICLOS, inicio.elapsed(), &inicial, &final_m);
}

// ---------------------------------------------------------------------------
// U0-5 — Detach / reattach.
// ---------------------------------------------------------------------------

#[test]
fn u0_5_detach_conserva_listener_purga_wakes_y_reattach_no_lo_restaura() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let parent = nodo(&mut tree, None);
    let child = nodo(&mut tree, Some(parent));
    let clicks = Rc::new(Cell::new(0));
    let scope = Scope::new();
    scope.bind(&tree).expect("bind de test");
    let owned = scope.own_in(&tree, child).expect("scope vinculado");
    let click_c = Rc::clone(&clicks);
    let listener = tree.add_click_listener(
        owned,
        Box::new(move |_tree, _id| click_c.set(click_c.get() + 1)),
    );
    let listener = scope
        .own_listener_in(&tree, listener)
        .expect("scope vinculado");

    let inicial = foto(&tree, &[owned], &[listener], 0, 0, false);

    for ciclo in 0..CICLOS {
        let deadline = tree.now() + Duration::from_secs(60);
        assert!(
            tree.schedule_wake(owned, deadline).is_ok(),
            "U0-5: wake programado en el ciclo {ciclo}"
        );
        assert_eq!(tree.pending_wakes(), 1, "U0-5: un wake pendiente");
        let antes = clicks.get();

        tree.set_children(parent, &[]);
        // `contains` = pertenencia al slotmap: el nodo NO se elimina, solo
        // deja de colgar del padre, por eso `stats().detached` sube.
        assert!(
            tree.contains(owned),
            "U0-5: detach no elimina el nodo del slotmap"
        );
        assert_eq!(
            tree.stats().detached,
            1,
            "U0-5: el nodo detachado queda fuera de la raíz alcanzable"
        );
        assert_eq!(
            tree.pending_wakes(),
            0,
            "U0-5: el detach purga el wake del subárbol"
        );
        assert!(
            tree.has_listener(listener),
            "U0-5: el listener sigue registrado tras detach"
        );
        // `invoke_on_click` directo NO prueba routing (evita hit-test y
        // alcanzabilidad): solo verifica que el listener sigue registrado.
        tree.invoke_on_click(owned);
        assert_eq!(
            clicks.get(),
            antes + 1,
            "U0-5: el listener sigue invocable tras detach"
        );

        tree.set_children(parent, &[owned]);
        assert_eq!(
            tree.stats().detached,
            0,
            "U0-5: el reattach lo devuelve a la raíz alcanzable"
        );
        assert!(
            tree.has_listener(listener),
            "U0-5: el listener sigue registrado tras reattach"
        );
        assert_eq!(
            tree.pending_wakes(),
            0,
            "U0-5: reattach NO restaura el wake"
        );
        tree.invoke_on_click(owned);
        assert_eq!(
            clicks.get(),
            antes + 2,
            "U0-5: el listener sigue invocable tras reattach"
        );
    }

    assert_eq!(clicks.get(), CICLOS * 2, "U0-5: dos invocaciones por ciclo");
    let final_m = foto(&tree, &[owned], &[listener], 0, 0, false);
    assert_eq!(final_m.vivos, 1, "U0-5: el nodo nunca sale del árbol");
    assert_eq!(final_m.historico, 0, "U0-5: sin histórico");
    assert_eq!(final_m.listeners_vivos, 1, "U0-5: listener vivo");
    assert_eq!(final_m.pending_wakes, 0, "U0-5: wake no restaurado");
    imprime_metric(9, CICLOS, inicio.elapsed(), &inicial, &final_m);
}

// ---------------------------------------------------------------------------
// Prolongada (ignorada por defecto).
// ---------------------------------------------------------------------------

/// Un ciclo compacto de U0-2(a): soltar el último clon sin desmontar.
fn ciclo_u0_2() {
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let w = nodo(&mut tree, Some(root));
    let clicks = Rc::new(Cell::new(0));
    let ejecutados = Rc::new(Cell::new(0));
    let dropeada = Rc::new(Cell::new(false));
    let scope = Scope::new();
    scope.bind(&tree).expect("bind");
    let w = scope.own_in(&tree, w).expect("own");
    let c = Rc::clone(&clicks);
    let l = tree.add_click_listener(w, Box::new(move |_tree, _id| c.set(c.get() + 1)));
    scope.own_listener_in(&tree, l).expect("listener");
    let signal = Signal::new(0_i32);
    scope.own_subscription(signal.subscribe(|_value: &i32| {}));
    cleanup_observable(&scope, &ejecutados, &dropeada);
    drop(scope);
    assert!(tree.contains(w));
    tree.invoke_on_click(w);
    assert_eq!(clicks.get(), 1);
    assert_eq!(signal.subscriber_count(), 0);
    assert_eq!(ejecutados.get(), 0);
    assert!(dropeada.get());
}

/// Un ciclo compacto de U0-3: foco + IME + wake y `remove` sin blur.
fn ciclo_u0_3() {
    let mut tree = WidgetTree::new();
    let root = nodo(&mut tree, None);
    let id = nodo(&mut tree, Some(root));
    let focus = Rc::new(Cell::new(0));
    let blur = Rc::new(Cell::new(0));
    let scope = Scope::new();
    scope.bind(&tree).expect("bind");
    tree.set_focus_policy(id, FocusPolicy::ALL);
    let f = Rc::clone(&focus);
    let b = Rc::clone(&blur);
    let focus_l = tree.add_focus_listener(id, Box::new(move |_tree, _id| f.set(f.get() + 1)));
    let blur_l = tree.add_blur_listener(id, Box::new(move |_tree, _id| b.set(b.get() + 1)));
    scope.own_listener_in(&tree, focus_l).expect("listener");
    scope.own_listener_in(&tree, blur_l).expect("listener");
    let id = scope.own_in(&tree, id).expect("own");
    tree.set_focus(Some(id));
    tree.set_ime_active(id, true);
    let deadline = tree.now() + Duration::from_secs(60);
    assert!(tree.schedule_wake(id, deadline).is_ok());
    tree.remove(id);
    assert_eq!(blur.get(), 0);
    assert_eq!(focus.get(), 1);
    assert_eq!(tree.focused(), None);
    assert_eq!(tree.ime_active(), None);
    assert_eq!(tree.pending_wakes(), 0);
}

/// Un ciclo compacto de U0-4: un reemplazo y dismount del owner.
fn ciclo_u0_4() {
    let mut tree = WidgetTree::new();
    let parent = nodo(&mut tree, None);
    let mut owner = Scope::new();
    owner.bind(&tree).expect("bind");
    let mut fragment = Fragment::new(&owner, parent);
    let id = nodo(&mut tree, Some(parent));
    fragment.set_content(&mut tree, vec![id]);
    assert_eq!(fragment.len(), 1);
    assert!(tree.contains(id));
    owner.dismount(&mut tree);
    assert!(!tree.contains(id));
    assert_eq!(tree.len(), 1);
}

/// Un ciclo compacto de U0-5: detach (purga wake) y reattach (sin restaurar).
fn ciclo_u0_5() {
    let mut tree = WidgetTree::new();
    let parent = nodo(&mut tree, None);
    let child = nodo(&mut tree, Some(parent));
    let clicks = Rc::new(Cell::new(0));
    let scope = Scope::new();
    scope.bind(&tree).expect("bind");
    let child = scope.own_in(&tree, child).expect("own");
    let c = Rc::clone(&clicks);
    let l = tree.add_click_listener(child, Box::new(move |_tree, _id| c.set(c.get() + 1)));
    scope.own_listener_in(&tree, l).expect("listener");
    let deadline = tree.now() + Duration::from_secs(60);
    assert!(tree.schedule_wake(child, deadline).is_ok());
    tree.set_children(parent, &[]);
    assert_eq!(tree.pending_wakes(), 0);
    tree.invoke_on_click(child);
    assert_eq!(clicks.get(), 1);
    tree.set_children(parent, &[child]);
    assert_eq!(tree.pending_wakes(), 0);
    tree.invoke_on_click(child);
    assert_eq!(clicks.get(), 2);
}

#[test]
#[ignore = "duración: LIFECYCLE_2D_SECS segundos (default 30)"]
fn prolongada_u0() {
    let secs = std::env::var("LIFECYCLE_2D_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(30)
        .max(1);
    let inicio = Instant::now();
    let limite = Duration::from_secs(secs);
    let mut vueltas = 0_usize;
    while inicio.elapsed() < limite {
        ciclo_u0_2();
        ciclo_u0_3();
        ciclo_u0_4();
        ciclo_u0_5();
        vueltas += 1;
    }
    assert!(vueltas > 0, "prolongada_u0: al menos una vuelta");
    println!(
        "METRIC escenario=prolongada_u0 ciclos={vueltas} dur_ms={} inicial=- final=-",
        inicio.elapsed().as_millis()
    );
}
