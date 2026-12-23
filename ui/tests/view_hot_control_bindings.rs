//! Cambios hot de bindings y eventos en controles compilados.
#![cfg(debug_assertions)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use engine::{
    keyboard::{EngineKey, KeyInfo, KeyModifiers},
    semantics::{SemanticRole, SemanticsHandle},
    state::{Signal, StateRuntime, drain_ui},
    taffy::Style,
    tree::{Paint, WidgetId, WidgetTree},
};
use ui::{ContextStore, Scope, UiContext};

struct Model {
    text: Signal<String>,
    alternate_text: Signal<String>,
    checked: Signal<bool>,
    alternate_checked: Signal<bool>,
    value: Signal<f32>,
    alternate_value: Signal<f32>,
    first_calls: AtomicUsize,
    second_calls: AtomicUsize,
}

impl Model {
    fn first(&self) {
        self.first_calls.fetch_add(1, Ordering::SeqCst);
    }

    fn second(&self) {
        self.second_calls.fetch_add(1, Ordering::SeqCst);
    }
}

fn host(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn mounted_view(ui: &mut UiContext<'_>, model: std::sync::Arc<Model>) -> WidgetId {
    ui::view!(ui => Column {
        key: "controls-root",
        TextField {
            key: "field",
            text: bind(model.text),
            on_submit: action(model.first)
        }
        TextField {
            key: "field-alt",
            text: bind(model.alternate_text),
            on_submit: action(model.second)
        }
        TextArea { key: "area", text: bind(model.text) }
        TextArea { key: "area-alt", text: bind(model.alternate_text) }
        Checkbox {
            key: "checkbox",
            label: "Principal",
            checked: bind(model.checked),
            on_change: action(model.first)
        }
        Checkbox {
            key: "checkbox-alt",
            label: "Alternativo",
            checked: bind(model.alternate_checked),
            on_change: action(model.second)
        }
        Switch {
            key: "switch",
            label: "Conexión",
            a11y_label: "Conexión principal",
            checked: bind(model.checked),
            on_change: action(model.first)
        }
        Switch {
            key: "switch-alt",
            label: "Otra conexión",
            checked: bind(model.alternate_checked),
            on_change: action(model.second)
        }
        Slider {
            key: "slider",
            label: "Nivel",
            a11y_label: "Nivel principal",
            value: bind(model.value),
            min: 0,
            max: 10,
            step: 1,
            on_change: action(model.first)
        }
        Slider {
            key: "slider-alt",
            label: "Otro nivel",
            value: bind(model.alternate_value),
            min: 0,
            max: 10,
            step: 1,
            on_change: action(model.second)
        }
    })
}

#[test]
fn matriz_de_binds_y_eventos_reemplaza_solo_los_controles_afectados() {
    let model = Arc::new(Model {
        text: Signal::new("primario".to_owned()),
        alternate_text: Signal::new("alternativo".to_owned()),
        checked: Signal::new(false),
        alternate_checked: Signal::new(false),
        value: Signal::new(3.0),
        alternate_value: Signal::new(5.0),
        first_calls: AtomicUsize::new(0),
        second_calls: AtomicUsize::new(0),
    });
    let mut tree = WidgetTree::new();
    let parent = host(&mut tree);
    let mut scope = Scope::new();
    let semantics = SemanticsHandle::new();
    let context = ContextStore::new();
    context.provide(semantics.clone());
    let view_root;
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui.set_context_store(&context);
        view_root = mounted_view(&mut ui, Arc::clone(&model));
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let before = tree.children(view_root).to_vec();
    let changed = r##"Column { key: "controls-root"
        TextField { key: "field", text: bind(model.alternate_text), on_submit: action(model.second), a11y_label: "Editor actualizado" }
        TextField { key: "field-alt", text: bind(model.alternate_text), on_submit: action(model.second) }
        TextArea { key: "area", text: bind(model.alternate_text) }
        TextArea { key: "area-alt", text: bind(model.alternate_text) }
        Checkbox { key: "checkbox", label: "Principal", checked: bind(model.alternate_checked), on_change: action(model.second) }
        Checkbox { key: "checkbox-alt", label: "Alternativo", checked: bind(model.alternate_checked), on_change: action(model.second) }
        Switch { key: "switch", label: "Nueva conexión", a11y_label: "Conexión accesible actualizada", checked: bind(model.alternate_checked), on_change: action(model.second), color: "#112233", background: "#334455" }
        Switch { key: "switch-alt", label: "Otra conexión", checked: bind(model.alternate_checked), on_change: action(model.second) }
        Slider { key: "slider", label: "Nuevo nivel", a11y_label: "Nivel accesible actualizado", value: bind(model.alternate_value), min: 0, max: 20, step: 2, on_change: action(model.second) }
        Slider { key: "slider-alt", label: "Otro nivel", value: bind(model.alternate_value), min: 0, max: 10, step: 1, on_change: action(model.second) }
    }"##;
    let changed = ui_view::encode(&ui_view::parse_view(changed.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &changed)
        .expect("binds y actions ya registrados admiten actualización hot");
    let after = tree.children(view_root).to_vec();
    for index in [0, 2, 4, 6, 8] {
        assert_ne!(
            after[index], before[index],
            "control {index} debe remontarse"
        );
    }
    for index in [1, 3, 5, 7, 9] {
        assert_eq!(after[index], before[index], "hermano {index} se conserva");
    }

    model.alternate_text.set("nuevo texto".to_owned());
    model.alternate_checked.set(false);
    model.alternate_value.set(8.0);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    let ui::hot::EditorHandle::TextField(field) =
        ui::hot::editor_handle_for_test(&view_id, "field").unwrap()
    else {
        panic!("TextField esperado")
    };
    assert_eq!(field.borrow().value(&tree), "nuevo texto");
    let ui::hot::EditorHandle::TextArea(area) =
        ui::hot::editor_handle_for_test(&view_id, "area").unwrap()
    else {
        panic!("TextArea esperado")
    };
    assert_eq!(area.borrow().value(&tree), "nuevo texto");
    semantics.with_store(|store| {
        let switch = store.semantic(after[6]).unwrap();
        assert_eq!(switch.role, SemanticRole::Switch);
        assert_eq!(switch.label, "Conexión accesible actualizada");
        assert_eq!(store.semantic(after[8]).unwrap().numeric_value, Some(8.0));
    });
    assert_eq!(
        tree.paint(after[6]),
        &Paint::Solid {
            color: ui::__view::srgb_rgba_from_hex(0x334455, 1.0),
        },
        "el fondo del Switch también se actualiza"
    );
    let switch_label = *tree.children(after[6]).get(1).unwrap();
    assert!(
        matches!(tree.paint(switch_label), Paint::Text { color, .. }
            if *color == ui::__view::srgb_rgba_from_hex(0x112233, 1.0)),
        "el color de texto del Switch también se actualiza"
    );

    tree.invoke_on_click(after[4]);
    assert!(model.alternate_checked.get());
    tree.invoke_on_click(after[6]);
    assert!(!model.alternate_checked.get());
    let submit = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(tree.invoke_on_key(field.borrow().id(), &submit));
    assert_eq!(model.first_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        model.second_calls.load(Ordering::SeqCst),
        3,
        "checkbox, switch y on_submit usan la nueva action"
    );
    scope.dismount(&mut tree);
}
