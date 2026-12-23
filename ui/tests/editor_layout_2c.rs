//! U3 (2C): layout exterior de editores y su preservación.
//!
//! Los setters de layout clonan el Style del raíz una vez tras el montaje y
//! solo tocan campos exteriores. Estos tests comprueban que el parche
//! sobrevive a la edición, foco, selección, scroll, re-layout y (en TextArea)
//! a los cambios de modo de altura.

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::taffy::{
    AlignItems, Dimension, FlexDirection, LengthPercentage, LengthPercentageAuto, Size, Style,
};
use engine::tree::{Axis, Paint, WidgetId, WidgetTree};
use ui::controls::selectable_text::{
    SelectableTextHandle, SelectableTextProps, mount_selectable_text_styled,
};
use ui::controls::text_area::{
    TextAreaHandle, TextAreaHeightMode, TextAreaProps, mount_text_area_styled,
};
use ui::controls::text_field::{TextFieldHandle, TextFieldProps, mount_text_field_styled};
use ui::{ContextStore, EditorTextStyle, Scope, UiContext, percent};

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn viewport(width: f32, height: f32) -> Size<f32> {
    Size { width, height }
}

fn relayout(tree: &mut WidgetTree, root: WidgetId, width: f32, height: f32) {
    assert!(tree.compute_layout(root, viewport(width, height)));
    let _ = tree.run_post_layout_hooks();
}

fn press(tree: &mut WidgetTree, id: WidgetId, key: EngineKey) {
    let info = KeyInfo {
        key,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(tree.invoke_on_key(id, &info), "la tecla debe consumirse");
}

fn lpa(px: f32) -> LengthPercentageAuto {
    ui::Extent::from(px).into()
}

fn margin_px(px: f32) -> LengthPercentageAuto {
    ui::LengthAuto::from(px).into()
}

/// Campos exteriores comunes de TF/TA/ST.
struct Exterior {
    width: Dimension,
    min_width: LengthPercentageAuto,
    max_width: LengthPercentageAuto,
    grow: f32,
    shrink: f32,
    margin_top: LengthPercentageAuto,
    margin_right: LengthPercentageAuto,
    margin_bottom: LengthPercentageAuto,
    margin_left: LengthPercentageAuto,
}

fn assert_exterior(tree: &WidgetTree, id: WidgetId, expected: &Exterior) {
    let style = tree.style(id);
    assert_eq!(style.size.width, expected.width, "width");
    assert_eq!(style.min_size.width, expected.min_width, "min_width");
    assert_eq!(style.max_size.width, expected.max_width, "max_width");
    assert_eq!(style.flex_grow, expected.grow, "grow");
    assert_eq!(style.flex_shrink, expected.shrink, "shrink");
    assert_eq!(style.margin.top, expected.margin_top, "margin_top");
    assert_eq!(style.margin.right, expected.margin_right, "margin_right");
    assert_eq!(style.margin.bottom, expected.margin_bottom, "margin_bottom");
    assert_eq!(style.margin.left, expected.margin_left, "margin_left");
}

fn mount_tf_with_layout(mut tree: WidgetTree) -> (WidgetTree, WidgetId, TextFieldHandle) {
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .width(240.0)
            .min_width(80.0)
            .max_width(400.0)
            .grow(1.0)
            .shrink(0.25)
            .margin(6.0)
            .margin_top(2.0)
            .align_self(AlignItems::START)
            .mount()
            .expect("montaje válido")
    };
    (tree, root, handle)
}

#[test]
fn editor_layout_2c_tf_exterior_persists_across_edits() {
    let (mut tree, root, mut handle) = mount_tf_with_layout(WidgetTree::new());
    let id = handle.id();
    let expected = Exterior {
        width: Dimension::length(240.0),
        min_width: lpa(80.0),
        max_width: lpa(400.0),
        grow: 1.0,
        shrink: 0.25,
        margin_top: margin_px(2.0),
        margin_right: margin_px(6.0),
        margin_bottom: margin_px(6.0),
        margin_left: margin_px(6.0),
    };

    // Escribir y borrar con eventos reales de teclado.
    press(&mut tree, id, EngineKey::Character('a'));
    press(&mut tree, id, EngineKey::Backspace);
    assert_exterior(&tree, id, &expected);

    // set_value, foco y blur.
    handle.set_value(&mut tree, "texto");
    handle.focus(&mut tree);
    assert_exterior(&tree, id, &expected);
    tree.set_focus(None);
    assert_exterior(&tree, id, &expected);

    // Selección y scroll horizontal.
    handle.set_selection(&mut tree, 0, 3);
    handle.select_all(&mut tree);
    handle.scroll_to_end(&mut tree, Axis::X);
    handle.scroll_to_start(&mut tree, Axis::X);
    handle.clear_selection(&mut tree);
    assert_exterior(&tree, id, &expected);

    // Re-layout con viewport distinto.
    relayout(&mut tree, root, 800.0, 600.0);
    assert_exterior(&tree, id, &expected);
    relayout(&mut tree, root, 320.0, 200.0);
    assert_exterior(&tree, id, &expected);

    let style = tree.style(id);
    assert_eq!(style.align_self, Some(AlignItems::START));
}

#[test]
fn editor_layout_2c_tf_default_style_matches_classic() {
    let store = ContextStore::new();

    let mut builder_tree = WidgetTree::new();
    let builder_root = root(&mut builder_tree);
    let builder_scope = Scope::new();
    let builder = {
        let mut cx = UiContext::new(&mut builder_tree, &builder_scope, builder_root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field().mount().expect("montaje válido")
    };

    let mut classic_tree = WidgetTree::new();
    let classic_root = root(&mut classic_tree);
    let classic_scope = Scope::new();
    let classic = mount_text_field_styled(
        &mut classic_tree,
        &classic_scope,
        &store,
        Some(classic_root),
        TextFieldProps::default(),
        &EditorTextStyle::default(),
    );

    assert_eq!(
        builder_tree.style(builder.id()),
        classic_tree.style(classic.id()),
        "sin setters el Style es idéntico al montaje clásico"
    );
    assert_eq!(builder_tree.style(builder.id()).flex_shrink, 0.0);
    assert_eq!(
        builder_tree.style(builder.id()).size.height,
        Dimension::length(40.0),
        "alto default de TF = 40 px"
    );
}

#[test]
fn editor_layout_2c_tf_height_uses_opts_and_padding_not_duplicated() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .height(64.0)
            .padding_x(7.0)
            .width(200.0)
            .mount()
            .expect("montaje válido")
    };
    let id = handle.id();

    assert_eq!(tree.style(id).size.height, Dimension::length(64.0));
    assert_eq!(tree.style(id).size.width, Dimension::length(200.0));
    assert_eq!(tree.style(id).padding.left, LengthPercentage::length(7.0));
    assert_eq!(tree.style(id).padding.right, LengthPercentage::length(7.0));
    assert_eq!(tree.style(id).padding.top, LengthPercentage::length(0.0));
    assert_eq!(tree.style(id).padding.bottom, LengthPercentage::length(0.0));

    relayout(&mut tree, root, 500.0, 300.0);
    let height = tree.layout(id).expect("layout del campo").size.height;
    assert!((height - 64.0).abs() < 0.01, "alto medido {height}");
}

#[test]
fn editor_layout_2c_tf_last_width_wins_and_shrink_default_is_zero() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .width(300.0)
            .fill_width()
            .mount()
            .expect("montaje válido")
    };
    assert_eq!(
        tree.style(handle.id()).size.width,
        Dimension::percent(1.0),
        "fill_width después de width gana"
    );
    assert_eq!(tree.style(handle.id()).flex_shrink, 0.0);
}

fn mount_ta_with_layout(mut tree: WidgetTree) -> (WidgetTree, WidgetId, TextAreaHandle) {
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .width(percent(50.0))
            .min_width(120.0)
            .max_width(700.0)
            .grow(1.0)
            .shrink(0.5)
            .margin_x(4.0)
            .margin_bottom(3.0)
            .height(120.0)
            .auto_height()
            .mount()
            .expect("montaje válido")
    };
    (tree, root, handle)
}

fn ta_expected() -> Exterior {
    Exterior {
        width: Dimension::percent(0.5),
        min_width: lpa(120.0),
        max_width: lpa(700.0),
        grow: 1.0,
        shrink: 0.5,
        margin_top: margin_px(0.0),
        margin_right: margin_px(4.0),
        margin_bottom: margin_px(3.0),
        margin_left: margin_px(4.0),
    }
}

#[test]
fn editor_layout_2c_ta_exterior_persists_across_edits_and_height_modes() {
    let (mut tree, root, handle) = mount_ta_with_layout(WidgetTree::new());
    let id = handle.id();

    // Escribir, borrar, set_value, foco/blur, selección y scroll.
    press(&mut tree, id, EngineKey::Character('a'));
    press(&mut tree, id, EngineKey::Backspace);
    assert_exterior(&tree, id, &ta_expected());
    handle.set_value(&mut tree, "uno\ndos\ntres");
    handle.focus(&mut tree);
    tree.set_focus(None);
    handle.set_selection(&mut tree, 0, 3);
    handle.clear_selection(&mut tree);
    let _ = handle.scroll_by(&mut tree, 0.0, 10.0);
    assert_exterior(&tree, id, &ta_expected());

    relayout(&mut tree, root, 900.0, 700.0);
    assert_exterior(&tree, id, &ta_expected());

    // El modo de altura se puede cambiar después: reescribe solo altura y
    // align_self; el parche exterior debe sobrevivir.
    handle.set_height_mode(&mut tree, TextAreaHeightMode::Fixed);
    assert_exterior(&tree, id, &ta_expected());
    handle.set_height_mode(&mut tree, TextAreaHeightMode::Content);
    assert_exterior(&tree, id, &ta_expected());
    assert_eq!(tree.style(id).size.height, Dimension::auto());
    handle.set_height_mode(
        &mut tree,
        TextAreaHeightMode::Auto {
            min_height: 40.0,
            max_height: Some(120.0),
        },
    );
    assert_exterior(&tree, id, &ta_expected());
    handle.set_height_mode(&mut tree, TextAreaHeightMode::Fixed);
    assert_exterior(&tree, id, &ta_expected());

    relayout(&mut tree, root, 480.0, 320.0);
    assert_exterior(&tree, id, &ta_expected());
}

#[test]
fn editor_layout_2c_ta_auto_height_grows_with_exterior_intact() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .value("una")
            .auto_height()
            .width(percent(60.0))
            .min_width(100.0)
            .max_width(800.0)
            .margin_left(2.0)
            .mount()
            .expect("montaje válido")
    };
    let id = handle.id();
    let expected = Exterior {
        width: Dimension::percent(0.6),
        min_width: lpa(100.0),
        max_width: lpa(800.0),
        grow: 0.0,
        shrink: 0.0,
        margin_top: margin_px(0.0),
        margin_right: margin_px(0.0),
        margin_bottom: margin_px(0.0),
        margin_left: margin_px(2.0),
    };
    relayout(&mut tree, root, 700.0, 500.0);
    let one_line = tree.layout(id).expect("layout del área").size.height;
    assert_exterior(&tree, id, &expected);

    handle.set_value(&mut tree, "uno\ndos\ntres\ncuatro\ncinco");
    relayout(&mut tree, root, 700.0, 500.0);
    let many_lines = tree.layout(id).expect("layout del área").size.height;
    assert!(
        many_lines > one_line,
        "el alto crece con el contenido ({many_lines} > {one_line})"
    );
    assert_exterior(&tree, id, &expected);
}

#[test]
fn editor_layout_2c_ta_default_style_matches_classic() {
    let store = ContextStore::new();

    let mut builder_tree = WidgetTree::new();
    let builder_root = root(&mut builder_tree);
    let builder_scope = Scope::new();
    let builder = {
        let mut cx = UiContext::new(&mut builder_tree, &builder_scope, builder_root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area().mount().expect("montaje válido")
    };

    let mut classic_tree = WidgetTree::new();
    let classic_root = root(&mut classic_tree);
    let classic_scope = Scope::new();
    let classic = mount_text_area_styled(
        &mut classic_tree,
        &classic_scope,
        &store,
        Some(classic_root),
        TextAreaProps::new(""),
        &EditorTextStyle::default(),
    );

    assert_eq!(
        builder_tree.style(builder.id()),
        classic_tree.style(classic.id()),
        "sin setters el Style es idéntico al montaje clásico"
    );
    assert_eq!(builder_tree.style(builder.id()).flex_shrink, 0.0);
}

#[test]
fn editor_layout_2c_ta_patch_never_touches_height_fields() {
    let store = ContextStore::new();

    let mut plain_tree = WidgetTree::new();
    let plain_root = root(&mut plain_tree);
    let plain_scope = Scope::new();
    let plain = {
        let mut cx = UiContext::new(&mut plain_tree, &plain_scope, plain_root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .height(150.0)
            .min_height(40.0)
            .max_height(200.0)
            .mount()
            .expect("montaje válido")
    };

    let mut patched_tree = WidgetTree::new();
    let patched_root = root(&mut patched_tree);
    let patched_scope = Scope::new();
    let patched = {
        let mut cx = UiContext::new(&mut patched_tree, &patched_scope, patched_root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .height(150.0)
            .min_height(40.0)
            .max_height(200.0)
            .width(300.0)
            .grow(1.0)
            .margin(9.0)
            .mount()
            .expect("montaje válido")
    };

    let plain_style = plain_tree.style(plain.id());
    let patched_style = patched_tree.style(patched.id());
    assert_eq!(patched_style.size.height, plain_style.size.height);
    assert_eq!(patched_style.min_size.height, plain_style.min_size.height);
    assert_eq!(patched_style.max_size.height, plain_style.max_size.height);
    assert_eq!(patched_style.align_self, plain_style.align_self);
}

#[test]
fn editor_layout_2c_ta_last_width_wins() {
    let store = ContextStore::new();

    let px_last = {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let handle = cx
            .text_area()
            .width(percent(50.0))
            .width(280.0)
            .mount()
            .expect("montaje válido");
        tree.style(handle.id()).size.width
    };
    assert_eq!(px_last, Dimension::length(280.0));

    let percent_last = {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let handle = cx
            .text_area()
            .width(280.0)
            .width(percent(50.0))
            .mount()
            .expect("montaje válido");
        tree.style(handle.id()).size.width
    };
    assert_eq!(percent_last, Dimension::percent(0.5));
}

#[test]
fn editor_layout_2c_ta_padding_not_duplicated() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .padding_x(7.0)
            .padding_y(5.0)
            .width(200.0)
            .margin(3.0)
            .mount()
            .expect("montaje válido")
    };
    let id = handle.id();

    // El padding vive en el hijo `content`, no en el raíz.
    let root_padding = tree.style(id).padding;
    assert_eq!(root_padding.left, LengthPercentage::length(0.0));
    assert_eq!(root_padding.top, LengthPercentage::length(0.0));
    assert_eq!(root_padding.right, LengthPercentage::length(0.0));
    assert_eq!(root_padding.bottom, LengthPercentage::length(0.0));

    let content = tree
        .children(id)
        .iter()
        .copied()
        .find(|child| tree.style(*child).padding.left == LengthPercentage::length(7.0))
        .expect("hijo content con el padding de las props");
    let padding = tree.style(content).padding;
    assert_eq!(padding.left, LengthPercentage::length(7.0));
    assert_eq!(padding.right, LengthPercentage::length(7.0));
    assert_eq!(padding.top, LengthPercentage::length(5.0));
    assert_eq!(padding.bottom, LengthPercentage::length(5.0));
}

fn mount_st_with_layout(mut tree: WidgetTree) -> (WidgetTree, WidgetId, SelectableTextHandle) {
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.selectable_text("inicial")
            .width(percent(50.0))
            .min_width(100.0)
            .max_width(600.0)
            .grow(1.0)
            .shrink(0.5)
            .margin(5.0)
            .margin_left(2.0)
            .align_self(AlignItems::START)
            .mount()
            .expect("montaje válido")
    };
    (tree, root, handle)
}

fn st_expected() -> Exterior {
    Exterior {
        width: Dimension::percent(0.5),
        min_width: lpa(100.0),
        max_width: lpa(600.0),
        grow: 1.0,
        shrink: 0.5,
        margin_top: margin_px(5.0),
        margin_right: margin_px(5.0),
        margin_bottom: margin_px(5.0),
        margin_left: margin_px(2.0),
    }
}

#[test]
fn editor_layout_2c_st_exterior_persists_across_edits_and_resize() {
    let (mut tree, root, handle) = mount_st_with_layout(WidgetTree::new());
    let id = handle.id();

    handle.set_text(&mut tree, "uno\ndos\ntres");
    assert_exterior(&tree, id, &st_expected());

    // ST no expone selección programática ni foco; la vía pública más cercana
    // es limpiar la selección y usar scroll/re-layout del árbol.
    handle.clear_selection(&mut tree);
    let _ = tree.scroll_by(id, 0.0, 10.0);
    assert_exterior(&tree, id, &st_expected());

    relayout(&mut tree, root, 900.0, 700.0);
    assert_exterior(&tree, id, &st_expected());
    relayout(&mut tree, root, 320.0, 240.0);
    assert_exterior(&tree, id, &st_expected());

    assert_eq!(tree.style(id).align_self, Some(AlignItems::START));
}

#[test]
fn editor_layout_2c_st_default_style_matches_classic() {
    let store = ContextStore::new();

    let mut builder_tree = WidgetTree::new();
    let builder_root = root(&mut builder_tree);
    let builder_scope = Scope::new();
    let builder = {
        let mut cx = UiContext::new(&mut builder_tree, &builder_scope, builder_root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.selectable_text("hola")
            .clipboard(ui::controls::selectable_text::SelectableClipboard::Disabled)
            .mount()
            .expect("montaje válido")
    };

    let mut classic_tree = WidgetTree::new();
    let classic_root = root(&mut classic_tree);
    let classic_scope = Scope::new();
    let classic = mount_selectable_text_styled(
        &mut classic_tree,
        &classic_scope,
        &store,
        Some(classic_root),
        SelectableTextProps {
            text: "hola".to_string(),
            clipboard: ui::controls::selectable_text::SelectableClipboard::Disabled,
            ..SelectableTextProps::new("")
        },
        &EditorTextStyle::default(),
    );

    assert_eq!(
        builder_tree.style(builder.id()),
        classic_tree.style(classic.id()),
        "sin setters el Style es idéntico al montaje clásico"
    );
    assert_eq!(builder_tree.style(builder.id()).flex_shrink, 0.0);
}

#[test]
fn editor_layout_2c_st_padding_not_duplicated() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.selectable_text("hola")
            .padding(6.0)
            .width(200.0)
            .clipboard(ui::controls::selectable_text::SelectableClipboard::Disabled)
            .mount()
            .expect("montaje válido")
    };
    let padding = tree.style(handle.id()).padding;
    assert_eq!(padding.left, LengthPercentage::length(6.0));
    assert_eq!(padding.right, LengthPercentage::length(6.0));
    assert_eq!(padding.top, LengthPercentage::length(6.0));
    assert_eq!(padding.bottom, LengthPercentage::length(6.0));
    assert_eq!(tree.style(handle.id()).size.width, Dimension::length(200.0));
}

// ---------------------------------------------------------------------------
// Mediciones de layout real
// ---------------------------------------------------------------------------

fn tree_with_parent(width: f32, direction: FlexDirection) -> (WidgetTree, WidgetId, WidgetId) {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let parent = tree.create_widget(
        Some(root),
        Style {
            size: Size {
                width: Dimension::length(width),
                height: Dimension::length(200.0),
            },
            flex_direction: direction,
            ..Style::default()
        },
        Paint::None,
    );
    (tree, root, parent)
}

fn measured_width(tree: &WidgetTree, id: WidgetId) -> f32 {
    tree.layout(id).expect("layout del editor").size.width
}

fn measured_x(tree: &WidgetTree, id: WidgetId) -> f32 {
    tree.layout(id).expect("layout del editor").location.x
}

#[test]
fn editor_layout_2c_measured_width_percent_half_parent() {
    // TextField
    let (mut tree, root, parent) = tree_with_parent(400.0, FlexDirection::Column);
    let scope = Scope::new();
    let store = ContextStore::new();
    let tf = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .width(percent(50.0))
            .mount()
            .expect("montaje válido")
    };
    relayout(&mut tree, root, 800.0, 600.0);
    assert!((measured_width(&tree, tf.id()) - 200.0).abs() < 0.01);

    // TextArea
    let (mut tree, root, parent) = tree_with_parent(400.0, FlexDirection::Column);
    let scope = Scope::new();
    let ta = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area()
            .width(percent(50.0))
            .mount()
            .expect("montaje válido")
    };
    relayout(&mut tree, root, 800.0, 600.0);
    assert!((measured_width(&tree, ta.id()) - 200.0).abs() < 0.01);

    // SelectableText
    let (mut tree, root, parent) = tree_with_parent(400.0, FlexDirection::Column);
    let scope = Scope::new();
    let st = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.selectable_text("hola")
            .width(percent(50.0))
            .clipboard(ui::controls::selectable_text::SelectableClipboard::Disabled)
            .mount()
            .expect("montaje válido")
    };
    relayout(&mut tree, root, 800.0, 600.0);
    assert!((measured_width(&tree, st.id()) - 200.0).abs() < 0.01);
}

#[test]
fn editor_layout_2c_measured_margin_shifts_origin() {
    let (mut tree, root, parent) = tree_with_parent(400.0, FlexDirection::Column);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .width(120.0)
            .margin_left(20.0)
            .margin_top(11.0)
            .mount()
            .expect("montaje válido")
    };
    relayout(&mut tree, root, 800.0, 600.0);
    assert!(
        (measured_x(&tree, handle.id()) - 20.0).abs() < 0.01,
        "margin-left"
    );
    let layout = tree.layout(handle.id()).expect("layout del editor");
    assert!((layout.location.y - 11.0).abs() < 0.01, "margin-top");
}

#[test]
fn editor_layout_2c_measured_fill_width_occupies_parent() {
    // TextArea
    let (mut tree, root, parent) = tree_with_parent(420.0, FlexDirection::Column);
    let scope = Scope::new();
    let store = ContextStore::new();
    let ta = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_area().fill_width().mount().expect("montaje válido")
    };
    relayout(&mut tree, root, 800.0, 600.0);
    assert!((measured_width(&tree, ta.id()) - 420.0).abs() < 0.01);

    // SelectableText
    let (mut tree, root, parent) = tree_with_parent(420.0, FlexDirection::Column);
    let scope = Scope::new();
    let st = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.selectable_text("hola")
            .fill_width()
            .clipboard(ui::controls::selectable_text::SelectableClipboard::Disabled)
            .mount()
            .expect("montaje válido")
    };
    relayout(&mut tree, root, 800.0, 600.0);
    assert!((measured_width(&tree, st.id()) - 420.0).abs() < 0.01);
}

#[test]
fn editor_layout_2c_measured_max_width_percent_limits() {
    let (mut tree, root, parent) = tree_with_parent(400.0, FlexDirection::Column);
    let scope = Scope::new();
    let store = ContextStore::new();
    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .width(300.0)
            .max_width(percent(50.0))
            .mount()
            .expect("montaje válido")
    };
    relayout(&mut tree, root, 800.0, 600.0);
    assert!((measured_width(&tree, handle.id()) - 200.0).abs() < 0.01);
}

#[test]
fn editor_layout_2c_measured_shrink_row_compresses_only_shrinkable() {
    let (mut tree, root, parent) = tree_with_parent(300.0, FlexDirection::Row);
    let scope = Scope::new();
    let store = ContextStore::new();
    let (fixed, shrinkable) = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        let fixed = cx
            .text_field()
            .width(200.0)
            .mount()
            .expect("montaje válido");
        let shrinkable = cx
            .text_field()
            .width(200.0)
            .shrink(1.0)
            .mount()
            .expect("montaje válido");
        (fixed, shrinkable)
    };
    relayout(&mut tree, root, 800.0, 600.0);
    let fixed_width = measured_width(&tree, fixed.id());
    let shrinkable_width = measured_width(&tree, shrinkable.id());
    assert!(
        (fixed_width - 200.0).abs() < 0.01,
        "default shrink=0 no comprime"
    );
    assert!(
        shrinkable_width < 200.0,
        "shrink>0 comprime ({shrinkable_width})"
    );
    assert!((fixed_width + shrinkable_width - 300.0).abs() < 0.01);
}

#[test]
fn editor_layout_2c_measured_grow_distributes_space() {
    let (mut tree, root, parent) = tree_with_parent(400.0, FlexDirection::Row);
    let scope = Scope::new();
    let store = ContextStore::new();
    let (plain, grower) = {
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);
        let plain = cx
            .text_field()
            .width(100.0)
            .mount()
            .expect("montaje válido");
        let grower = cx
            .text_field()
            .width(100.0)
            .grow(1.0)
            .mount()
            .expect("montaje válido");
        (plain, grower)
    };
    relayout(&mut tree, root, 800.0, 600.0);
    assert!((measured_width(&tree, plain.id()) - 100.0).abs() < 0.01);
    assert!((measured_width(&tree, grower.id()) - 300.0).abs() < 0.01);
}
