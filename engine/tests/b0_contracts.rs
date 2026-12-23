//! Contratos B0 de invalidación por tipo de cambio (M-04), headless (sin GPU
//! ni ventana): CPU puro sobre [`WidgetTree`] y su [`TextSystem`] interno.
//!
//! Fija con [`TextSystem::shaping_count`] (métrica de observabilidad del
//! módulo text: los hits de cache y los rebreaks NO lo incrementan) la tabla
//! de invalidación de la auditoría B0 (`design/contratos-fase-b.md`, M-04):
//!
//! * `set_paint` cambiando SOLO el color → cero re-shapes (el color vive en
//!   `Paint` y NO entra en el fingerprint tipográfico: viaja como tinte por
//!   instancia a la escena).
//! * `set_paint` cambiando el TAMAÑO de fuente → sí re-shapea (el tamaño SÍ
//!   está en el fingerprint: glifos distintos).

use engine::taffy::Style;
use engine::{Paint, WidgetId, WidgetTree};

/// Viewport lógica de los escenarios (px lógicos).
fn viewport() -> engine::taffy::prelude::Size<f32> {
    engine::taffy::prelude::Size {
        width: 400.0,
        height: 300.0,
    }
}

/// Paint de texto con los campos variables explícitos (azúcar de los tests).
fn text_paint(content: &str, font_size: f32, color: [f32; 4]) -> Paint {
    Paint::Text {
        content: String::from(content),
        font_size,
        color,
        family: None,
        weight: None,
    }
}

/// Escenario estándar: raíz columna + label de texto colgado. El layout se
/// calcula UNA vez para poblar la cache tipográfica (fingerprint + medida).
fn text_scene(content: &str, font_size: f32, color: [f32; 4]) -> (WidgetTree, WidgetId, WidgetId) {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let label = tree.create_widget(
        Some(root),
        Style::default(),
        text_paint(content, font_size, color),
    );
    assert!(tree.compute_layout(root, viewport()), "layout inicial");
    (tree, root, label)
}

/// Contrato M-04 (fila `set_paint solo color`): cambiar SOLO el color del
/// texto NO re-shapea (shaping_count congelado: la cache tipográfica
/// sobrevive porque el color está FUERA del fingerprint) y NO invalida el
/// layout (misma medida). Cambiar el TAMAÑO de fuente SÍ re-shapea (glifos
/// distintos: el tamaño SÍ está en el fingerprint).
#[test]
fn color_change_does_not_reshape_but_font_does() {
    let (mut tree, root, label) = text_scene("texto de prueba", 16.0, [0.1, 0.1, 0.12, 1.0]);
    let shapings = tree.text_system().shaping_count();
    assert!(shapings > 0, "el layout inicial shapeó el texto");

    // --- Cambio SOLO de color: mismo contenido, mismo tamaño. ---
    tree.set_paint(
        label,
        text_paint("texto de prueba", 16.0, [1.0, 0.0, 0.0, 1.0]),
    );
    assert!(tree.compute_layout(root, viewport()));
    assert_eq!(
        tree.text_system().shaping_count(),
        shapings,
        "el color NO está en el fingerprint: CERO re-shapes por tinte"
    );

    // --- Cambio de TAMAÑO de fuente: mismo contenido, mismo color. ---
    tree.set_paint(
        label,
        text_paint("texto de prueba", 24.0, [1.0, 0.0, 0.0, 1.0]),
    );
    assert!(tree.compute_layout(root, viewport()));
    assert!(
        tree.text_system().shaping_count() > shapings,
        "el tamaño SÍ está en el fingerprint: cambiar la fuente re-shapea"
    );
}

/// Contrato M-04 (fila `set_children` idéntico): repasar `set_children` con
/// la MISMA lista no ensucia nada y no re-shapea (early-return por igualdad,
/// FASE A). El label NO se re-shapea aunque se repase el contenedor.
#[test]
fn identical_set_children_does_not_reshape() {
    let (mut tree, root, label) = text_scene("estable", 16.0, [0.1, 0.1, 0.12, 1.0]);
    let shapings = tree.text_system().shaping_count();
    assert!(shapings > 0);

    // Repaso con la MISMA lista: no-op estructural.
    tree.set_children(root, &[label]);
    assert!(tree.compute_layout(root, viewport()));
    assert_eq!(
        tree.text_system().shaping_count(),
        shapings,
        "set_children idéntico: ni layout ni re-shape"
    );
}
