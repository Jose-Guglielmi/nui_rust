//! Overlay de diagnóstico exclusivo de hot reload en builds debug.
//!
//! No usa `view!` ni se registra en `VIEWS`: vive como hijo absoluto de la
//! raíz visual y conserva intactos el foco y el IME de la aplicación.

use engine::taffy::{
    Display, FlexDirection, Overflow, Position, Rect, Style,
    style_helpers::{auto, length, percent},
};
use engine::tree::{FocusPolicy, Paint, WidgetId, WidgetTree};

const Z_INDEX: i32 = i32::MAX;

#[derive(Clone, Copy)]
struct Overlay {
    tree_id: engine::tree::TreeId,
    widget: WidgetId,
}

thread_local! {
    static OVERLAYS: std::cell::RefCell<Vec<Overlay>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Monta o reemplaza el diagnóstico visible en el árbol indicado.
pub(crate) fn show(tree: &mut WidgetTree, message: &str) {
    let parent = match tree.root() {
        Some(root) => root,
        None => return,
    };
    let existing = OVERLAYS.with(|items| {
        items
            .borrow()
            .iter()
            .find(|item| item.tree_id == tree.id())
            .copied()
    });
    let safe_bottom = tree.root_content_insets()[3];
    let panel = if let Some(existing) = existing.filter(|item| tree.contains(item.widget)) {
        let mut style = panel_style(safe_bottom);
        style.display = Display::Flex;
        tree.set_style(existing.widget, style);
        let children = tree.children(existing.widget).to_vec();
        for child in children {
            tree.remove(child);
        }
        existing.widget
    } else {
        let panel = tree.create_widget(
            Some(parent),
            panel_style(safe_bottom),
            Paint::Solid {
                color: [
                    0x7f as f32 / 255.0,
                    0x1d as f32 / 255.0,
                    0x1d as f32 / 255.0,
                    1.0,
                ],
            },
        );
        OVERLAYS.with(|items| {
            items.borrow_mut().push(Overlay {
                tree_id: tree.id(),
                widget: panel,
            })
        });
        panel
    };
    tree.set_z_index(panel, Z_INDEX);
    tree.set_focus_policy(panel, FocusPolicy::NONE);
    tree.set_on_click(
        panel,
        Box::new(move |tree, _| {
            let mut style = tree.style(panel).clone();
            style.display = Display::None;
            tree.set_style(panel, style);
        }),
    );
    text(tree, panel, "Error de hot reload", 16.0, true);
    let detail = tree.create_widget(
        Some(panel),
        Style {
            flex_grow: 1.0,
            min_size: engine::taffy::Size {
                width: auto(),
                height: length(0.0),
            },
            max_size: engine::taffy::Size {
                width: auto(),
                height: percent(1.0),
            },
            overflow: engine::taffy::Point {
                x: Overflow::Hidden,
                y: Overflow::Scroll,
            },
            ..Style::default()
        },
        Paint::None,
    );
    text(tree, detail, message, 13.0, false);
    text(tree, panel, "Toca / haz clic para ocultar", 11.0, false);
}

fn panel_style(safe_bottom: f32) -> Style {
    Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(0.0),
            right: length(0.0),
            top: auto(),
            bottom: length(safe_bottom),
        },
        padding: Rect {
            left: length(16.0),
            right: length(16.0),
            top: length(12.0),
            bottom: length(12.0),
        },
        size: engine::taffy::Size {
            width: percent(1.0),
            height: percent(0.4),
        },
        max_size: engine::taffy::Size {
            width: auto(),
            height: percent(0.4),
        },
        flex_direction: FlexDirection::Column,
        ..Style::default()
    }
}

fn text(tree: &mut WidgetTree, parent: WidgetId, content: &str, size: f32, bold: bool) {
    tree.create_widget(
        Some(parent),
        Style {
            margin: Rect {
                bottom: length(if bold { 6.0 } else { 0.0 }),
                left: length(0.0),
                right: length(0.0),
                top: length(0.0),
            },
            ..Style::default()
        },
        Paint::Text {
            content: content.to_owned(),
            font_size: size,
            color: [1.0; 4],
            family: if bold { None } else { Some("monospace".into()) },
            weight: bold.then_some(700.0),
        },
    );
}

/// Desmonta el diagnóstico visible del árbol indicado.
pub(crate) fn clear(tree: &mut WidgetTree) {
    let item = OVERLAYS.with(|items| {
        let mut items = items.borrow_mut();
        let index = items.iter().position(|item| item.tree_id == tree.id())?;
        Some(items.remove(index))
    });
    if let Some(item) = item.filter(|item| tree.contains(item.widget)) {
        tree.remove(item.widget);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_respeta_inset_inferior_y_limita_al_cuarenta_por_ciento() {
        let style = panel_style(126.0);
        assert_eq!(style.inset.bottom, length(126.0));
        assert_eq!(style.size.height, percent(0.4));
        assert_eq!(style.max_size.height, percent(0.4));
    }
}
