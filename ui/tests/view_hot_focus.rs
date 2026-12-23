//! El foco durante hot reload: un cambio que conserva visible al editor no le
//! quita el foco; ocultarlo o quitarlo, sí.
#![cfg(debug_assertions)]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use engine::ViewTransitionOptions;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::{Display, Size, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{ContextStore, Scope, UiContext};

/// El hub reactivo y el registro de vistas son del proceso.
static LOCK: Mutex<()> = Mutex::new(());

struct Model {
    visible: Signal<bool>,
    text: Signal<String>,
}

struct Rig {
    tree: WidgetTree,
    scope: Scope,
    root: WidgetId,
    page: WidgetId,
    model: Arc<Model>,
    view_id: String,
    blurs: Rc<Cell<u32>>,
}

/// Árbol IR de la misma vista, con `field` como props extra del editor, `before`
/// como nodos previos y `inside` como contenido condicional.
fn ir(field: &str, before: &str, tail: &str) -> String {
    let source = format!(
        r##"Column {{ key: "raiz"
            {before}
            TextField {{ key: "campo", text: bind(model.text), {field} }}
            {tail}
            if model.visible {{
                TextField {{ key: "dentro", placeholder: "Dentro" }}
            }}
        }}"##
    );
    ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap())
}

const TITLE: &str = r##"Text { key: "titulo", text: "Título" }"##;
const FOOTER: &str = r##"Text { key: "pie", text: "Pie" }"##;
const FIELD: &str = r##"background: "#101010", padding: 4"##;

fn rig() -> Rig {
    let model = Arc::new(Model {
        visible: Signal::new(true),
        text: Signal::new("hola".to_string()),
    });
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let page = tree.create_widget(Some(root), Style::default(), Paint::None);
    let scope = Scope::new();
    let store = ContextStore::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, page).unwrap();
        ui.set_context_store(&store);
        let _ = ui::view!(ui => Column {
            key: "raiz",
            Text { key: "titulo", text: "Título" }
            TextField { key: "campo", text: bind(model.text), background: "#101010", padding: 4 }
            Text { key: "pie", text: "Pie" }
            if model.visible {
                TextField { key: "dentro", placeholder: "Dentro" }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().expect("vista registrada");
    let mut rig = Rig {
        tree,
        scope,
        root,
        page,
        model,
        view_id,
        blurs: Rc::default(),
    };
    rig.apply(&ir(FIELD, TITLE, FOOTER));
    rig.layout();
    rig
}

impl Rig {
    fn apply(&mut self, ir: &str) {
        ui::hot::apply(&mut self.tree, &self.view_id, ir).expect("IR aplicable");
    }
    fn layout(&mut self) {
        let size = Size {
            width: 360.0,
            height: 640.0,
        };
        self.tree.compute_layout(self.root, size);
    }
    fn drain(&mut self) {
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }
    fn editor(&self, key: &str) -> WidgetId {
        match ui::hot::editor_handle_for_test(&self.view_id, key).expect("editor registrado") {
            ui::hot::EditorHandle::TextField(handle) => handle.borrow().id(),
            ui::hot::EditorHandle::TextArea(handle) => handle.borrow().id(),
        }
    }
    fn focus(&mut self, key: &str) -> WidgetId {
        let id = self.editor(key);
        let blurs = self.blurs.clone();
        let _ = self
            .tree
            .add_blur_listener(id, Box::new(move |_, _| blurs.set(blurs.get() + 1)));
        self.tree.set_focus(Some(id));
        assert_eq!(self.tree.focused(), Some(id));
        id
    }
    fn type_x(&mut self) -> bool {
        let info = KeyInfo {
            key: EngineKey::Character('x'),
            text: Some('x'),
            modifiers: KeyModifiers::default(),
        };
        route_key(&mut self.tree, &info)
    }
    fn set_page(&mut self, display: Display) {
        let mut style = self.tree.style(self.page).clone();
        style.display = display;
        self.tree.set_style(self.page, style);
    }
    fn assert_editing(&mut self, id: WidgetId) {
        self.layout();
        assert_eq!(self.tree.focused(), Some(id));
        assert_eq!(self.tree.ime_active(), Some(id));
        assert_eq!(self.blurs.get(), 0, "un cambio visible no es un blur");
        assert!(self.type_x());
    }
    fn assert_released(&mut self, blurs: u32) {
        assert_eq!(self.tree.focused(), None);
        assert!(!self.type_x());
        self.layout();
        assert_eq!((self.tree.focused(), self.tree.ime_active()), (None, None));
        assert_eq!(self.blurs.get(), blurs);
    }
}

#[test]
fn color_and_padding_keep_the_editor_focused() {
    let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut t = rig();
    let id = t.focus("campo");
    t.apply(&ir(r##"background: "#FF0000", padding: 4"##, TITLE, FOOTER));
    t.assert_editing(id);
    t.apply(&ir(
        r##"background: "#FF0000", padding: 18"##,
        TITLE,
        FOOTER,
    ));
    t.assert_editing(id);
    t.scope.dismount(&mut t.tree);
}

#[test]
fn inserting_and_removing_siblings_keeps_the_editor_focused() {
    let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut t = rig();
    let id = t.focus("campo");
    let more = format!(r##"Text {{ key: "nuevo", text: "Nuevo" }} {TITLE}"##);
    t.apply(&ir(FIELD, &more, FOOTER));
    t.assert_editing(id);
    t.apply(&ir(FIELD, "", ""));
    t.assert_editing(id);
    t.scope.dismount(&mut t.tree);
}

/// `if` desmonta su rama: el editor se elimina, sin blur (contrato de borrado).
#[test]
fn a_false_condition_releases_the_editor() {
    let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut t = rig();
    let id = t.focus("dentro");
    t.model.visible.set(false);
    t.drain();
    assert!(!t.tree.contains(id));
    t.assert_released(0);
    t.model.visible.set(true);
    t.drain();
    t.layout();
    assert_eq!(t.tree.focused(), None, "reaparece sin foco");
    t.scope.dismount(&mut t.tree);
}

/// Reconstruir otra rama no afecta al editor enfocado fuera de ella.
#[test]
fn rebuilding_a_branch_keeps_an_outside_editor_focused() {
    let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut t = rig();
    let id = t.focus("campo");
    for visible in [false, true, false] {
        t.model.visible.set(visible);
        t.drain();
    }
    t.assert_editing(id);
    t.scope.dismount(&mut t.tree);
}

#[test]
fn hiding_the_page_of_a_bound_editor_and_showing_it_again() {
    let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut t = rig();
    let id = t.focus("campo");
    t.set_page(Display::None);
    t.assert_released(1);
    assert_eq!(t.model.text.get(), "hola", "el modelo no recibió la tecla");
    // Un hot reload sobre la página oculta no le devuelve el foco.
    t.apply(&ir(r##"background: "#00FF00", padding: 9"##, TITLE, FOOTER));
    t.assert_released(1);
    t.set_page(Display::Flex);
    t.assert_released(1);
    t.tree.set_focus(Some(id));
    assert!(t.type_x());
    assert!(t.model.text.get().contains('x'));
    t.scope.dismount(&mut t.tree);
}

#[test]
fn structural_reload_during_a_transition_keeps_focus() {
    let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut t = rig();
    let id = t.focus("campo");
    let options = ViewTransitionOptions::default().duration(200.0);
    let _ = t.tree.start_view_transition(t.root, |_| {}, options);
    t.apply(&ir(FIELD, "", FOOTER));
    assert!(t.tree.active_view_transition().is_some());
    t.assert_editing(id);
    t.scope.dismount(&mut t.tree);
}

/// Desmontar el componente enfocado suelta foco e IME.
#[test]
fn dismounting_the_focused_component_releases_the_editor() {
    let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut t = rig();
    let id = t.focus("campo");
    t.scope.dismount(&mut t.tree);
    assert!(!t.tree.contains(id));
    t.assert_released(0);
}
