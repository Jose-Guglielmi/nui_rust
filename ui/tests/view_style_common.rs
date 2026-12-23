//! Estilos comunes de `view!`: montaje, hot reload y preservación de controles.

#[cfg(debug_assertions)]
use engine::state::Signal;
use engine::taffy::{LengthPercentageAuto, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

fn host(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

#[cfg(debug_assertions)]
fn encoded(source: &str) -> String {
    let tokens = source.parse().expect("tokens");
    ui_view::encode(&ui_view::parse_view(tokens).expect("IR válida"))
}

#[test]
fn common_prop_groups_parse_and_missing_editor_primitives_fail_loudly() {
    let accepted = [
        r##"Column { key: "a", background: "#112233", border: 1, border_color: "#445566", opacity: 0.5, align_self: "center", wrap: "wrap" }"##,
        r##"Row { key: "b", margin: 2, min_width: 10, max_width: "100%", min_height: 4, max_height: "auto" }"##,
        r##"Text { key: "c", text: "x", font_size: 18, weight: "bold", padding: 3 }"##,
        r##"Button { key: "d", text: "x", opacity: 0.8, border: 1 }"##,
        r##"TextField { key: "e", placeholder_color: "#8899AA" }"##,
        r##"TextArea { key: "f", placeholder: "hint" }"##,
        r##"Checkbox { key: "g", label: "x", check_color: "#010203" }"##,
    ];
    for source in accepted {
        assert!(
            ui_view::parse_view(source.parse().unwrap()).is_ok(),
            "{source}"
        );
    }
    for source in [
        r##"TextField { key: "e", caret_color: "#010203" }"##,
        r##"TextArea { key: "f", focus_border_color: "#010203" }"##,
    ] {
        let error = ui_view::parse_view(source.parse().unwrap()).unwrap_err();
        assert!(error.to_string().contains("no soportada"), "{error}");
    }
}

#[test]
fn common_styles_are_applied_during_initial_mount() {
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Column {
            key: "box", margin: 7, opacity: 0.6, border: 2,
            background: "#112233",
            Text { key: "label", text: "hola", font_size: 20, color: "#ABCDEF", weight: "bold" }
        });
    }
    let column = tree.children(parent)[0];
    let text = tree.children(column)[0];
    assert_eq!(
        tree.style(column).margin.top,
        LengthPercentageAuto::length(7.0)
    );
    assert_eq!(tree.opacity(column), Some(0.6));
    assert_eq!(tree.border(column).unwrap().width, 2.0);
    assert!(matches!(tree.paint(column), Paint::Solid { .. }));
    assert!(matches!(
        tree.paint(text),
        Paint::Text {
            font_size: 20.0,
            weight: Some(700.0),
            ..
        }
    ));
    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
fn exercise_opacity(tree: &mut WidgetTree, view_id: &str, kind: &str, body: &str) {
    let id = tree.children(tree.root().unwrap())[0];
    let base = encoded(&format!("{kind} {{ key: \"node\", {body} }}"));
    let with_opacity = encoded(&format!("{kind} {{ key: \"node\", {body}, opacity: 0.4 }}"));
    ui::hot::apply(tree, view_id, &with_opacity).expect("agrega opacity");
    assert!(tree.contains(id));
    assert_eq!(tree.children(tree.root().unwrap())[0], id);
    assert_eq!(tree.opacity(id), Some(0.4));

    let changed = encoded(&format!("{kind} {{ key: \"node\", {body}, opacity: 0.7 }}"));
    ui::hot::apply(tree, view_id, &changed).expect("cambia opacity");
    assert_eq!(tree.opacity(id), Some(0.7));

    ui::hot::apply(tree, view_id, &base).expect("quita opacity");
    assert_eq!(tree.opacity(id), Some(1.0));
}

#[cfg(debug_assertions)]
#[test]
fn common_opacity_applies_changes_and_restores_for_every_kind() {
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Column { key: "node" });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    exercise_opacity(&mut tree, &view_id, "Column", "");
    scope.dismount(&mut tree);

    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Row { key: "node" });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    exercise_opacity(&mut tree, &view_id, "Row", "");
    scope.dismount(&mut tree);

    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Text { key: "node", text: "T" });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    exercise_opacity(&mut tree, &view_id, "Text", "text: \"T\"");
    scope.dismount(&mut tree);

    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Button { key: "node", text: "B" });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    exercise_opacity(&mut tree, &view_id, "Button", "text: \"B\"");
    scope.dismount(&mut tree);

    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => TextField { key: "node", text: "F" });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    exercise_opacity(&mut tree, &view_id, "TextField", "text: \"F\"");
    scope.dismount(&mut tree);

    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => TextArea { key: "node", text: "A" });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    exercise_opacity(&mut tree, &view_id, "TextArea", "text: \"A\"");
    scope.dismount(&mut tree);

    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Checkbox { key: "node", label: "C" });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    exercise_opacity(&mut tree, &view_id, "Checkbox", "label: \"C\"");
    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
#[test]
fn field_style_hot_update_preserves_text_selection_caret_and_focus() {
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
    let _ = ui::view!(ui => TextField { key: "editor", text: "abc" });
    drop(ui);
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let ui::hot::EditorHandle::TextField(field) =
        ui::hot::editor_handle_for_test(&view_id, "editor").unwrap()
    else {
        panic!("editor registrado");
    };
    field.borrow().set_selection(&mut tree, 1, 2);
    field.borrow_mut().focus(&mut tree);
    let focused = tree.focused();
    let old_id = field.borrow().id();
    let updated = encoded(
        r##"TextField { key: "editor", text: "abc", background: "#112233", border: 2, border_color: "#445566", margin: 6 }"##,
    );
    ui::hot::apply(&mut tree, &view_id, &updated).unwrap();
    assert_eq!(field.borrow().id(), old_id);
    assert_eq!(field.borrow().value(&tree), "abc");
    assert_eq!(field.borrow().selection(), Some((1, 2)));
    assert_eq!(field.borrow().caret(), 2);
    assert_eq!(tree.focused(), focused);
    assert_eq!(
        tree.style(old_id).margin.top,
        LengthPercentageAuto::length(6.0)
    );
    assert!(matches!(tree.paint(old_id), Paint::Solid { color } if color[0] > 0.0));
    assert_eq!(tree.border(old_id).unwrap().width, 2.0);
    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
fn mount_shared(ui: &mut UiContext<'_>) {
    let _ = ui::view!(ui => Text { key: "shared", text: "two" });
}

#[cfg(debug_assertions)]
#[test]
fn shared_component_instances_and_for_rows_all_receive_style_updates() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let first_parent = tree.create_widget(Some(root), Style::default(), Paint::None);
    let second_parent = tree.create_widget(Some(root), Style::default(), Paint::None);
    let mut first_scope = Scope::new();
    let mut second_scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &first_scope, first_parent).unwrap();
        mount_shared(&mut ui);
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    {
        let mut ui = UiContext::new(&mut tree, &second_scope, second_parent).unwrap();
        mount_shared(&mut ui);
    }
    let first_id = tree.children(first_parent)[0];
    let second_id = tree.children(second_parent)[0];
    let source = encoded(r#"Text { key: "shared", text: "two", margin: 5 }"#);
    ui::hot::apply(&mut tree, &view_id, &source).unwrap();
    assert_eq!(
        tree.style(first_id).margin.top,
        LengthPercentageAuto::length(5.0)
    );
    assert_eq!(
        tree.style(second_id).margin.top,
        LengthPercentageAuto::length(5.0)
    );
    first_scope.dismount(&mut tree);
    second_scope.dismount(&mut tree);

    let values = Signal::new(vec![1_u32, 2]);
    let flow_parent = tree.create_widget(Some(root), Style::default(), Paint::None);
    let mut flow_scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &flow_scope, flow_parent).unwrap();
    let _ = ui::view!(ui => Column {
        key: "list",
        for item in values, key = item {
            Row { key: "row",
                Text { key: "cell", text: "cell" }
            }
        }
    });
    drop(ui);
    let flow_view = ui::hot::last_registered_view_id().unwrap();
    let styled = encoded(
        r#"Column { key: "list", for item in values, key = item { Row { key: "row", margin: 9, Text { key: "cell", text: "cell" } } } }"#,
    );
    ui::hot::apply(&mut tree, &flow_view, &styled).unwrap();
    let cells = {
        let mut found = Vec::new();
        let mut stack = vec![flow_parent];
        while let Some(id) = stack.pop() {
            if matches!(tree.paint(id), Paint::Text { content, .. } if content == "cell") {
                found.push(id);
            }
            stack.extend_from_slice(tree.children(id));
        }
        found
    };
    assert_eq!(cells.len(), 2);
    for cell in cells {
        let row = tree.parent(cell).unwrap();
        assert_eq!(
            tree.style(row).margin.top,
            LengthPercentageAuto::length(9.0)
        );
    }
    flow_scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
#[test]
fn unchanged_direct_bound_text_keeps_intrinsic_layout_after_for_style_apply() {
    use engine::state::{StateRuntime, drain_ui};

    struct Model {
        contador: Signal<String>,
        visible: Signal<bool>,
        cards: Signal<Vec<u32>>,
    }

    let model = std::sync::Arc::new(Model {
        contador: Signal::new("Carrito (1)".to_owned()),
        visible: Signal::new(true),
        cards: Signal::new(vec![1, 2]),
    });
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Column {
            key: "root",
            Text {
                key: "contador",
                text: bind(model.contador),
                font_size: 15,
                color: "#FDE68A"
            }
            if model.visible {
                Text { key: "visible", text: "visible" }
            }
            for card in model.cards, key = card {
                Column { key: "card", padding: 3, background: "#202020" }
            }
        });
    }

    let root = tree.children(parent)[0];
    let counter = tree.children(root)[0];
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let expected_color = ui::__view::srgb_rgba_from_hex(0xFD_E68A, 1.0);
    assert!(matches!(tree.paint(counter), Paint::Text { color, .. } if *color == expected_color));
    let viewport = engine::taffy::Size {
        width: 640.0,
        height: 480.0,
    };
    assert!(tree.compute_layout(parent, viewport));
    let before = tree.layout(counter).unwrap().size;
    assert!(before.width > 0.0 && before.height > 0.0);

    let updated = encoded(
        r##"Column {
            key: "root",
            Text { key: "contador", text: bind(model.contador), font_size: 22, weight: "bold", color: "#34D399" }
            if model.visible { Text { key: "visible", text: "visible" } }
            for card in model.cards, key = card {
                Column { key: "card", padding: 11, background: "#303030" }
            }
        }"##,
    );
    ui::hot::apply(&mut tree, &view_id, &updated).unwrap();
    assert_eq!(tree.children(root)[0], counter);
    let hot_color = ui::__view::srgb_rgba_from_hex(0x34_D399, 1.0);
    assert!(matches!(
        tree.paint(counter),
        Paint::Text { font_size: 22.0, weight: Some(700.0), color, .. }
            if *color == hot_color
    ));

    model.contador.set("Carrito (2)".to_owned());
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(matches!(
        tree.paint(counter),
        Paint::Text {
            content,
            font_size,
            color,
            weight,
            ..
        } if content == "Carrito (2)"
            && *font_size == 22.0
            && *color == hot_color
            && *weight == Some(700.0)
    ));
    assert_eq!(tree.opacity(counter), Some(1.0));
    assert!(tree.compute_layout(parent, viewport));
    let after = tree.layout(counter).unwrap().size;
    assert!(
        after.width > 0.0 && after.height > 0.0,
        "layout after: {after:?}"
    );
    assert!(tree.layout(root).unwrap().size.width > 0.0);
    scope.dismount(&mut tree);
}
