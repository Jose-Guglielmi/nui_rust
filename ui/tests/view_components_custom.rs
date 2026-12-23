//! Integration tests for custom `#[ui::component]` mounts in `view!`.

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

/// Serializa los tests que drenan la cola UI global (evita que un test
/// consuma el trabajo encolado por otro en paralelo).
static SIGNAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[ui::component]
fn Tarjeta(ui: &mut UiContext<'_>, producto: String, destacado: bool) -> WidgetId {
    let label = if destacado {
        format!("★ {producto}")
    } else {
        producto
    };
    ui::view!(ui => Column {
        key: "card", padding: 4,
        Text { key: "label", text: { label } }
    })
}

#[ui::component]
fn ConOpcionales(
    ui: &mut UiContext<'_>,
    #[default("sin título".to_owned())] titulo: String,
    detalle: Option<String>,
) -> WidgetId {
    let texto = detalle.unwrap_or(titulo);
    ui::view!(ui => Text { key: "contenido", text: { texto } })
}

fn text(tree: &WidgetTree, id: WidgetId) -> &str {
    match tree.paint(id) {
        Paint::Text { content, .. } => content,
        _ => panic!("expected text node"),
    }
}

fn collect_texts(tree: &WidgetTree, id: WidgetId, out: &mut Vec<String>) {
    if let Paint::Text { content, .. } = tree.paint(id) {
        out.push(content.clone());
    }
    for child in tree.children(id) {
        collect_texts(tree, *child, out);
    }
}

#[cfg(debug_assertions)]
fn collect_text_ids(tree: &WidgetTree, id: WidgetId, out: &mut Vec<WidgetId>) {
    if matches!(tree.paint(id), Paint::Text { .. }) {
        out.push(id);
    }
    for child in tree.children(id) {
        collect_text_ids(tree, *child, out);
    }
}

#[test]
fn component_mounts_named_props_and_multiple_instances() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        Tarjeta { key: "first", producto: { "Té".to_string() }, destacado: true }
        Tarjeta { key: "second", producto: { "Café".to_string() }, destacado: false }
    });
    let children = ui.tree().children(root).to_vec();
    assert_eq!(children.len(), 1);
    let cards = ui.tree().children(children[0]).to_vec();
    assert_eq!(cards.len(), 2);
    assert_eq!(text(ui.tree(), ui.tree().children(cards[0])[0]), "★ Té");
    assert_eq!(text(ui.tree(), ui.tree().children(cards[1])[0]), "Café");
}

#[test]
fn omitted_default_and_option_props_are_filled() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        ConOpcionales { key: "defaulted" }
        ConOpcionales { key: "provided", detalle: { "nota".to_owned() } }
    });
    let container = ui.tree().children(root)[0];
    let items = ui.tree().children(container);
    assert_eq!(text(ui.tree(), items[0]), "sin título");
    assert_eq!(text(ui.tree(), items[1]), "nota");
}

#[derive(Clone)]
struct FlowModel {
    items: Signal<Vec<String>>,
    visible: Signal<bool>,
}

#[cfg(debug_assertions)]
#[test]
fn components_mount_in_for_rows_with_row_expressions() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let model = FlowModel {
        items: Signal::new(vec!["Uno".to_owned(), "Dos".to_owned(), "Tres".to_owned()]),
        visible: Signal::new(true),
    };
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        for it in model.items, key = it.clone() {
            Row {
                key: "row",
                Tarjeta { key: "card", producto: { it.clone() }, destacado: false }
            }
        }
    });
    let mut texts = Vec::new();
    collect_texts(ui.tree(), root, &mut texts);
    assert_eq!(texts, ["Uno", "Dos", "Tres"]);

    let styled = ui_view::encode(
        &ui_view::parse_view(
            r##"Column {
                key: "card", padding: 4,
                Text { key: "label", text: { label }, font_size: 31, color: "#336699" }
            }"##
            .parse()
            .unwrap(),
        )
        .unwrap(),
    );
    let mut applied = false;
    for view_id in ui::hot::registered_view_ids() {
        if ui::hot::apply(ui.tree_mut(), &view_id, &styled).is_ok() {
            applied = true;
            break;
        }
    }
    assert!(applied, "component view should accept hot style changes");
    let mut ids = Vec::new();
    collect_text_ids(ui.tree(), root, &mut ids);
    assert_eq!(ids.len(), 3);
    for id in ids {
        assert!(matches!(
            ui.tree().paint(id),
            Paint::Text {
                font_size: 31.0,
                ..
            }
        ));
    }
}

#[test]
fn components_mount_in_alternating_if_else_branches() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let model = FlowModel {
        items: Signal::new(Vec::new()),
        visible: Signal::new(true),
    };
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        if model.visible {
            Column {
                key: "then",
                Tarjeta { key: "then-card", producto: "Visible", destacado: false }
            }
        } else {
            Column {
                key: "else",
                Tarjeta { key: "else-card", producto: "Oculto", destacado: false }
            }
        }
    });
    let mut texts = Vec::new();
    collect_texts(ui.tree(), root, &mut texts);
    assert_eq!(texts, ["Visible"]);
    model.visible.set(false);
    assert!(drain_ui(&StateRuntime::new(), ui.tree_mut()));
    let mut texts = Vec::new();
    collect_texts(ui.tree(), root, &mut texts);
    assert_eq!(texts, ["Oculto"]);
}

#[test]
fn nested_component_branch_in_for() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let model = FlowModel {
        items: Signal::new(vec!["A".to_owned()]),
        visible: Signal::new(true),
    };
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        for it in model.items, key = it.clone() {
            Column {
                key: "row",
                if model.visible {
                    Column {
                        key: "then",
                        Tarjeta { key: "then-card", producto: { it.clone() }, destacado: false }
                    }
                } else {
                    Column {
                        key: "else",
                        Tarjeta { key: "else-card", producto: { it.clone() }, destacado: false }
                    }
                }
            }
        }
    });
    let mut texts = Vec::new();
    collect_texts(ui.tree(), root, &mut texts);
    assert_eq!(texts, ["A"]);
    model.visible.set(false);
    assert!(drain_ui(&StateRuntime::new(), ui.tree_mut()));
    let mut texts = Vec::new();
    collect_texts(ui.tree(), root, &mut texts);
    assert_eq!(texts, ["A"]);
}

#[test]
fn component_mount_reborrows_ui_for_standalone_for_and_if() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let model = FlowModel {
        items: Signal::new(vec!["Uno".to_owned(), "Dos".to_owned()]),
        visible: Signal::new(true),
    };
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();

    let _view = ui::view!(ui => Column {
        key: "root",
        Tarjeta { key: "direct", producto: "Directa", destacado: false }
        for it in model.items, key = it.clone() {
            Tarjeta { key: "in-for", producto: { it.clone() }, destacado: false }
        }
        if model.visible {
            Tarjeta { key: "in-if", producto: "Visible", destacado: false }
        } else {
            Tarjeta { key: "in-else", producto: "Oculta", destacado: false }
        }
    });

    // Keep using the caller's mutable context after every generated component
    // path; this compiles in both debug and release profiles.
    assert_eq!(ui.tree().children(root).len(), 1);
    let mut texts = Vec::new();
    collect_texts(ui.tree(), root, &mut texts);
    assert_eq!(texts, ["Directa", "Uno", "Dos", "Visible"]);
}

#[cfg(debug_assertions)]
#[test]
fn hot_component_props_and_parent_component_additions_apply() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        Tarjeta { key: "card", producto: "Original", destacado: false }
    });
    let parent_view = ui::hot::last_registered_view_id().unwrap();
    let before_children = ui.tree().children(root).to_vec();
    let before_texts = {
        let mut values = Vec::new();
        collect_texts(ui.tree(), root, &mut values);
        values
    };

    let changed_props = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "root", Tarjeta { key: "card", producto: "Cambiado", destacado: false } }"#
                .parse()
                .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(ui.tree_mut(), &parent_view, &changed_props).unwrap();
    assert_eq!(ui.tree().children(root), before_children);
    let mut after = Vec::new();
    collect_texts(ui.tree(), root, &mut after);
    assert_ne!(after, before_texts);
    let original_root_children = ui.tree().children(root).to_vec();
    let original_card_root = ui.tree().children(original_root_children[0])[0];

    let added_component = ui_view::encode(
        &ui_view::parse_view(
            r#"Column {
                key: "root",
                Tarjeta { key: "card", producto: "Cambiado", destacado: false }
                Tarjeta { key: "new-card", producto: "Nuevo", destacado: true }
            }"#
            .parse()
            .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(ui.tree_mut(), &parent_view, &added_component).unwrap();
    assert_eq!(ui.tree().children(root), original_root_children);
    let cards = ui.tree().children(original_root_children[0]);
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0], original_card_root);
    let mut after = Vec::new();
    collect_texts(ui.tree(), root, &mut after);
    assert!(after.iter().any(|value| value.contains("★ Nuevo")));
}
