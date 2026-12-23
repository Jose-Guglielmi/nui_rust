//! El contenido porcentual de flujos retained debe limitarse al viewport.
#![cfg(debug_assertions)]

use std::sync::Mutex;

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::{FlexDirection, Size, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Block {
    id: u32,
    text: String,
}

#[derive(Clone)]
struct Model {
    editing: Signal<bool>,
    blocks: Signal<Vec<Block>>,
}

static SIGNAL_TEST_LOCK: Mutex<()> = Mutex::new(());

fn find_text(tree: &WidgetTree, root: WidgetId, value: &str) -> Option<WidgetId> {
    if matches!(tree.paint(root), Paint::Text { content, .. } if content == value) {
        return Some(root);
    }
    tree.children(root)
        .iter()
        .find_map(|child| find_text(tree, *child, value))
}

fn find_scroll(tree: &WidgetTree, root: WidgetId, direction: FlexDirection) -> Option<WidgetId> {
    if tree.scroll_metrics(root).is_some() && tree.style(root).flex_direction == direction {
        return Some(root);
    }
    tree.children(root)
        .iter()
        .find_map(|child| find_scroll(tree, *child, direction))
}

fn absolute_rect(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
    let layout = tree.layout(id).expect("layout computado");
    let mut rect = [
        layout.location.x,
        layout.location.y,
        layout.size.width,
        layout.size.height,
    ];
    let mut parent = tree.parent(id);
    while let Some(ancestor) = parent {
        let layout = tree.layout(ancestor).expect("layout del ancestro");
        rect[0] += layout.location.x;
        rect[1] += layout.location.y;
        parent = tree.parent(ancestor);
    }
    rect
}

fn assert_in_viewport(rect: [f32; 4], viewport_width: f32, name: &str) {
    assert!(
        rect[0] >= -1.0 && rect[0] + rect[2] <= viewport_width + 1.0,
        "{name} desborda el viewport: {rect:?}"
    );
}

#[test]
fn scroll_column_filas_y_barra_envuelven_y_respetan_el_ancho_412dp() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let model = Model {
        editing: Signal::new(false),
        blocks: Signal::new(vec![
            Block {
                id: 1,
                text: "📝 1 · Texto".to_owned(),
            },
            Block {
                id: 2,
                text: "El bloque de texto sirve para desarrollar ideas, guardar detalles y escribir con libertad. Cada párrafo queda claro y fácil de leer.".to_owned(),
            },
            Block {
                id: 3,
                text: "Anotá conceptos, ejemplos o recordatorios breves; el ancho se adapta a la pantalla y mantiene una lectura cómoda.".to_owned(),
            },
        ]),
    };
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    {
        let mut context = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(context => Column {
            key: "app", width: "100%", height: "100%", min_width: 0,
            Row { key: "topbar", width: "100%", height: 54, gap: 4,
                Row { key: "back-slot", width: 72,
                    Button { key: "back", text: "‹", width: 38 }
                }
                Row { key: "page-pill-slot", grow: 1, shrink: 1, min_width: 0, justify: "center",
                    Row { key: "page-pill", gap: 6,
                        Text { key: "page-icon", text: "▤" }
                        Text { key: "page-label", text: "Páginas" }
                        Text { key: "page-count", text: "1" }
                        Text { key: "page-expand", text: "⌄" }
                    }
                }
                Row { key: "right-slot", width: 72, justify: "end",
                    Button { key: "add", text: "+", width: 34 }
                }
            }
            Scroll { key: "article-scroll", direction: "vertical", width: "100%", min_width: 0, grow: 1, shrink: 1,
                Column { key: "article", width: "100%", min_width: 0, padding: 28, gap: 16,
                    Text { key: "title", text: "Guía de Bloques de Thinkly", width: "100%", font_size: 28 }
                    Text { key: "description", text: "Aprendé a estructurar tus ideas con bloques flexibles.\nCada tipo aporta claridad y ritmo a tus notas.", width: "100%", font_size: 17 }
                    Column { key: "blocks", width: "100%", min_width: 0, gap: 16,
                        for block in model.blocks, key = block.id {
                            Column { key: "block-wrapper", width: "100%", min_width: 0,
                                Row { key: "block-row", width: "100%", min_width: 0, gap: 10,
                                    Column { key: "focus-bar", width: 2 }
                                    Column { key: "block-content", grow: 1, shrink: 1, min_width: 0,
                                        if model.editing {
                                            Text { key: "block-edit", text: { block.text.clone() }, width: "100%", font_size: 17 }
                                        } else {
                                            Text { key: "block-read", text: { block.text.clone() }, width: "100%", font_size: 17 }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Row { key: "footer", width: "100%", height: 58, padding: 6, gap: 4,
                Scroll { key: "toolbar-scroll", direction: "horizontal", grow: 1, shrink: 1, min_width: 0, height: 42,
                    Row { key: "toolbar-content", gap: 4,
                        Button { key: "undo", text: "↶", width: 28 }
                        Button { key: "redo", text: "↷", width: 28 }
                        Button { key: "text", text: "📝 Texto" }
                        Button { key: "heading", text: "🔠 Subtítulo" }
                        Button { key: "up", text: "↑", width: 26 }
                        Button { key: "down", text: "↓", width: 26 }
                        Button { key: "duplicate", text: "⧉", width: 26 }
                        Button { key: "delete", text: "✕", width: 26 }
                    }
                }
                Button { key: "done", text: "✓ Listo", width: 70 }
            }
        });
    }

    let viewport = Size {
        width: 412.0,
        height: 915.0,
    };
    assert!(tree.compute_layout(root, viewport));
    let title = find_text(&tree, root, "Guía de Bloques de Thinkly").unwrap();
    let title_rect = absolute_rect(&tree, title);
    assert_in_viewport(title_rect, viewport.width, "título");
    assert!(
        ((title_rect[0] + title_rect[2] / 2.0) - viewport.width / 2.0).abs() <= 1.0,
        "título descentrado: {title_rect:?}"
    );

    let paragraph_text = model.blocks.get()[1].text.clone();
    let paragraph = find_text(&tree, root, &paragraph_text).unwrap();
    let paragraph_rect = absolute_rect(&tree, paragraph);
    assert_in_viewport(paragraph_rect, viewport.width, "párrafo");
    assert!(
        paragraph_rect[3] >= 52.0,
        "el párrafo largo debe envolver al menos dos líneas: {paragraph_rect:?}"
    );
    let heading = find_text(&tree, root, "📝 1 · Texto").unwrap();
    let heading_rect = absolute_rect(&tree, heading);
    let block_gap = paragraph_rect[1] - (heading_rect[1] + heading_rect[3]);
    assert!(
        (block_gap - 16.0).abs() <= 1.0,
        "el host del for debe conservar el gap de 16 dp: {block_gap}"
    );

    let scroll = find_scroll(&tree, root, FlexDirection::Row).unwrap();
    assert_in_viewport(
        absolute_rect(&tree, scroll),
        viewport.width,
        "barra horizontal",
    );
    let done = find_text(&tree, root, "✓ Listo").unwrap();
    assert_in_viewport(absolute_rect(&tree, done), viewport.width, "Listo");

    let pill_text = find_text(&tree, root, "Páginas").unwrap();
    let pill = tree.parent(pill_text).expect("contenedor del pill");
    let pill_rect = absolute_rect(&tree, pill);
    assert!(
        ((pill_rect[0] + pill_rect[2] / 2.0) - viewport.width / 2.0).abs() <= 1.0,
        "pill descentrado: {pill_rect:?}"
    );

    model.editing.set(true);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(tree.compute_layout(root, viewport));
    let edited_paragraph = find_text(&tree, root, &paragraph_text).unwrap();
    assert_in_viewport(
        absolute_rect(&tree, edited_paragraph),
        viewport.width,
        "párrafo en edición",
    );
    let done = find_text(&tree, root, "✓ Listo").unwrap();
    assert_in_viewport(
        absolute_rect(&tree, done),
        viewport.width,
        "Listo en edición",
    );

    scope.dismount(&mut tree);
}
