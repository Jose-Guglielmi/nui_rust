//! P049 y P051: foco, entrada y navegación reentrante en `Navigator`.
//!
//! Ejecuta la app real (`ui::app::config`) sin ventana: cada `frame` corre el
//! `on_frame` instalado por la app y después el layout.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use engine::EngineConfig;
use engine::config::{FrameInfo, ImeEvent};
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use engine::taffy::{Display, prelude::Size};
use engine::tree::{WidgetId, WidgetTree};
use ui::controls::{text_area::TextAreaHandle, text_field::TextFieldHandle};
use ui::nav::Navigator;
use ui::{ContextStore, Scope, UiContext};

#[derive(Clone)]
enum Editor {
    Field(Rc<TextFieldHandle>),
    Area(Rc<TextAreaHandle>),
}

impl Editor {
    fn id(&self) -> WidgetId {
        match self {
            Self::Field(handle) => handle.id(),
            Self::Area(handle) => handle.id(),
        }
    }
    fn value(&self, tree: &WidgetTree) -> String {
        match self {
            Self::Field(handle) => handle.value(tree),
            Self::Area(handle) => handle.value(tree),
        }
    }
    fn select(&self, tree: &mut WidgetTree, anchor: usize, cursor: usize) {
        match self {
            Self::Field(handle) => handle.set_selection(tree, anchor, cursor),
            Self::Area(handle) => handle.set_selection(tree, anchor, cursor),
        }
    }
    fn selection(&self) -> Option<(usize, usize)> {
        match self {
            Self::Field(handle) => handle.selection(),
            Self::Area(handle) => handle.selection(),
        }
    }
}

type BlurHook = Box<dyn FnMut(&mut WidgetTree, WidgetId)>;
type CleanupHook = Box<dyn FnOnce()>;

/// Estado observable compartido entre las páginas y la prueba.
#[derive(Clone, Default)]
struct Probe {
    log: Rc<RefCell<Vec<String>>>,
    editors: Rc<RefCell<HashMap<String, Editor>>>,
    scopes: Rc<RefCell<HashMap<String, Scope>>>,
    on_blur: Rc<RefCell<HashMap<String, BlurHook>>>,
    on_cleanup: Rc<RefCell<HashMap<String, CleanupHook>>>,
}

impl Probe {
    fn note(&self, entry: impl Into<String>) {
        self.log.borrow_mut().push(entry.into());
    }

    fn page(&self, ui: &mut UiContext<'_>, name: &str) {
        self.note(format!("monta:{name}"));
        self.scopes
            .borrow_mut()
            .insert(name.to_string(), ui.scope().clone());
        let (probe, key) = (self.clone(), name.to_string());
        ui.scope().on_cleanup(move || {
            probe.note(format!("limpia:{key}"));
            let hook = probe.on_cleanup.borrow_mut().remove(&key);
            if let Some(hook) = hook {
                hook();
            }
        });
    }

    fn watch(&self, tree: &mut WidgetTree, name: &str, editor: Editor) {
        let id = editor.id();
        self.editors.borrow_mut().insert(name.to_string(), editor);
        let (probe, key) = (self.clone(), name.to_string());
        let _ = tree.add_blur_listener(
            id,
            Box::new(move |tree, id| {
                probe.note(format!("blur:{key}"));
                let hook = probe.on_blur.borrow_mut().remove(&key);
                if let Some(mut hook) = hook {
                    hook(tree, id);
                }
            }),
        );
        let (probe, key) = (self.clone(), name.to_string());
        let _ =
            tree.add_focus_listener(id, Box::new(move |_, _| probe.note(format!("foco:{key}"))));
    }

    fn field(&self, ui: &mut UiContext<'_>, name: &str, value: &str) -> WidgetId {
        let handle = ui.text_field().value(value).height(40.0).mount().unwrap();
        let id = handle.id();
        self.watch(ui.tree_mut(), name, Editor::Field(Rc::new(handle)));
        id
    }
}

struct App {
    tree: WidgetTree,
    config: EngineConfig,
    nav: Navigator,
    probe: Probe,
}

/// Rutas: `campo` (dos campos), `area`, `vacia`, `otra` y `editor` (toma el
/// foco al montarse).
fn app(start: &str) -> App {
    let nav = Navigator::new();
    let probe = Probe::default();
    let p = probe.clone();
    nav.route("campo", move |ui, _| {
        p.page(ui, "campo");
        p.field(ui, "c1", "hola");
        p.field(ui, "c2", "otro");
    });
    let p = probe.clone();
    nav.route("area", move |ui, _| {
        p.page(ui, "area");
        let handle = ui.text_area().value("linea").height(80.0).mount().unwrap();
        p.watch(ui.tree_mut(), "area", Editor::Area(Rc::new(handle)));
    });
    for name in ["vacia", "otra"] {
        let p = probe.clone();
        nav.route(name, move |ui, _| {
            p.page(ui, name);
            let _ = ui.text("sin editor").mount();
        });
    }
    let p = probe.clone();
    nav.route("editor", move |ui, _| {
        p.page(ui, "editor");
        let id = p.field(ui, "e", "");
        ui.tree_mut().set_focus(Some(id));
    });
    nav.start(start);
    let mut config = ui::app::config(ui::app::App::new("nav-focus").navigator(nav.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut app = App {
        tree,
        config,
        nav,
        probe,
    };
    app.frame();
    app.probe.log.borrow_mut().clear();
    app
}

impl App {
    /// Solo el `on_frame` de la app, sin layout. Devuelve si pide otro frame.
    fn tick(&mut self) -> bool {
        self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default())
    }
    fn frame(&mut self) -> bool {
        let again = self.tick();
        self.layout();
        again
    }
    fn layout(&mut self) {
        let root = self.tree.root().unwrap();
        let size = Size {
            width: 360.0,
            height: 640.0,
        };
        self.tree.compute_layout(root, size);
    }
    fn editor(&self, name: &str) -> Editor {
        self.probe.editors.borrow()[name].clone()
    }
    fn text(&self, name: &str) -> String {
        self.editor(name).value(&self.tree)
    }
    fn focus(&mut self, name: &str) {
        let id = self.editor(name).id();
        self.tree.set_focus(Some(id));
        assert_eq!(
            self.tree.focused(),
            Some(id),
            "precondición: {name} enfocado"
        );
        self.probe.log.borrow_mut().clear();
    }
    fn type_char(&mut self, ch: char) -> bool {
        route_key(
            &mut self.tree,
            &KeyInfo {
                key: EngineKey::Character(ch),
                text: Some(ch),
                modifiers: KeyModifiers::default(),
            },
        )
    }
    fn commit(&mut self, text: &str) -> bool {
        self.tree.dispatch_ime(&ImeEvent::Commit(text.into()))
    }
    fn log(&self) -> Vec<String> {
        self.probe.log.borrow().clone()
    }
    fn count(&self, entry: &str) -> usize {
        self.log().iter().filter(|e| *e == entry).count()
    }
    fn stack(&self) -> Vec<String> {
        self.nav.stack().get()
    }
    fn blur_hook(&self, name: &str, hook: impl FnMut(&mut WidgetTree, WidgetId) + 'static) {
        self.probe
            .on_blur
            .borrow_mut()
            .insert(name.into(), Box::new(hook));
    }
    fn cleanup_hook(&self, name: &str, hook: impl FnOnce() + 'static) {
        self.probe
            .on_cleanup
            .borrow_mut()
            .insert(name.into(), Box::new(hook));
    }
    /// Contrato común: `name` perdió foco e IME, recibió un blur, y ninguna
    /// entrada posterior altera su texto.
    fn assert_released(&mut self, name: &str, text: &str) {
        let id = self.editor(name).id();
        assert_ne!(self.tree.focused(), Some(id), "{name} conserva el foco");
        assert_ne!(self.tree.ime_active(), Some(id), "{name} conserva el IME");
        assert_eq!(self.tree.ime_composition_owner(), None);
        self.type_char('x');
        self.commit("zz");
        assert_eq!(self.text(name), text, "{name} recibió entrada cubierto");
        assert_eq!(self.count(&format!("blur:{name}")), 1, "{:?}", self.log());
    }
}

// ---------------------------------------------------------------- P049

#[test]
fn p049_01_push_releases_text_field() {
    let mut t = app("campo");
    t.focus("c1");
    t.nav.push("vacia");
    t.tick();
    assert_eq!(t.tree.focused(), None, "sin esperar al layout");
    t.layout();
    t.assert_released("c1", "hola");
    assert_eq!(t.stack(), ["campo", "vacia"]);
}

#[test]
fn p049_02_push_releases_text_area() {
    let mut t = app("area");
    t.focus("area");
    t.nav.push("vacia");
    t.frame();
    t.assert_released("area", "linea");
}

#[test]
fn p049_03_push_with_transition_releases_focus() {
    let mut t = app("campo");
    t.nav.transition(200.0);
    t.focus("c1");
    t.nav.push("vacia");
    t.frame();
    assert!(
        t.tree.active_view_transition().is_some(),
        "la transición sigue en curso"
    );
    t.assert_released("c1", "hola");
}

#[test]
fn p049_04_two_pushes_blur_once() {
    let mut t = app("campo");
    t.focus("c1");
    t.nav.push("vacia");
    t.nav.push("otra");
    t.frame();
    t.assert_released("c1", "hola");
    assert_eq!(t.stack(), ["campo", "vacia", "otra"]);
    assert_eq!(t.count("monta:vacia") + t.count("monta:otra"), 2);
}

#[test]
fn p049_05_replace_drops_focus_with_the_page() {
    let mut t = app("campo");
    t.focus("c1");
    let id = t.editor("c1").id();
    t.nav.replace("vacia");
    t.frame();
    assert!(!t.tree.contains(id));
    assert_eq!((t.tree.focused(), t.tree.ime_active()), (None, None));
    assert_eq!(t.log(), ["limpia:campo", "monta:vacia"]);
}

#[test]
fn p049_06_pop_drops_focus_of_the_closed_page() {
    let mut t = app("vacia");
    t.nav.push("campo");
    t.frame();
    t.focus("c1");
    assert!(t.nav.pop());
    t.frame();
    assert_eq!((t.tree.focused(), t.tree.ime_active()), (None, None));
    assert_eq!(t.log(), ["limpia:campo"]);
    assert_eq!(t.nav.current().as_deref(), Some("vacia"));
}

#[test]
fn p049_07_typing_after_push_changes_nothing() {
    let mut t = app("campo");
    t.focus("c1");
    assert!(t.type_char('!'), "la escritura anterior al push es válida");
    let before = t.text("c1");
    assert_ne!(before, "hola");
    t.nav.push("vacia");
    t.frame();
    assert!(!t.type_char('x'), "la tecla no tiene destino");
    assert!(!t.commit("zz"));
    assert_eq!(t.text("c1"), before, "conserva lo escrito y nada más");
}

#[test]
fn p049_08_pop_returns_without_focus_and_accepts_a_new_focus() {
    let mut t = app("campo");
    t.focus("c1");
    t.nav.push("vacia");
    t.frame();
    assert!(t.nav.pop());
    t.frame();
    assert_eq!((t.tree.focused(), t.tree.ime_active()), (None, None));
    assert_eq!(t.text("c1"), "hola");
    t.focus("c1");
    assert!(t.type_char('!'));
    assert!(t.text("c1").contains('!'));
}

#[test]
fn p049_09_new_page_editor_takes_focus_and_keeps_it() {
    let mut t = app("campo");
    t.focus("c1");
    t.nav.push("editor");
    t.frame();
    t.frame();
    let editor = t.editor("e").id();
    assert_eq!(t.tree.focused(), Some(editor));
    assert_eq!(t.tree.ime_active(), Some(editor));
    assert!(t.type_char('x'));
    assert_eq!((t.text("e"), t.text("c1")), ("x".into(), "hola".into()));
    assert_eq!(t.log(), ["blur:c1", "monta:editor", "foco:e"]);
}

#[test]
fn p049_10_editor_outside_the_navigator_keeps_focus() {
    let mut t = app("campo");
    let root = t.tree.root().unwrap();
    let mut scope = Scope::new();
    let store = ContextStore::new();
    {
        let mut ui = UiContext::new(&mut t.tree, &scope, root).unwrap();
        ui.set_context_store(&store);
        t.probe.clone().field(&mut ui, "fuera", "ext");
    }
    t.focus("fuera");
    t.nav.push("vacia");
    t.frame();
    assert_eq!(t.tree.focused(), Some(t.editor("fuera").id()));
    assert_eq!(t.count("blur:fuera"), 0);
    assert!(t.type_char('x'));
    assert!(t.text("fuera").contains('x'));
    scope.dismount(&mut t.tree);
}

#[test]
fn p049_11_only_the_focused_editor_of_a_page_blurs() {
    let mut t = app("campo");
    t.focus("c2");
    t.nav.push("vacia");
    t.frame();
    t.assert_released("c2", "otro");
    assert_eq!(t.count("blur:c1"), 0);
    assert_eq!(t.text("c1"), "hola");
}

#[test]
fn p049_12_covered_selection_does_not_stay_active() {
    let mut t = app("campo");
    t.focus("c1");
    let editor = t.editor("c1");
    editor.select(&mut t.tree, 1, 3);
    assert_eq!(editor.selection(), Some((1, 3)));
    t.nav.push("vacia");
    t.frame();
    // Mismo contrato que cualquier blur: el campo suelta la selección.
    assert_eq!(editor.selection(), None);
    t.assert_released("c1", "hola");
}

#[test]
fn p049_13_keyboard_request_ends_with_the_page() {
    let mut t = app("campo");
    t.focus("c1");
    assert_eq!(t.tree.ime_active(), Some(t.editor("c1").id()));
    t.nav.push("vacia");
    t.tick();
    assert_eq!(t.tree.ime_active(), None, "sin esperar al layout");
}

#[test]
fn p049_14_active_composition_is_confirmed_once() {
    let mut t = app("campo");
    t.focus("c1");
    let end = "hola".len();
    t.editor("c1").select(&mut t.tree, end, end);
    assert!(t.tree.dispatch_ime(&ImeEvent::Preedit {
        text: "ñu".into(),
        cursor: None,
    }));
    t.nav.push("vacia");
    t.frame();
    assert_eq!(t.tree.ime_composition_owner(), None);
    assert!(t.tree.take_ime_reset_request(), "se pide reset al sistema");
    // El commit tardío de esa composición no llega a ningún editor.
    t.assert_released("c1", "holañu");
}

#[test]
fn p049_15_push_right_after_the_focusing_tap() {
    let mut t = app("campo");
    let id = t.editor("c1").id();
    t.tree.set_focus(Some(id));
    t.nav.push("vacia");
    t.frame();
    t.assert_released("c1", "hola");
    assert_eq!(t.log()[..3], ["foco:c1", "blur:c1", "monta:vacia"]);
}

/// La app puede mostrar una página cubierta por un instante (p. ej. al
/// encadenar pop y push): el foco no reaparece solo.
#[test]
fn p049_pop_and_push_in_the_same_frame_leaves_no_focus() {
    let mut t = app("campo");
    t.focus("c1");
    t.nav.push("vacia");
    t.frame();
    assert!(t.nav.pop());
    t.nav.push("otra");
    t.frame();
    assert_eq!(t.stack(), ["campo", "otra"]);
    t.assert_released("c1", "hola");
}

// ---------------------------------------------------------------- P051

#[test]
fn p051_26_cleanup_pushes_during_pop() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.frame();
    t.probe.log.borrow_mut().clear();
    let nav = t.nav.clone();
    t.cleanup_hook("vacia", move || nav.push("otra"));
    assert!(t.nav.pop());
    t.frame();
    assert_eq!(t.log(), ["limpia:vacia", "monta:otra"]);
    assert_eq!(t.stack(), ["campo", "otra"]);
    assert!(!t.frame(), "no queda trabajo pendiente");
    assert_eq!(t.log().len(), 2, "nada se repite");
}

#[test]
fn p051_27_cleanup_replaces_during_pop() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.frame();
    t.probe.log.borrow_mut().clear();
    let nav = t.nav.clone();
    t.cleanup_hook("vacia", move || nav.replace("otra"));
    assert!(t.nav.pop());
    t.frame();
    assert_eq!(t.log(), ["limpia:vacia", "limpia:campo", "monta:otra"]);
    assert_eq!(t.stack(), ["otra"]);
}

#[test]
fn p051_28_cleanup_pops_during_pop() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.nav.push("otra");
    t.frame();
    t.probe.log.borrow_mut().clear();
    let results = Rc::new(RefCell::new(Vec::new()));
    for name in ["otra", "vacia"] {
        let (nav, results) = (t.nav.clone(), results.clone());
        t.cleanup_hook(name, move || {
            let accepted = nav.pop();
            results.borrow_mut().push(accepted);
        });
    }
    assert!(t.nav.pop());
    t.frame();
    assert_eq!(t.log(), ["limpia:otra", "limpia:vacia"]);
    assert_eq!(*results.borrow(), [true, false], "la raíz no se cierra");
    assert_eq!(t.stack(), ["campo"]);
}

/// Dos `pop` ya encolados: la limpieza del primero ve el segundo pendiente.
#[test]
fn p051_28b_pop_counts_the_pops_still_queued() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.nav.push("otra");
    t.frame();
    let accepted = Rc::new(Cell::new(None));
    let (nav, out) = (t.nav.clone(), accepted.clone());
    t.cleanup_hook("otra", move || out.set(Some(nav.pop())));
    assert!(t.nav.pop() && t.nav.pop());
    t.frame();
    assert_eq!(accepted.get(), Some(false));
    assert_eq!(t.stack(), ["campo"]);
}

#[test]
fn p051_29_30_cleanup_reads_current_and_stack() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.frame();
    let seen = Rc::new(RefCell::new(None));
    let (nav, out) = (t.nav.clone(), seen.clone());
    t.cleanup_hook("vacia", move || {
        *out.borrow_mut() = Some((nav.current(), nav.stack().get()));
    });
    assert!(t.nav.pop());
    t.frame();
    let (current, stack) = seen.borrow_mut().take().expect("la limpieza corrió");
    assert_eq!(current.as_deref(), Some("campo"), "la página que queda");
    assert_eq!(stack, ["campo", "vacia"], "la señal se publica al terminar");
    assert_eq!(t.stack(), ["campo"]);
}

#[test]
fn p051_31_blur_pushes() {
    let mut t = app("campo");
    t.focus("c1");
    let nav = t.nav.clone();
    t.blur_hook("c1", move |_, _| nav.push("otra"));
    t.nav.push("vacia");
    t.frame();
    assert_eq!(t.log(), ["blur:c1", "monta:vacia", "monta:otra"]);
    assert_eq!(t.stack(), ["campo", "vacia", "otra"]);
}

#[test]
fn p051_32_blur_replaces() {
    let mut t = app("campo");
    t.focus("c1");
    let nav = t.nav.clone();
    t.blur_hook("c1", move |_, _| nav.replace("otra"));
    t.nav.push("vacia");
    t.frame();
    assert_eq!(
        t.log(),
        ["blur:c1", "monta:vacia", "limpia:vacia", "monta:otra"]
    );
    assert_eq!(t.stack(), ["campo", "otra"]);
}

#[test]
fn p051_33_blur_pops() {
    let mut t = app("otra");
    t.nav.push("campo");
    t.frame();
    t.focus("c1");
    let (nav, accepted) = (t.nav.clone(), Rc::new(Cell::new(None)));
    let out = accepted.clone();
    t.blur_hook("c1", move |_, _| out.set(Some(nav.pop())));
    t.nav.push("vacia");
    t.frame();
    assert_eq!(accepted.get(), Some(true));
    assert_eq!(t.log(), ["blur:c1", "monta:vacia", "limpia:vacia"]);
    assert_eq!(t.stack(), ["otra", "campo"]);
    assert_eq!(t.tree.focused(), None);
}

#[test]
fn p051_34_blur_dismounts_its_own_scope() {
    let mut t = app("otra");
    t.nav.push("campo");
    t.frame();
    t.focus("c1");
    let mut scope = t.probe.scopes.borrow()["campo"].clone();
    t.blur_hook("c1", move |tree, _| scope.dismount(tree));
    let id = t.editor("c1").id();
    t.nav.push("vacia");
    t.frame();
    assert!(!t.tree.contains(id));
    assert_eq!(t.log(), ["blur:c1", "limpia:campo", "monta:vacia"]);
    assert_eq!(t.stack(), ["otra", "campo", "vacia"]);
    // La página muerta sigue en la pila y se retira sin repetir su limpieza.
    assert!(t.nav.pop() && t.nav.pop());
    t.frame();
    assert_eq!(t.stack(), ["otra"]);
    assert_eq!(t.count("limpia:campo"), 1);
}

#[test]
fn p051_35_blur_cannot_refocus_the_covered_page() {
    let mut t = app("campo");
    t.focus("c1");
    let other = t.editor("c2").id();
    t.blur_hook("c1", move |tree, _| tree.set_focus(Some(other)));
    t.nav.push("vacia");
    t.frame();
    assert_eq!(t.tree.focused(), None);
    assert_eq!(t.count("foco:c2"), 0);
    t.assert_released("c1", "hola");
    assert_eq!(t.text("c2"), "otro");
}

#[test]
fn p051_36_one_handler_requests_several_navigations() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.frame();
    t.probe.log.borrow_mut().clear();
    assert!(t.nav.pop());
    t.nav.push("otra");
    t.nav.replace("area");
    t.frame();
    assert_eq!(
        t.log(),
        ["limpia:vacia", "monta:otra", "limpia:otra", "monta:area"]
    );
    assert_eq!(t.stack(), ["campo", "area"]);
}

/// Lo pedido desde un callback va DETRÁS de lo que ya estaba en cola.
#[test]
fn p051_36b_callback_requests_keep_queue_order() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.frame();
    t.probe.log.borrow_mut().clear();
    let nav = t.nav.clone();
    t.cleanup_hook("vacia", move || nav.push("otra"));
    assert!(t.nav.pop());
    t.nav.push("area");
    t.frame();
    assert_eq!(t.log(), ["limpia:vacia", "monta:area", "monta:otra"]);
    assert_eq!(t.stack(), ["campo", "area", "otra"]);
}

#[test]
fn p051_37_subscope_cleanup_navigates() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.frame();
    t.probe.log.borrow_mut().clear();
    let child = t.probe.scopes.borrow()["vacia"].child();
    let nav = t.nav.clone();
    child.on_cleanup(move || nav.push("otra"));
    assert!(t.nav.pop());
    t.frame();
    assert_eq!(t.log(), ["limpia:vacia", "monta:otra"]);
    assert_eq!(t.stack(), ["campo", "otra"]);
}

#[test]
fn p051_38_cleanup_navigates_during_replace() {
    let mut t = app("campo");
    let nav = t.nav.clone();
    t.cleanup_hook("campo", move || nav.push("otra"));
    t.nav.replace("vacia");
    t.frame();
    assert_eq!(t.log(), ["limpia:campo", "monta:vacia", "monta:otra"]);
    assert_eq!(t.stack(), ["vacia", "otra"]);
}

/// Durante `replace`, la página entrante cuenta: `pop` responde igual que si
/// se hubiera pedido justo antes de procesar.
#[test]
fn p051_38b_pop_during_replace_counts_the_incoming_page() {
    let mut t = app("campo");
    t.nav.push("vacia");
    t.frame();
    t.probe.log.borrow_mut().clear();
    let (nav, accepted) = (t.nav.clone(), Rc::new(Cell::new(None)));
    let out = accepted.clone();
    t.cleanup_hook("vacia", move || out.set(Some(nav.pop())));
    t.nav.replace("otra");
    t.frame();
    assert_eq!(accepted.get(), Some(true));
    assert_eq!(t.log(), ["limpia:vacia", "monta:otra", "limpia:otra"]);
    assert_eq!(t.stack(), ["campo"]);
}

#[test]
fn p051_39_blur_changes_visibility() {
    let mut t = app("campo");
    t.focus("c1");
    let other = t.editor("c2").id();
    t.blur_hook("c1", move |tree, _| {
        let mut style = tree.style(other).clone();
        style.display = Display::None;
        tree.set_style(other, style);
    });
    t.nav.push("vacia");
    t.frame();
    t.assert_released("c1", "hola");
    assert!(t.nav.pop());
    t.frame();
    t.tree.set_focus(Some(other));
    assert_eq!(t.tree.focused(), None, "c2 sigue oculto por la app");
}

#[test]
fn p051_40_navigation_during_an_active_transition() {
    let mut t = app("campo");
    t.nav.transition(200.0);
    t.focus("c1");
    t.nav.push("vacia");
    t.frame();
    assert!(t.tree.active_view_transition().is_some());
    let nav = t.nav.clone();
    t.cleanup_hook("vacia", move || nav.push("otra"));
    assert!(t.nav.pop());
    t.frame();
    assert_eq!(t.stack(), ["campo", "otra"]);
    assert_eq!(
        t.log(),
        ["blur:c1", "monta:vacia", "limpia:vacia", "monta:otra"]
    );
    t.assert_released("c1", "hola");
}

/// Escape llega mientras la app procesa la cola: no reentra ni se pierde.
#[test]
fn p051_back_key_from_a_callback_is_queued() {
    let mut t = app("otra");
    t.nav.push("campo");
    t.frame();
    t.focus("c1");
    let root = t.tree.root().unwrap();
    let consumed = Rc::new(Cell::new(false));
    let out = consumed.clone();
    let escape = KeyInfo {
        key: EngineKey::Escape,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    t.blur_hook("c1", move |tree, _| {
        out.set(tree.invoke_on_key(root, &escape))
    });
    t.nav.push("vacia");
    t.frame();
    assert!(consumed.get(), "el retroceso se consume");
    assert_eq!(t.log(), ["blur:c1", "monta:vacia", "limpia:vacia"]);
    assert_eq!(t.stack(), ["otra", "campo"]);
}

/// Las limpiezas generan navegación nueva: lo que excede el límite de la pasada
/// queda en cola, en orden, y la app pide otro frame. No se pierde nada.
#[test]
fn p051_excess_navigation_is_split_across_frames() {
    let mounts = Rc::new(RefCell::new(Vec::new()));
    let nav = Navigator::new();
    let (again, log) = (nav.clone(), mounts.clone());
    nav.route("pagina", move |ui, params| {
        log.borrow_mut().push(params.clone());
        let again = again.clone();
        ui.scope()
            .on_cleanup(move || again.push_with("pagina", format!("{params}+")));
    });
    nav.route("inicio", |_, _| {});
    nav.start("inicio");
    let (mut tree, mut config) = mount(&nav);
    let mut tick = || config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
    assert!(!tick());
    for n in 0..200 {
        nav.push_with("pagina", n.to_string());
    }
    assert!(!tick(), "lo que ya estaba en cola se aplica entero");
    for _ in 0..100 {
        assert!(nav.pop());
    }
    let mut frames = 1;
    while tick() {
        frames += 1;
        assert!(frames < 10, "la cola finita termina");
    }
    assert!(frames > 1, "el exceso se reparte en varios frames");
    let expected: Vec<String> = (0..200)
        .map(|n| n.to_string())
        .chain((100..200).rev().map(|n| format!("{n}+")))
        .collect();
    assert_eq!(*mounts.borrow(), expected, "orden de petición conservado");
    assert_eq!(nav.stack().get().len(), 1 + 200);
}

/// Una ruta que siempre navega al montarse no bloquea el hilo de UI.
#[test]
fn p051_endless_navigation_does_not_block_the_frame() {
    let mounts = Rc::new(Cell::new(0_u32));
    let nav = Navigator::new();
    let (again, count) = (nav.clone(), mounts.clone());
    nav.route("bucle", move |_, _| {
        count.set(count.get() + 1);
        again.replace("bucle");
    });
    nav.start("bucle");
    let (mut tree, mut config) = mount(&nav);
    for _ in 0..3 {
        let before = mounts.get();
        assert!(config.on_frame.as_mut().unwrap()(
            &mut tree,
            FrameInfo::default()
        ));
        let mounted = mounts.get() - before;
        assert!(
            (1..=64).contains(&mounted),
            "{mounted} montajes en un frame"
        );
        assert_eq!(nav.stack().get(), ["bucle"]);
    }
}

fn mount(nav: &Navigator) -> (WidgetTree, EngineConfig) {
    let mut config = ui::app::config(ui::app::App::new("nav").navigator(nav.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    (tree, config)
}
