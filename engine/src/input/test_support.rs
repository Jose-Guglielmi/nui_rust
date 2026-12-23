//! Puntero sintético para pruebas de integración de otros crates del
//! workspace, que no dependen de `winit` y no pueden construir un
//! `WindowEvent`. Solo existe en tests o con la feature `test-hooks`.

use super::{InputOutcome, InputState};
use crate::tree::WidgetTree;
use std::time::Instant;
use winit::dpi::PhysicalPosition;
use winit::event::{DeviceId, ElementState, MouseButton, Touch, TouchPhase, WindowEvent};

/// Evento de puntero en coordenadas lógicas (escala 1).
#[derive(Clone, Copy, Debug)]
pub enum Pointer {
    /// El ratón se movió.
    Move([f32; 2]),
    /// Se presionó el botón izquierdo.
    Down,
    /// Se soltó el botón izquierdo.
    Up,
    /// El ratón salió de la ventana.
    Leave,
    /// Un dedo tocó la pantalla.
    TouchDown(u64, [f32; 2]),
    /// Un dedo se movió.
    TouchMove(u64, [f32; 2]),
    /// Un dedo se levantó.
    TouchUp(u64, [f32; 2]),
    /// El sistema canceló el toque.
    TouchCancel(u64, [f32; 2]),
}

fn touch(phase: TouchPhase, id: u64, [x, y]: [f32; 2]) -> WindowEvent {
    WindowEvent::Touch(Touch {
        device_id: DeviceId::dummy(),
        phase,
        location: PhysicalPosition::new(f64::from(x), f64::from(y)),
        force: None,
        id,
    })
}

/// Entrega `pointer` por la misma ruta que los eventos reales de la ventana.
pub fn send(
    input: &mut InputState,
    tree: &mut WidgetTree,
    viewport: [f32; 2],
    pointer: Pointer,
    now: Instant,
) -> InputOutcome {
    let device_id = DeviceId::dummy();
    let button = |state| WindowEvent::MouseInput {
        device_id,
        state,
        button: MouseButton::Left,
    };
    let event = match pointer {
        Pointer::Move([x, y]) => WindowEvent::CursorMoved {
            device_id,
            position: PhysicalPosition::new(f64::from(x), f64::from(y)),
        },
        Pointer::Down => button(ElementState::Pressed),
        Pointer::Up => button(ElementState::Released),
        Pointer::Leave => WindowEvent::CursorLeft { device_id },
        Pointer::TouchDown(id, at) => touch(TouchPhase::Started, id, at),
        Pointer::TouchMove(id, at) => touch(TouchPhase::Moved, id, at),
        Pointer::TouchUp(id, at) => touch(TouchPhase::Ended, id, at),
        Pointer::TouchCancel(id, at) => touch(TouchPhase::Cancelled, id, at),
    };
    input.handle_window_event_at(tree, viewport, &event, 1.0, now)
}
