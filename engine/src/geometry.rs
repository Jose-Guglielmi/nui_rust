//! Saneamiento geométrico compartido por el árbol y la escena (Fase 1C).
//!
//! Los valores visuales que llegan de la app (grosor de borde, color y radio)
//! pueden ser no finitos o negativos. Estes helpers los normalizan ANTES de
//! guardarlos o empaquetarlos: la GPU nunca debe recibir `NaN`/`∞` y el layout
//! de taffy no debe ver longitudes negativas. El radio SOLICITADO se conserva
//! tal cual (solo saneado); el radio EFECTIVO se deriva por frame contra el
//! tamaño de la caja.

/// Normaliza una longitud geométrica (grosor o radio): no finita o negativa →
/// `0`.
#[must_use]
pub(crate) fn sanitize_length(value: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        0.0
    }
}

/// Normaliza un color RGBA: componentes no finitos → `0` y clamp a `[0, 1]`.
#[must_use]
pub(crate) fn sanitize_color(color: [f32; 4]) -> [f32; 4] {
    color.map(|component| {
        if component.is_finite() {
            component.clamp(0.0, 1.0)
        } else {
            0.0
        }
    })
}

/// Radio EFECTIVO de un rect de `width × height`: `min(requested, min(w,h)/2)`,
/// nunca negativo ni no finito.
///
/// El radio SOLICITADO no se modifica: si la caja crece, el efectivo vuelve al
/// solicitado (concéntrico). Lados no finitos se tratan como `0`.
#[must_use]
pub(crate) fn effective_radius(requested: f32, width: f32, height: f32) -> f32 {
    let requested = sanitize_length(requested);
    let width = if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    };
    let height = if height.is_finite() {
        height.max(0.0)
    } else {
        0.0
    };
    requested.min(0.5 * width.min(height)).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::{effective_radius, sanitize_color, sanitize_length};

    #[test]
    fn sanitize_length_handles_non_finite_and_negative() {
        assert_eq!(sanitize_length(f32::NAN), 0.0);
        assert_eq!(sanitize_length(f32::INFINITY), 0.0);
        assert_eq!(sanitize_length(f32::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_length(-3.0), 0.0);
        assert_eq!(sanitize_length(0.0), 0.0);
        assert_eq!(sanitize_length(7.5), 7.5);
    }

    #[test]
    fn sanitize_color_zeroes_non_finite_and_clamps() {
        assert_eq!(
            sanitize_color([f32::NAN, f32::INFINITY, -0.5, 2.0]),
            [0.0, 0.0, 0.0, 1.0]
        );
        assert_eq!(
            sanitize_color([0.25, 0.5, 0.75, 0.5]),
            [0.25, 0.5, 0.75, 0.5]
        );
    }

    #[test]
    fn effective_radius_clamps_to_half_min_side() {
        assert_eq!(effective_radius(8.0, 100.0, 50.0), 8.0);
        assert_eq!(effective_radius(40.0, 100.0, 50.0), 25.0);
        // Radio mayor que la caja: círculo máximo.
        assert_eq!(effective_radius(1000.0, 10.0, 20.0), 5.0);
        // No finitos/negativos saneados.
        assert_eq!(effective_radius(f32::NAN, 10.0, 10.0), 0.0);
        assert_eq!(effective_radius(-1.0, 10.0, 10.0), 0.0);
        assert_eq!(effective_radius(4.0, f32::INFINITY, 10.0), 0.0);
        assert_eq!(effective_radius(4.0, 0.0, 10.0), 0.0);
    }
}
