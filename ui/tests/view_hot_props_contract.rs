//! Contrato de props hot entre el diff de IR y el runtime retenido.
#![cfg(debug_assertions)]

use std::sync::Arc;

use engine::semantics::{SemanticRole, SemanticsHandle};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{ContextStore, Scope, UiContext};

struct Model {
    visible: Signal<bool>,
    items: Signal<Vec<u8>>,
    value: Signal<f32>,
    other_value: Signal<f32>,
}

type SemanticSnapshot = (
    WidgetId,
    String,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
);

fn set_slider_binding(node: &mut ui_view::ViewNode, key: &str, path: &str) -> bool {
    if node.key == key && node.kind == ui_view::Kind::Slider {
        let Some((_, value)) = node
            .props
            .iter_mut()
            .find(|(prop, _)| *prop == ui_view::PropName::Value)
        else {
            return false;
        };
        *value = ui_view::Value::Bind(path.to_string());
        return true;
    }
    for child in &mut node.children {
        let found = match child {
            ui_view::ViewChild::Node(child) => set_slider_binding(child, key, path),
            ui_view::ViewChild::If(flow) => {
                set_slider_binding(&mut flow.then_node, key, path)
                    || flow
                        .else_node
                        .as_mut()
                        .is_some_and(|other| set_slider_binding(other, key, path))
            }
            ui_view::ViewChild::For(flow) => set_slider_binding(&mut flow.body, key, path),
            ui_view::ViewChild::Component { .. } => false,
        };
        if found {
            return true;
        }
    }
    false
}

fn remove_slider_prop(node: &mut ui_view::ViewNode, key: &str, wanted: ui_view::PropName) -> bool {
    if node.key == key && node.kind == ui_view::Kind::Slider {
        let before = node.props.len();
        node.props.retain(|(prop, _)| *prop != wanted);
        return node.props.len() != before;
    }
    for child in &mut node.children {
        let found = match child {
            ui_view::ViewChild::Node(child) => remove_slider_prop(child, key, wanted),
            ui_view::ViewChild::If(flow) => {
                remove_slider_prop(&mut flow.then_node, key, wanted)
                    || flow
                        .else_node
                        .as_mut()
                        .is_some_and(|other| remove_slider_prop(other, key, wanted))
            }
            ui_view::ViewChild::For(flow) => remove_slider_prop(&mut flow.body, key, wanted),
            ui_view::ViewChild::Component { .. } => false,
        };
        if found {
            return true;
        }
    }
    false
}

fn semantics_for(
    tree: &WidgetTree,
    root: WidgetId,
    semantics: &SemanticsHandle,
    role: SemanticRole,
) -> Vec<SemanticSnapshot> {
    fn visit(
        tree: &WidgetTree,
        id: WidgetId,
        semantics: &SemanticsHandle,
        role: SemanticRole,
        result: &mut Vec<SemanticSnapshot>,
    ) {
        if let Some(info) = semantics.with_store(|store| store.semantic(id).cloned())
            && info.role == role
        {
            result.push((
                id,
                info.label,
                info.numeric_value,
                info.min_numeric_value,
                info.max_numeric_value,
                info.numeric_value_step,
            ));
        }
        for &child in tree.children(id) {
            visit(tree, child, semantics, role, result);
        }
    }

    let mut result = Vec::new();
    visit(tree, root, semantics, role, &mut result);
    result
}

#[test]
fn diff_y_apply_actualizan_slider_y_alt_en_nodos_estaticos_if_y_for() {
    let model = Arc::new(Model {
        visible: Signal::new(true),
        items: Signal::new(vec![1]),
        value: Signal::new(4.0),
        other_value: Signal::new(6.0),
    });
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let semantics = SemanticsHandle::new();
    let context = ContextStore::new();
    context.provide(semantics.clone());
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&context);
        let _ = ui::view!(ui => Column {
            key: "root",
            Slider {
                key: "slider_static",
                label: "Nivel",
                a11y_label: "Rango anterior",
                value: bind(model.value),
                min: 0,
                max: 10,
                step: 1
            }
            Image { key: "image_static", src: "missing.png", alt: "Imagen anterior" }
            Slider {
                key: "slider_other",
                label: "Otro",
                a11y_label: "Otro",
                value: bind(model.other_value),
                min: 0,
                max: 10,
                step: 1
            }
            if model.visible {
                Column { key: "if_content",
                    Slider {
                        key: "slider_if",
                        label: "Nivel",
                        a11y_label: "Rango anterior",
                        value: bind(model.value),
                        min: 0,
                        max: 10,
                        step: 1
                    }
                    Image { key: "image_if", src: "missing.png", alt: "Imagen anterior" }
                }
            }
            for item in model.items, key = item {
                Column { key: "for_content",
                    Slider {
                        key: "slider_for",
                        label: "Nivel",
                        a11y_label: "Rango anterior",
                        value: bind(model.value),
                        min: 0,
                        max: 10,
                        step: 1
                    }
                    Image { key: "image_for", src: "missing.png", alt: "Imagen anterior" }
                }
            }
        });
    }

    let view_id = ui::hot::last_registered_view_id().unwrap();
    let old_ir = ui_view::parse_view(
        r#"Column { key: "root",
            Slider { key: "slider_static", label: "Nivel", a11y_label: "Rango anterior", value: bind(model.value), min: 0, max: 10, step: 1 }
            Image { key: "image_static", src: "missing.png", alt: "Imagen anterior" }
            Slider { key: "slider_other", label: "Otro", a11y_label: "Otro", value: bind(model.other_value), min: 0, max: 10, step: 1 }
            if model.visible { Column { key: "if_content",
                Slider { key: "slider_if", label: "Nivel", a11y_label: "Rango anterior", value: bind(model.value), min: 0, max: 10, step: 1 }
                Image { key: "image_if", src: "missing.png", alt: "Imagen anterior" }
            } }
            for item in model.items, key = item { Column { key: "for_content",
                Slider { key: "slider_for", label: "Nivel", a11y_label: "Rango anterior", value: bind(model.value), min: 0, max: 10, step: 1 }
                Image { key: "image_for", src: "missing.png", alt: "Imagen anterior" }
            } }
        }"#
            .parse()
            .unwrap(),
    )
    .unwrap();
    let new_ir = ui_view::parse_view(
        r#"Column { key: "root",
            Slider { key: "slider_static", label: "Nivel", a11y_label: "Rango nuevo", value: bind(model.value), min: 2, max: 20, step: 3 }
            Image { key: "image_static", src: "missing.png", alt: "Imagen nueva" }
            Slider { key: "slider_other", label: "Otro", a11y_label: "Otro", value: bind(model.other_value), min: 0, max: 10, step: 1 }
            if model.visible { Column { key: "if_content",
                Slider { key: "slider_if", label: "Nivel", a11y_label: "Rango nuevo", value: bind(model.value), min: 2, max: 20, step: 3 }
                Image { key: "image_if", src: "missing.png", alt: "Imagen nueva" }
            } }
            for item in model.items, key = item { Column { key: "for_content",
                Slider { key: "slider_for", label: "Nivel", a11y_label: "Rango nuevo", value: bind(model.value), min: 2, max: 20, step: 3 }
                Image { key: "image_for", src: "missing.png", alt: "Imagen nueva" }
            } }
        }"#
            .parse()
            .unwrap(),
    )
    .unwrap();

    for key in ["slider_static", "slider_if", "slider_for"] {
        let mut changed_binding = old_ir.clone();
        assert!(set_slider_binding(
            &mut changed_binding,
            key,
            "model.other_value"
        ));
        let value_diff = ui_view::diff(&old_ir, &changed_binding);
        if key == "slider_static" {
            assert!(
                value_diff
                    .changed_props
                    .iter()
                    .find(|change| change.key == key)
                    .unwrap()
                    .props
                    .iter()
                    .any(|(prop, _)| *prop == ui_view::PropName::Value),
                "el diff debe incluir el cambio de value del Slider"
            );
        }
        ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&changed_binding))
            .unwrap_or_else(|error| panic!("{key}: el binding registrado debe ser hot: {error}"));
        if key == "slider_static" {
            model.other_value.set(8.0);
            assert!(drain_ui(&StateRuntime::new(), &mut tree));
            let sliders = semantics_for(&tree, root, &semantics, SemanticRole::Slider);
            assert!(
                sliders
                    .iter()
                    .any(|(_, label, value, ..)| label == "Rango anterior" && *value == Some(8.0)),
                "el Slider debe quedar enlazado a la nueva señal registrada"
            );
            assert_eq!(model.value.get(), 4.0, "la señal anterior queda intacta");
        }
    }
    for (prop, reason) in [
        (ui_view::PropName::Value, "falta bind(value)"),
        (ui_view::PropName::Min, "falta min"),
        (ui_view::PropName::Max, "falta max"),
    ] {
        let mut incomplete = old_ir.clone();
        assert!(remove_slider_prop(&mut incomplete, "slider_static", prop));
        match ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&incomplete)) {
            Err(ui::hot::HotError::NeedsRebuild(actual)) => assert!(
                actual.contains(reason),
                "al quitar {prop:?}: se esperaba {reason:?}, llegó {actual:?}"
            ),
            other => panic!("al quitar {prop:?} debía requerir rebuild: {other:?}"),
        }
    }

    let diff = ui_view::diff(&old_ir, &new_ir);
    let static_slider = diff
        .changed_props
        .iter()
        .find(|change| change.key == "slider_static")
        .unwrap();
    for prop in [
        ui_view::PropName::Min,
        ui_view::PropName::Max,
        ui_view::PropName::Step,
        ui_view::PropName::A11yLabel,
    ] {
        assert!(
            static_slider
                .props
                .iter()
                .any(|(changed, _)| *changed == prop),
            "el diff debe incluir {prop:?}"
        );
    }
    assert!(
        diff.changed_props
            .iter()
            .find(|change| change.key == "image_static")
            .unwrap()
            .props
            .iter()
            .any(|(prop, _)| *prop == ui_view::PropName::Alt)
    );

    let sliders_before = semantics_for(&tree, root, &semantics, SemanticRole::Slider);
    let images_before = semantics_for(&tree, root, &semantics, SemanticRole::Image);
    assert_eq!(sliders_before.len(), 4);
    assert_eq!(
        images_before.len(),
        1,
        "la imagen estática tiene semántica antes del primer apply"
    );

    let report = ui::hot::apply(&mut tree, &view_id, &ui_view::encode(&new_ir)).unwrap();
    assert!(report.changed_props >= 15);
    assert_eq!(model.value.get(), 5.0);

    let sliders_after = semantics_for(&tree, root, &semantics, SemanticRole::Slider);
    let ids_before = sliders_before
        .iter()
        .map(|entry| entry.0)
        .collect::<Vec<_>>();
    let ids_after = sliders_after
        .iter()
        .map(|entry| entry.0)
        .collect::<Vec<_>>();
    assert_eq!(
        &ids_after[..3],
        &ids_before[..3],
        "los sliders estático, hermano y de if conservan sus widgets"
    );
    assert_ne!(
        ids_after[3], ids_before[3],
        "el slider del for se remonta para reemplazar su binding"
    );
    let changed_sliders = sliders_after
        .iter()
        .filter(|(_, label, ..)| label == "Rango nuevo")
        .collect::<Vec<_>>();
    assert_eq!(changed_sliders.len(), 3);
    for (_, label, value, min, max, step) in changed_sliders {
        assert_eq!(label, "Rango nuevo");
        assert_eq!(*value, Some(5.0));
        assert_eq!(*min, Some(2.0));
        assert_eq!(*max, Some(20.0));
        assert_eq!(*step, Some(3.0));
    }
    let images_after = semantics_for(&tree, root, &semantics, SemanticRole::Image);
    assert_eq!(images_after.len(), 3);
    assert!(
        images_after
            .iter()
            .any(|entry| entry.0 == images_before[0].0),
        "la imagen estática conserva su widget"
    );
    assert!(
        images_after
            .iter()
            .all(|(_, label, ..)| label == "Imagen nueva")
    );
    scope.dismount(&mut tree);
}
