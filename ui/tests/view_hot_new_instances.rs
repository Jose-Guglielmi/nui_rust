//! New mounts must use the newest hot-applied IR, with their own compiled
//! resolvers for expressions, bindings, and actions.
#![cfg(debug_assertions)]

use engine::{
    state::{Signal, StateRuntime, drain_ui},
    taffy::{LengthPercentage, Style},
    tree::{Paint, WidgetId, WidgetTree},
};
use std::sync::{Mutex, MutexGuard};
use ui::{Scope, UiContext};

static SIGNAL_TEST_LOCK: Mutex<()> = Mutex::new(());

fn signal_test_lock() -> MutexGuard<'static, ()> {
    SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn descendants(tree: &WidgetTree, root: WidgetId) -> Vec<WidgetId> {
    let mut result = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        result.push(id);
        stack.extend_from_slice(tree.children(id));
    }
    result
}

fn mount_direct(ui: &mut UiContext<'_>) -> WidgetId {
    ui::view!(ui => Column { key: "direct", padding: 4, background: "#1E2638", radius: 4 })
}

#[ui::component]
fn Tarjeta(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    ui::view!(ui => Column {
        key: "card", padding: 4, background: "#1E2638", radius: 4,
        Text { key: "name", text: { nombre } }
    })
}

#[test]
fn direct_mount_catches_up_to_the_latest_ir() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let first = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        mount_direct(&mut ui)
    };
    let view = ui::hot::last_registered_view_id().unwrap();
    ui::hot::apply(
        &mut tree,
        &view,
        r##"Column { key="direct" padding=20 background=#7C2D12 radius=20 }"##,
    )
    .unwrap();
    let second = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        mount_direct(&mut ui)
    };
    assert_eq!(
        tree.style(first).padding.left,
        LengthPercentage::length(20.)
    );
    assert_eq!(
        tree.style(second).padding.left,
        LengthPercentage::length(20.)
    );
    assert_eq!(
        tree.paint(second),
        &Paint::Solid {
            color: ui::__view::srgb_rgba_from_hex(0x7C2D12, 1.0)
        }
    );
    assert_eq!(tree.corner_radius(second), Some(20.));
    scope.dismount(&mut tree);
}

#[test]
fn new_component_instance_uses_latest_component_ir() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let first = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        Tarjeta::mount(&mut ui, Tarjeta::Props::default().with_nombre("uno"))
    };
    let view = ui::hot::last_registered_view_id().unwrap();
    ui::hot::apply(
        &mut tree,
        &view,
        r##"Column { key="card" padding=20 background=#7C2D12 radius=20 Text { key="name" text=expr("nombre") } }"##,
    )
    .unwrap();
    let second = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        Tarjeta::mount(&mut ui, Tarjeta::Props::default().with_nombre("dos"))
    };
    assert_eq!(
        tree.style(first).padding.left,
        LengthPercentage::length(20.)
    );
    assert_eq!(
        tree.style(second).padding.left,
        LengthPercentage::length(20.)
    );
    assert_eq!(
        tree.paint(second),
        &Paint::Solid {
            color: ui::__view::srgb_rgba_from_hex(0x7C2D12, 1.0)
        }
    );
    assert!(
        matches!(tree.paint(tree.children(second)[0]), Paint::Text { content, .. } if content == "dos")
    );
    scope.dismount(&mut tree);
}

struct Items {
    values: Signal<Vec<u32>>,
}

fn mount_rows(ui: &mut UiContext<'_>, model: &Items) -> WidgetId {
    ui::view!(ui => Column {
        key: "root",
        for item in model.values, key = item {
            Row { key: "row", padding: 4 }
        }
    })
}

#[test]
fn rows_created_after_apply_use_latest_template_ir() {
    let _guard = signal_test_lock();
    let model = Items {
        values: Signal::new(vec![1]),
    };
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let view_root = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        mount_rows(&mut ui, &model)
    };
    let view = ui::hot::last_registered_view_id().unwrap();
    ui::hot::apply(
        &mut tree,
        &view,
        r#"Column { key="root" For { item="item" each="model.values" key_expr="item" body { Row { key="row" padding=20 } } } }"#,
    )
    .unwrap();
    model.values.set(vec![1, 2]);
    drain_ui(&StateRuntime::new(), &mut tree);
    let rows = descendants(&tree, view_root)
        .into_iter()
        .filter(|id| tree.style(*id).padding.left == LengthPercentage::length(20.))
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    scope.dismount(&mut tree);
}

struct Visibility {
    visible: Signal<bool>,
}

fn mount_branch(ui: &mut UiContext<'_>, model: &Visibility) -> WidgetId {
    ui::view!(ui => Column {
        key: "root",
        if model.visible {
            Row { key: "branch", padding: 4 }
        }
    })
}

#[test]
fn if_branch_created_after_apply_uses_latest_template_ir() {
    let _guard = signal_test_lock();
    let model = Visibility {
        visible: Signal::new(false),
    };
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let view_root = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        mount_branch(&mut ui, &model)
    };
    let view = ui::hot::last_registered_view_id().unwrap();
    ui::hot::apply(
        &mut tree,
        &view,
        r#"Column { key="root" If { cond="model.visible" then { Row { key="branch" padding=20 } } } }"#,
    )
    .unwrap();
    model.visible.set(true);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    let branch = descendants(&tree, view_root)
        .into_iter()
        .find(|id| tree.style(*id).padding.left == LengthPercentage::length(20.))
        .expect("new branch with hot style");
    assert_eq!(
        tree.style(branch).padding.left,
        LengthPercentage::length(20.)
    );
    scope.dismount(&mut tree);
}

#[test]
fn component_can_be_the_root_of_a_for_or_if_branch() {
    let _guard = signal_test_lock();
    let model = Items {
        values: Signal::new(vec![1]),
    };
    let visibility = Visibility {
        visible: Signal::new(true),
    };
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let view_root = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui::view!(ui => Column {
            key: "root",
            for item in model.values, key = item {
                Tarjeta { key: "row-card", nombre: { item.to_string() } }
            }
            if visibility.visible {
                Tarjeta { key: "if-card", nombre: "rama" }
            }
        })
    };
    let content = descendants(&tree, view_root)
        .into_iter()
        .filter_map(|id| match tree.paint(id) {
            Paint::Text { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(content.contains(&"1"));
    assert!(content.contains(&"rama"));
    scope.dismount(&mut tree);
}
