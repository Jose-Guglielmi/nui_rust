//! Flex sizing and IME behavior through the public `view!` consumer path.

use engine::taffy::{Size, Style};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

#[cfg(debug_assertions)]
fn encoded(source: &str) -> String {
    ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap())
}

fn host(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

#[test]
fn growing_scroll_resizes_with_keyboard_and_reveals_focused_field() {
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    let page;
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        page = ui::view!(ui => Column {
            key: "page", height: "100%", gap: 8,
            Text { key: "header", text: "Lista", height: 48 }
            Scroll { key: "list", grow: 1, direction: "vertical",
                Text { key: "row1", text: "1", height: 50 }
                Text { key: "row2", text: "2", height: 50 }
                Text { key: "row3", text: "3", height: 50 }
                Text { key: "row4", text: "4", height: 50 }
                Text { key: "row5", text: "5", height: 50 }
                Text { key: "row6", text: "6", height: 50 }
                Text { key: "row7", text: "7", height: 50 }
                Text { key: "row8", text: "8", height: 50 }
                Text { key: "row9", text: "9", height: 50 }
                Text { key: "row10", text: "10", height: 50 }
                Text { key: "row11", text: "11", height: 50 }
                Text { key: "row12", text: "12", height: 50 }
                Text { key: "row13", text: "13", height: 50 }
                Text { key: "row14", text: "14", height: 50 }
                Text { key: "row15", text: "15", height: 50 }
                Text { key: "row16", text: "16", height: 50 }
                Text { key: "row17", text: "17", height: 50 }
                Text { key: "row18", text: "18", height: 50 }
                Text { key: "row19", text: "19", height: 50 }
                Text { key: "row20", text: "20", height: 50 }
                TextField { key: "bottom-field", placeholder: "Campo al fondo" }
            }
        });
    }
    assert_eq!(tree.style(page).flex_grow, 0.0);
    let scroll = tree.children(page)[1];
    let field = *tree.children(scroll).last().unwrap();
    assert_eq!(tree.style(scroll).flex_grow, 1.0);
    assert_eq!(
        tree.style(scroll).min_size.height,
        engine::taffy::LengthPercentageAuto::length(0.0)
    );

    tree.set_ime_auto_avoidance(true);
    let viewport = Size {
        width: 400.0,
        height: 700.0,
    };
    tree.compute_layout(parent, viewport);
    let initial_height = tree.layout(scroll).unwrap().size.height;
    let initial_bottom = tree.layout(scroll).unwrap().location.y + initial_height;

    tree.set_focus(Some(field));
    tree.set_ime_keyboard_inset_for_test(300.0);
    tree.compute_layout(parent, viewport);
    tree.run_ime_avoidance_post_layout_for_test([viewport.width, viewport.height]);
    let reduced_height = tree.layout(scroll).unwrap().size.height;
    let reduced_bottom =
        tree.layout(scroll).unwrap().location.y + tree.layout(scroll).unwrap().size.height;
    assert!((initial_height - reduced_height - 300.0).abs() <= 20.0);
    assert!(reduced_bottom <= viewport.height - 300.0 + 1.0);

    let field_layout = tree.layout(field).unwrap();
    let offset = tree.scroll_offset(scroll)[1];
    assert!(offset > 0.0, "el reveal debe desplazar el Scroll");
    let scroll_top = tree.layout(scroll).unwrap().location.y;
    let field_top = scroll_top + field_layout.location.y - offset;
    let field_bottom = field_top + field_layout.size.height;
    assert!(field_top >= scroll_top - 1.0);
    assert!(field_bottom <= reduced_bottom + 1.0);

    tree.set_ime_keyboard_inset_for_test(0.0);
    tree.compute_layout(parent, viewport);
    tree.run_ime_avoidance_post_layout_for_test([viewport.width, viewport.height]);
    let restored_height = tree.layout(scroll).unwrap().size.height;
    assert!((restored_height - initial_height).abs() <= 2.0);
    assert!(initial_bottom > reduced_bottom);

    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
#[test]
fn grow_changes_in_hot_reload_without_replacing_scroll() {
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Scroll { key: "scroll", height: 80, Text { key: "line", text: "row" } });
    }
    let scroll = tree.children(parent)[0];
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let updated = encoded(
        r#"Scroll { key: "scroll", height: 80, grow: 1, shrink: 0.5, Text { key: "line", text: "row" } }"#,
    );
    ui::hot::apply(&mut tree, &view_id, &updated).expect("hot style update");
    assert_eq!(tree.children(parent)[0], scroll);
    assert_eq!(tree.style(scroll).flex_grow, 1.0);
    assert_eq!(tree.style(scroll).flex_shrink, 0.5);
    scope.dismount(&mut tree);
}
