//! Los commits IME terminados en salto se enrutan como Enter en ambos editores.
//!
//! Estas pruebas ejercitan únicamente la API pública de `ui`, incluida la
//! entrega automática del árbol usada por las plataformas.

use std::cell::RefCell;
use std::rc::Rc;

use engine::config::ImeEvent;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::taffy::Style;
use engine::text_edit::TextEditSnapshot;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{ContextStore, Scope, UiContext};

fn ui_root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn key_char(c: char) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(c),
        text: Some(c),
        modifiers: KeyModifiers::default(),
    }
}

fn type_text(tree: &mut WidgetTree, id: WidgetId, text: &str) {
    for c in text.chars() {
        assert!(tree.invoke_on_key(id, &key_char(c)), "se consume '{c}'");
    }
}

fn enter_snapshot(snapshot: &TextEditSnapshot) -> (String, usize) {
    (snapshot.text.clone(), snapshot.caret)
}

#[test]
fn text_area_handle_commit_newline_enters_with_confirmed_snapshot() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let enters = Rc::new(RefCell::new(Vec::new()));
    let enter_sink = Rc::clone(&enters);
    let area = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .on_enter(move |_tree, snapshot| {
                enter_sink.borrow_mut().push(enter_snapshot(snapshot));
                true
            })
            .mount()
            .expect("montaje válido")
    };
    area.focus(&mut tree);
    type_text(&mut tree, area.id(), "hola");

    assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit("\n".to_string())));

    assert_eq!(*enters.borrow(), vec![("hola".to_string(), 4)]);
    assert_eq!(area.value(&tree), "hola", "el interceptor consume el salto");
    scope.dismount(&mut tree);
}

#[test]
fn text_area_tree_commit_after_empty_preedit_is_enter() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let enters = Rc::new(RefCell::new(Vec::new()));
    let enter_sink = Rc::clone(&enters);
    let area = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .on_enter(move |_tree, snapshot| {
                enter_sink.borrow_mut().push(enter_snapshot(snapshot));
                true
            })
            .mount()
            .expect("montaje válido")
    };
    area.focus(&mut tree);
    type_text(&mut tree, area.id(), "hola");

    assert!(tree.dispatch_ime(&ImeEvent::Preedit {
        text: "x".to_string(),
        cursor: Some((0, 1)),
    }));
    assert!(
        enters.borrow().is_empty(),
        "Preedit nunca se interpreta como Enter"
    );
    assert!(tree.dispatch_ime(&ImeEvent::Preedit {
        text: String::new(),
        cursor: None,
    }));
    assert!(tree.dispatch_ime(&ImeEvent::Commit("\n".to_string())));

    assert_eq!(*enters.borrow(), vec![("hola".to_string(), 4)]);
    assert_eq!(area.value(&tree), "hola");
    scope.dismount(&mut tree);
}

#[test]
fn text_area_commit_prefix_then_terminal_newline_falls_back_when_not_consumed() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let enters = Rc::new(RefCell::new(Vec::new()));
    let enter_sink = Rc::clone(&enters);
    let area = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .on_enter(move |_tree, snapshot| {
                enter_sink.borrow_mut().push(enter_snapshot(snapshot));
                false
            })
            .mount()
            .expect("montaje válido")
    };
    area.focus(&mut tree);
    type_text(&mut tree, area.id(), "hola");

    assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit(" mundo\n".to_string()),));

    assert_eq!(*enters.borrow(), vec![("hola mundo".to_string(), 10)]);
    assert_eq!(area.value(&tree), "hola mundo\n");
    scope.dismount(&mut tree);
}

#[test]
fn text_area_commit_newline_without_interceptor_inserts_line_break() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let area = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area().mount().expect("montaje válido")
    };
    area.focus(&mut tree);
    type_text(&mut tree, area.id(), "hola");

    assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit("\n".to_string())));

    assert_eq!(area.value(&tree), "hola\n");
    scope.dismount(&mut tree);
}

#[test]
fn text_field_commit_newline_uses_interceptor_before_submit() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let enters = Rc::new(RefCell::new(Vec::new()));
    let submits = Rc::new(RefCell::new(Vec::<String>::new()));
    let enter_sink = Rc::clone(&enters);
    let submit_sink = Rc::clone(&submits);
    let mut field = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .on_enter(move |_tree, snapshot| {
                enter_sink.borrow_mut().push(enter_snapshot(snapshot));
                true
            })
            .on_submit(move |text| submit_sink.borrow_mut().push(text.to_string()))
            .mount()
            .expect("montaje válido")
    };
    field.focus(&mut tree);
    type_text(&mut tree, field.id(), "hola");

    assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("\n".to_string())));

    assert_eq!(*enters.borrow(), vec![("hola".to_string(), 4)]);
    assert!(
        submits.borrow().is_empty(),
        "un interceptor true precede submit"
    );
    assert_eq!(field.value(&tree), "hola");
    scope.dismount(&mut tree);
}

#[test]
fn text_field_commit_newline_confirms_active_preedit_before_interceptor() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let enters = Rc::new(RefCell::new(Vec::new()));
    let enter_sink = Rc::clone(&enters);
    let mut field = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .on_enter(move |_tree, snapshot| {
                enter_sink.borrow_mut().push(enter_snapshot(snapshot));
                true
            })
            .mount()
            .expect("montaje válido")
    };
    field.focus(&mut tree);
    type_text(&mut tree, field.id(), "hola");

    assert!(field.handle_ime_event(
        &mut tree,
        &ImeEvent::Preedit {
            text: "に".to_string(),
            cursor: Some((0, "に".len())),
        },
    ));
    assert!(
        enters.borrow().is_empty(),
        "Preedit no dispara el interceptor"
    );
    assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("\n".to_string())));

    assert_eq!(*enters.borrow(), vec![("holaに".to_string(), 5)]);
    assert_eq!(field.value(&tree), "holaに");
    scope.dismount(&mut tree);
}

#[test]
fn text_field_commit_suffix_false_interceptor_submits_confirmed_prefix() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let enters = Rc::new(RefCell::new(Vec::new()));
    let submits = Rc::new(RefCell::new(Vec::<String>::new()));
    let enter_sink = Rc::clone(&enters);
    let submit_sink = Rc::clone(&submits);
    let mut field = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .on_enter(move |_tree, snapshot| {
                enter_sink.borrow_mut().push(enter_snapshot(snapshot));
                false
            })
            .on_submit(move |text| submit_sink.borrow_mut().push(text.to_string()))
            .mount()
            .expect("montaje válido")
    };
    field.focus(&mut tree);
    type_text(&mut tree, field.id(), "hola");

    assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit(" mundo\r\n".to_string()),));

    assert_eq!(*enters.borrow(), vec![("hola mundo".to_string(), 10)]);
    assert_eq!(*submits.borrow(), vec!["hola mundo"]);
    assert_eq!(field.value(&tree), "hola mundo");
    scope.dismount(&mut tree);
}

#[test]
fn text_field_commit_newline_without_interceptor_submits_like_enter() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let submits = Rc::new(RefCell::new(Vec::<String>::new()));
    let submit_sink = Rc::clone(&submits);
    let mut field = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .on_submit(move |text| submit_sink.borrow_mut().push(text.to_string()))
            .mount()
            .expect("montaje válido")
    };
    field.focus(&mut tree);
    type_text(&mut tree, field.id(), "hola");

    assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("\n".to_string())));

    assert_eq!(*submits.borrow(), vec!["hola"]);
    assert_eq!(
        field.value(&tree),
        "hola",
        "Enter single-line no inserta salto"
    );
    scope.dismount(&mut tree);
}
