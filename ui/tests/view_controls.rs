#![allow(missing_docs)]

use std::rc::Rc;

use engine::{
    keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key},
    semantics::{SemanticRole, SemanticsHandle},
    state::Signal,
    taffy::Style,
    tree::{Paint, WidgetTree},
};
use ui::{ContextStore, Scope, UiContext};

struct Modelo {
    activo: Signal<bool>,
    nivel: Signal<f32>,
    cambios: Signal<u32>,
}

impl Modelo {
    fn cambio(&self) {
        self.cambios.set(self.cambios.get() + 1);
    }
}

#[test]
fn view_compila_switch_slider_y_enruta_teclado_y_accesibilidad() {
    let modelo = Rc::new(Modelo {
        activo: Signal::new(false),
        nivel: Signal::new(4.0),
        cambios: Signal::new(0),
    });
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let semantics = SemanticsHandle::new();
    let context = ContextStore::new();
    context.provide(semantics.clone());
    let view;
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&context);
        view = ui::view!(ui => Column {
            key: "controles",
            background: "#10141E",
            Switch {
                key: "activo",
                label: "Wi-Fi",
                a11y_label: "Conexión inalámbrica",
                checked: bind(modelo.activo),
                on_change: action(modelo.cambio),
                color: "#F5F7FA"
            }
            Slider {
                key: "nivel",
                label: "Nivel",
                value: bind(modelo.nivel),
                min: 0,
                max: 10,
                step: 2,
                width: 220,
                on_change: action(modelo.cambio)
            }
        });
    }

    assert_eq!(tree.children(view).len(), 2);
    let switch = tree.children(view)[0];
    let slider = tree.children(view)[1];
    semantics.with_store(|store| {
        let switch_info = store.semantic(switch).unwrap();
        assert_eq!(switch_info.role, SemanticRole::Switch);
        assert_eq!(switch_info.label, "Conexión inalámbrica");
        assert_eq!(switch_info.checked, Some(false));
        let slider_info = store.semantic(slider).unwrap();
        assert_eq!(slider_info.role, SemanticRole::Slider);
        assert_eq!(slider_info.numeric_value, Some(4.0));
        assert_eq!(slider_info.min_numeric_value, Some(0.0));
        assert_eq!(slider_info.max_numeric_value, Some(10.0));
        assert_eq!(slider_info.numeric_value_step, Some(2.0));
    });

    tree.invoke_on_click(switch);
    assert!(modelo.activo.get());
    tree.set_focus(Some(slider));
    assert!(route_key(
        &mut tree,
        &KeyInfo {
            key: EngineKey::ArrowRight,
            text: None,
            modifiers: KeyModifiers::default(),
        }
    ));
    assert_eq!(modelo.nivel.get(), 6.0);

    assert!(tree.dispatch_accessibility_value(slider, "99"));
    assert_eq!(modelo.nivel.get(), 10.0);
    assert_eq!(modelo.cambios.get(), 3);
    assert_eq!(
        semantics.with_store(|store| store.semantic(slider).unwrap().numeric_value),
        Some(10.0)
    );

    scope.dismount(&mut tree);
}
