//! Resolución de tokens de tema en el montaje compilado y en hot reload.
#![cfg(debug_assertions)]

use engine::taffy::{LengthPercentage, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::theme::Theme;
use ui::{ContextStore, Scope, UiContext};

fn host(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn mount_theme_view(tree: &mut WidgetTree, root: WidgetId, scope: &Scope, store: &ContextStore) {
    let mut ui = UiContext::new(tree, scope, root)
        .expect("contexto válido")
        .with_context_store(store);
    let _ = ui::view!(ui => Column {
        key: "root",
        padding: token(space_lg),
        radius: token(radius_md),
        background: token(surface),
        Text {
            key: "label",
            text: "Tema",
            font_size: token(font_size),
            color: token(on_surface),
        }
    });
}

const IR_LITERAL: &str = r#"Column { key="root" padding=token(space_lg) radius=token(radius_md) background=#FF0000 Text { key="label" text="Tema" font_size=token(font_size) color=token(on_surface) } }"#;
const IR_TOKEN_CHANGED: &str = r#"Column { key="root" padding=token(space_lg) radius=token(radius_md) background=token(primary) Text { key="label" text="Tema" font_size=token(font_size) color=token(on_surface) } }"#;

#[test]
fn tokens_resolve_on_mount_and_refresh_from_the_current_theme_during_hot_apply() {
    let mut tree = WidgetTree::new();
    let root = host(&mut tree);
    let mut scope = Scope::new();
    let store = ContextStore::new();
    let light = Theme::light();
    store.provide(light.clone());
    mount_theme_view(&mut tree, root, &scope, &store);

    let view_id = ui::hot::last_registered_view_id().expect("view registrada");
    assert!(
        view_id.ends_with("mount_theme_view#view0"),
        "la identidad incluye función y ordinal, no línea: {view_id}"
    );
    let column = tree.children(root)[0];
    let text = tree.children(column)[0];
    assert_eq!(
        tree.style(column).padding.left,
        LengthPercentage::length(16.0)
    );
    assert_eq!(tree.corner_radius(column), Some(8.0));
    assert_eq!(
        tree.paint(column),
        &Paint::Solid {
            color: light.surface.to_array()
        }
    );
    assert!(matches!(
        tree.paint(text),
        Paint::Text { color, font_size, .. }
            if *color == light.on_surface.to_array() && *font_size == light.font_size
    ));

    ui::hot::apply(&mut tree, &view_id, IR_LITERAL).expect("token → literal hot");
    assert_eq!(
        tree.paint(column),
        &Paint::Solid {
            color: engine::color::srgb_rgba_from_hex(0xFF_00_00, 1.0)
        }
    );

    let dark = Theme::dark();
    store.provide(dark.clone());
    ui::hot::apply(&mut tree, &view_id, IR_TOKEN_CHANGED).expect("literal → token hot");
    assert_eq!(
        tree.paint(column),
        &Paint::Solid {
            color: dark.primary.to_array()
        }
    );
    assert_eq!(
        tree.children(root)[0],
        column,
        "se conserva el nodo montado"
    );
    assert_eq!(
        tree.children(column)[0],
        text,
        "se conserva el texto montado"
    );
    scope.dismount(&mut tree);
}
