#![allow(missing_docs)]

use engine::{
    semantics::{SemanticRole, SemanticsHandle, project_semantics},
    state::Signal,
    taffy::Style,
    tree::{Paint, WidgetTree},
};
use ui::{ContextStore, Scope, UiContext};

#[test]
fn compiled_view_publishes_semantics_and_accessible_label_overrides() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let semantics = SemanticsHandle::new();
    let context = ContextStore::new();
    context.provide(semantics.clone());
    let checked = Signal::new(true);

    let ids;
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&context);
        let column = ui::view!(ui => Column {
            key: "root",
            Text { key: "text", text: "Visible text", a11y_label: "Spoken text" }
            Button { key: "button", text: "Save", a11y_label: "Save document" }
            Checkbox { key: "check", label: "Remember", checked: bind(checked) }
            TextField { key: "field", placeholder: "Name", text: "Ada", a11y_label: "Full name" }
            TextArea { key: "area", placeholder: "Notes", text: "Line one" }
            Image { key: "image", src: "missing.png", alt: "A landscape" }
            Image { key: "decoration", src: "missing.png" }
        });
        ids = tree.children(column).to_vec();
    }

    semantics.with_store(|store| {
        let text = store.semantic(ids[0]).unwrap();
        assert_eq!(text.role, SemanticRole::Text);
        assert_eq!(text.label, "Spoken text");

        let button = store.semantic(ids[1]).unwrap();
        assert_eq!(button.role, SemanticRole::Button);
        assert_eq!(button.label, "Save document");

        let checkbox = store.semantic(ids[2]).unwrap();
        assert_eq!(checkbox.role, SemanticRole::Checkbox);
        assert_eq!(checkbox.label, "Remember");
        assert_eq!(checkbox.checked, Some(true));

        let field = store.semantic(ids[3]).unwrap();
        assert_eq!(field.role, SemanticRole::TextField);
        assert_eq!(field.label, "Full name");
        assert_eq!(field.value.as_deref(), Some("Ada"));

        let area = store.semantic(ids[4]).unwrap();
        assert_eq!(area.role, SemanticRole::TextField);
        assert_eq!(area.value.as_deref(), Some("Line one"));

        let image = store.semantic(ids[5]).unwrap();
        assert_eq!(image.role, SemanticRole::Image);
        assert_eq!(image.label, "A landscape");
        assert!(store.semantic(ids[6]).is_none());
    });

    let projected = semantics.with_store(|store| project_semantics(&tree, store));
    let projected_text = projected
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Spoken text"))
        .expect("texto con nombre accesible explícito");
    assert_eq!(projected_text.1.value(), Some("Visible text"));
    assert!(
        projected
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Save document")),
        "botón montado por view! se proyecta desde la ruta semántica compartida"
    );

    scope.dismount(&mut tree);
}

#[test]
fn text_builder_publishes_dynamic_label_semantics() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let semantics = SemanticsHandle::new();
    let context = ContextStore::new();
    context.provide(semantics.clone());
    let text;
    {
        let mut ui = UiContext::new(&mut tree, &scope, root)
            .unwrap()
            .with_context_store(&context);
        text = ui.text("Fixed component").mount();
    }

    let first = semantics.with_store(|store| project_semantics(&tree, store));
    let first_node = first
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Fixed component"))
        .expect("TextBuilder queda expuesto como Label");
    assert_eq!(first_node.1.label(), Some("Fixed component"));
    assert_eq!(first_node.1.value(), Some("Fixed component"));
    assert_eq!(
        semantics.with_store(|store| store.semantic(text.id()).unwrap().role),
        SemanticRole::Text
    );

    text.set_text(&mut tree, "Updated component");
    let updated = semantics.with_store(|store| project_semantics(&tree, store));
    assert!(
        updated
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Updated component"))
    );
    scope.dismount(&mut tree);
}

#[test]
fn accessible_set_value_uses_editor_change_and_signal_binding() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let semantics = SemanticsHandle::new();
    let context = ContextStore::new();
    context.provide(semantics.clone());
    let value = Signal::new("initial".to_owned());
    let field;
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&context);
        field = ui::view!(ui => TextField {
            key: "field", text: bind(value), placeholder: "Name"
        });
    }

    let applied = semantics.with_store(|store| {
        ui::hot::dispatch_accessible_set_value(&mut tree, store, field, "Grace")
    });
    assert!(applied);
    assert_eq!(value.get(), "Grace");
    assert!(matches!(
        semantics.with_store(|store| store.semantic(field).unwrap().role),
        SemanticRole::TextField
    ));
    scope.dismount(&mut tree);
}

#[test]
fn image_alt_and_a11y_label_round_trip_through_view_ir() {
    let parsed = ui_view::decode(
        r#"Image { key="photo" src="photo.png" alt="Lake" a11y_label="Quiet lake" }"#,
    )
    .unwrap();
    let encoded = ui_view::encode(&parsed);
    let decoded = ui_view::decode(&encoded).unwrap();
    assert_eq!(decoded, parsed);
}

#[cfg(debug_assertions)]
#[test]
fn column_y_row_exponen_y_actualizan_a11y_label_en_hot_reload() {
    let mut tree = WidgetTree::new();
    let parent = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let semantics = SemanticsHandle::new();
    let context = ContextStore::new();
    context.provide(semantics.clone());
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui.set_context_store(&context);
        let _ = ui::view!(ui => Column {
            key: "a11y-root",
            a11y_label: "Panel inicial",
            Row {
                key: "a11y-row",
                a11y_label: "Fila inicial",
                Text { key: "content", text: "Contenido" }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let root = tree.children(parent)[0];
    let row = tree.children(root)[0];
    semantics.with_store(|store| {
        assert_eq!(store.semantic(root).unwrap().role, SemanticRole::Container);
        assert_eq!(store.semantic(root).unwrap().label, "Panel inicial");
        assert_eq!(store.semantic(row).unwrap().role, SemanticRole::Container);
        assert_eq!(store.semantic(row).unwrap().label, "Fila inicial");
    });

    let changed = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "a11y-root", a11y_label: "Panel actualizado"
                Row { key: "a11y-row", a11y_label: "Fila actualizada"
                    Text { key: "content", text: "Contenido" }
                }
            }"#
            .parse()
            .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(&mut tree, &view_id, &changed).unwrap();
    semantics.with_store(|store| {
        assert_eq!(store.semantic(root).unwrap().label, "Panel actualizado");
        assert_eq!(store.semantic(row).unwrap().label, "Fila actualizada");
    });
    scope.dismount(&mut tree);
}

#[test]
fn runner_publication_tracks_a_bound_text_signal_after_drain() {
    let value = Signal::new("before".to_owned());
    let mut config = ui::app::config(ui::app::App::new("a11y").root({
        let value = value.clone();
        move |ui| {
            let _ = ui::view!(ui => Text { key: "label", text: bind(value) });
        }
    }));
    let semantics = config.semantics.as_ref().unwrap().clone();
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let runtime = engine::state::runtime::StateRuntime::new();
    let initial = semantics.publish_tree(&tree);
    assert!(initial.tree.is_some());
    value.set("after".to_owned());
    assert!(engine::state::binding::drain_ui(&runtime, &mut tree));
    let update = semantics.publish_tree(&tree);
    assert!(
        update.tree.is_none(),
        "los frames siguientes son incrementales"
    );
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("after"))
    );
    assert!(
        semantics
            .latest_update()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("after"))
    );
}
