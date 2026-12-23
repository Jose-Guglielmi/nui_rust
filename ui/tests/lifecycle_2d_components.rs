//! 2D.2 — Caracterización del ciclo de vida de los componentes con estado.
//!
//! Sondas que describen el comportamiento ACTUAL (no el deseado) de `Show`,
//! `Dialog`, `AnchoredMenu`, `Portal` y `KeyedList`: cada escenario repite
//! `CICLOS` ciclos sobre el MISMO árbol/scope y compara, además de los nodos,
//! todas las métricas observables por API pública (árbol, owner y subscopes
//! accesibles, foco y `OverlayHost`).
//!
//! Los comportamientos fuera de contrato se afirman en tests `caracteriza_*`
//! con un comentario `// FUERA DE CONTRATO:`.
//!
//! # Limitaciones de observabilidad
//!
//! * `Dialog` no expone el `Scope` de su contenido: no se puede incluir en
//!   `Metrics` (solo `is_open`/`layer`/`panel`/`body`).
//! * `AnchoredMenu` no expone el scope del portal ni el del menú: solo
//!   `is_open`/`menu` y el `OverlayHost` externo.
//! * `KeyedList` no expone su `Scope` ni los scopes de sus items: solo se
//!   observan el owner, el árbol y los ids raíz.
//! * `Portal` y `Show` sí exponen su scope (`scope()`), así que se incluye.
//! * Un `on_cleanup` no recibe `&mut WidgetTree`, así que no puede reentrar
//!   en `dismount` en Rust seguro; la reentrancia de 7(c) se ejerce desde un
//!   listener de click con el árbol real y la idempotencia se cubre aparte.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree, WidgetTreeStats};
use ui::context::ContextStore;
use ui::controls::button::{ButtonProps, mount_button};
use ui::controls::dialog::{Dialog, DialogProps};
use ui::controls::menu::{AnchoredMenu, MenuCloser};
use ui::list::KeyedList;
use ui::overlay::OverlayHost;
use ui::portal::Portal;
use ui::scope::{Scope, ScopeStats};
use ui::show::Show;

/// Ciclos de cada escenario normal.
const CICLOS: usize = 100;

// ---------------------------------------------------------------------------
// Métricas.
// ---------------------------------------------------------------------------

/// Instantánea de TODAS las métricas observables por API pública.
#[derive(Clone, Debug, PartialEq)]
struct Metrics {
    stats: WidgetTreeStats,
    len: usize,
    pending_wakes: usize,
    owner: ScopeStats,
    /// Scope de contenido/subscope cuando el componente lo expone.
    content: Option<ScopeStats>,
    focus: Option<WidgetId>,
    overlays: usize,
}

fn snapshot(
    tree: &WidgetTree,
    owner: &Scope,
    content: Option<&Scope>,
    host: Option<&OverlayHost>,
) -> Metrics {
    Metrics {
        stats: tree.stats(),
        len: tree.len(),
        pending_wakes: tree.pending_wakes(),
        owner: owner.stats(),
        content: content.map(|scope| scope.stats()),
        focus: tree.focused(),
        overlays: host.map_or(0, |host| host.len()),
    }
}

/// Tras el dismount del owner, el estado debe volver al baseline (antes de
/// crear el componente) salvo la bandera terminal `disposed` del owner y el
/// subscope de contenido, que queda desmontado y vacío.
fn assert_final(final_m: &Metrics, inicial: &Metrics, etiqueta: &str) {
    assert_final_con_foco(final_m, inicial, inicial.focus, etiqueta);
}

/// Igual que [`assert_final`] pero el foco final esperado puede diferir del
/// inicial: algunos componentes restauran deliberadamente un ancla externa al
/// owner que ya estaba enfocada antes de montarlos.
fn assert_final_con_foco(
    final_m: &Metrics,
    inicial: &Metrics,
    foco_esperado: Option<WidgetId>,
    etiqueta: &str,
) {
    assert_eq!(
        final_m.stats, inicial.stats,
        "{etiqueta}: WidgetTreeStats final"
    );
    assert_eq!(final_m.len, inicial.len, "{etiqueta}: tree.len() final");
    assert_eq!(
        final_m.pending_wakes, inicial.pending_wakes,
        "{etiqueta}: pending_wakes final"
    );
    assert_eq!(final_m.focus, foco_esperado, "{etiqueta}: foco final");
    assert_eq!(
        final_m.overlays, inicial.overlays,
        "{etiqueta}: overlays final"
    );
    assert!(
        final_m.owner.disposed,
        "{etiqueta}: el owner debe quedar desmontado"
    );
    let mut owner = final_m.owner;
    owner.disposed = inicial.owner.disposed;
    assert_eq!(owner, inicial.owner, "{etiqueta}: ScopeStats del owner");
    if let Some(content) = final_m.content {
        assert_eq!(
            content,
            ScopeStats {
                disposed: true,
                ..ScopeStats::default()
            },
            "{etiqueta}: el subscope de contenido queda desmontado y vacío"
        );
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

// ---------------------------------------------------------------------------
// Helpers de nodos, teclas y montaje.
// ---------------------------------------------------------------------------

fn node(tree: &mut WidgetTree, parent: WidgetId) -> WidgetId {
    tree.create_widget(Some(parent), Style::default(), Paint::None)
}

fn key(key: EngineKey) -> KeyInfo {
    KeyInfo {
        key,
        text: None,
        modifiers: KeyModifiers::default(),
    }
}

fn shift_key(key: EngineKey) -> KeyInfo {
    KeyInfo {
        key,
        text: None,
        modifiers: KeyModifiers {
            shift: true,
            ..KeyModifiers::default()
        },
    }
}

fn is_within(tree: &WidgetTree, ancestor: WidgetId, mut id: WidgetId) -> bool {
    loop {
        if id == ancestor {
            return true;
        }
        match tree.parent(id) {
            Some(parent) => id = parent,
            None => return false,
        }
    }
}

fn dialog_props() -> DialogProps {
    DialogProps {
        title: String::from("Confirmar"),
        dismiss_on_escape: true,
        close_on_backdrop: true,
        initial_focus: None,
    }
}

/// Cuerpo del diálogo con dos botones enfocables (destinos de `Tab`).
fn mount_dialog_body(tree: &mut WidgetTree, scope: &Scope, panel: WidgetId) -> WidgetId {
    let ctx = ContextStore::new();
    let body = tree.create_widget(Some(panel), Style::default(), Paint::None);
    let body = scope.own_in(tree, body).expect("body del diálogo");
    for index in 0..2 {
        let _ = mount_button(
            tree,
            scope,
            &ctx,
            Some(body),
            ButtonProps {
                label: format!("boton-{index}"),
                variant: Default::default(),
                disabled: false,
                on_activate: None,
            },
        );
    }
    body
}

/// Ítems del menú: tres nodos enfocables hijos directos de la raíz.
fn mount_menu_items(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    _closer: MenuCloser,
) -> WidgetId {
    let parent = parent.expect("el menú ofrece un host");
    let mut first = None;
    for _ in 0..3 {
        let item = node(tree, parent);
        tree.set_focusable(item, true);
        let item = scope.own_in(tree, item).expect("ítem del menú");
        if first.is_none() {
            first = Some(item);
        }
    }
    first.expect("se montaron tres ítems")
}

#[allow(clippy::ptr_arg)]
fn mount_row(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    _key: &String,
    _value: &String,
) -> WidgetId {
    let parent = parent.expect("la lista ofrece un contenedor");
    let row = node(tree, parent);
    scope.own_in(tree, row).expect("fila de la lista")
}

#[allow(clippy::ptr_arg)]
fn update_row(_tree: &mut WidgetTree, _handle: &mut WidgetId, _value: &String) {}

// ---------------------------------------------------------------------------
// 1. Show — set_visible(true/false) repetido.
// ---------------------------------------------------------------------------

struct ShowState {
    tree: WidgetTree,
    root: WidgetId,
    owner: Scope,
    show: Show,
    inicial: Metrics,
}

impl ShowState {
    fn new() -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let owner = Scope::new();
        owner.bind(&tree).expect("scope del Show vinculado");
        let inicial = snapshot(&tree, &owner, None, None);
        let show = Show::new(&owner);
        Self {
            tree,
            root,
            owner,
            show,
            inicial,
        }
    }

    fn metricas(&self) -> Metrics {
        snapshot(&self.tree, &self.owner, Some(self.show.scope()), None)
    }

    fn ciclo(&mut self) {
        let root = self.root;
        self.show
            .set_visible(&mut self.tree, true, |tree, scope, _| {
                let content = node(tree, root);
                scope.own_in(tree, content).expect("contenido del Show")
            });
        self.show
            .set_visible(&mut self.tree, false, |_, _, _| unreachable!());
    }
}

#[test]
fn caracterizacion_show_ciclos_estables() {
    let inicio = Instant::now();
    let mut estado = ShowState::new();
    let mut reposo: Option<Metrics> = None;

    for ciclo in 0..CICLOS {
        estado.ciclo();
        let actual = estado.metricas();
        if reposo.is_none() {
            reposo = Some(actual);
            continue;
        }
        let primero = reposo.as_ref().expect("primer ciclo");
        assert_eq!(&actual, primero, "Show: ciclo {ciclo} en régimen");
    }

    let metricas_ciclo = estado.metricas();
    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    let final_m = estado.metricas();
    assert_final(&final_m, &estado.inicial, "Show");
    imprime_metric(
        1,
        CICLOS,
        inicio.elapsed(),
        &estado.inicial,
        &metricas_ciclo,
    );
}

// ---------------------------------------------------------------------------
// 2. Dialog — open/close, navegación de foco, Escape y close().
// ---------------------------------------------------------------------------

struct DialogState {
    tree: WidgetTree,
    external: WidgetId,
    owner: Scope,
    dialog: Dialog,
    inicial: Metrics,
    alternar: bool,
}

impl DialogState {
    fn new() -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let external = node(&mut tree, root);
        tree.set_focusable(external, true);
        tree.set_focus(Some(external));
        let owner = Scope::new();
        owner.bind(&tree).expect("owner del diálogo vinculado");
        let inicial = snapshot(&tree, &owner, None, None);
        let dialog = Dialog::new(&owner, &mut tree, dialog_props(), mount_dialog_body);
        Self {
            tree,
            external,
            owner,
            dialog,
            inicial,
            alternar: false,
        }
    }

    fn metricas(&self) -> Metrics {
        snapshot(&self.tree, &self.owner, None, None)
    }

    fn ciclo(&mut self) {
        self.dialog.open(&mut self.tree);
        let panel = self.dialog.panel().expect("panel abierto");
        assert_eq!(self.tree.focused(), Some(panel), "el panel recibe el foco");

        assert!(
            route_key(&mut self.tree, &key(EngineKey::Tab)),
            "Tab se consume (trap)"
        );
        let primero = self.tree.focused().expect("primer destino de Tab");
        assert!(
            is_within(&self.tree, panel, primero),
            "el foco sigue dentro del panel"
        );

        assert!(
            route_key(&mut self.tree, &key(EngineKey::Tab)),
            "segundo Tab se consume"
        );
        let segundo = self.tree.focused().expect("segundo destino de Tab");
        assert!(
            is_within(&self.tree, panel, segundo),
            "el foco sigue dentro del panel"
        );

        assert!(
            route_key(&mut self.tree, &shift_key(EngineKey::Tab)),
            "Shift-Tab se consume"
        );
        let atras = self.tree.focused().expect("destino de Shift-Tab");
        assert!(
            is_within(&self.tree, panel, atras),
            "Shift-Tab mantiene el foco dentro"
        );

        if self.alternar {
            self.dialog.close(&mut self.tree);
        } else {
            // Escape solo cierra con el foco en el panel (no hay bubbling de
            // Escape en el engine).
            self.tree.set_focus(Some(panel));
            assert!(
                route_key(&mut self.tree, &key(EngineKey::Escape)),
                "Escape se consume y cierra"
            );
        }
        self.alternar = !self.alternar;

        assert!(!self.dialog.is_open(), "el diálogo queda cerrado");
        assert_eq!(
            self.tree.focused(),
            Some(self.external),
            "se restaura el foco previo"
        );
    }
}

#[test]
fn caracterizacion_dialog_foco_y_cierre_ciclos() {
    let inicio = Instant::now();
    let mut estado = DialogState::new();
    let mut reposo: Option<Metrics> = None;

    for ciclo in 0..CICLOS {
        estado.ciclo();
        let actual = estado.metricas();
        if reposo.is_none() {
            reposo = Some(actual);
            continue;
        }
        let primero = reposo.as_ref().expect("primer ciclo");
        assert_eq!(&actual, primero, "Dialog: ciclo {ciclo} en régimen");
    }

    let metricas_ciclo = estado.metricas();
    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    let final_m = estado.metricas();
    assert_final(&final_m, &estado.inicial, "Dialog");
    imprime_metric(
        2,
        CICLOS,
        inicio.elapsed(),
        &estado.inicial,
        &metricas_ciclo,
    );
}

// ---------------------------------------------------------------------------
// 3. AnchoredMenu — open/close y navegación entre ítems.
// ---------------------------------------------------------------------------

struct MenuState {
    tree: WidgetTree,
    anchor: WidgetId,
    owner: Scope,
    host: OverlayHost,
    menu: AnchoredMenu,
    inicial: Metrics,
    alternar: bool,
}

impl MenuState {
    fn new() -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let anchor = node(&mut tree, root);
        tree.set_focusable(anchor, true);
        let owner = Scope::new();
        owner.bind(&tree).expect("owner del menú vinculado");
        let mut host = OverlayHost::new();
        let inicial = snapshot(&tree, &owner, None, Some(&host));
        let menu = AnchoredMenu::new(&owner, &mut tree, &mut host, anchor, mount_menu_items);
        Self {
            tree,
            anchor,
            owner,
            host,
            menu,
            inicial,
            alternar: false,
        }
    }

    fn metricas(&self) -> Metrics {
        snapshot(&self.tree, &self.owner, None, Some(&self.host))
    }

    fn ciclo(&mut self) {
        self.menu.open(&mut self.tree, &mut self.host);
        assert!(self.menu.is_open(), "el menú queda abierto");
        assert_eq!(self.host.len(), 1, "el host registra el overlay");

        let menu = self.menu.menu().expect("raíz del menú");
        let items = self.tree.children(menu).to_vec();
        assert_eq!(items.len(), 3, "tres ítems montados");
        assert_eq!(
            self.tree.focused(),
            Some(items[0]),
            "foco en el primer ítem"
        );

        assert!(
            self.tree
                .invoke_on_key(items[0], &key(EngineKey::ArrowDown)),
            "ArrowDown se consume"
        );
        assert_eq!(self.tree.focused(), Some(items[1]), "ArrowDown avanza");
        assert!(
            self.tree.invoke_on_key(items[1], &key(EngineKey::ArrowUp)),
            "ArrowUp se consume"
        );
        assert_eq!(self.tree.focused(), Some(items[0]), "ArrowUp retrocede");

        if self.alternar {
            self.menu.close(&mut self.tree, &mut self.host);
        } else {
            assert!(
                self.tree.invoke_on_key(items[0], &key(EngineKey::Escape)),
                "Escape se consume y cierra"
            );
            // El cierre por teclado deja el desregistro pendiente al `sync`.
            self.menu.sync(&mut self.tree, &mut self.host);
        }
        self.alternar = !self.alternar;

        assert!(!self.menu.is_open(), "el menú queda cerrado");
        assert_eq!(self.host.len(), 0, "el host queda vacío");
        assert_eq!(
            self.tree.focused(),
            Some(self.anchor),
            "el foco vuelve al ancla"
        );
    }
}

#[test]
fn caracterizacion_menu_navegacion_ciclos() {
    let inicio = Instant::now();
    let mut estado = MenuState::new();
    let mut reposo: Option<Metrics> = None;

    for ciclo in 0..CICLOS {
        estado.ciclo();
        let actual = estado.metricas();
        if reposo.is_none() {
            reposo = Some(actual);
            continue;
        }
        let primero = reposo.as_ref().expect("primer ciclo");
        assert_eq!(&actual, primero, "Menu: ciclo {ciclo} en régimen");
    }

    let metricas_ciclo = estado.metricas();
    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    let final_m = estado.metricas();
    // El cierre del menú restaura el ancla, que es del llamador y queda
    // enfocada aunque el owner se desmonte después.
    assert_final_con_foco(&final_m, &estado.inicial, Some(estado.anchor), "Menu");
    imprime_metric(
        3,
        CICLOS,
        inicio.elapsed(),
        &estado.inicial,
        &metricas_ciclo,
    );
}

// ---------------------------------------------------------------------------
// 4. Portal — move_to entre dos padres, detach y reinsertar.
// ---------------------------------------------------------------------------

struct PortalState {
    tree: WidgetTree,
    layer_a: WidgetId,
    layer_b: WidgetId,
    owner: Scope,
    portal: Portal,
    inicial: Metrics,
}

impl PortalState {
    fn new() -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let layer_a = node(&mut tree, root);
        let layer_b = node(&mut tree, root);
        let owner = Scope::new();
        owner.bind(&tree).expect("owner del portal vinculado");
        let inicial = snapshot(&tree, &owner, None, None);
        let portal = Portal::new(&owner, &mut tree, |tree, scope| {
            let content = node(tree, layer_a);
            scope.own_in(tree, content).expect("contenido del portal")
        });
        Self {
            tree,
            layer_a,
            layer_b,
            owner,
            portal,
            inicial,
        }
    }

    fn metricas(&self) -> Metrics {
        snapshot(&self.tree, &self.owner, Some(self.portal.scope()), None)
    }

    fn mover_a_b(&mut self) {
        self.portal.move_to(&mut self.tree, self.layer_b);
    }

    fn detach(&mut self) {
        self.portal.detach(&mut self.tree);
    }

    fn mover_a_a(&mut self) {
        self.portal.move_to(&mut self.tree, self.layer_a);
    }
}

#[test]
fn caracterizacion_portal_reparent_detach_ciclos() {
    let inicio = Instant::now();
    let mut estado = PortalState::new();
    let mut reposo: Option<Metrics> = None;
    let content = estado.portal.content();

    for ciclo in 0..CICLOS {
        estado.mover_a_b();
        assert_eq!(
            estado.tree.parent(content),
            Some(estado.layer_b),
            "ciclo {ciclo}: re-parent a B"
        );
        assert_eq!(estado.metricas().stats.detached, 0);

        estado.detach();
        let detached = estado.metricas();
        assert_eq!(
            detached.stats.detached, 1,
            "ciclo {ciclo}: el contenido descolgado cuenta como detached"
        );
        assert_eq!(estado.tree.parent(content), None);
        assert!(estado.tree.contains(content), "detach es keep-alive");

        estado.mover_a_a();
        assert_eq!(
            estado.tree.parent(content),
            Some(estado.layer_a),
            "ciclo {ciclo}: reinsertado en A"
        );
        let actual = estado.metricas();
        assert_eq!(actual.stats.detached, 0);
        if reposo.is_none() {
            reposo = Some(actual);
            continue;
        }
        let primero = reposo.as_ref().expect("primer ciclo");
        assert_eq!(&actual, primero, "Portal: ciclo {ciclo} en régimen");
    }

    let metricas_ciclo = estado.metricas();
    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    let final_m = estado.metricas();
    assert!(
        !estado.tree.contains(content),
        "el owner desmonta el contenido"
    );
    assert_final(&final_m, &estado.inicial, "Portal");
    imprime_metric(
        4,
        CICLOS,
        inicio.elapsed(),
        &estado.inicial,
        &metricas_ciclo,
    );
}

// ---------------------------------------------------------------------------
// 5. KeyedList — insertar, quitar, reordenar y reemplazar claves.
// ---------------------------------------------------------------------------

struct ListState {
    tree: WidgetTree,
    container: WidgetId,
    owner: Scope,
    list: KeyedList<String, WidgetId>,
    inicial: Metrics,
}

impl ListState {
    fn new() -> Self {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let container = node(&mut tree, root);
        let owner = Scope::new();
        owner.bind(&tree).expect("owner de la lista vinculado");
        let inicial = snapshot(&tree, &owner, None, None);
        let list = KeyedList::new(&owner);
        Self {
            tree,
            container,
            owner,
            list,
            inicial,
        }
    }

    fn metricas(&self) -> Metrics {
        snapshot(&self.tree, &self.owner, None, None)
    }

    fn set(&mut self, values: &[&str]) {
        let items: Vec<String> = values.iter().map(|value| (*value).to_string()).collect();
        self.list.set_items(
            &mut self.tree,
            self.container,
            &items,
            |value: &String| value.clone(),
            mount_row,
            update_row,
        );
    }

    fn ciclo(&mut self) {
        self.set(&["a", "b", "c"]); // insertar
        self.set(&["c", "a", "b"]); // reordenar
        self.set(&["c", "a"]); // quitar "b"
        self.set(&["a", "c"]); // reordenar
        self.set(&["a", "c", "d"]); // insertar "d"
        self.set(&["a", "e", "d"]); // reemplazar "c" por "e"
        self.set(&[]); // vaciar
    }
}

#[test]
fn caracterizacion_keyed_list_reconciliacion_ciclos() {
    let inicio = Instant::now();
    let mut estado = ListState::new();
    let mut reposo: Option<Metrics> = None;

    for ciclo in 0..CICLOS {
        estado.ciclo();
        assert_eq!(estado.list.len(), 0, "ciclo {ciclo}: lista vacía");
        assert!(
            estado.tree.children(estado.container).is_empty(),
            "ciclo {ciclo}: contenedor vacío"
        );
        let actual = estado.metricas();
        if reposo.is_none() {
            reposo = Some(actual);
            continue;
        }
        let primero = reposo.as_ref().expect("primer ciclo");
        assert_eq!(&actual, primero, "KeyedList: ciclo {ciclo} en régimen");
    }

    let metricas_ciclo = estado.metricas();
    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    let final_m = estado.metricas();
    assert_final(&final_m, &estado.inicial, "KeyedList");
    imprime_metric(
        5,
        CICLOS,
        inicio.elapsed(),
        &estado.inicial,
        &metricas_ciclo,
    );
}

// ---------------------------------------------------------------------------
// 6. Destrucción parcial.
// ---------------------------------------------------------------------------

#[test]
fn recupera_show_remove_externo() {
    let mut estado = ShowState::new();
    let root = estado.root;
    estado
        .show
        .set_visible(&mut estado.tree, true, |tree, scope, _| {
            let content = node(tree, root);
            scope.own_in(tree, content).expect("contenido del Show")
        });
    let content = estado.show.content().expect("contenido montado");

    // Remoción EXTERNA del nodo raíz del contenido, sin dismount del scope.
    estado.tree.remove(content);
    assert!(!estado.tree.contains(content));

    // Consultas LÓGICAS (§3): no reciben el árbol y pueden reportar contenido
    // ausente hasta la próxima operación con árbol.
    assert!(
        estado.show.is_visible(),
        "is_visible es lógico antes de la próxima operación con árbol"
    );
    assert_eq!(
        estado.show.content(),
        Some(content),
        "content() conserva el id lógico hasta la recuperación"
    );
    assert_eq!(
        estado.show.scope().stats().widgets,
        1,
        "el scope aún registra el widget removido hasta el desmonte"
    );

    // §3: set_visible(true) detecta la raíz ausente, desmonta el scope
    // anterior (cleanups incluidos) y monta contenido fresco.
    let llamado = Cell::new(false);
    estado
        .show
        .set_visible(&mut estado.tree, true, |tree, scope, _| {
            llamado.set(true);
            let nuevo = node(tree, root);
            scope.own_in(tree, nuevo).expect("remontaje")
        });
    assert!(
        llamado.get(),
        "set_visible(true) recupera y remonta tras el remove externo"
    );
    let nuevo = estado.show.content().expect("contenido recuperado");
    assert_ne!(nuevo, content, "el remontaje usa un nodo nuevo");
    assert!(!estado.tree.contains(content), "el nodo viejo no vuelve");
    assert!(estado.tree.contains(nuevo), "el contenido nuevo está vivo");
    assert!(estado.show.is_visible(), "is_visible vuelve a ser real");
    assert!(
        estado.show.scope().stats().widgets <= 1,
        "solo el scope vigente retiene widgets"
    );

    // Limpieza: ocultar desmonta el contenido vigente.
    estado
        .show
        .set_visible(&mut estado.tree, false, |_, _, _| unreachable!());
    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    let final_m = estado.metricas();
    assert_final(&final_m, &estado.inicial, "Show remove externo");
}

#[test]
fn recupera_dialog_remove_externo() {
    let mut estado = DialogState::new();
    estado.dialog.open(&mut estado.tree);
    let layer = estado.dialog.layer().expect("capa montada");
    let panel = estado.dialog.panel().expect("panel montado");
    assert!(estado.dialog.is_open());

    // Remoción EXTERNA de la capa (arrastra panel/título/body).
    estado.tree.remove(layer);
    assert!(!estado.tree.contains(layer));
    assert!(!estado.tree.contains(panel));

    // Consulta LÓGICA (§3): is_open no recibe el árbol y sigue en `true`
    // hasta la próxima operación con árbol (close/open ejecutan la
    // recuperación).
    assert!(
        estado.dialog.is_open(),
        "is_open es lógico antes de la próxima operación con árbol"
    );
    // El foco quedó en un id muerto: remove lo limpia sin blur.
    assert_eq!(estado.tree.focused(), None);

    // §3: cerrar con la capa ausente desmonta el scope de contenido, restaura
    // el foco previo vivo y poda el owner.
    estado.dialog.close(&mut estado.tree);
    assert!(!estado.dialog.is_open());
    assert_eq!(estado.tree.focused(), Some(estado.external));
    assert_eq!(
        (
            estado.owner.stats().children,
            estado.owner.stats().live_children
        ),
        (0, 0),
        "el close de recuperación poda el subscope del diálogo"
    );

    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    let final_m = estado.metricas();
    assert_final(&final_m, &estado.inicial, "Dialog remove externo");
}

// ---------------------------------------------------------------------------
// 7. Reentrancia.
// ---------------------------------------------------------------------------

#[test]
fn caracterizacion_reentrancia_click_cierra_dialogo() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let external = node(&mut tree, root);
    tree.set_focusable(external, true);
    tree.set_focus(Some(external));
    let owner = Scope::new();
    owner.bind(&tree).expect("owner del diálogo vinculado");
    let inicial = snapshot(&tree, &owner, None, None);

    let dialog = Dialog::new(&owner, &mut tree, dialog_props(), mount_dialog_body);
    let dialog = Rc::new(RefCell::new(dialog));
    dialog.borrow_mut().open(&mut tree);
    let body = dialog.borrow().body().expect("body del diálogo");
    let boton = tree.children(body)[0];

    // Un botón DENTRO del diálogo cuyo on_click cierra el propio diálogo.
    let dialog_para_click = Rc::clone(&dialog);
    tree.set_on_click(
        boton,
        Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
            dialog_para_click.borrow_mut().close(tree);
        }),
    );

    // Sin panic: el cierre desmonta el subárbol del nodo que está despachando.
    tree.invoke_on_click(boton);

    assert!(!dialog.borrow().is_open(), "el click cerró el diálogo");
    assert!(!tree.contains(boton), "el contenido se desmontó");
    assert_eq!(tree.focused(), Some(external), "se restaura el foco previo");
    let metricas_ciclo = snapshot(&tree, &owner, None, None);
    assert_eq!(
        metricas_ciclo, inicial,
        "métricas tras el cierre reentrante"
    );

    let mut owner_mut = owner.clone();
    owner_mut.dismount(&mut tree);
    let final_m = snapshot(&tree, &owner, None, None);
    assert_final(&final_m, &inicial, "reentrancia click");
    imprime_metric(7, 1, inicio.elapsed(), &inicial, &metricas_ciclo);
}

#[test]
#[allow(clippy::ptr_arg)] // `&String` lo impone la firma del contrato de `KeyedList` con `T = String`.
fn caracterizacion_reentrancia_keyed_list_item_se_quita() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let container = node(&mut tree, root);
    let owner = Scope::new();
    owner.bind(&tree).expect("owner de la lista vinculado");

    let list = Rc::new(RefCell::new(KeyedList::<String, WidgetId>::new(&owner)));
    let data = Rc::new(RefCell::new(vec![
        String::from("a"),
        String::from("b"),
        String::from("c"),
    ]));

    let mount = {
        let list = Rc::clone(&list);
        let data = Rc::clone(&data);
        move |tree: &mut WidgetTree,
              scope: &Scope,
              parent: Option<WidgetId>,
              key: &String,
              _value: &String|
              -> WidgetId {
            let parent = parent.expect("la lista ofrece contenedor");
            let row = node(tree, parent);
            let row = scope.own_in(tree, row).expect("fila de la lista");
            let list = Rc::clone(&list);
            let data = Rc::clone(&data);
            let key = key.clone();
            tree.set_on_click(
                row,
                Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                    let mut data = data.borrow_mut();
                    data.retain(|item| item != &key);
                    let items = (*data).clone();
                    drop(data);
                    // Reentrancia: quitarse de la lista mientras corre su
                    // propio click desmonta el scope del ítem en despacho.
                    list.borrow_mut().set_items(
                        tree,
                        container,
                        &items,
                        |value: &String| value.clone(),
                        |_tree: &mut WidgetTree,
                         _scope: &Scope,
                         _parent: Option<WidgetId>,
                         _key: &String,
                         _value: &String|
                         -> WidgetId {
                            panic!("no debe montar durante la reentrancia")
                        },
                        |_tree: &mut WidgetTree, _handle: &mut WidgetId, _value: &String| {},
                    );
                }),
            );
            row
        }
    };

    {
        let items = data.borrow().clone();
        list.borrow_mut().set_items(
            &mut tree,
            container,
            &items,
            |value: &String| value.clone(),
            &mount,
            update_row,
        );
    }

    let row_a = {
        let guard = list.borrow();
        guard.item_roots(&String::from("a")).expect("fila de a")[0]
    };
    tree.invoke_on_click(row_a);

    assert!(!list.borrow().iter().any(|item| item.key.as_str() == "a"));
    assert_eq!(list.borrow().len(), 2, "el ítem se quitó de la lista");
    assert!(!tree.contains(row_a), "su nodo se desmontó");
    assert_eq!(tree.children(container).len(), 2);

    let mut owner_mut = owner.clone();
    owner_mut.dismount(&mut tree);
    assert_eq!(tree.len(), 2, "quedan la raíz y el contenedor de la lista");
}

#[test]
fn caracterizacion_reentrancia_click_dismount_scope_dueno_ciclos() {
    let inicio = Instant::now();
    let mut ultimo: Option<(Metrics, Metrics)> = None;

    for ciclo in 0..CICLOS {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let owner = Scope::new();
        owner.bind(&tree).expect("scope vinculado");
        let inicial = snapshot(&tree, &owner, None, None);

        let nodo = node(&mut tree, root);
        let nodo = owner.own_in(&tree, nodo).expect("nodo propiedad del scope");
        let scope_para_click = owner.clone();
        let listener = tree.add_click_listener(
            nodo,
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                // Reentrancia: el owner se desmonta a sí mismo durante el
                // despacho del click de un nodo que él mismo retiene.
                let mut copia = scope_para_click.clone();
                copia.dismount(tree);
            }),
        );
        let _ = owner.own_listener(listener);

        assert!(tree.contains(nodo), "ciclo {ciclo}: nodo montado");
        tree.invoke_on_click(nodo); // sin panic

        assert!(!tree.contains(nodo), "ciclo {ciclo}: el nodo se desmonta");
        assert!(owner.disposed(), "ciclo {ciclo}: el owner queda desmontado");
        let final_m = snapshot(&tree, &owner, None, None);
        assert_final(&final_m, &inicial, "reentrancia dismount durante click");
        ultimo = Some((inicial, final_m));
    }

    let (inicial, final_m) = ultimo.expect("al menos un ciclo");
    imprime_metric(7, CICLOS, inicio.elapsed(), &inicial, &final_m);
}

#[test]
fn caracterizacion_reentrancia_click_oculta_show_propio_ciclos() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let owner = Scope::new();
    owner.bind(&tree).expect("owner del Show vinculado");
    let inicial = snapshot(&tree, &owner, None, None);
    let show = Rc::new(RefCell::new(Show::new(&owner)));
    let mut reposo: Option<Metrics> = None;

    for ciclo in 0..CICLOS {
        let show_para_mount = Rc::clone(&show);
        show.borrow_mut()
            .set_visible(&mut tree, true, move |tree, scope, _| {
                let content = node(tree, root);
                let content = scope.own_in(tree, content).expect("contenido del Show");
                let show_para_click = Rc::clone(&show_para_mount);
                let listener = tree.add_click_listener(
                    content,
                    Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                        // Reentrancia: el click oculta el Show que contiene al
                        // propio nodo en despacho.
                        show_para_click.borrow_mut().set_visible(
                            tree,
                            false,
                            |_, _, _| unreachable!(),
                        );
                    }),
                );
                let _ = scope.own_listener(listener);
                content
            });
        let content = show.borrow().content().expect("contenido montado");
        assert!(tree.contains(content), "ciclo {ciclo}: contenido montado");
        tree.invoke_on_click(content); // sin panic

        assert!(!show.borrow().is_visible(), "ciclo {ciclo}: Show oculto");
        assert!(
            !tree.contains(content),
            "ciclo {ciclo}: contenido desmontado"
        );
        let actual = snapshot(&tree, &owner, None, None);
        assert_eq!(actual, inicial, "ciclo {ciclo}: métricas al baseline");
        match &reposo {
            Some(primero) => assert_eq!(
                &actual, primero,
                "Show reentrante: ciclo {ciclo} en régimen"
            ),
            None => reposo = Some(actual.clone()),
        }
    }

    let metricas_ciclo = snapshot(&tree, &owner, None, None);
    let mut owner_mut = owner.clone();
    owner_mut.dismount(&mut tree);
    let final_m = snapshot(&tree, &owner, None, None);
    assert_final(&final_m, &inicial, "reentrancia click Show");
    imprime_metric(7, CICLOS, inicio.elapsed(), &inicial, &metricas_ciclo);
}

// ---------------------------------------------------------------------------
// 8. Cobertura adicional del contrato (remontaje, backdrop, activación, update).
// ---------------------------------------------------------------------------

#[test]
fn caracterizacion_show_remonta_contenido_fresco() {
    let mut estado = ShowState::new();
    let root = estado.root;
    estado
        .show
        .set_visible(&mut estado.tree, true, |tree, scope, _| {
            let content = node(tree, root);
            scope.own_in(tree, content).expect("contenido del Show")
        });
    let primero = estado.show.content().expect("primer montaje");
    assert!(estado.tree.contains(primero));

    estado
        .show
        .set_visible(&mut estado.tree, false, |_, _, _| unreachable!());
    assert!(
        !estado.tree.contains(primero),
        "ocultar desmonta el primero"
    );

    estado
        .show
        .set_visible(&mut estado.tree, true, |tree, scope, _| {
            let content = node(tree, root);
            scope.own_in(tree, content).expect("segundo montaje")
        });
    let segundo = estado.show.content().expect("segundo montaje");
    assert_ne!(primero, segundo, "el remontaje usa ids frescos");
    assert!(
        !estado.tree.contains(primero),
        "el id viejo no se reutiliza"
    );
    assert!(estado.tree.contains(segundo));

    estado
        .show
        .set_visible(&mut estado.tree, false, |_, _, _| unreachable!());
    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    let final_m = estado.metricas();
    assert_final(&final_m, &estado.inicial, "Show remontaje fresco");
}

#[test]
fn caracterizacion_dialog_backdrop_cierra_y_restaura_foco() {
    let mut estado = DialogState::new();
    estado.dialog.open(&mut estado.tree);
    assert!(estado.dialog.is_open());
    let layer = estado.dialog.layer().expect("capa montada");

    // Click directo en la capa de fondo (fuera del panel): cierra.
    estado.tree.invoke_on_click(layer);
    assert!(!estado.dialog.is_open(), "el backdrop cierra el diálogo");
    assert!(!estado.tree.contains(layer), "la capa se desmonta");
    assert_eq!(
        estado.tree.focused(),
        Some(estado.external),
        "se restaura el foco previo"
    );

    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    assert_final(&estado.metricas(), &estado.inicial, "Dialog backdrop");
}

#[test]
fn caracterizacion_menu_activar_item_cierra_y_vacia_host() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let anchor = node(&mut tree, root);
    tree.set_focusable(anchor, true);
    let owner = Scope::new();
    owner.bind(&tree).expect("owner del menú vinculado");
    let mut host = OverlayHost::new();
    let inicial = snapshot(&tree, &owner, None, Some(&host));

    let record = Rc::new(RefCell::new(Vec::new()));
    let record_mount = Rc::clone(&record);
    let mut menu = AnchoredMenu::new(
        &owner,
        &mut tree,
        &mut host,
        anchor,
        move |tree, scope, parent, closer| {
            let parent = parent.expect("el menú ofrece un host");
            let mut ids = Vec::new();
            for _ in 0..3 {
                let item = node(tree, parent);
                tree.set_focusable(item, true);
                let item = scope.own_in(tree, item).expect("ítem del menú");
                let item_closer = closer.clone();
                tree.set_on_click(
                    item,
                    Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                        item_closer.close(tree);
                    }),
                );
                ids.push(item);
            }
            *record_mount.borrow_mut() = ids.clone();
            ids[0]
        },
    );
    menu.open(&mut tree, &mut host);
    let items = record.borrow().clone();
    assert_eq!(items.len(), 3);

    tree.invoke_on_click(items[0]);
    assert!(!menu.is_open(), "activar un ítem cierra el menú");
    assert!(menu.menu().is_none(), "el contenido se desmonta");
    // El desregistro del host es diferido al `sync`.
    menu.sync(&mut tree, &mut host);
    assert_eq!(host.len(), 0, "el host queda vacío");
    assert_eq!(tree.focused(), Some(anchor), "el foco vuelve al ancla");

    let mut owner_mut = owner.clone();
    owner_mut.dismount(&mut tree);
    assert_final_con_foco(
        &snapshot(&tree, &owner, None, Some(&host)),
        &inicial,
        Some(anchor),
        "Menu activación",
    );
}

#[test]
fn caracterizacion_keyed_list_update_misma_clave_conserva_nodo() {
    let mut estado = ListState::new();
    let keys = vec![String::from("a"), String::from("b")];
    let valores = vec![String::from("uno"), String::from("dos")];
    estado.list.set_items_keyed(
        &mut estado.tree,
        estado.container,
        &valores,
        &keys,
        mount_row,
        update_row,
    );
    let root_a = estado
        .list
        .item_roots(&String::from("a"))
        .expect("fila de a")[0];
    let len_antes = estado.tree.len();

    let actualizados = Rc::new(RefCell::new(Vec::new()));
    let actualizados_closure = Rc::clone(&actualizados);
    let nuevos_valores = vec![String::from("uno-actualizado"), String::from("dos")];
    estado.list.set_items_keyed(
        &mut estado.tree,
        estado.container,
        &nuevos_valores,
        &keys,
        |_tree: &mut WidgetTree,
         _scope: &Scope,
         _parent: Option<WidgetId>,
         _key: &String,
         _value: &String|
         -> WidgetId { panic!("una actualización no debe montar") },
        move |_tree: &mut WidgetTree, handle: &mut WidgetId, value: &String| {
            actualizados_closure
                .borrow_mut()
                .push((*handle, value.clone()));
        },
    );

    assert_eq!(
        estado
            .list
            .item_roots(&String::from("a"))
            .expect("fila de a")[0],
        root_a,
        "la misma clave conserva su nodo"
    );
    assert!(estado.tree.contains(root_a), "el nodo sigue vivo");
    assert_eq!(estado.tree.len(), len_antes, "no se remonta ni duplica");
    let actualizados = actualizados.borrow();
    assert_eq!(
        actualizados.len(),
        2,
        "update_item corre por clave existente"
    );
    assert!(
        actualizados
            .iter()
            .any(|(handle, value)| *handle == root_a && value.as_str() == "uno-actualizado"),
        "update_item recibe el nodo y el valor nuevos"
    );

    let mut owner = estado.owner.clone();
    owner.dismount(&mut estado.tree);
    assert_final(&estado.metricas(), &estado.inicial, "KeyedList update");
}

// ---------------------------------------------------------------------------
// Prueba prolongada (bajo demanda).
// ---------------------------------------------------------------------------

/// Repite los escenarios 1-5 durante `LIFECYCLE_2D_SECS` segundos (default 30)
/// e imprime una línea `METRIC` por escenario.
#[test]
#[ignore]
fn prolongada_componentes() {
    let segundos: u64 = std::env::var("LIFECYCLE_2D_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(30);
    let presupuesto = Duration::from_secs(segundos);

    let mut show = ShowState::new();
    let mut dialog = DialogState::new();
    let mut menu = MenuState::new();
    let mut portal = PortalState::new();
    let mut list = ListState::new();

    let mut ciclos = [0_usize; 5];
    let mut dur = [Duration::from_millis(0); 5];

    let inicio = Instant::now();
    loop {
        let t = Instant::now();
        show.ciclo();
        dur[0] += t.elapsed();
        ciclos[0] += 1;

        let t = Instant::now();
        dialog.ciclo();
        dur[1] += t.elapsed();
        ciclos[1] += 1;

        let t = Instant::now();
        menu.ciclo();
        dur[2] += t.elapsed();
        ciclos[2] += 1;

        let t = Instant::now();
        portal.mover_a_b();
        portal.detach();
        portal.mover_a_a();
        dur[3] += t.elapsed();
        ciclos[3] += 1;

        let t = Instant::now();
        list.ciclo();
        dur[4] += t.elapsed();
        ciclos[4] += 1;

        if inicio.elapsed() >= presupuesto {
            break;
        }
    }

    imprime_metric(1, ciclos[0], dur[0], &show.inicial, &show.metricas());
    imprime_metric(2, ciclos[1], dur[1], &dialog.inicial, &dialog.metricas());
    imprime_metric(3, ciclos[2], dur[2], &menu.inicial, &menu.metricas());
    imprime_metric(4, ciclos[3], dur[3], &portal.inicial, &portal.metricas());
    imprime_metric(5, ciclos[4], dur[4], &list.inicial, &list.metricas());
}
