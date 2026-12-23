//! P049 en `WidgetTree`: un widget oculto por `Display::None` (propio o de un
//! ancestro) no conserva foco, sesión, composición ni petición de IME, y no
//! recibe entrada aunque todavía no haya corrido el layout.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use accesskit::Action;
use engine::config::ImeEvent;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore, project_semantics};
use engine::taffy::{Display, Style, prelude::Size, prelude::length};
use engine::text_field::{TextField, TextFieldOpts};
use engine::text_input::{
    Disposition, KeyboardType, TextInputAction, TextInputEditorSnapshot, TextInputEvent,
    TextInputKind, TextInputOp, TextInputRegistration, TextInputShadow, Utf16Selection,
};
use engine::tree::{FocusDirection, FocusPolicy, Paint, WidgetId, WidgetTree};

type Log = Rc<RefCell<Vec<&'static str>>>;

/// raíz > abuelo > padre > campo, más `vecino` (enfocable) bajo la raíz.
struct Rig {
    tree: WidgetTree,
    root: WidgetId,
    grand: WidgetId,
    parent: WidgetId,
    field: TextField,
    other: WidgetId,
    log: Log,
}

fn boxed(width: f32, height: f32) -> Style {
    Style {
        size: Size {
            width: length(width),
            height: length(height),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

fn rig() -> Rig {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, boxed(400.0, 400.0), Paint::None);
    let grand = tree.create_widget(Some(root), boxed(200.0, 200.0), Paint::None);
    let parent = tree.create_widget(Some(grand), boxed(200.0, 100.0), Paint::None);
    let field = TextField::new(&mut tree, parent, TextFieldOpts::default());
    field.insert_text(&mut tree, "hola");
    let other = tree.create_widget(Some(root), boxed(50.0, 50.0), Paint::None);
    tree.set_focus_policy(other, FocusPolicy::ALL);
    let log = Log::default();
    for (id, focus, blur) in [
        (field.widget(), "foco:campo", "blur:campo"),
        (other, "foco:vecino", "blur:vecino"),
    ] {
        let l = log.clone();
        let _ = tree.add_focus_listener(id, Box::new(move |_, _| l.borrow_mut().push(focus)));
        let l = log.clone();
        let _ = tree.add_blur_listener(id, Box::new(move |_, _| l.borrow_mut().push(blur)));
    }
    let mut rig = Rig {
        tree,
        root,
        grand,
        parent,
        field,
        other,
        log,
    };
    rig.layout();
    rig.tree.set_focus(Some(rig.field.widget()));
    assert_eq!(rig.tree.focused(), Some(rig.field.widget()));
    rig.log.borrow_mut().clear();
    rig
}

fn set_display(tree: &mut WidgetTree, id: WidgetId, display: Display) {
    let mut style = tree.style(id).clone();
    style.display = display;
    tree.set_style(id, style);
}

fn character(ch: char) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(ch),
        text: Some(ch),
        modifiers: KeyModifiers::default(),
    }
}

impl Rig {
    fn layout(&mut self) {
        let size = Size {
            width: 400.0,
            height: 400.0,
        };
        self.tree.compute_layout(self.root, size);
    }
    fn hide(&mut self, id: WidgetId) {
        set_display(&mut self.tree, id, Display::None);
    }
    fn show(&mut self, id: WidgetId) {
        set_display(&mut self.tree, id, Display::Flex);
    }
    fn assert_hidden_field_is_released(&mut self) {
        let id = self.field.widget();
        // Antes de cualquier layout ya no es destino de nada.
        assert_eq!(self.tree.focused(), None);
        assert!(!self.tree.is_focused(id));
        assert!(!self.tree.has_focus_within(self.root));
        assert!(!route_key(&mut self.tree, &character('x')));
        assert!(!self.tree.dispatch_ime(&ImeEvent::Commit("zz".into())));
        assert_eq!(self.field.text(), "hola");
        self.layout();
        assert_eq!((self.tree.focused(), self.tree.ime_active()), (None, None));
        assert_eq!(*self.log.borrow(), ["blur:campo"], "un solo blur");
        self.layout();
        assert_eq!(self.log.borrow().len(), 1);
    }
}

#[test]
fn p049_16_hiding_the_focused_widget_releases_it() {
    let mut t = rig();
    t.hide(t.field.widget());
    t.assert_hidden_field_is_released();
}

#[test]
fn p049_17_hiding_the_parent_releases_it() {
    let mut t = rig();
    t.hide(t.parent);
    t.assert_hidden_field_is_released();
}

#[test]
fn p049_18_hiding_the_grandparent_releases_it() {
    let mut t = rig();
    t.hide(t.grand);
    t.assert_hidden_field_is_released();
}

#[test]
fn p049_19_hiding_an_unrelated_widget_keeps_focus() {
    let mut t = rig();
    t.hide(t.other);
    assert_eq!(t.tree.focused(), Some(t.field.widget()));
    assert!(route_key(&mut t.tree, &character('x')));
    t.layout();
    assert_eq!(t.tree.focused(), Some(t.field.widget()));
    assert_eq!(t.tree.ime_active(), Some(t.field.widget()));
    assert!(t.log.borrow().is_empty());
}

#[test]
fn p049_20_showing_it_again_does_not_restore_focus() {
    let mut t = rig();
    t.hide(t.parent);
    t.layout();
    t.show(t.parent);
    t.layout();
    assert_eq!((t.tree.focused(), t.tree.ime_active()), (None, None));
    assert_eq!(*t.log.borrow(), ["blur:campo"]);
    // Y vuelve a ser un destino válido.
    t.tree.set_focus(Some(t.field.widget()));
    assert!(route_key(&mut t.tree, &character('x')));
}

/// Ocultar y mostrar dentro de la misma operación no llegó a ser visible: no
/// hay blur ni cierre de teclado.
#[test]
fn p049_20b_transient_hide_is_not_a_blur() {
    let mut t = rig();
    t.hide(t.parent);
    t.show(t.parent);
    assert_eq!(t.tree.focused(), Some(t.field.widget()));
    t.layout();
    assert_eq!(t.tree.focused(), Some(t.field.widget()));
    assert_eq!(t.tree.ime_active(), Some(t.field.widget()));
    assert!(t.log.borrow().is_empty());
}

#[test]
fn p049_21_hiding_keeps_the_widget_and_its_text() {
    let mut t = rig();
    assert!(route_key(&mut t.tree, &character('!')));
    let typed = t.field.text();
    t.hide(t.parent);
    t.layout();
    assert!(t.tree.contains(t.field.widget()));
    assert_eq!(t.field.text(), typed);
}

#[test]
fn p049_22_hidden_widgets_cannot_take_focus() {
    let mut t = rig();
    t.tree.set_focus(Some(t.other));
    t.log.borrow_mut().clear();
    t.hide(t.grand);
    let field = t.field.widget();
    assert!(!t.tree.can_focus(field));
    t.tree.set_focus(Some(field));
    assert_eq!(t.tree.focused(), Some(t.other), "el rechazo es un no-op");
    assert!(t.log.borrow().is_empty());
    assert_eq!(
        t.tree.focus_next(FocusDirection::Forward, None),
        Some(t.other),
        "Tab tampoco lo ofrece"
    );
    t.show(t.grand);
    assert!(t.tree.can_focus(field));
}

/// Mover el foco antes del layout es un cambio directo, con un solo blur.
#[test]
fn p049_23_focus_moves_directly_from_a_hidden_widget() {
    let mut t = rig();
    t.hide(t.parent);
    t.tree.set_focus(Some(t.other));
    t.layout();
    assert_eq!(t.tree.focused(), Some(t.other));
    assert_eq!(*t.log.borrow(), ["blur:campo", "foco:vecino"]);
}

/// El editor visible que toma el foco durante el blur lo conserva.
#[test]
fn p049_23b_blur_handler_may_focus_a_visible_widget() {
    let mut t = rig();
    let other = t.other;
    let _ = t.tree.add_blur_listener(
        t.field.widget(),
        Box::new(move |tree, _| tree.set_focus(Some(other))),
    );
    t.hide(t.parent);
    t.layout();
    assert_eq!(t.tree.focused(), Some(t.other));
    assert_eq!(*t.log.borrow(), ["blur:campo", "foco:vecino"]);
}

/// El blur puede borrar el subárbol oculto sin pánico.
#[test]
fn p049_23c_blur_handler_may_remove_the_hidden_subtree() {
    let mut t = rig();
    let grand = t.grand;
    let _ = t.tree.add_blur_listener(
        t.field.widget(),
        Box::new(move |tree, _| tree.remove(grand)),
    );
    t.hide(t.parent);
    assert!(!route_key(&mut t.tree, &character('x')));
    t.layout();
    assert!(!t.tree.contains(t.grand));
    assert_eq!(*t.log.borrow(), ["blur:campo"]);
}

#[test]
fn p049_24_hiding_during_a_view_transition_releases_focus() {
    let mut t = rig();
    let parent = t.parent;
    let _ = t.tree.start_view_transition(
        t.root,
        |tree| set_display(tree, parent, Display::None),
        engine::ViewTransitionOptions::default().duration(200.0),
    );
    assert!(t.tree.active_view_transition().is_some());
    t.assert_hidden_field_is_released();
}

#[test]
fn p049_25_offscreen_transparent_or_clipped_widgets_keep_focus() {
    let mut t = rig();
    let id = t.field.widget();
    let mut style = t.tree.style(t.grand).clone();
    style.position = engine::taffy::Position::Absolute;
    style.inset.top = engine::taffy::prelude::length(5000.0);
    t.tree.set_style(t.grand, style);
    t.tree.set_opacity(t.parent, 0.0);
    t.layout();
    assert_eq!(t.tree.focused(), Some(id));
    assert!(route_key(&mut t.tree, &character('x')));
    assert!(t.log.borrow().is_empty());
}

/// Un nodo enfocado que se mueve bajo un padre oculto también queda oculto.
#[test]
fn p049_reparenting_under_a_hidden_node_releases_focus() {
    let mut t = rig();
    t.hide(t.other);
    let mut children = t.tree.children(t.other).to_vec();
    children.push(t.parent);
    t.tree.set_children(t.other, &children);
    t.assert_hidden_field_is_released();
}

#[test]
fn p049_composition_is_confirmed_before_the_editor_is_lost() {
    let mut t = rig();
    t.field.set_selection(&mut t.tree, 4, 4);
    assert!(t.tree.dispatch_ime(&ImeEvent::Preedit {
        text: "ñu".into(),
        cursor: None,
    }));
    t.hide(t.parent);
    assert!(!t.tree.dispatch_ime(&ImeEvent::Commit("ñu".into())));
    t.layout();
    assert_eq!(t.tree.ime_composition_owner(), None);
    assert!(t.tree.take_ime_reset_request());
    assert_eq!(t.field.text(), "holañu", "una vez, sin duplicar");
}

/// Puente Android: la sesión del editor oculto termina antes de aplicar un
/// comando que ya estaba en camino, y no arrastra a la sesión siguiente.
#[test]
fn p049_late_android_command_is_stale() {
    let mut t = rig();
    let applied = Rc::new(Cell::new(0));
    let ended = Rc::new(Cell::new(0));
    for id in [t.parent, t.other] {
        t.tree.set_focus_policy(id, FocusPolicy::ALL);
        let (applied, ended) = (applied.clone(), ended.clone());
        t.tree.set_text_input(
            id,
            TextInputRegistration::new(
                Box::new(|_| TextInputEditorSnapshot {
                    text: "abc".into(),
                    selection: Utf16Selection::new(3, 3),
                    composing: None,
                    kind: TextInputKind::SingleLine,
                    keyboard: KeyboardType::Text,
                    action: TextInputAction::None,
                    cursor_rect: None,
                }),
                Box::new(move |_, event| {
                    match event {
                        TextInputEvent::Command { .. } => applied.set(applied.get() + 1),
                        TextInputEvent::EndSession { .. } => ended.set(ended.get() + 1),
                    }
                    Disposition::Applied {
                        repaint: true,
                        text_changed: true,
                    }
                }),
            ),
        );
    }
    t.tree.set_focus(Some(t.parent));
    let session = t.tree.text_input_session().expect("sesión abierta");
    let command = |session| TextInputEvent::Command {
        session,
        seq: 1,
        op: TextInputOp::CommitText { text: "x".into() },
        shadow: TextInputShadow {
            text: "abcx".into(),
            selection: Utf16Selection::new(4, 4),
            composing: None,
        },
    };
    t.hide(t.grand);
    assert_eq!(t.tree.text_input_session(), None);
    assert!(t.tree.text_input_snapshot().is_none());
    assert_eq!(
        t.tree.apply_text_input(&command(session)),
        Disposition::StaleSession
    );
    assert_eq!((applied.get(), ended.get()), (0, 1));

    t.tree.set_focus(Some(t.other));
    let next = t.tree.text_input_session().expect("sesión nueva");
    assert_ne!(next, session);
    assert_eq!(
        t.tree.apply_text_input(&command(session)),
        Disposition::StaleSession
    );
    assert_eq!(t.tree.text_input_session(), Some(next), "sigue vigente");
    assert!(matches!(
        t.tree.apply_text_input(&command(next)),
        Disposition::Applied { .. }
    ));
    assert_eq!((applied.get(), ended.get()), (1, 1));
}

/// Una acción de accesibilidad emitida antes de ocultar no actúa después.
#[test]
fn p049_stale_accessibility_actions_are_rejected() {
    let mut t = rig();
    let clicks = Rc::new(Cell::new(0));
    let button = t
        .tree
        .create_widget(Some(t.parent), boxed(20.0, 20.0), Paint::None);
    let count = clicks.clone();
    t.tree
        .set_on_click(button, Box::new(move |_, _| count.set(count.get() + 1)));
    let mut store = SemanticStore::new();
    store.set_semantic(button, SemanticInfo::new(SemanticRole::Button, "ok"));
    t.layout();
    store.set_semantic(
        t.field.widget(),
        SemanticInfo::new(SemanticRole::TextField, "campo"),
    );
    let before = project_semantics(&t.tree, &store);
    let field_node = store.node_id(t.field.widget()).unwrap();
    assert_eq!(before.focus, field_node);
    let node = store.node_id(button).unwrap();
    assert!(store.route_action(&mut t.tree, node, Action::Click));
    t.hide(t.grand);
    assert!(!store.route_action(&mut t.tree, node, Action::Click));
    assert!(!store.route_action(&mut t.tree, field_node, Action::Focus));
    let after = project_semantics(&t.tree, &store);
    assert_ne!(after.focus, field_node);
    assert!(after.nodes.iter().all(|(id, _)| *id != field_node));
    assert_eq!(clicks.get(), 1);
}
