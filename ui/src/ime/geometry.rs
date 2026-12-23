//! Geometría pura para revelar el foco dentro del viewport de un scroll.
//!
//! Los rectángulos son `[x, y, width, height]` en px LÓGICOS ABSOLUTOS, con
//! origen en la esquina superior izquierda del frame.
//!
//! [`reveal_delta_y`] NO aplica el offset: devuelve cuánto hay que SUMAR al
//! `scroll_offset.y` actual. Un delta POSITIVO mueve el contenido hacia
//! arriba (el offset crece), que es como se revela un objetivo que queda por
//! DEBAJO de la zona visible. Un delta negativo lo mueve hacia abajo.
//!
//! Este módulo no conoce `WidgetTree`, no valida handles y no clampa el
//! offset: esas comprobaciones pertenecen al helper del módulo padre. Aquí
//! solo se garantiza que entradas no finitas o degeneradas producen
//! `None`/`0.0` sin `NaN` ni pánicos, y que una intersección sin área
//! positiva (incluido el contacto por borde) no existe.

/// Intersección con ÁREA POSITIVA de dos rectángulos.
///
/// Devuelve `None` si alguno de los rectángulos no es finito, tiene ancho o
/// alto no positivo, o si solo se tocan por un borde (el área resultante sería
/// `0`). Los rectángulos que se solapan devuelven la región común como
/// `[x, y, width, height]`.
#[must_use]
pub(super) fn intersect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let [ax, ay, aw, ah] = a;
    let [bx, by, bw, bh] = b;

    if !(ax.is_finite()
        && ay.is_finite()
        && aw.is_finite()
        && ah.is_finite()
        && bx.is_finite()
        && by.is_finite()
        && bw.is_finite()
        && bh.is_finite())
    {
        return None;
    }
    if aw <= 0.0 || ah <= 0.0 || bw <= 0.0 || bh <= 0.0 {
        return None;
    }

    let a_right = ax + aw;
    let a_bottom = ay + ah;
    let b_right = bx + bw;
    let b_bottom = by + bh;
    if !(a_right.is_finite() && a_bottom.is_finite() && b_right.is_finite() && b_bottom.is_finite())
    {
        return None;
    }

    let left = ax.max(bx);
    let top = ay.max(by);
    let right = a_right.min(b_right);
    let bottom = a_bottom.min(b_bottom);

    let width = right - left;
    let height = bottom - top;
    if width > 0.0 && height > 0.0 {
        Some([left, top, width, height])
    } else {
        None
    }
}

/// Delta que hay que sumar a `scroll_offset.y` para aplicar `policy`.
///
/// * [`RevealPolicy::Top`](super::RevealPolicy::Top) alinea el borde superior
///   del objetivo con el superior de la zona visible, aunque ya estuviera
///   visible.
/// * [`RevealPolicy::Bottom`](super::RevealPolicy::Bottom) alinea los bordes
///   inferiores, también de forma explícita.
/// * [`RevealPolicy::Nearest`](super::RevealPolicy::Nearest) no mueve nada si
///   el objetivo ya está completamente visible. Si no cabe entero, prioriza
///   alinear su borde inferior; si cabe, elige el menor movimiento entre
///   alinear arriba o abajo.
///
/// Una zona visible no finita o degenerada, un objetivo no finito o
/// degenerado, o un delta no representable devuelven `0.0`. La función no
/// clampa contra el contenido: el llamador aplica el límite del scroll.
#[must_use]
pub(super) fn reveal_delta_y(
    target: [f32; 4],
    visible: [f32; 4],
    policy: super::RevealPolicy,
) -> f32 {
    use super::RevealPolicy;

    let [tx, ty, tw, th] = target;
    let [vx, vy, vw, vh] = visible;

    if !(tx.is_finite()
        && ty.is_finite()
        && tw.is_finite()
        && th.is_finite()
        && vx.is_finite()
        && vy.is_finite()
        && vw.is_finite()
        && vh.is_finite())
    {
        return 0.0;
    }
    if tw <= 0.0 || th <= 0.0 || vw <= 0.0 || vh <= 0.0 {
        return 0.0;
    }

    let target_bottom = ty + th;
    let visible_bottom = vy + vh;
    if !target_bottom.is_finite() || !visible_bottom.is_finite() {
        return 0.0;
    }

    let top_delta = ty - vy;
    let bottom_delta = target_bottom - visible_bottom;
    let delta = match policy {
        RevealPolicy::Top => top_delta,
        RevealPolicy::Bottom => bottom_delta,
        RevealPolicy::Nearest => {
            let fully_visible = top_delta >= 0.0 && bottom_delta <= 0.0;
            if fully_visible {
                0.0
            } else if th > vh {
                // Un objetivo más alto que la zona visible no puede caber:
                // se prioriza alinearlo por abajo.
                bottom_delta
            } else if top_delta.abs() <= bottom_delta.abs() {
                top_delta
            } else {
                bottom_delta
            }
        }
    };

    if delta.is_finite() { delta } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::super::RevealPolicy;
    use super::{intersect, reveal_delta_y};

    /// Zona visible de referencia: y ∈ [100, 300].
    const VISIBLE: [f32; 4] = [0.0, 100.0, 320.0, 200.0];

    #[test]
    fn nearest_keeps_a_fully_visible_target_still() {
        let target = [10.0, 120.0, 100.0, 40.0];
        assert_eq!(reveal_delta_y(target, VISIBLE, RevealPolicy::Nearest), 0.0);
    }

    #[test]
    fn nearest_above_moves_the_content_down() {
        // Top 20 y bottom 60, ambos por encima de la zona visible.
        let target = [10.0, 20.0, 100.0, 40.0];
        assert_eq!(
            reveal_delta_y(target, VISIBLE, RevealPolicy::Nearest),
            -80.0
        );
    }

    #[test]
    fn nearest_below_moves_the_content_up() {
        // Top 280 visible; bottom 340 fuera por abajo. El movimiento mínimo
        // alinea el borde inferior con 300.
        let target = [10.0, 280.0, 100.0, 60.0];
        assert_eq!(reveal_delta_y(target, VISIBLE, RevealPolicy::Nearest), 40.0);
    }

    #[test]
    fn nearest_tall_target_prioritizes_the_bottom_edge() {
        // Alto 400 > 200: no cabe. Aunque alinear arriba pediría 50, se
        // prioriza abajo y pide 250.
        let target = [10.0, 150.0, 100.0, 400.0];
        assert_eq!(
            reveal_delta_y(target, VISIBLE, RevealPolicy::Nearest),
            250.0
        );
    }

    #[test]
    fn top_aligns_the_top_edge_even_when_already_visible() {
        let target = [10.0, 120.0, 100.0, 40.0];
        assert_eq!(reveal_delta_y(target, VISIBLE, RevealPolicy::Top), 20.0);
    }

    #[test]
    fn bottom_aligns_the_bottom_edge_even_when_already_visible() {
        let target = [10.0, 120.0, 100.0, 40.0];
        assert_eq!(
            reveal_delta_y(target, VISIBLE, RevealPolicy::Bottom),
            -140.0
        );
    }

    #[test]
    fn intersect_returns_the_overlapping_rect() {
        assert_eq!(
            intersect([0.0, 0.0, 100.0, 50.0], [20.0, 10.0, 50.0, 60.0]),
            Some([20.0, 10.0, 50.0, 40.0])
        );
    }

    #[test]
    fn intersect_containment_returns_the_inner_rect() {
        let outer = [0.0, 0.0, 100.0, 100.0];
        let inner = [25.0, 30.0, 10.0, 20.0];
        assert_eq!(intersect(outer, inner), Some(inner));
        assert_eq!(intersect(inner, outer), Some(inner));
    }

    #[test]
    fn intersect_edge_touch_has_no_area() {
        let left = [0.0, 0.0, 10.0, 10.0];
        let right = [10.0, 0.0, 10.0, 10.0];
        let below = [0.0, 10.0, 10.0, 10.0];
        let corner = [10.0, 10.0, 10.0, 10.0];
        assert_eq!(intersect(left, right), None);
        assert_eq!(intersect(left, below), None);
        assert_eq!(intersect(left, corner), None);
    }

    #[test]
    fn intersect_disjoint_rects_have_no_area() {
        assert_eq!(
            intersect([0.0, 0.0, 10.0, 10.0], [20.0, 20.0, 5.0, 5.0]),
            None
        );
    }

    #[test]
    fn intersect_degenerate_rects_have_no_area() {
        let valid = [0.0, 0.0, 10.0, 10.0];
        assert_eq!(intersect(valid, [0.0, 0.0, 0.0, 10.0]), None);
        assert_eq!(intersect(valid, [0.0, 0.0, 10.0, 0.0]), None);
        assert_eq!(intersect(valid, [0.0, 0.0, -1.0, 10.0]), None);
        assert_eq!(intersect(valid, [0.0, 0.0, 10.0, -1.0]), None);
    }

    #[test]
    fn intersect_non_finite_rects_are_none() {
        let valid = [0.0, 0.0, 10.0, 10.0];
        assert_eq!(intersect(valid, [f32::NAN, 0.0, 10.0, 10.0]), None);
        assert_eq!(intersect(valid, [0.0, f32::INFINITY, 10.0, 10.0]), None);
        assert_eq!(
            intersect([0.0, 0.0, f32::NEG_INFINITY, 10.0], [0.0, 0.0, 10.0, 10.0]),
            None
        );
    }

    #[test]
    fn reveal_with_an_invalid_viewport_is_zero() {
        let target = [0.0, 0.0, 10.0, 10.0];
        let invalid = [
            [0.0, f32::NAN, 100.0, 100.0],
            [0.0, 0.0, f32::INFINITY, 100.0],
            [f32::NEG_INFINITY, 0.0, 100.0, 100.0],
            [0.0, 0.0, 0.0, 100.0],
            [0.0, 0.0, 100.0, 0.0],
            [0.0, 0.0, -10.0, 100.0],
        ];
        for visible in invalid {
            for policy in [
                RevealPolicy::Nearest,
                RevealPolicy::Top,
                RevealPolicy::Bottom,
            ] {
                let delta = reveal_delta_y(target, visible, policy);
                assert_eq!(delta, 0.0);
                assert!(!delta.is_nan());
            }
        }
    }

    #[test]
    fn reveal_with_an_invalid_target_is_zero() {
        let invalid = [
            [f32::NAN, 0.0, 10.0, 10.0],
            [0.0, f32::INFINITY, 10.0, 10.0],
            [0.0, 0.0, 0.0, 10.0],
            [0.0, 0.0, 10.0, 0.0],
            [0.0, 0.0, 10.0, -10.0],
        ];
        for target in invalid {
            let delta = reveal_delta_y(target, VISIBLE, RevealPolicy::Nearest);
            assert_eq!(delta, 0.0);
            assert!(!delta.is_nan());
        }
    }
}
