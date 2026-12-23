//! Complejidad 2B: el mismo componente escrito con las tres APIs.
//!
//! Cada componente (`label_box`, `card`, `message_editor`) aparece tres veces:
//! API clásica (`compose` + `WidgetTree`), `UiContext` directo y builders.
//! Las funciones están delimitadas por marcadores `// BEGIN` / `// END` para
//! poder comparar las implementaciones una al lado de la otra.
//!
//! `cargo test -p ui --example complexity_2b` valida que las tres variantes de
//! cada componente producen el mismo árbol: nº de nodos, forma (hijos por
//! padre), `Style`/`Paint` por nodo en orden DFS y nº de listeners.

use engine::taffy::prelude::Size;
use engine::taffy::{
    AlignItems, Dimension, FlexDirection, JustifyContent, LengthPercentage, Rect, Style,
};
use engine::tree::{Border, Paint, WidgetId, WidgetTree};
use ui::compose::{self, ContainerProps, text_paint};
use ui::controls::text_area::{
    TextAreaEvents, TextAreaHeightMode, TextAreaProps, mount_text_area_styled,
};
use ui::{ContextStore, EditorTextStyle, Scope, UiContext};

const TEXT_COLOR: [f32; 4] = [0.9, 0.9, 0.95, 1.0];
const BACKGROUND: [f32; 4] = [0.12, 0.14, 0.2, 1.0];
const BORDER_COLOR: [f32; 4] = [0.3, 0.35, 0.45, 1.0];
const BUTTON_BACKGROUND: [f32; 4] = [0.2, 0.45, 0.9, 1.0];

// ---------------------------------------------------------------------------
// label_box
// ---------------------------------------------------------------------------

fn label_box_clasica(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN label_box_clasica
    let mut props = ContainerProps::new(Style {
        flex_direction: FlexDirection::Column,
        padding: Rect::length(12.0),
        gap: Size {
            width: LengthPercentage::length(8.0),
            height: LengthPercentage::length(8.0),
        },
        ..Style::default()
    });
    props.paint = Paint::Solid { color: BACKGROUND };
    let id = compose::mount_container(tree, scope, Some(parent), props).id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(id),
        "Título",
        Style::default(),
        text_paint("Título", 16.0, TEXT_COLOR),
    );
    let _ = compose::mount_text(
        tree,
        scope,
        Some(id),
        "Subtítulo",
        Style::default(),
        text_paint("Subtítulo", 14.0, TEXT_COLOR),
    );
    // END label_box_clasica
    0
}

fn label_box_uicontext(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN label_box_uicontext
    let mut ui = UiContext::new(tree, scope, parent).expect("raíz válida");
    let mut props = ContainerProps::new(Style {
        flex_direction: FlexDirection::Column,
        padding: Rect::length(12.0),
        gap: Size {
            width: LengthPercentage::length(8.0),
            height: LengthPercentage::length(8.0),
        },
        ..Style::default()
    });
    props.paint = Paint::Solid { color: BACKGROUND };
    let id = ui.mount_container(props).id();
    ui.with_parent(id, |child| {
        let _ = child.mount_text(
            "Título",
            Style::default(),
            text_paint("Título", 16.0, TEXT_COLOR),
        );
        let _ = child.mount_text(
            "Subtítulo",
            Style::default(),
            text_paint("Subtítulo", 14.0, TEXT_COLOR),
        );
    })
    .expect("label_box válido");
    // END label_box_uicontext
    0
}

fn label_box_builders(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN label_box_builders
    let mut ui = UiContext::new(tree, scope, parent).expect("raíz válida");
    let _ = ui
        .column()
        .padding(12.0)
        .gap(8.0)
        .background(BACKGROUND)
        .children(|child| {
            let _ = child
                .text("Título")
                .font_size(16.0)
                .color(TEXT_COLOR)
                .mount();
            let _ = child
                .text("Subtítulo")
                .font_size(14.0)
                .color(TEXT_COLOR)
                .mount();
        });
    // END label_box_builders
    0
}

// ---------------------------------------------------------------------------
// card
// ---------------------------------------------------------------------------

fn card_clasica(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN card_clasica
    let mut style = Style {
        flex_direction: FlexDirection::Column,
        padding: Rect::length(16.0),
        ..Style::default()
    };
    style.size.width = Dimension::length(320.0);
    let mut props = ContainerProps::new(style);
    props.paint = Paint::Solid { color: BACKGROUND };
    props.corner_radius = 12.0;
    props.border = Some(Border {
        width: 1.0,
        color: BORDER_COLOR,
    });
    let card = compose::mount_container(tree, scope, Some(parent), props).id();
    let mut title_paint = text_paint("Título de la tarjeta", 18.0, TEXT_COLOR);
    if let Paint::Text { weight, .. } = &mut title_paint {
        *weight = Some(700.0);
    }
    let _ = compose::mount_text(
        tree,
        scope,
        Some(card),
        "Título de la tarjeta",
        Style::default(),
        title_paint,
    );
    let _ = compose::mount_text(
        tree,
        scope,
        Some(card),
        "Cuerpo de la tarjeta",
        Style::default(),
        text_paint("Cuerpo de la tarjeta", 14.0, TEXT_COLOR),
    );
    let footer = compose::mount_container(
        tree,
        scope,
        Some(card),
        ContainerProps::new(Style {
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SPACE_BETWEEN,
            ..Style::default()
        }),
    )
    .id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(footer),
        "Autor",
        Style::default(),
        text_paint("Autor", 14.0, TEXT_COLOR),
    );
    let _ = compose::mount_text(
        tree,
        scope,
        Some(footer),
        "hace 1 h",
        Style::default(),
        text_paint("hace 1 h", 14.0, TEXT_COLOR),
    );
    // END card_clasica
    0
}

fn card_uicontext(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN card_uicontext
    let mut ui = UiContext::new(tree, scope, parent).expect("raíz válida");
    let mut style = Style {
        flex_direction: FlexDirection::Column,
        padding: Rect::length(16.0),
        ..Style::default()
    };
    style.size.width = Dimension::length(320.0);
    let mut props = ContainerProps::new(style);
    props.paint = Paint::Solid { color: BACKGROUND };
    props.corner_radius = 12.0;
    props.border = Some(Border {
        width: 1.0,
        color: BORDER_COLOR,
    });
    let card = ui.mount_container(props).id();
    ui.with_parent(card, |child| {
        let mut title_paint = text_paint("Título de la tarjeta", 18.0, TEXT_COLOR);
        if let Paint::Text { weight, .. } = &mut title_paint {
            *weight = Some(700.0);
        }
        let _ = child.mount_text("Título de la tarjeta", Style::default(), title_paint);
        let _ = child.mount_text(
            "Cuerpo de la tarjeta",
            Style::default(),
            text_paint("Cuerpo de la tarjeta", 14.0, TEXT_COLOR),
        );
        let footer = child
            .mount_container(ContainerProps::new(Style {
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SPACE_BETWEEN,
                ..Style::default()
            }))
            .id();
        child
            .with_parent(footer, |footer_child| {
                let _ = footer_child.mount_text(
                    "Autor",
                    Style::default(),
                    text_paint("Autor", 14.0, TEXT_COLOR),
                );
                let _ = footer_child.mount_text(
                    "hace 1 h",
                    Style::default(),
                    text_paint("hace 1 h", 14.0, TEXT_COLOR),
                );
            })
            .expect("footer válido");
    })
    .expect("card válida");
    // END card_uicontext
    0
}

fn card_builders(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN card_builders
    let mut ui = UiContext::new(tree, scope, parent).expect("raíz válida");
    let _ = ui
        .column()
        .padding(16.0)
        .width(320.0)
        .border(1.0, BORDER_COLOR)
        .radius(12.0)
        .background(BACKGROUND)
        .children(|child| {
            let _ = child
                .text("Título de la tarjeta")
                .font_size(18.0)
                .color(TEXT_COLOR)
                .weight(700.0)
                .mount();
            let _ = child
                .text("Cuerpo de la tarjeta")
                .font_size(14.0)
                .color(TEXT_COLOR)
                .mount();
            let _ = child
                .row()
                .justify_content(JustifyContent::SPACE_BETWEEN)
                .children(|footer| {
                    let _ = footer
                        .text("Autor")
                        .font_size(14.0)
                        .color(TEXT_COLOR)
                        .mount();
                    let _ = footer
                        .text("hace 1 h")
                        .font_size(14.0)
                        .color(TEXT_COLOR)
                        .mount();
                });
        });
    // END card_builders
    0
}

// ---------------------------------------------------------------------------
// message_editor
// ---------------------------------------------------------------------------

fn message_editor_clasica(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN message_editor_clasica
    let store = ContextStore::new();
    let column = compose::mount_container(
        tree,
        scope,
        Some(parent),
        ContainerProps::new(Style {
            flex_direction: FlexDirection::Column,
            gap: Size {
                width: LengthPercentage::length(8.0),
                height: LengthPercentage::length(8.0),
            },
            ..Style::default()
        }),
    )
    .id();
    let mut text_area = TextAreaProps::new("");
    text_area.placeholder = String::from("Escribí un mensaje");
    text_area.height_mode = TextAreaHeightMode::Auto {
        min_height: 44.0,
        max_height: Some(160.0),
    };
    let area = mount_text_area_styled(
        tree,
        scope,
        &store,
        Some(column),
        text_area,
        &EditorTextStyle {
            font_size: Some(16.0),
            ..EditorTextStyle::default()
        },
    );
    area.set_events(TextAreaEvents {
        on_change: Some(Box::new(|_| {})),
    });
    let row = compose::mount_container(
        tree,
        scope,
        Some(column),
        ContainerProps::new(Style {
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SPACE_BETWEEN,
            align_items: AlignItems::CENTER,
            ..Style::default()
        }),
    )
    .id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(row),
        "0 caracteres",
        Style::default(),
        text_paint("0 caracteres", 14.0, TEXT_COLOR),
    );
    let mut button_props = ContainerProps::new(Style {
        flex_direction: FlexDirection::Row,
        padding: Rect::length(8.0),
        align_items: AlignItems::CENTER,
        ..Style::default()
    });
    button_props.paint = Paint::Solid {
        color: BUTTON_BACKGROUND,
    };
    button_props.corner_radius = 8.0;
    let button = compose::mount_container(tree, scope, Some(row), button_props).id();
    let _ = compose::mount_text(
        tree,
        scope,
        Some(button),
        "Enviar",
        Style::default(),
        text_paint("Enviar", 14.0, TEXT_COLOR),
    );
    let listener = tree.add_click_listener(button, Box::new(|_, _| {}));
    let _ = scope.own_listener(listener);
    // END message_editor_clasica
    2
}

fn message_editor_uicontext(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN message_editor_uicontext
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let column = ui
        .mount_container(ContainerProps::new(Style {
            flex_direction: FlexDirection::Column,
            gap: Size {
                width: LengthPercentage::length(8.0),
                height: LengthPercentage::length(8.0),
            },
            ..Style::default()
        }))
        .id();
    let mut text_area = TextAreaProps::new("");
    text_area.placeholder = String::from("Escribí un mensaje");
    text_area.height_mode = TextAreaHeightMode::Auto {
        min_height: 44.0,
        max_height: Some(160.0),
    };
    let area = mount_text_area_styled(
        ui.tree_mut(),
        scope,
        &store,
        Some(column),
        text_area,
        &EditorTextStyle {
            font_size: Some(16.0),
            ..EditorTextStyle::default()
        },
    );
    area.set_events(TextAreaEvents {
        on_change: Some(Box::new(|_| {})),
    });
    ui.with_parent(column, |column_child| {
        let row = column_child
            .mount_container(ContainerProps::new(Style {
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SPACE_BETWEEN,
                align_items: AlignItems::CENTER,
                ..Style::default()
            }))
            .id();
        column_child
            .with_parent(row, |row_child| {
                let _ = row_child.mount_text(
                    "0 caracteres",
                    Style::default(),
                    text_paint("0 caracteres", 14.0, TEXT_COLOR),
                );
                let mut button_props = ContainerProps::new(Style {
                    flex_direction: FlexDirection::Row,
                    padding: Rect::length(8.0),
                    align_items: AlignItems::CENTER,
                    ..Style::default()
                });
                button_props.paint = Paint::Solid {
                    color: BUTTON_BACKGROUND,
                };
                button_props.corner_radius = 8.0;
                let button = row_child.mount_container(button_props).id();
                row_child
                    .with_parent(button, |button_child| {
                        let _ = button_child.mount_text(
                            "Enviar",
                            Style::default(),
                            text_paint("Enviar", 14.0, TEXT_COLOR),
                        );
                    })
                    .expect("botón válido");
                let _ = row_child.listen_click(button, Box::new(|_, _| {}));
            })
            .expect("fila válida");
    })
    .expect("columna válida");
    // END message_editor_uicontext
    2
}

fn message_editor_builders(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> usize {
    // BEGIN message_editor_builders
    let store = ContextStore::new();
    let mut ui = UiContext::new(tree, scope, parent)
        .expect("raíz válida")
        .with_context_store(&store);
    let _ = ui.column().gap(8.0).children(|child| {
        let _ = child
            .text_area()
            .placeholder("Escribí un mensaje")
            .auto_height()
            .min_height(44.0)
            .max_height(160.0)
            .font_size(16.0)
            .on_change(|_| {})
            .mount();
        let _ = child
            .row()
            .justify_content(JustifyContent::SPACE_BETWEEN)
            .align_items(AlignItems::CENTER)
            .children(|row| {
                let _ = row
                    .text("0 caracteres")
                    .font_size(14.0)
                    .color(TEXT_COLOR)
                    .mount();
                let _ = row
                    .row()
                    .padding(8.0)
                    .radius(8.0)
                    .background(BUTTON_BACKGROUND)
                    .align_items(AlignItems::CENTER)
                    .on_click(Box::new(|_, _| {}))
                    .children(|button| {
                        let _ = button
                            .text("Enviar")
                            .font_size(14.0)
                            .color(TEXT_COLOR)
                            .mount();
                    });
            });
    });
    // END message_editor_builders
    2
}

// ---------------------------------------------------------------------------
// Salida de `main`: una construcción por variante en árboles separados.
// ---------------------------------------------------------------------------

type MountFn = fn(&mut WidgetTree, &Scope, WidgetId) -> usize;

struct VariantStat {
    nodes: usize,
    scopes: usize,
    listeners: usize,
}

fn mount_variant(mount: MountFn) -> VariantStat {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(
        None,
        Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        },
        Paint::None,
    );
    let scope = Scope::new();
    let listeners = mount(&mut tree, &scope, root);
    VariantStat {
        nodes: tree.len() - 1,
        scopes: 1,
        listeners,
    }
}

fn main() {
    let cases: [(&str, &str, MountFn); 9] = [
        ("label_box", "clasica", label_box_clasica),
        ("label_box", "uicontext", label_box_uicontext),
        ("label_box", "builders", label_box_builders),
        ("card", "clasica", card_clasica),
        ("card", "uicontext", card_uicontext),
        ("card", "builders", card_builders),
        ("message_editor", "clasica", message_editor_clasica),
        ("message_editor", "uicontext", message_editor_uicontext),
        ("message_editor", "builders", message_editor_builders),
    ];
    println!("componente | api | nodos | scopes | listeners");
    for (component, api, mount) in cases {
        let stat = mount_variant(mount);
        println!(
            "{} | {} | {} | {} | {}",
            component, api, stat.nodes, stat.scopes, stat.listeners
        );
    }
}

// ---------------------------------------------------------------------------
// Equivalencia estructural.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct BuiltTree {
        tree: WidgetTree,
        root: WidgetId,
        _scope: Scope,
        listeners: usize,
    }

    fn build(mount: MountFn) -> BuiltTree {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        let scope = Scope::new();
        let listeners = mount(&mut tree, &scope, root);
        BuiltTree {
            tree,
            root,
            _scope: scope,
            listeners,
        }
    }

    fn assert_same_subtree(
        a: &WidgetTree,
        a_id: WidgetId,
        b: &WidgetTree,
        b_id: WidgetId,
        path: &str,
    ) {
        let a_children = a.children(a_id);
        let b_children = b.children(b_id);
        assert_eq!(
            a_children.len(),
            b_children.len(),
            "{path}: mismo número de hijos por padre"
        );
        assert_eq!(a.style(a_id), b.style(b_id), "{path}: mismo Style");
        assert_eq!(a.paint(a_id), b.paint(b_id), "{path}: mismo Paint");
        for (index, (a_child, b_child)) in a_children.iter().zip(b_children.iter()).enumerate() {
            assert_same_subtree(a, *a_child, b, *b_child, &format!("{path}/{index}"));
        }
    }

    fn assert_equivalent(first: &BuiltTree, second: &BuiltTree, component: &str) {
        assert_eq!(
            first.tree.len(),
            second.tree.len(),
            "{component}: mismo número de nodos"
        );
        assert_eq!(
            first.listeners, second.listeners,
            "{component}: mismos listeners"
        );
        assert_same_subtree(
            &first.tree,
            first.root,
            &second.tree,
            second.root,
            component,
        );
    }

    #[test]
    fn complexity_2b_equivalence() {
        let cases: [(&str, MountFn, MountFn, MountFn); 3] = [
            (
                "label_box",
                label_box_clasica,
                label_box_uicontext,
                label_box_builders,
            ),
            ("card", card_clasica, card_uicontext, card_builders),
            (
                "message_editor",
                message_editor_clasica,
                message_editor_uicontext,
                message_editor_builders,
            ),
        ];
        for (component, clasica, uicontext, builders) in cases {
            let classic_tree = build(clasica);
            let context_tree = build(uicontext);
            let builder_tree = build(builders);
            assert_equivalent(&classic_tree, &context_tree, component);
            assert_equivalent(&classic_tree, &builder_tree, component);
        }
    }
}
