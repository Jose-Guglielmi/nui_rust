//! Drag & drop v1 (Fase 9): tipos neutrales del arrastre. El dispatch vive en
//! `input.rs`: press → movimiento > umbral ([`DRAG_SLOP_PX`]) →
//! [`DragPhase::Started`] → [`DragPhase::Moved`] → [`DragPhase::Ended`] /
//! [`DragPhase::Cancelled`].
//!
//! El drag pertenece al widget presionado (captura): sigue recibiendo
//! [`DragPhase::Moved`] aunque el cursor salga de sus bounds. Un drag activo
//! SUPRIME el click de ese ciclo.
//!
//! Este módulo es neutral respecto de winit: solo usa `crate::tree` y
//! `crate::keyboard`, igual que el resto de handlers del engine.

/// Tipo de posición del engine: el mismo que usan los handlers y el estado de
/// entrada (`cursor_logical`, `touch_start`, rects de `scene.rs`), `[x, y]` en
/// coordenadas de ventana. Alias transparente: cualquier `[f32; 2]` del tree o
/// de `input.rs` se pasa directamente sin conversión.
pub type Point = [f32; 2];

/// Fase actual de un drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragPhase {
    /// El drag acaba de activarse (superó el umbral).
    Started,
    /// El cursor se movió con el botón presionado.
    Moved,
    /// Botón soltado: el drag terminó y SE CONFIRMA (commit).
    Ended,
    /// Drag abortado (p. ej. interrupción del sistema). La app debe revertir si hacía falta.
    Cancelled,
}

/// Información de un evento de drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragInfo {
    /// Fase actual del drag.
    pub phase: DragPhase,
    /// Posición global del cursor (coordenadas de ventana).
    pub position: Point,
    /// Delta desde el evento anterior de ESTE drag (Started → `[0.0, 0.0]`).
    pub delta: [f32; 2],
    /// Delta acumulado desde el inicio del drag.
    pub total: [f32; 2],
    /// Modificadores activos (para drags restringidos a eje con Shift, copiar con Ctrl, etc.).
    pub modifiers: crate::keyboard::KeyModifiers,
}

/// Handler de drag: recibe el árbol y la info del drag. Sin valor de retorno
/// (a diferencia de `KeyHandler`, el drag no se "consume": siempre pertenece
/// al widget capturado).
pub type DragHandler = Box<dyn FnMut(&mut crate::tree::WidgetTree, &DragInfo)>;

/// Umbral en px para activar un drag de mouse (paralelo a
/// `crate::input::TOUCH_TAP_MAX_DISTANCE` del touch).
pub const DRAG_SLOP_PX: f32 = 4.0;

/// Helper puro (CPU-testeable): dado el punto de inicio y el actual, ¿superó el
/// umbral? Distancia euclídea >= [`DRAG_SLOP_PX`] (compara cuadrados para
/// evitar `sqrt`, equivalente para valores no negativos).
pub fn exceeds_slop(start: Point, current: Point) -> bool {
    let dx = current[0] - start[0];
    let dy = current[1] - start[1];
    dx * dx + dy * dy >= DRAG_SLOP_PX * DRAG_SLOP_PX
}

/// Helper puro: delta entre dos puntos como `[f32; 2]` (`to - from`).
pub fn delta_between(from: Point, to: Point) -> [f32; 2] {
    [to[0] - from[0], to[1] - from[1]]
}

#[cfg(test)]
mod tests {
    use super::{DragInfo, DragPhase, Point, delta_between, exceeds_slop};
    use crate::keyboard::KeyModifiers;

    const ORIGIN: Point = [0.0, 0.0];

    #[test]
    fn slop_bajo_el_umbral_no_activa() {
        // Distancia 3.9 en el eje X: por debajo de 4.0.
        assert!(!exceeds_slop(ORIGIN, [3.9, 0.0]));
    }

    #[test]
    fn slop_en_el_umbral_activa() {
        // Distancia exactamente 4.0: el umbral es inclusivo (>=).
        assert!(exceeds_slop(ORIGIN, [4.0, 0.0]));
    }

    #[test]
    fn slop_diagonal_supera() {
        // Diagonal 3-4-5: distancia euclídea 5.0 > 4.0.
        assert!(exceeds_slop(ORIGIN, [3.0, 4.0]));
    }

    #[test]
    fn slop_mismo_punto_no_activa() {
        assert!(!exceeds_slop([10.0, 20.0], [10.0, 20.0]));
    }

    #[test]
    fn delta_respeta_signos_por_eje() {
        // Derecha (+x) y abajo (+y en coordenadas de ventana) son positivos.
        assert_eq!(delta_between(ORIGIN, [7.0, 2.0]), [7.0, 2.0]);
        // Izquierda y arriba son negativos.
        assert_eq!(delta_between([10.0, 5.0], [4.0, 9.0]), [-6.0, 4.0]);
        // Punto contra sí mismo: delta nulo.
        assert_eq!(delta_between([3.5, -1.0], [3.5, -1.0]), [0.0, 0.0]);
    }

    #[test]
    fn drag_info_es_copy_y_eq() {
        let info = DragInfo {
            phase: DragPhase::Moved,
            position: [12.0, 8.0],
            delta: [2.0, -3.0],
            total: [6.0, -5.0],
            modifiers: KeyModifiers {
                shift: true,
                ctrl: false,
                alt: false,
                cmd: true,
            },
        };
        // Copy: la copia es un valor nuevo idéntico (el original sigue usable).
        let copia = info;
        assert_eq!(info, copia);
        // PartialEq: cambia si cualquier campo cambia.
        let mut distinto = copia;
        distinto.phase = DragPhase::Started;
        assert_ne!(info, distinto);
    }

    #[test]
    fn drag_info_se_construye_con_todas_las_fases() {
        let fases = [
            DragPhase::Started,
            DragPhase::Moved,
            DragPhase::Ended,
            DragPhase::Cancelled,
        ];
        for fase in fases {
            let info = DragInfo {
                phase: fase,
                position: [100.0, 50.0],
                delta: [0.0, 0.0],
                total: [12.0, -4.0],
                modifiers: KeyModifiers::default(),
            };
            assert_eq!(info.phase, fase);
            assert_eq!(info.position, [100.0, 50.0]);
            assert_eq!(info.total, [12.0, -4.0]);
            assert!(!info.modifiers.shift);
        }
    }
}
