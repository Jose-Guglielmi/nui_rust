#![allow(missing_docs)]

use accesskit::{Action, NodeId, Role, Toggled};
use engine::semantics::{
    SemanticInfo, SemanticRole, SemanticStore, empty_tree_update, project_semantics,
};
use engine::taffy::prelude::Style;
use engine::tree::{Paint, WidgetTree};
use std::cell::Cell;
use std::rc::Rc;

#[test]
fn initial_tree_is_complete_before_and_after_frames() {
    // Android installs its adapter before the first rendered frame. Even an
    // empty app must supply an initial root and a focus node.
    let mut consumer = accesskit_consumer::Tree::new(empty_tree_update(), false);
    let mut tree = WidgetTree::new();
    let mut store = SemanticStore::new();

    for frame in 0..4 {
        if frame == 1 {
            let root = tree.create_widget(None, Style::default(), Paint::None);
            let button = tree.create_widget(Some(root), Style::default(), Paint::None);
            store.set_semantic(button, SemanticInfo::new(SemanticRole::Button, "Continue"));
        }
        let initial_or_reactivation = project_semantics(&tree, &store);
        assert!(initial_or_reactivation.tree.is_some());
        assert!(
            initial_or_reactivation
                .nodes
                .iter()
                .any(|(id, _)| *id == initial_or_reactivation.focus)
        );
        consumer = accesskit_consumer::Tree::new(initial_or_reactivation, false);
    }
    drop(consumer);
}

#[test]
fn projects_accessible_controls_and_resolves_live_nodes() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let button = tree.create_widget(Some(root), Style::default(), Paint::None);
    let checkbox = tree.create_widget(Some(root), Style::default(), Paint::None);
    let field = tree.create_widget(Some(root), Style::default(), Paint::None);
    let mut store = SemanticStore::new();
    store.set_semantic(button, SemanticInfo::new(SemanticRole::Button, "Save"));
    store.set_semantic(
        checkbox,
        SemanticInfo::new(SemanticRole::Checkbox, "Remember").with_checked(true),
    );
    store.set_semantic(
        field,
        SemanticInfo::new(SemanticRole::TextField, "Email")
            .with_value("a@example.test")
            .with_description("name@example.com"),
    );
    let update = project_semantics(&tree, &store);

    let button_node = &update
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Save"))
        .unwrap()
        .1;
    assert_eq!(button_node.role(), Role::Button);
    assert!(button_node.supports_action(Action::Click));
    assert!(button_node.supports_action(Action::Focus));
    let check_node = &update
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Remember"))
        .unwrap()
        .1;
    assert_eq!(check_node.role(), Role::CheckBox);
    assert!(check_node.supports_action(Action::Click));
    assert!(check_node.supports_action(Action::Focus));
    assert_eq!(check_node.toggled(), Some(Toggled::True));
    let field_node = &update
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Email"))
        .unwrap()
        .1;
    assert_eq!(field_node.role(), Role::TextInput);
    assert_eq!(field_node.value(), Some("a@example.test"));
    assert_eq!(field_node.description(), Some("name@example.com"));
    assert!(field_node.supports_action(Action::Focus));
    assert!(field_node.supports_action(Action::SetValue));

    let node_id = store.node_id(button).unwrap();
    assert_eq!(store.widget_id(node_id, &tree), Some(button));
    let calls = Rc::new(Cell::new(0));
    let calls_in_handler = Rc::clone(&calls);
    tree.set_on_click(
        button,
        Box::new(move |_, _| calls_in_handler.set(calls_in_handler.get() + 1)),
    );
    assert!(store.route_action(&mut tree, node_id, Action::Click));
    assert_eq!(calls.get(), 1);
    tree.remove(button);
    assert!(store.widget_id(node_id, &tree).is_none());
    assert!(!store.route_action(&mut tree, node_id, Action::Click));
    let after = project_semantics(&tree, &store);
    assert!(after.nodes.iter().all(|(_, n)| n.label() != Some("Save")));
}

#[test]
fn static_text_projects_native_text_and_button_click_action() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let text = tree.create_widget(
        Some(root),
        Style::default(),
        Paint::Text {
            content: "Hello AccessKit".into(),
            font_size: 16.0,
            color: [0.0; 4],
            family: None,
            weight: None,
        },
    );
    let button = tree.create_widget(Some(root), Style::default(), Paint::None);
    let mut store = SemanticStore::new();
    store.set_semantic(
        text,
        SemanticInfo::new(SemanticRole::Text, "").with_dynamic_label(true),
    );
    store.set_semantic(button, SemanticInfo::new(SemanticRole::Button, "Run"));

    let update = project_semantics(&tree, &store);
    let text_node = update
        .nodes
        .iter()
        .find(|(_, node)| node.value() == Some("Hello AccessKit"))
        .map(|(_, node)| node)
        .expect("text value for Android contentDescription");
    // Label + value: accesskit_android lo publica como contentDescription
    // (su filtro descarta GenericContainer hoja; verificado en emulador).
    assert_eq!(text_node.role(), Role::Label);
    assert_eq!(text_node.label(), Some("Hello AccessKit"));
    let button_node = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Run"))
        .map(|(_, node)| node)
        .expect("button semantic node");
    assert_eq!(button_node.role(), Role::Button);
    assert!(button_node.supports_action(Action::Click));

    // The exact consumer used by accesskit_android accepts the same tree, and
    // its clickability contract is supports_action(Action::Click).
    let consumer = accesskit_consumer::Tree::new(update, false);
    let consumer_button = consumer.state().root().children().last().unwrap();
    assert!(consumer_button.is_clickable(&|_| accesskit_consumer::FilterResult::Include));
}

#[test]
fn accessibility_set_value_uses_the_control_change_dispatcher() {
    let mut tree = WidgetTree::new();
    let field = tree.create_widget(None, Style::default(), Paint::None);
    let value = Rc::new(std::cell::RefCell::new(String::new()));
    let observed = Rc::clone(&value);
    tree.add_change_listener(
        field,
        Box::new(move |_, _, text| *observed.borrow_mut() = text.to_owned()),
    );
    let mut store = SemanticStore::new();
    store.set_semantic(field, SemanticInfo::new(SemanticRole::TextField, "Field"));
    let node = store.node_id(field).unwrap();
    assert!(store.route_action_with_value(&mut tree, node, Action::SetValue, Some("updated"),));
    assert_eq!(&*value.borrow(), "updated");
}

#[test]
fn node_identity_is_stable_when_metadata_changes_and_unknown_is_ignored() {
    let mut tree = WidgetTree::new();
    let id = tree.create_widget(None, Style::default(), Paint::None);
    let mut store = SemanticStore::new();
    store.set_semantic(id, SemanticInfo::new(SemanticRole::Text, "Old"));
    let node = store.node_id(id).unwrap();
    store.set_semantic(id, SemanticInfo::new(SemanticRole::Text, "New"));
    assert_eq!(store.node_id(id), Some(node));
    assert!(store.widget_id(NodeId(999_999), &tree).is_none());
    let update = project_semantics(&tree, &store);
    assert!(update.nodes.iter().any(|(_, n)| n.label() == Some("New")));
}

#[test]
fn open_modal_hides_background_and_keeps_accessibility_focus_inside() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let background = tree.create_widget(Some(root), Style::default(), Paint::None);
    let overlay = tree.create_widget(Some(root), Style::default(), Paint::None);
    let dialog = tree.create_widget(Some(overlay), Style::default(), Paint::None);
    let field = tree.create_widget(Some(dialog), Style::default(), Paint::None);
    tree.set_focus(Some(background));

    let mut store = SemanticStore::new();
    store.set_semantic(
        background,
        SemanticInfo::new(SemanticRole::Button, "Background"),
    );
    store.set_semantic(
        dialog,
        SemanticInfo::new(SemanticRole::Dialog, "Confirm").with_modal(true),
    );
    store.set_semantic(field, SemanticInfo::new(SemanticRole::TextField, "Name"));

    let update = project_semantics(&tree, &store);
    assert!(
        update
            .nodes
            .iter()
            .all(|(_, node)| node.label() != Some("Background"))
    );
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Confirm"))
    );
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Name"))
    );
    assert_eq!(update.focus, store.node_id(dialog).unwrap());
}
