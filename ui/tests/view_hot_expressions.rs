//! Cobertura del intérprete escalar seguro para expresiones `view!`.
#![cfg(debug_assertions)]

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

static SIGNAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Model {
    count: Signal<i32>,
    visible: Signal<bool>,
    enabled: Signal<bool>,
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn text_id(tree: &WidgetTree, root: WidgetId, wanted: &str) -> Option<WidgetId> {
    if matches!(tree.paint(root), Paint::Text { content, .. } if content == wanted) {
        return Some(root);
    }
    tree.children(root)
        .iter()
        .find_map(|child| text_id(tree, *child, wanted))
}

fn ir(source: &str) -> String {
    ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap())
}

#[test]
fn condicion_compuesta_compilada_y_cambiada_es_reactiva() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let model = std::sync::Arc::new(Model {
        count: Signal::new(0),
        visible: Signal::new(false),
        enabled: Signal::new(true),
    });
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    {
        let mut cx = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(cx => Column {
            key: "root",
            if model.visible && model.enabled {
                Text { key: "then", text: "then" }
            } else {
                Text { key: "else", text: "else" }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    assert!(text_id(&tree, parent, "else").is_some());

    let changed = ir(r#"Column { key: "root",
            if model.visible || model.enabled {
                Text { key: "then", text: "then" }
            } else {
                Text { key: "else", text: "else" }
            }
        }"#);
    ui::hot::apply(&mut tree, &view_id, &changed).unwrap();
    assert!(text_id(&tree, parent, "then").is_some());

    model.enabled.set(false);
    let runtime = StateRuntime::new();
    for _ in 0..3 {
        let _ = drain_ui(&runtime, &mut tree);
    }
    assert!(text_id(&tree, parent, "else").is_some());
    scope.dismount(&mut tree);
}

#[test]
fn evalua_expr_y_condiciones_hot_y_rechaza_rust_o_tipos_no_inferibles() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let model = std::sync::Arc::new(Model {
        count: Signal::new(4),
        visible: Signal::new(true),
        enabled: Signal::new(true),
    });
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    {
        let mut cx = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(cx => Column {
            key: "root",
            Text { key: "count", text: bind(model.count) }
            Text { key: "result", text: "old" }
            Text { key: "enabled", text: bind(model.enabled) }
            if model.visible {
                Text { key: "then", text: "then" }
            } else {
                Text { key: "else", text: "else" }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let result_id = text_id(&tree, parent, "old").unwrap();

    let changed = ir(r#"Column { key: "root",
            Text { key: "count", text: bind(model.count) }
            Text { key: "result", text: { format!("valor={}", model.count + 1) } }
            Text { key: "enabled", text: bind(model.enabled) }
            if model.visible && model.enabled {
                Text { key: "then", text: "then" }
            } else {
                Text { key: "else", text: "else" }
            }
        }"#);
    ui::hot::apply(&mut tree, &view_id, &changed).unwrap();
    assert_eq!(text_id(&tree, parent, "valor=5"), Some(result_id));
    assert!(text_id(&tree, parent, "then").is_some());

    model.enabled.set(false);
    let runtime = StateRuntime::new();
    for _ in 0..3 {
        let _ = drain_ui(&runtime, &mut tree);
    }
    assert!(text_id(&tree, parent, "else").is_some());
    assert!(text_id(&tree, parent, "then").is_none());

    let unsupported = ir(r#"Column { key: "root",
            Text { key: "count", text: bind(model.count) }
            Text { key: "result", text: { String::from("no") } }
            Text { key: "enabled", text: bind(model.enabled) }
            if model.visible && model.enabled {
                Text { key: "then", text: "then" }
            } else {
                Text { key: "else", text: "else" }
            }
        }"#);
    let error = ui::hot::apply(&mut tree, &view_id, &unsupported).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("expresión fuera del subconjunto"),
        "{error}"
    );
    assert_eq!(text_id(&tree, parent, "valor=5"), Some(result_id));

    let incompatible = ir(r#"Column { key: "root",
            Text { key: "count", text: bind(model.count) }
            Text { key: "result", text: { model.enabled } }
            Text { key: "enabled", text: bind(model.enabled) }
            if model.visible && model.enabled {
                Text { key: "then", text: "then" }
            } else {
                Text { key: "else", text: "else" }
            }
        }"#);
    let error = ui::hot::apply(&mut tree, &view_id, &incompatible).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("tipo del resultado incompatible"),
        "{error}"
    );

    let unbound = ir(r#"Column { key: "root",
            Text { key: "count", text: bind(model.count) }
            Text { key: "result", text: "sin cambios" }
            Text { key: "enabled", text: bind(model.enabled) }
            if model.visible && model.missing {
                Text { key: "then", text: "then" }
            } else {
                Text { key: "else", text: "else" }
            }
        }"#);
    let error = ui::hot::apply(&mut tree, &view_id, &unbound).unwrap_err();
    assert!(error.to_string().contains("ruta no enlazada"), "{error}");
    assert_eq!(text_id(&tree, parent, "valor=5"), Some(result_id));
    scope.dismount(&mut tree);
}
