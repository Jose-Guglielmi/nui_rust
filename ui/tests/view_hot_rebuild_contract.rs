//! Matriz de contratos que el runtime rechaza con motivo de rebuild.
#![cfg(debug_assertions)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

struct Model {
    visible: Signal<bool>,
    nested_visible: Signal<bool>,
    items: Signal<Vec<u8>>,
    enabled: Signal<bool>,
    calls: AtomicUsize,
}

impl Model {
    fn first(&self) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }

    fn second(&self) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }
}

const VIEW: &str = r#"Column { key: "root"
    Text { key: "plain", text: "antes" }
    Button { key: "first", text: "Primero", on_click: action(model.first) }
    Button { key: "second", text: "Segundo", on_click: action(model.second) }
    Switch { key: "switch", label: "Anterior", checked: bind(model.enabled) }
    if model.visible {
        Column { key: "then_wrap",
            Text { key: "then_text", text: "rama" }
            if model.nested_visible { Text { key: "nested_text", text: "anidado" } }
        }
    } else {
        Text { key: "else_text", text: "alternativa" }
    }
    for item in model.items, key = item {
        Text { key: "row_text", text: "fila" }
    }
    Image { key: "image", src: "missing.png", alt: "Imagen" }
}"#;

fn mount() -> (WidgetTree, Scope, WidgetId, String) {
    let model = Arc::new(Model {
        visible: Signal::new(true),
        nested_visible: Signal::new(true),
        items: Signal::new(vec![1]),
        enabled: Signal::new(false),
        calls: AtomicUsize::new(0),
    });
    let mut tree = WidgetTree::new();
    let parent = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Column {
            key: "root",
            Text { key: "plain", text: "antes" }
            Button { key: "first", text: "Primero", on_click: action(model.first) }
            Button { key: "second", text: "Segundo", on_click: action(model.second) }
            Switch { key: "switch", label: "Anterior", checked: bind(model.enabled) }
            if model.visible {
                Column { key: "then_wrap",
                    Text { key: "then_text", text: "rama" }
                    if model.nested_visible { Text { key: "nested_text", text: "anidado" } }
                }
            } else {
                Text { key: "else_text", text: "alternativa" }
            }
            for item in model.items, key = item {
                Text { key: "row_text", text: "fila" }
            }
            Image { key: "image", src: "missing.png", alt: "Imagen" }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    (tree, scope, parent, view_id)
}

fn ir(source: &str) -> String {
    ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap())
}

fn node_mut<'a>(node: &'a mut ui_view::ViewNode, key: &str) -> Option<&'a mut ui_view::ViewNode> {
    if node.key == key {
        return Some(node);
    }
    for child in &mut node.children {
        let found = match child {
            ui_view::ViewChild::Node(child) => node_mut(child, key),
            ui_view::ViewChild::If(flow) => node_mut(&mut flow.then_node, key).or_else(|| {
                flow.else_node
                    .as_mut()
                    .and_then(|other| node_mut(other, key))
            }),
            ui_view::ViewChild::For(flow) => node_mut(&mut flow.body, key),
            ui_view::ViewChild::Component { .. } => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

#[test]
fn runtime_rebuild_matrix_rechaza_sin_mutar_y_con_motivo_univoco() {
    let (mut tree, mut scope, parent, view_id) = mount();
    let before_len = tree.len();
    let before_children = tree.children(parent).to_vec();
    let base = ir(VIEW);
    let mut no_text_node = ui_view::parse_view(VIEW.parse().unwrap()).unwrap();
    node_mut(&mut no_text_node, "plain")
        .unwrap()
        .props
        .retain(|(prop, _)| *prop != ui_view::PropName::Text);
    let no_text = ui_view::encode(&no_text_node);
    let missing_bind = ir(&VIEW.replace(r#"text: "antes""#, "text: bind(model.ausente)"));
    let missing_action = ir(&VIEW.replace("action(model.first)", "action(model.ausente)"));
    let missing_switch_bind = ir(&VIEW.replace(
        "checked: bind(model.enabled)",
        "checked: bind(model.ausente)",
    ));
    let missing_switch_action = ir(&VIEW.replace(
        "checked: bind(model.enabled)",
        "checked: bind(model.enabled), on_change: action(model.ausente)",
    ));
    let changed_action = ir(&VIEW.replace("action(model.first)", "action(model.second)"));
    let changed_expression = ir(&VIEW.replace(
        r#"key: "root""#,
        r#"key: "root", padding: { String::from("no") }"#,
    ));
    let changed_if = ir(&VIEW.replace("if model.visible", "if model.ausente"));
    let removed_else = ir(&VIEW.replace(
        r#"    } else {
        Text { key: "else_text", text: "alternativa" }
    }"#,
        "    }",
    ));
    let changed_item = ir(&VIEW.replace("for item in", "for row in"));
    let changed_iterable = ir(&VIEW.replace("model.items", "model.other_items"));
    let changed_key = ir(&VIEW.replace("key = item", "key = item + 1"));
    let removed_flow = ir(&VIEW.replace(
        r#"    for item in model.items, key = item {
        Text { key: "row_text", text: "fila" }
    }"#,
        "",
    ));
    let moved_flow = ir(&VIEW.replace(r#"key: "root""#, r#"key: "renamed_root""#));
    let changed_nested_contract = ir(&VIEW.replace("if model.nested_visible", "if model.ausente"));
    let mut no_image_src = ui_view::parse_view(VIEW.parse().unwrap()).unwrap();
    node_mut(&mut no_image_src, "image")
        .unwrap()
        .props
        .retain(|(prop, _)| *prop != ui_view::PropName::Src);
    let removed_image_src = ui_view::encode(&no_image_src);

    let cases = [
        ("IR inválida", "Column { key: \"root\"", "IR inválida"),
        ("nodo requerido", no_text.as_str(), "falta text válido"),
        ("bind ausente", missing_bind.as_str(), "bind no registrado"),
        (
            "bind Switch ausente",
            missing_switch_bind.as_str(),
            "bind no registrado",
        ),
        (
            "action ausente",
            missing_action.as_str(),
            "action no registrada",
        ),
        (
            "action Switch ausente",
            missing_switch_action.as_str(),
            "action no registrada",
        ),
        (
            "expresión editada",
            changed_expression.as_str(),
            "expresión fuera del subconjunto",
        ),
        (
            "condición if fuera del subconjunto",
            changed_if.as_str(),
            "ruta no registrada en el binario: model.ausente",
        ),
        ("estructura else", removed_else.as_str(), "estructura else"),
        (
            "item for",
            changed_item.as_str(),
            "cambió item o key del bloque for",
        ),
        (
            "iterable for",
            changed_iterable.as_str(),
            "ruta no registrada en el binario: model.other_items",
        ),
        (
            "key for",
            changed_key.as_str(),
            "cambió item o key del bloque for",
        ),
        (
            "flujo quitado",
            removed_flow.as_str(),
            "agregar o quitar bloques if/for",
        ),
        (
            "ubicación del flujo",
            moved_flow.as_str(),
            "se agregó, quitó o movió",
        ),
        (
            "contrato anidado",
            changed_nested_contract.as_str(),
            "ruta no registrada en el binario: model.ausente",
        ),
        (
            "src de Image eliminado",
            removed_image_src.as_str(),
            "falta src válido en la imagen",
        ),
    ];

    for (case, new_ir, expected_reason) in cases {
        match ui::hot::apply(&mut tree, &view_id, new_ir) {
            Err(ui::hot::HotError::NeedsRebuild(reason)) => assert!(
                reason.contains(expected_reason),
                "caso {case}: se esperaba {expected_reason:?}, llegó {reason:?}"
            ),
            other => panic!("caso {case}: se esperaba exactamente un REBUILD, llegó {other:?}"),
        }
        assert_eq!(
            tree.len(),
            before_len,
            "caso {case}: no debe mutar el árbol"
        );
        assert_eq!(
            tree.children(parent),
            before_children.as_slice(),
            "caso {case}: no debe cambiar el montaje"
        );
    }

    let hot_switch_label = ir(&VIEW.replace(
        r#"label: "Anterior""#,
        r#"label: "Nueva etiqueta", a11y_label: "Nueva semántica""#,
    ));
    ui::hot::apply(&mut tree, &view_id, &hot_switch_label)
        .expect("label y a11y_label del Switch se actualizan hot");
    assert_eq!(tree.len(), before_len, "el Switch conserva su control");

    // Cambiar entre acciones registradas en esta vista es hot: el nodo queda igual.
    assert!(ui::hot::apply(&mut tree, &view_id, &changed_action).is_ok());
    assert_eq!(tree.len(), before_len);
    let changed_nested_body = ir(&VIEW.replace(r#"text: "anidado""#, r#"text: "anidado nuevo""#));
    assert!(ui::hot::apply(&mut tree, &view_id, &changed_nested_body).is_ok());
    assert_eq!(tree.len(), before_len);

    let hot_text = ir(&VIEW.replace(r#"text: "antes""#, r#"text: "después""#));
    assert!(ui::hot::apply(&mut tree, &view_id, &hot_text).is_ok());
    assert!(base.contains("text=\"antes\""));
    scope.dismount(&mut tree);
}
