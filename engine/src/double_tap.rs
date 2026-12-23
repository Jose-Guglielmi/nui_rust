//! Doble tap v1 (W1): tipos neutrales del gesto táctil de doble toque.
//!
//! El dispatch vive en [`crate::input::InputState`]: cada tap CONFIRMADO
//! (gesto que no superó el slop ni hizo pan) resuelve el ancestro más cercano
//! con handler ([`crate::tree::WidgetTree::set_on_double_tap`]) y lo empareja
//! con el tap confirmado anterior. Si el handler resuelto es el MISMO widget,
//! el registro anterior sigue VIVO y el `Ended`→`Ended` está dentro de
//! [`DOUBLE_TAP_MAX_DELAY`] (borde incluido) con las posiciones de `Started`
//! a no más de [`DOUBLE_TAP_MAX_DISTANCE`] px lógicos (borde incluido), se
//! invoca [`crate::tree::WidgetTree::invoke_on_double_tap`] UNA vez.
//!
//! Garantías del gesto:
//! * Es **aditivo y opt-in**: sin handler en el target ni en sus ancestros no
//!   se registra nada y la semántica táctil existente (tap = click,
//!   click-to-focus, blur de fondo) queda intacta.
//! * Los DOS clicks del doble tap siguen disparándose; el handler de doble
//!   tap se despacha DESPUÉS del click normal del segundo tap y del
//!   blur/foco existentes.
//! * No cambia el foco ni abre el IME por sí mismo: el consumidor decide qué
//!   hacer en su handler (p. ej. seleccionar una palabra).
//! * No hay timer ni deadline propio: la comparación temporal usa el `now`
//!   que el pipeline ya inyecta en [`crate::input::InputState::handle_window_event_at`],
//!   así que los tests son deterministas (sin sleeps).
//! * NO hay doble click de ratón. En macOS, `WindowEvent::DoubleTapGesture`
//!   (smart magnification de trackpad) también se enruta directamente al
//!   handler opt-in del target bajo el cursor; Android conserva el doble tap
//!   derivado de dos taps táctiles confirmados.
//!
//! Este módulo es neutral respecto de winit: solo usa `crate::tree`, igual que
//! [`crate::long_press`] y [`crate::drag`].

/// Ventana máxima, de `Touch::Ended` a `Touch::Ended`, entre los dos taps de
/// un doble tap. Constante determinista: el reloj lo inyecta el llamador en
/// el pipeline táctil; el borde (`==`) cuenta como doble tap.
pub const DOUBLE_TAP_MAX_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

/// Distancia euclídea MÁXIMA, en px LÓGICOS, entre las posiciones de
/// `Touch::Started` de los dos taps de un doble tap. El borde (`==`) cuenta
/// como doble tap. Se mide entre inicios (no entre finales ni por longitud de
/// camino), igual que el slop del tap mide distancia recta desde el origen.
pub const DOUBLE_TAP_MAX_DISTANCE: f32 = 24.0;

/// Información de un doble tap confirmado.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoubleTapInfo {
    /// Posición lógica del `Touch::Started` del SEGUNDO tap (coordenadas de
    /// ventana): el punto donde el usuario completó el doble toque.
    pub position: [f32; 2],
    /// Objetivo CRUDO del `Touch::Started` del segundo tap (el hit-test
    /// original): permite distinguir qué elemento se tocó aunque el handler
    /// viva en un ancestro. El dispatch nunca entrega un id obsoleto.
    pub target: crate::tree::WidgetId,
}

/// Handler de doble tap: recibe el árbol y la info del gesto. Sin valor de
/// retorno (como [`crate::long_press::LongPressHandler`], el gesto ya está
/// confirmado).
pub type DoubleTapHandler = Box<dyn FnMut(&mut crate::tree::WidgetTree, &DoubleTapInfo)>;

#[cfg(test)]
mod tests {
    use super::{DOUBLE_TAP_MAX_DELAY, DOUBLE_TAP_MAX_DISTANCE, DoubleTapHandler, DoubleTapInfo};
    use crate::Paint;
    use crate::taffy::prelude::Style;
    use crate::tree::WidgetTree;

    #[test]
    fn constants_are_300ms_and_24_logical_px() {
        assert_eq!(DOUBLE_TAP_MAX_DELAY.as_millis(), 300);
        assert_eq!(DOUBLE_TAP_MAX_DISTANCE, 24.0);
    }

    #[test]
    fn info_is_copy_eq_and_keeps_target_and_position() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let info = DoubleTapInfo {
            position: [12.0, 34.0],
            target: root,
        };
        let copy = info;
        assert_eq!(info, copy);
        assert_eq!(copy.position, [12.0, 34.0]);
        assert_eq!(copy.target, root);
        let mut different = copy;
        different.position = [0.0, 0.0];
        assert_ne!(info, different);
    }

    #[test]
    fn handler_alias_accepts_an_fn_mut_closure() {
        // Compila el alias público con la firma del contrato y lo invoca a
        // través del árbol (mismo camino que un consumidor).
        use std::cell::Cell;
        use std::rc::Rc;

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let calls = Rc::new(Cell::new(0));
        let calls_in = calls.clone();
        let handler: DoubleTapHandler = Box::new(move |_tree, _info| {
            calls_in.set(calls_in.get() + 1);
        });
        tree.set_on_double_tap(root, handler);
        let info = DoubleTapInfo {
            position: [0.0, 0.0],
            target: root,
        };
        tree.invoke_on_double_tap(root, &info);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn crate_root_reexports_are_usable() {
        // El re-export de `lib.rs` debe exponer los mismos símbolos.
        let _: std::time::Duration = crate::DOUBLE_TAP_MAX_DELAY;
        let _: f32 = crate::DOUBLE_TAP_MAX_DISTANCE;
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let info = crate::DoubleTapInfo {
            position: [0.0, 0.0],
            target: root,
        };
        let handler: crate::DoubleTapHandler = Box::new(move |_tree, seen| {
            assert_eq!(seen, &info);
        });
        let _ = handler;
    }
}
