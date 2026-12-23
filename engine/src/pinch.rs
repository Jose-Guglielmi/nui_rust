//! Eventos genéricos de magnificación por gesto de dos puntos.
//!
//! Android produce el gesto comparando dos `WindowEvent::Touch`; macOS usa el
//! `WindowEvent::PinchGesture` de winit. Ambos se normalizan a un factor
//! multiplicativo: `scale_delta > 1` acerca y `0 < scale_delta < 1` aleja.

use crate::tree::{WidgetId, WidgetTree};

/// Fase de un gesto pinch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinchPhase {
    /// Se reconoció el segundo punto de contacto.
    Started,
    /// Cambió la distancia entre los puntos.
    Moved,
    /// Uno de los puntos terminó normalmente.
    Ended,
    /// El sistema canceló el gesto.
    Cancelled,
}

/// Muestra normalizada de un gesto pinch, en coordenadas lógicas de ventana.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinchInfo {
    /// Fase del gesto.
    pub phase: PinchPhase,
    /// Factor multiplicativo desde la muestra anterior.
    ///
    /// `1.0` no cambia el zoom; valores mayores acercan. El engine emite un
    /// valor finito y positivo.
    pub scale_delta: f32,
    /// Centro actual entre los dos puntos, en px lógicos.
    pub center: [f32; 2],
}

/// Handler primario de magnificación de un widget.
pub type PinchHandler = Box<dyn FnMut(&mut WidgetTree, WidgetId, &PinchInfo)>;
