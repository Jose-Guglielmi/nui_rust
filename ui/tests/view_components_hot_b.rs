//! Cobertura del diff y apply hot para los nuevos kinds de `view!`.
#![cfg(debug_assertions)]

use std::{cell::Cell, rc::Rc};

use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{ContextStore, Scope, UiContext};

struct Model {
    text: Signal<String>,
    checked: Signal<bool>,
    actions: Cell<u32>,
}

impl Model {
    fn changed(&self) {
        self.actions.set(self.actions.get() + 1);
    }
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn contains_text(tree: &WidgetTree, id: WidgetId, text: &str) -> bool {
    if matches!(tree.paint(id), Paint::Text { content, .. } if content == text) {
        return true;
    }
    tree.children(id)
        .iter()
        .any(|child| contains_text(tree, *child, text))
}

#[test]
fn apply_hot_actualiza_props_y_agrega_text_field_sin_bind() {
    let model = Rc::new(Model {
        text: Signal::new("A".into()),
        checked: Signal::new(false),
        actions: Cell::new(0),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .unwrap()
            .with_context_store(&store);
        let _view = ui::view!(cx => Column {
            key: "root", width: 200, align: "start",
            TextField { key: "field", text: bind(model.text), placeholder: "Antes" }
            Checkbox { key: "check", label: "Anterior", checked: bind(model.checked), on_change: action(model.changed) }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    if let ui::hot::EditorHandle::TextField(handle) =
        ui::hot::editor_handle_for_test(&view_id, "field").unwrap()
    {
        handle.borrow_mut().set_value(&mut tree, "");
    }
    let updated = r##"Column { key="root" width=320 align="center" TextField { key="field" text=bind(model.text) placeholder="Después" } Checkbox { key="check" label="Nuevo" checked=bind(model.checked) on_change=action(model.changed) } TextField { key="added" text="sin bind" placeholder="Nuevo campo" } TextField { key="added-bound" text=bind(model.text) placeholder="Vinculado" } Checkbox { key="added-check" label="Local" } Checkbox { key="bound-check" label="Vinculado" checked=bind(model.checked) on_change=action(model.changed) } }"##;
    let report = ui::hot::apply(&mut tree, &view_id, updated).unwrap();
    assert_eq!(report.added, 4);
    let column = tree.children(root)[0];
    assert_eq!(
        tree.style(column).size.width,
        engine::taffy::Dimension::length(320.0)
    );
    assert_eq!(
        tree.style(column).align_items,
        engine::taffy::AlignItems::CENTER
    );
    assert_eq!(tree.children(column).len(), 6);
    assert!(contains_text(&tree, column, "Después"));
    assert!(contains_text(&tree, column, "Nuevo"));
    let _added =
        ui::hot::editor_handle_for_test(&view_id, "added").expect("TextField agregado sin bind");
    model.text.set("hot-bound".into());
    let runtime = engine::state::runtime::StateRuntime::new();
    assert!(engine::state::binding::drain_ui(&runtime, &mut tree));
    let ui::hot::EditorHandle::TextField(bound) =
        ui::hot::editor_handle_for_test(&view_id, "added-bound").unwrap()
    else {
        panic!("TextField bound agregado")
    };
    assert_eq!(bound.borrow().value(&tree), "hot-bound");
    let added_checkbox = ui::hot::checkbox_handle_for_test(&view_id, "bound-check").unwrap();
    added_checkbox.borrow_mut().toggle();
    assert!(model.checked.get());
    assert_eq!(model.actions.get(), 1);
    let id = ui::hot::editor_handle_for_test(&view_id, "field").unwrap();
    if let ui::hot::EditorHandle::TextField(handle) = id {
        assert!(tree.contains(handle.borrow().id()));
    } else {
        panic!("se esperaba TextField");
    }
}

#[test]
fn hot_add_editores_sin_store_admite_texto_opcional_y_bind() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let value = Signal::new("vinculado".to_owned());
    let view = {
        let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
        let _view = ui::view!(cx => Column {
            key: "root",
            Text { key: "source", text: bind(value) }
            TextField { key: "bound", text: bind(value) }
        });
        ui::hot::last_registered_view_id().unwrap()
    };
    let updated = r##"Column { key="root" TextField { key="empty" } TextArea { key="literal" text="local" } TextField { key="bound" text=bind(value) } Checkbox { key="check" label="ok" color=#FFFFFF } }"##;
    ui::hot::apply(&mut tree, &view, updated).expect("hot add sin store");
    let ui::hot::EditorHandle::TextField(empty) =
        ui::hot::editor_handle_for_test(&view, "empty").unwrap()
    else {
        panic!("TextField")
    };
    let ui::hot::EditorHandle::TextArea(literal) =
        ui::hot::editor_handle_for_test(&view, "literal").unwrap()
    else {
        panic!("TextArea")
    };
    let ui::hot::EditorHandle::TextField(bound) =
        ui::hot::editor_handle_for_test(&view, "bound").unwrap()
    else {
        panic!("TextField")
    };
    assert_eq!(empty.borrow().value(&tree), "");
    assert_eq!(literal.borrow().value(&tree), "local");
    bound.borrow_mut().set_value(&mut tree, "editado");
    assert_eq!(value.get(), "editado");
    let mut scope = scope;
    scope.dismount(&mut tree);
}
