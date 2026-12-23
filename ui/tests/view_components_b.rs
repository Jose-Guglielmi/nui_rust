//! Paridad de componentes de la macro declarativa y montaje explícito.
#![cfg(debug_assertions)]

use std::cell::Cell;
use std::rc::Rc;

use engine::state::Signal;
use engine::state::{binding::drain_ui, runtime::StateRuntime};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::controls::checkbox::mount_checkbox_controlled;
use ui::{ContextStore, Scope, UiContext};

struct Model {
    name: Signal<String>,
    notes: Signal<String>,
    checked: Signal<bool>,
    actions: Cell<u32>,
}

impl Model {
    fn new() -> Self {
        Self {
            name: Signal::new("Ada".into()),
            notes: Signal::new("Nota".into()),
            checked: Signal::new(false),
            actions: Cell::new(0),
        }
    }
    fn changed(&self) {
        self.actions.set(self.actions.get() + 1);
    }
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn snapshot(tree: &WidgetTree, id: WidgetId, out: &mut Vec<String>) {
    out.push(format!("{:?}|{:?}", tree.paint(id), tree.style(id)));
    for child in tree.children(id) {
        snapshot(tree, *child, out);
    }
}

#[test]
fn nuevos_componentes_view_y_montaje_manual_coinciden() {
    let model = Rc::new(Model::new());
    let mut macro_tree = WidgetTree::new();
    let macro_root = root(&mut macro_tree);
    let macro_scope = Scope::new();
    let store = ContextStore::new();
    let name_signal = model.name.clone();
    let notes_signal = model.notes.clone();
    let checked_signal = model.checked.clone();
    let action_model = model.clone();
    {
        let mut cx = UiContext::new(&mut macro_tree, &macro_scope, macro_root)
            .unwrap()
            .with_context_store(&store);
        let _view = ui::view!(cx => Column {
            key: "root", width: 320, height: "auto", align: "center", justify: "between",
            Text { key: "title", text: "Título", weight: "bold" }
            TextField { key: "name", text: bind(name_signal), placeholder: "Nombre" }
            TextArea { key: "notes", text: bind(notes_signal), placeholder: "Notas" }
            Checkbox { key: "check", label: "Aceptar", checked: bind(checked_signal), on_change: action(action_model.changed) }
        });
    }

    let mut hand_tree = WidgetTree::new();
    let hand_root = root(&mut hand_tree);
    let hand_scope = Scope::new();
    {
        let mut cx = UiContext::new(&mut hand_tree, &hand_scope, hand_root)
            .unwrap()
            .with_context_store(&store);
        let _ = cx
            .column()
            .width(320.0)
            .align_center()
            .justify_between()
            .children(|cx| {
                let _ = cx.text("Título").bold().mount();
                let name = model.name.get();
                let name_signal = model.name.clone();
                let _ = cx
                    .text_field()
                    .fill_width()
                    .value(name)
                    .placeholder("Nombre")
                    .on_change_with_tree(move |_, value| {
                        name_signal.set(value.to_owned());
                    })
                    .mount()
                    .unwrap();
                let notes = model.notes.get();
                let notes_signal = model.notes.clone();
                let _ = cx
                    .text_area()
                    .fill_width()
                    .value(notes)
                    .placeholder("Notas")
                    .on_change_with_tree(move |_, value| {
                        notes_signal.set(value.to_owned());
                    })
                    .mount()
                    .unwrap();
                let scope = cx.scope().clone();
                let parent = Some(cx.parent());
                let destination = model.clone();
                let _checkbox = mount_checkbox_controlled(
                    cx.tree_mut(),
                    &scope,
                    &store,
                    parent,
                    "Aceptar",
                    &model.checked,
                    Some(Box::new(move |_| destination.changed())),
                );
            });
    }

    let mut a = Vec::new();
    let mut b = Vec::new();
    snapshot(&macro_tree, macro_root, &mut a);
    snapshot(&hand_tree, hand_root, &mut b);
    assert_eq!(a, b);

    let view_id = ui::hot::last_registered_view_id().unwrap();
    let ui::hot::EditorHandle::TextField(field) =
        ui::hot::editor_handle_for_test(&view_id, "name").unwrap()
    else {
        panic!("TextField registrado")
    };
    field.borrow_mut().set_value(&mut macro_tree, "Grace");
    assert_eq!(model.name.get(), "Grace");
    field.borrow().set_caret(&mut macro_tree, 2);
    let caret_before_drain = field.borrow().caret();
    let runtime = StateRuntime::new();
    let _ = drain_ui(&runtime, &mut macro_tree);
    assert_eq!(
        field.borrow().caret(),
        caret_before_drain,
        "eco no mueve caret"
    );
    model.name.set("Externo".into());
    assert!(drain_ui(&runtime, &mut macro_tree));
    assert_eq!(field.borrow().value(&macro_tree), "Externo");
    let ui::hot::EditorHandle::TextArea(area) =
        ui::hot::editor_handle_for_test(&view_id, "notes").unwrap()
    else {
        panic!("TextArea registrado")
    };
    area.borrow_mut()
        .set_value(&mut macro_tree, "Multilínea\nactualizada");
    assert_eq!(model.notes.get(), "Multilínea\nactualizada");
    model.notes.set("Actualización externa".into());
    assert!(drain_ui(&runtime, &mut macro_tree));
    assert_eq!(area.borrow().value(&macro_tree), "Actualización externa");
    let checkbox = ui::hot::checkbox_handle_for_test(&view_id, "check").unwrap();
    checkbox.borrow_mut().toggle();
    assert!(model.checked.get());
    assert_eq!(model.actions.get(), 1);
    let tree_id = macro_tree.id();
    assert_eq!(ui::hot::live_editor_count_for_test(tree_id), 2);
    let mut macro_scope = macro_scope;
    macro_scope.dismount(&mut macro_tree);
    assert_eq!(ui::hot::live_editor_count_for_test(tree_id), 0);
}

#[test]
fn view_editores_sin_store_text_opcional_y_ancho_restringido() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    {
        let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
        let _view = ui::view!(cx => Column {
            key: "card", width: 320, padding: 20, background: "#202838",
            TextField { key: "field" }
            TextArea { key: "area", text: "inicial", height: 90 }
            Checkbox { key: "check", label: "Contraste", color: "#FFFFFF" }
        });
    }
    assert!(tree.compute_layout(
        root,
        engine::taffy::Size {
            width: 500.0,
            height: 400.0
        }
    ));
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let field_id = ui::hot::editor_handle_for_test(&view_id, "field").unwrap();
    let area_id = ui::hot::editor_handle_for_test(&view_id, "area").unwrap();
    let ui::hot::EditorHandle::TextField(field) = field_id else {
        panic!("TextField")
    };
    let ui::hot::EditorHandle::TextArea(area) = area_id else {
        panic!("TextArea")
    };
    assert_eq!(field.borrow().value(&tree), "");
    assert_eq!(area.borrow().value(&tree), "inicial");
    let interior_width = tree.layout(tree.children(root)[0]).unwrap().size.width - 40.0;
    assert!(tree.layout(field.borrow().id()).unwrap().size.width <= interior_width + 0.1);
    assert!(tree.layout(area.borrow().id()).unwrap().size.width <= interior_width + 0.1);
    let mut scope = scope;
    scope.dismount(&mut tree);
}

#[test]
fn editor_en_row_crece_sin_desbordar_y_hot_add_respeta_el_flex() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let view = {
        let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
        let _view = ui::view!(cx => Column {
            key: "card", width: 360, padding: 20,
            Row { key: "actions", gap: 8,
                TextField { key: "field" }
                Button { key: "button", text: "Guardar" }
            }
        });
        ui::hot::last_registered_view_id().unwrap()
    };

    assert!(tree.compute_layout(
        root,
        engine::taffy::Size {
            width: 500.0,
            height: 200.0,
        },
    ));
    let column = tree.children(root)[0];
    let button = ui::hot::button_handle_for_test(&view, "button").unwrap();
    let button_id = button.borrow().id();
    let field = ui::hot::editor_handle_for_test(&view, "field").unwrap();
    let ui::hot::EditorHandle::TextField(field) = field else {
        panic!("TextField");
    };
    let field_id = field.borrow().id();
    let card_layout = tree.layout(column).unwrap();
    let button_layout = tree.layout(button_id).unwrap();
    let field_layout = tree.layout(field_id).unwrap();
    assert!(field_layout.size.width > 0.0);
    assert!(
        button_layout.location.x + button_layout.size.width
            <= card_layout.location.x + card_layout.size.width - 20.0 + 0.1,
        "button right edge must remain inside the card's padded content"
    );

    let updated = r#"Column { key="card" width=360 padding=20 Row { key="actions" gap=8 TextField { key="field" } Button { key="button" text="Guardar" } TextField { key="hot" } } }"#;
    ui::hot::apply(&mut tree, &view, updated).expect("hot add in Row");
    assert!(tree.compute_layout(
        root,
        engine::taffy::Size {
            width: 500.0,
            height: 200.0,
        },
    ));
    let hot = ui::hot::editor_handle_for_test(&view, "hot").unwrap();
    let ui::hot::EditorHandle::TextField(hot) = hot else {
        panic!("TextField hot");
    };
    let hot_layout = tree.layout(hot.borrow().id()).unwrap();
    assert!(hot_layout.size.width > 0.0);
    assert_eq!(tree.style(hot.borrow().id()).flex_grow, 1.0);
    assert_eq!(tree.style(hot.borrow().id()).flex_shrink, 1.0);
    assert_eq!(
        tree.style(hot.borrow().id()).min_size.width,
        engine::taffy::prelude::length(0.0)
    );
    let mut scope = scope;
    scope.dismount(&mut tree);
}
