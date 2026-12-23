//! Long press v1 (S0): tipos neutrales del gesto táctil de pulsación larga.
//!
//! El dispatch vive en [`crate::input::InputState`]: un toque que permanece
//! dentro del slop del tap ([`crate::input::TOUCH_TAP_MAX_DISTANCE`]) durante
//! [`LONG_PRESS_DELAY`] dispara [`LongPressPhase::Started`] UNA sola vez sobre
//! el ancestro más cercano con handler ([`crate::tree::WidgetTree::set_on_long_press`]).
//! A partir de ahí el gesto captura el toque: los `Moved` posteriores llegan
//! como [`LongPressPhase::Moved`] y el `Ended`/`Cancelled` cierra con
//! [`LongPressPhase::Ended`]/[`LongPressPhase::Cancelled`] SIN click ni pan.
//!
//! El long press NO cambia el foco ni abre el IME por sí mismo: el consumidor
//! decide qué hacer en su handler (p. ej. iniciar una selección). Un tap
//! normal (sin vencer el deadline) conserva la semántica táctil existente.
//!
//! Este módulo es neutral respecto de winit: solo usa `crate::tree`, igual que
//! [`crate::drag`].

/// Posición en px LÓGICOS de ventana: el mismo `[x, y]` que usan los handlers
/// y el estado de entrada del engine (alias transparente).
pub type Point = [f32; 2];

/// Tiempo mínimo, desde el `Touch::Started`, para que un toque quieto se
/// convierta en long press. Constante determinista: el reloj lo inyecta el
/// llamador ([`crate::input::InputState::poll_touch_long_press`]) y la app
/// programa un `WaitUntil` con
/// [`crate::input::InputState::next_touch_long_press_deadline`].
pub const LONG_PRESS_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// Fase actual de un long press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LongPressPhase {
    /// El deadline venció con el dedo quieto dentro del slop: el gesto acaba
    /// de activarse. Se dispara UNA sola vez.
    Started,
    /// El dedo se movió DESPUÉS de la activación (el gesto ya capturó el
    /// toque; no hay pan ni click).
    Moved,
    /// El dedo se levantó después de la activación: el gesto termina sin
    /// click.
    Ended,
    /// El gesto se abortó (toque cancelado por el sistema, foco de ventana
    /// perdido, suspensión, segundo dedo o target removido). El consumidor
    /// debe revertir si hacía falta.
    Cancelled,
}

/// Información de un evento de long press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LongPressInfo {
    /// Fase actual del gesto.
    pub phase: LongPressPhase,
    /// Posición lógica ACTUAL del dedo (coordenadas de ventana).
    pub position: Point,
    /// Objetivo CRUDO del `Touch::Started` (el hit-test original): permite
    /// distinguir qué elemento se tocó aunque el handler viva en un ancestro.
    /// Puede haber quedado obsoleto si el handler removió su subárbol; el
    /// dispatch limpia el gesto y no vuelve a invocar ids muertos.
    pub target: crate::tree::WidgetId,
}

/// Handler de long press: recibe el árbol y la info del gesto. Sin valor de
/// retorno (como [`crate::drag::DragHandler`], el gesto ya está capturado).
pub type LongPressHandler = Box<dyn FnMut(&mut crate::tree::WidgetTree, &LongPressInfo)>;

#[cfg(test)]
mod tests {
    use super::{LONG_PRESS_DELAY, LongPressInfo, LongPressPhase};
    use crate::Paint;
    use crate::taffy::prelude::Style;
    use crate::tree::WidgetTree;

    #[test]
    fn delay_is_half_a_second() {
        assert_eq!(LONG_PRESS_DELAY.as_millis(), 500);
    }

    #[test]
    fn info_es_copy_y_eq_y_conserva_target_y_posicion() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let info = LongPressInfo {
            phase: LongPressPhase::Started,
            position: [12.0, 34.0],
            target: root,
        };
        let copia = info;
        assert_eq!(info, copia);
        assert_eq!(copia.position, [12.0, 34.0]);
        assert_eq!(copia.target, root);
        let mut distinto = copia;
        distinto.phase = LongPressPhase::Moved;
        assert_ne!(info, distinto);
    }
}
