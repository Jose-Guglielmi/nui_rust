//! Expresiones de filas conservan sus lectores de item en hot reload debug.
#![cfg(debug_assertions)]

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

#[derive(Clone, PartialEq)]
struct Item {
    id: u32,
    nombre: String,
}

struct Model {
    items: Signal<Vec<Item>>,
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn find_text(tree: &WidgetTree, root: WidgetId, expected: &str) -> Option<WidgetId> {
    if matches!(tree.paint(root), Paint::Text { content, .. } if content == expected) {
        return Some(root);
    }
    tree.children(root)
        .iter()
        .find_map(|child| find_text(tree, *child, expected))
}

#[test]
fn expresion_de_item_se_reevalua_al_actualizar_la_misma_key() {
    let model = Model {
        items: Signal::new(vec![Item {
            id: 1,
            nombre: "uno".into(),
        }]),
    };
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let list = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui::view!(ui => Column {
            key: "root",
            for it in model.items, key = it.id {
                Text { key: "nombre", text: { it.nombre.clone() } }
            }
        })
    };
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let original = find_text(&tree, list, "uno").expect("texto inicial");

    let uppercase = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "root",
                for it in model.items, key = it.id {
                    Text { key: "nombre", text: { it.nombre.to_uppercase() } }
                }
            }"#
            .parse()
            .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(&mut tree, &view_id, &uppercase).unwrap();
    assert_eq!(find_text(&tree, list, "UNO"), Some(original));

    model.items.set(vec![Item {
        id: 1,
        nombre: "dos".into(),
    }]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert_eq!(find_text(&tree, list, "DOS"), Some(original));

    let unregistered = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "root",
                for it in model.items, key = it.id {
                    Text { key: "nombre", text: { it.otro } }
                }
            }"#
            .parse()
            .unwrap(),
        )
        .unwrap(),
    );
    let error = ui::hot::apply(&mut tree, &view_id, &unregistered).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("ruta no registrada en el binario: it.otro"),
        "{error}"
    );
    assert_eq!(find_text(&tree, list, "DOS"), Some(original));
    scope.dismount(&mut tree);
}

#[test]
fn expresion_de_captura_del_entorno_registra_rutas_convertibles() {
    let titulo = String::from("hola");
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let label = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui::view!(ui => Text { key: "titulo", text: { titulo.clone() } })
    };
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let original = find_text(&tree, label, "hola").expect("texto capturado");

    let uppercase = ui_view::encode(
        &ui_view::parse_view(
            r#"Text { key: "titulo", text: { titulo.to_uppercase() } }"#
                .parse()
                .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(&mut tree, &view_id, &uppercase).unwrap();
    assert_eq!(find_text(&tree, label, "HOLA"), Some(original));
    scope.dismount(&mut tree);
}

#[test]
fn expresion_de_captura_admite_option_escalar() {
    let titulo = Some(String::from("hola"));
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let label = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui::view!(ui => Text {
            key: "titulo",
            text: { titulo.clone().unwrap_or_default() }
        })
    };
    let view_id = ui::hot::last_registered_view_id().unwrap();

    let fallback = ui_view::encode(
        &ui_view::parse_view(
            r#"Text { key: "titulo", text: { titulo.unwrap_or("vacío") } }"#
                .parse()
                .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(&mut tree, &view_id, &fallback).unwrap();
    assert!(find_text(&tree, label, "hola").is_some());
    scope.dismount(&mut tree);
}
