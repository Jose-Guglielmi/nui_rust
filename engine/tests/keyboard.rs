//! Tests de integración CPU-side para el módulo de teclado del engine.
//!
//! No requieren GPU ni ventana: solo ejercitan la lógica pura de
//! `engine::keyboard` y el ruteo de teclas sobre `WidgetTree`.

use std::cell::Cell;
use std::rc::Rc;

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, KeyboardState, route_key};
use engine::{Paint, WidgetTree, taffy};

/// 1. Verifica que `KeyInfo` sea `Copy` y comparable con `PartialEq`/`Eq`:
///    dos valores construidos igual deben comparar iguales y dos valores con
///    campos distintos deben comparar diferentes.
#[test]
fn keyinfo_neutral_fields() {
    let base = KeyInfo {
        key: EngineKey::Character('x'),
        text: Some('x'),
        modifiers: KeyModifiers::default(),
    };

    // Copy: `copia` duplica `base` y `base` sigue utilizable después.
    let copia = base;
    assert_eq!(
        base, copia,
        "KeyInfo debe ser Copy y dos valores idénticos deben comparar iguales"
    );

    let distinta = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers {
            shift: true,
            ..KeyModifiers::default()
        },
    };
    assert_ne!(
        base, distinta,
        "KeyInfo con key/text/modifiers distintos debe comparar distinto"
    );
}

/// 2. `KeyboardState::new()` arranca con modificadores neutros (todo false)
///    y `set_modifiers` + `modifiers()` hacen un roundtrip fiel de los flags.
#[test]
fn keyboard_state_modifiers_roundtrip() {
    let mut state = KeyboardState::new();

    let inicial = state.modifiers();
    assert!(
        !inicial.shift && !inicial.ctrl && !inicial.alt && !inicial.cmd,
        "KeyboardState::new() debe iniciar con todos los modificadores en false"
    );

    let shift_ctrl = KeyModifiers {
        shift: true,
        ctrl: true,
        ..KeyModifiers::default()
    };
    state.set_modifiers(shift_ctrl);

    let leidos = state.modifiers();
    assert!(
        leidos.shift && leidos.ctrl,
        "modifiers() debe reflejar shift y ctrl tras set_modifiers"
    );
    assert!(
        !leidos.alt && !leidos.cmd,
        "set_modifiers no debe activar alt ni cmd si no se pidieron"
    );
    assert_eq!(
        leidos, shift_ctrl,
        "modifiers() debe devolver exactamente el valor seteado"
    );
}

/// 3. Sin widget enfocado, `route_key` no tiene a quién entregarle la tecla
///    y debe devolver false.
#[test]
fn route_key_sin_foco_devuelve_false() {
    let mut tree = WidgetTree::new();
    assert_eq!(tree.focused(), None, "un árbol nuevo no debe tener foco");

    let info = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(
        !route_key(&mut tree, &info),
        "route_key sin foco debe devolver false"
    );
}

/// 4. Con foco y handler que consume la tecla, `route_key` devuelve true,
///    invoca al handler con `&mut WidgetTree` (el handler suelta el foco para
///    probar esa mutabilidad) y el efecto del handler es visible tras el ruteo.
#[test]
fn route_key_con_foco_y_handler_consumido() {
    let mut tree = WidgetTree::new();
    // El árbol es de raíz única: `create_widget(None, ...)` fija la raíz. Al
    // ruteo de teclas no le importa la jerarquía (solo foco + handler), así
    // que cualquier widget sirve y se crea sin padre explícito.
    let id = tree.create_widget(None, taffy::Style::default(), Paint::None);
    // El nodo debe declarar la vía programática: el default es NONE.
    tree.set_focusable(id, true);
    tree.set_focus(Some(id));
    tree.set_on_key(
        id,
        Box::new(|tree: &mut WidgetTree, info: &KeyInfo| {
            if info.key == EngineKey::Character('a') {
                // Prueba de que el handler recibe &mut WidgetTree.
                tree.set_focus(None);
                true
            } else {
                false
            }
        }),
    );

    let info = KeyInfo {
        key: EngineKey::Character('a'),
        text: Some('a'),
        modifiers: KeyModifiers::default(),
    };
    assert!(
        route_key(&mut tree, &info),
        "route_key debe devolver true cuando el handler consume la tecla"
    );
    assert_eq!(
        tree.focused(),
        None,
        "el efecto del handler (set_focus(None)) debe ser visible tras route_key"
    );
}

/// 5. Si el handler se invoca pero devuelve false (tecla ignorada),
///    `route_key` debe propagar false y preservar el foco.
#[test]
fn route_key_handler_ignora_devuelve_false() {
    let mut tree = WidgetTree::new();
    let id = tree.create_widget(None, taffy::Style::default(), Paint::None);
    // El nodo debe declarar la vía programática: el default es NONE.
    tree.set_focusable(id, true);
    tree.set_focus(Some(id));

    // Contador para asegurar que route_key SÍ invocó al handler (exactamente
    // una vez) y que el false viene del handler, no de un ruteo abortado.
    let llamadas = Rc::new(Cell::new(0u32));
    let contador = Rc::clone(&llamadas);
    tree.set_on_key(
        id,
        Box::new(move |_tree: &mut WidgetTree, _info: &KeyInfo| {
            contador.set(contador.get() + 1);
            false
        }),
    );

    let info = KeyInfo {
        key: EngineKey::Escape,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(
        !route_key(&mut tree, &info),
        "route_key debe devolver false cuando el handler ignora la tecla"
    );
    assert_eq!(
        llamadas.get(),
        1,
        "route_key debe invocar al handler exactamente una vez"
    );
    assert_eq!(
        tree.focused(),
        Some(id),
        "el foco debe preservarse cuando el handler ignora la tecla"
    );
}

/// 6. Un widget enfocado sin handler registrado no consume teclas:
///    tanto `invoke_on_key` directo como `route_key` deben devolver false.
#[test]
fn invoke_on_key_sin_handler_false() {
    let mut tree = WidgetTree::new();
    let id = tree.create_widget(None, taffy::Style::default(), Paint::None);
    // El nodo debe declarar la vía programática: el default es NONE.
    tree.set_focusable(id, true);
    tree.set_focus(Some(id));

    let info = KeyInfo {
        key: EngineKey::Character('z'),
        text: Some('z'),
        modifiers: KeyModifiers::default(),
    };
    assert!(
        !tree.invoke_on_key(id, &info),
        "invoke_on_key sin handler registrado debe devolver false"
    );
    assert!(
        !route_key(&mut tree, &info),
        "route_key sin handler registrado debe devolver false"
    );
    assert_eq!(
        tree.focused(),
        Some(id),
        "el foco no debe cambiar cuando no hay handler"
    );
}

/// 7. Eliminar el widget enfocado debe limpiar el foco del árbol:
///    `focused()` pasa a None (sin ids colgantes).
#[test]
fn remove_widget_enfocado_limpia_foco() {
    let mut tree = WidgetTree::new();
    let id = tree.create_widget(None, taffy::Style::default(), Paint::None);
    // El nodo debe declarar la vía programática: el default es NONE.
    tree.set_focusable(id, true);
    tree.set_focus(Some(id));
    assert_eq!(tree.focused(), Some(id), "el foco debe estar en el widget");

    tree.remove(id);
    assert_eq!(
        tree.focused(),
        None,
        "remove del widget enfocado debe limpiar el foco"
    );
}

/// 8. Eliminar un widget NO enfocado no debe afectar el foco: con la raíz
///    única del árbol, `a` y `b` son hermanos bajo la misma raíz y el foco
///    sobre `a` sobrevive intacto al `remove` del hermano `b` (ajeno).
#[test]
fn foco_sobrevive_sin_relacion_con_widget_muerto() {
    let mut tree = WidgetTree::new();
    // Raíz + dos hijos; foco en un hijo; remove del HERMANO (no relacionado
    // con el enfocado) → el foco sobrevive.
    let root = tree.create_widget(None, taffy::Style::default(), Paint::None);
    let a = tree.create_widget(Some(root), taffy::Style::default(), Paint::None);
    let b = tree.create_widget(Some(root), taffy::Style::default(), Paint::None);
    tree.set_focusable(a, true);
    tree.set_focus(Some(a));

    tree.remove(b);
    assert_eq!(
        tree.focused(),
        Some(a),
        "remove de un widget NO relacionado no debe tocar el foco"
    );
}
