//! Compila y ejecuta la expansión normal de `view!` fuera del modo hot.

use std::sync::Arc;

use engine::state::Signal;
use engine::taffy::Style;
use engine::text_edit::TextEditSnapshot;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{EditorRef, Scope, UiContext};

struct Item {
    id: u32,
    text: Signal<String>,
    editor: EditorRef,
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

struct Model {
    text: Signal<String>,
    visible: Signal<bool>,
    items: Signal<Vec<Arc<Item>>>,
    editor: EditorRef,
}

struct Toggle {
    enabled: Signal<bool>,
}

impl Toggle {
    fn disable(&self) {
        self.enabled.set(false);
    }
}

impl Model {
    fn enter(&self, _snapshot: &TextEditSnapshot) -> bool {
        true
    }

    fn backspace(&self, _snapshot: &TextEditSnapshot) {}

    fn changed(&self) {}
}

impl Item {
    fn enter(&self, _snapshot: &TextEditSnapshot) -> bool {
        true
    }

    fn backspace(&self, _snapshot: &TextEditSnapshot) {}

    fn changed(&self) {}
}

#[ui::component]
fn ReleaseLabel(ui: &mut UiContext<'_>, text: String) -> WidgetId {
    ui.text(text).mount().id()
}

fn tree_and_context() -> (WidgetTree, WidgetId, Scope) {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    (tree, root, Scope::new())
}

#[test]
fn editor_ref_inside_if_compiles_in_normal_expansion() {
    let (mut tree, root, mut scope) = tree_and_context();
    let visible = Signal::new(true);
    let editor = EditorRef::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        if visible {
            TextField { key: "field", editor_ref: ref(editor) }
        }
    });
    assert_eq!(tree.children(root).len(), 1);
    scope.dismount(&mut tree);
}

#[test]
fn editor_props_compile_and_mount_in_normal_expansion() {
    let (mut tree, root, mut scope) = tree_and_context();
    let model = Arc::new(Model {
        text: Signal::new("texto".to_owned()),
        visible: Signal::new(true),
        items: Signal::new(Vec::new()),
        editor: EditorRef::new(),
    });
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        width: "100%",
        min_width: 0,
        padding: 4,
        TextField {
            key: "field",
            text: bind(model.text),
            placeholder: "Escribir",
            placeholder_color: "#112233",
            font_size: 16,
            weight: "bold",
            line_height: 1.2,
            text_align: "center",
            color: "#FFFFFF",
            background: "#00000000",
            border: 0,
            border_color: "#334455",
            padding: 0,
            width: "100%",
            height: 40,
            ime_action: "next",
            editor_ref: ref(model.editor),
            on_submit: action(model.changed),
            on_enter: action(model.enter),
            on_backspace_at_start: action(model.backspace),
            on_change: action(model.changed),
            a11y_label: "Campo"
        }
        TextArea {
            key: "area",
            text: "local",
            placeholder: "Descripción",
            placeholder_color: "#112233",
            font_size: 14,
            weight: "normal",
            line_height: 1.4,
            text_align: "start",
            color: "#FFFFFF",
            background: "#00000000",
            border: 0,
            border_color: "#334455",
            padding: 0,
            width: "100%",
            height: 80,
            on_enter: action(model.enter),
            on_backspace_at_start: action(model.backspace),
            on_change: action(model.changed),
            a11y_label: "Área"
        }
    });
    assert_eq!(tree.children(root).len(), 1);
    scope.dismount(&mut tree);
}

#[test]
fn release_flows_compile_with_editor_props_and_item_captures() {
    let (mut tree, root, mut scope) = tree_and_context();
    let item = Arc::new(Item {
        id: 1,
        text: Signal::new("fila".to_owned()),
        editor: EditorRef::new(),
    });
    let model = Arc::new(Model {
        text: Signal::new(String::new()),
        visible: Signal::new(true),
        items: Signal::new(vec![item]),
        editor: EditorRef::new(),
    });
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        if model.visible {
            TextField {
                key: "conditional-editor",
                editor_ref: ref(model.editor),
                on_enter: action(model.enter),
                on_backspace_at_start: action(model.backspace),
                on_change: action(model.changed)
            }
        }
        for item in model.items, key = item.id {
            Row { key: "item-row",
                TextArea {
                    key: "item-editor",
                    text: bind(item.text),
                    editor_ref: ref(item.editor),
                    on_enter: action(item.enter),
                    on_backspace_at_start: action(item.backspace),
                    on_change: action(item.changed)
                }
            }
        }
    });
    assert_eq!(tree.children(root).len(), 1);
    scope.dismount(&mut tree);
}

#[test]
fn component_mount_compiles_inside_normal_expansion() {
    let (mut tree, root, mut scope) = tree_and_context();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        ReleaseLabel { key: "label", text: { "Componente".to_owned() } }
    });
    assert_eq!(tree.children(root).len(), 1);
    scope.dismount(&mut tree);
}

#[test]
fn documented_non_editor_props_compile_in_normal_expansion() {
    let (mut tree, root, mut scope) = tree_and_context();
    let enabled = Signal::new(true);
    let checked = Signal::new(true);
    let value = Signal::new(0.5_f32);
    let toggle = Arc::new(Toggle {
        enabled: enabled.clone(),
    });
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        width: "100%",
        height: "auto",
        min_width: 0,
        max_width: 800,
        min_height: 0,
        max_height: 900,
        grow: 1,
        shrink: 1,
        margin: 2,
        gap: 4,
        background: "#102030",
        radius: 6,
        align: "stretch",
        justify: "between",
        wrap: "wrap",
        border: 1,
        border_color: "#334455",
        opacity: 0.9,
        align_self: "center",
        a11y_label: "Raíz",
        Scroll {
            key: "scroll",
            direction: "horizontal",
            gap: 3,
            align: "center",
            justify: "between",
            wrap: "wrap",
            padding: 2,
            Row { key: "row",
                Text {
                    key: "text",
                    text: "Texto",
                    font_size: 12,
                    weight: "bold",
                    line_height: 1.2,
                    text_align: "center",
                    color: "#FFFFFF",
                    background: "#00000000"
                }
                Button {
                    key: "button",
                    text: "Acción",
                    on_click: action(toggle.disable),
                    background: "#223344",
                    color: "#FFFFFF",
                    radius: 4,
                    font_size: 12
                }
                Checkbox {
                    key: "checkbox",
                    label: "Check",
                    checked: bind(checked),
                    on_change: action(toggle.disable),
                    check_color: "#00FF00"
                }
                Switch {
                    key: "switch",
                    label: "Switch",
                    checked: bind(enabled),
                    on_change: action(toggle.disable)
                }
                Slider {
                    key: "slider",
                    label: "Slider",
                    value: bind(value),
                    min: 0,
                    max: 1,
                    step: 0.1,
                    on_change: action(toggle.disable)
                }
                Image {
                    key: "image",
                    src: { ui::ImageSource::Asset(b"") },
                    fit: "contain",
                    placeholder: "#112233",
                    alt: "Imagen",
                    width: 16,
                    height: 16,
                    radius: 2
                }
            }
        }
    });
    assert_eq!(tree.children(root).len(), 1);
    scope.dismount(&mut tree);
}
