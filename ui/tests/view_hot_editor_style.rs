//! Estilo tipográfico y eventos de bloque en editores `view!`.
#![cfg(debug_assertions)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use engine::{
    keyboard::{EngineKey, KeyInfo, KeyModifiers},
    state::Signal,
    taffy::{LengthPercentage, Size, Style},
    text_edit::TextEditSnapshot,
    tree::{Paint, WidgetId, WidgetTree},
};
use ui::{ContextStore, Scope, UiContext};

struct Model {
    text: Signal<String>,
    enter_calls: AtomicUsize,
    backspace_calls: AtomicUsize,
}

impl Model {
    fn on_enter(&self, _snapshot: &TextEditSnapshot) -> bool {
        self.enter_calls.fetch_add(1, Ordering::SeqCst);
        true
    }

    fn on_backspace(&self, _snapshot: &TextEditSnapshot) -> bool {
        self.backspace_calls.fetch_add(1, Ordering::SeqCst);
        false
    }
}

fn host(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn find_text_paint(tree: &WidgetTree, root: WidgetId, content: &str) -> Option<Paint> {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let Paint::Text { content: text, .. } = tree.paint(id)
            && text == content
        {
            return Some(tree.paint(id).clone());
        }
        stack.extend(tree.children(id).iter().copied());
    }
    None
}

fn editor_id(view_id: &str, key: &str) -> WidgetId {
    match ui::hot::editor_handle_for_test(view_id, key).expect("editor registrado") {
        ui::hot::EditorHandle::TextField(handle) => handle.borrow().id(),
        ui::hot::EditorHandle::TextArea(handle) => handle.borrow().id(),
    }
}

fn enter_key() -> KeyInfo {
    KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    }
}

fn backspace_key() -> KeyInfo {
    KeyInfo {
        key: EngineKey::Backspace,
        text: None,
        modifiers: KeyModifiers::default(),
    }
}

fn character_key(ch: char) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(ch),
        text: Some(ch),
        modifiers: KeyModifiers::default(),
    }
}

#[test]
fn editor_typography_and_block_actions_mount_through_view_macro() {
    let model = Arc::new(Model {
        text: Signal::new(String::new()),
        enter_calls: AtomicUsize::new(0),
        backspace_calls: AtomicUsize::new(0),
    });
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    let context = ContextStore::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui.set_context_store(&context);
        let _ = ui::view!(ui => Column {
            key: "root",
            TextArea {
                key: "area",
                text: bind(model.text),
                placeholder: "Descripción",
                font_size: 17,
                font_weight: "bold",
                line_height: 1.6,
                text_align: "center",
                placeholder_color: "#445566",
                background: "#00000000",
                border: 0,
                padding: 0,
                on_enter: action(model.on_enter),
                on_backspace_at_start: action(model.on_backspace)
            }
            TextField {
                key: "field",
                text: "",
                placeholder: "Título",
                font_size: 30,
                weight: "bold",
                text_align: "center",
                background: "#00000000",
                border: 0,
                padding: 0,
                on_enter: action(model.on_enter),
                on_backspace_at_start: action(model.on_backspace)
            }
        });
    }

    let view_id = ui::hot::last_registered_view_id().expect("vista hot registrada");
    let area = editor_id(&view_id, "area");
    let field = editor_id(&view_id, "field");
    assert_eq!(
        tree.paint(area),
        &Paint::Solid {
            color: [0.0, 0.0, 0.0, 0.0],
        }
    );
    assert_eq!(
        tree.style(area).padding.left,
        LengthPercentage::length(0.0),
        "TextArea padding se aplica dentro del motor, no al border box"
    );
    assert_eq!(
        tree.style(field).padding.left,
        LengthPercentage::length(0.0)
    );
    assert!(matches!(
        find_text_paint(&tree, area, "Descripción"),
        Some(Paint::Text {
            font_size: 17.0,
            color,
            weight: Some(700.0),
            ..
        }) if color == ui::__view::srgb_rgba_from_hex(0x445566, 1.0)
    ));
    assert!(matches!(
        find_text_paint(&tree, field, "Título"),
        Some(Paint::Text {
            font_size: 30.0,
            weight: Some(700.0),
            ..
        })
    ));

    assert!(tree.compute_layout(
        parent,
        Size {
            width: 480.0,
            height: 320.0,
        }
    ));
    assert_eq!(
        tree.border(area).map(|border| border.width),
        Some(0.0),
        "border: 0 no reserva grosor"
    );
    assert_eq!(tree.border(field).map(|border| border.width), Some(0.0));

    tree.set_focus(Some(area));
    assert!(tree.invoke_on_key(area, &enter_key()));
    assert!(tree.invoke_on_key(area, &backspace_key()));
    assert_eq!(model.enter_calls.load(Ordering::SeqCst), 1);
    assert_eq!(model.backspace_calls.load(Ordering::SeqCst), 1);
    assert_eq!(model.text.get(), "", "los eventos no insertan/borran texto");

    scope.dismount(&mut tree);
}

#[test]
fn hot_editor_visual_props_update_in_place_and_removal_restores_defaults() {
    let model = Arc::new(Model {
        text: Signal::new(String::new()),
        enter_calls: AtomicUsize::new(0),
        backspace_calls: AtomicUsize::new(0),
    });
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    let context = ContextStore::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui.set_context_store(&context);
        let _ = ui::view!(ui => Column {
            key: "root",
            TextArea {
                key: "area",
                text: bind(model.text),
                placeholder: "Descripción",
                font_size: 17,
                weight: "normal",
                line_height: 1.4,
                text_align: "start",
                placeholder_color: "#445566",
                background: "#00000000",
                border: 0,
                padding: 0,
                on_enter: action(model.on_enter),
                on_backspace_at_start: action(model.on_backspace)
            }
        });
    }

    let view_id = ui::hot::last_registered_view_id().expect("vista hot registrada");
    let area = editor_id(&view_id, "area");
    let before_nodes = tree.len();
    let old_ir = ui_view::parse_view(
        r##"Column { key: "root"
            TextArea { key: "area", text: bind(model.text), placeholder: "Descripción",
                font_size: 17, weight: "normal", line_height: 1.4, text_align: "start",
                placeholder_color: "#445566", background: "#00000000", border: 0, padding: 0,
                on_enter: action(model.on_enter), on_backspace_at_start: action(model.on_backspace) }
        }"##
            .parse()
            .unwrap(),
    )
    .unwrap();
    let styled_ir = ui_view::parse_view(
        r##"Column { key: "root"
            TextArea { key: "area", text: bind(model.text), placeholder: "Descripción",
                font_size: 21, font_weight: "bold", line_height: 1.8, text_align: "end",
                placeholder_color: "#AABBCC", background: "#11223344", border: 2,
                border_color: "#556677", padding: 4,
                on_enter: action(model.on_enter), on_backspace_at_start: action(model.on_backspace) }
        }"##
            .parse()
            .unwrap(),
    )
    .unwrap();
    ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&old_ir)).unwrap();
    ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&styled_ir))
        .expect("tipografía y visuales admiten hot reload");

    assert_eq!(editor_id(&view_id, "area"), area, "no remonta el editor");
    assert_eq!(tree.len(), before_nodes, "no crea ni elimina nodos");
    assert_eq!(tree.style(area).padding.left, LengthPercentage::length(0.0));
    assert_eq!(tree.border(area).unwrap().width, 2.0);
    assert_eq!(
        tree.paint(area),
        &Paint::Solid {
            color: ui::__view::srgb_rgba_from_hex(0x112233, 0x44 as f32 / 255.0),
        }
    );
    assert!(matches!(
        find_text_paint(&tree, area, "Descripción"),
        Some(Paint::Text {
            font_size: 21.0,
            weight: Some(700.0),
            color,
            ..
        }) if color == ui::__view::srgb_rgba_from_hex(0xAABBCC, 1.0)
    ));
    let content = *tree.children(area).first().expect("content interno");
    assert_eq!(
        tree.style(content).padding.left,
        LengthPercentage::length(4.0),
        "padding: 4 se actualiza en el content editor"
    );

    let plain_ir = ui_view::parse_view(
        r#"Column { key: "root"
            TextArea { key: "area", text: bind(model.text), placeholder: "Descripción",
                on_enter: action(model.on_enter), on_backspace_at_start: action(model.on_backspace) }
        }"#
            .parse()
            .unwrap(),
    )
    .unwrap();
    ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&plain_ir))
        .expect("quitar overrides restaura defaults del montaje");
    assert_eq!(editor_id(&view_id, "area"), area);
    assert_eq!(tree.border(area).map(|border| border.width), Some(0.0));
    assert_eq!(
        tree.style(content).padding.left,
        LengthPercentage::length(10.0)
    );
    assert!(matches!(
        tree.paint(area),
        Paint::Solid { color } if color[3] > 0.0
    ));
    assert!(matches!(
        find_text_paint(&tree, area, "Descripción"),
        Some(Paint::Text {
            font_size: 14.0,
            weight: None,
            ..
        })
    ));

    let swapped_handlers_ir = ui_view::parse_view(
        r#"Column { key: "root"
            TextArea { key: "area", text: bind(model.text),
                on_enter: action(model.on_backspace),
                on_backspace_at_start: action(model.on_enter) }
        }"#
        .parse()
        .unwrap(),
    )
    .unwrap();
    let before_rejected_hot = tree.len();
    assert!(matches!(
        ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&swapped_handlers_ir)),
        Err(ui::hot::HotError::NeedsRebuild(reason))
            if reason.contains("no registrada para on_enter")
    ));
    assert_eq!(editor_id(&view_id, "area"), area);
    assert_eq!(tree.len(), before_rejected_hot, "REBUILD no muta el árbol");
    tree.set_focus(Some(area));
    assert!(tree.invoke_on_key(area, &enter_key()));
    assert!(tree.invoke_on_key(area, &backspace_key()));
    assert_eq!(
        model.enter_calls.load(Ordering::SeqCst),
        1,
        "el rechazo conserva el interceptor original de Enter"
    );
    assert_eq!(
        model.backspace_calls.load(Ordering::SeqCst),
        1,
        "el rechazo conserva el interceptor original de Backspace"
    );

    scope.dismount(&mut tree);
}

#[test]
fn text_field_block_handlers_reject_unregistered_payload_signature_without_mutation() {
    let model = Arc::new(Model {
        text: Signal::new(String::new()),
        enter_calls: AtomicUsize::new(0),
        backspace_calls: AtomicUsize::new(0),
    });
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    let context = ContextStore::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui.set_context_store(&context);
        let _ = ui::view!(ui => Column {
            key: "root",
            TextField {
                key: "field",
                text: "",
                on_enter: action(model.on_enter),
                on_backspace_at_start: action(model.on_backspace)
            }
        });
    }

    let view_id = ui::hot::last_registered_view_id().expect("vista hot registrada");
    let field = editor_id(&view_id, "field");
    let old_ir = ui_view::parse_view(
        r#"Column { key: "root"
            TextField { key: "field", text: "",
                on_enter: action(model.on_enter),
                on_backspace_at_start: action(model.on_backspace) }
        }"#
        .parse()
        .unwrap(),
    )
    .unwrap();
    let swapped_ir = ui_view::parse_view(
        r#"Column { key: "root"
            TextField { key: "field", text: "",
                on_enter: action(model.on_backspace),
                on_backspace_at_start: action(model.on_enter) }
        }"#
        .parse()
        .unwrap(),
    )
    .unwrap();
    ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&old_ir)).unwrap();
    let before_rejected_hot = tree.len();
    assert!(matches!(
        ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&swapped_ir)),
        Err(ui::hot::HotError::NeedsRebuild(reason))
            if reason.contains("no registrada para on_enter")
    ));

    assert_eq!(editor_id(&view_id, "field"), field);
    assert_eq!(tree.len(), before_rejected_hot, "REBUILD no muta el árbol");
    tree.set_focus(Some(field));
    assert!(tree.invoke_on_key(field, &enter_key()));
    assert!(tree.invoke_on_key(field, &backspace_key()));
    assert_eq!(model.enter_calls.load(Ordering::SeqCst), 1);
    assert_eq!(model.backspace_calls.load(Ordering::SeqCst), 1);

    scope.dismount(&mut tree);
}

struct ChangeModel {
    text: Signal<String>,
    first_calls: AtomicUsize,
    second_calls: AtomicUsize,
}

impl ChangeModel {
    fn first(&self) {
        self.first_calls.fetch_add(1, Ordering::SeqCst);
    }

    fn second(&self) {
        self.second_calls.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn text_area_on_change_hot_updates_to_another_registered_action() {
    let model = Arc::new(ChangeModel {
        text: Signal::new(String::new()),
        first_calls: AtomicUsize::new(0),
        second_calls: AtomicUsize::new(0),
    });
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    let context = ContextStore::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui.set_context_store(&context);
        let _ = ui::view!(ui => Column {
            key: "root",
            TextArea {
                key: "area",
                text: bind(model.text),
                on_change: action(model.first)
            }
            TextField {
                key: "registered-action",
                text: "",
                on_change: action(model.second)
            }
        });
    }

    let view_id = ui::hot::last_registered_view_id().expect("vista hot registrada");
    let area = editor_id(&view_id, "area");
    let before_nodes = tree.len();
    let old_ir = ui_view::parse_view(
        r#"Column { key: "root"
            TextArea { key: "area", text: bind(model.text), on_change: action(model.first) }
            TextField { key: "registered-action", text: "", on_change: action(model.second) }
        }"#
        .parse()
        .unwrap(),
    )
    .unwrap();
    let changed_ir = ui_view::parse_view(
        r#"Column { key: "root"
            TextArea { key: "area", text: bind(model.text), on_change: action(model.second) }
            TextField { key: "registered-action", text: "", on_change: action(model.second) }
        }"#
        .parse()
        .unwrap(),
    )
    .unwrap();
    ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&old_ir)).unwrap();
    ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&changed_ir))
        .expect("on_change de TextArea se actualiza con una action registrada");
    assert_eq!(editor_id(&view_id, "area"), area);
    assert_eq!(tree.len(), before_nodes);

    tree.set_focus(Some(area));
    assert!(tree.invoke_on_key(area, &character_key('x')));
    assert_eq!(model.text.get(), "x", "el bind sigue recibiendo on_change");
    assert_eq!(model.first_calls.load(Ordering::SeqCst), 0);
    assert_eq!(model.second_calls.load(Ordering::SeqCst), 1);
    scope.dismount(&mut tree);
}
