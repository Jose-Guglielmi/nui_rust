//! Evitación del IME por defecto en Android (uso interno del motor).
//!
//! Este módulo contiene SOLO la geometría/efecto del *reveal* one-shot del
//! widget enfocado dentro de los scrolls que lo contienen. El estado y la
//! integración en el ciclo de layout viven en [`crate::tree::WidgetTree`]
//! (campos privados y [`crate::tree::WidgetTree::run_ime_avoidance_post_layout`]).
//!
//! # Contrato
//!
//! * El target es el FOCO VIVO del árbol. Se empieza a buscar desde su PADRE:
//!   el propio foco nunca se desplaza. Así un `TextArea` enfocado (cuyo
//!   contenedor es scrolleable) conserva su scroll interno y su autoscroll de
//!   caret; si está dentro de un formulario scrolleable, se revela contra ese
//!   ancestro externo.
//! * El rect del target es ABSOLUTO y considera los `scroll_offset` de todos
//!   los ancestros scrolleables, replicando la acumulación de `build_scene` y
//!   del hit-testing. Su borde inferior se infla por
//!   [`WidgetTree::ime_reveal_bottom`] (el margen que pide el editor para sus
//!   tiradores), de modo que el reveal deja también ese espacio visible.
//! * Participan TODOS los scrolls que contienen al foco, también los que ahora
//!   están fuera de la vista ([`WidgetTree::ensure_rect_visible`]). La ventana
//!   útil es `[0, 0, viewport.w, viewport.h − keyboard]`. NUNCA suma
//!   `safe_area`: el canal del teclado es independiente.
//! * De un campo de una línea se muestra también su caja, no solo el caret.
//! * Se aplica el movimiento MÍNIMO (`Nearest`). Si el target no cabe entero,
//!   se alinea por abajo. El eje X solo se mueve si el target es el caret y no
//!   se ve; sin caret se conserva el pan. Un offset FUERA de rango se normaliza
//!   antes de calcular el delta y se clampa aunque el delta sea `0`; un delta
//!   nulo dentro de rango no muta nada.
//! * Un frame quieto no repite el revelado: los memos de foco, viewport, teclado
//!   y posición del caret EN EL CONTENIDO viven en el árbol y solo un cambio
//!   efectivo programa el one-shot. Desplazar una página con el teclado abierto
//!   no es un cambio: el foco no la trae de vuelta.
//!
//! # Límites
//!
//! No se resuelven overlays absolutos ni contenido sin posibilidad de scroll.
//! Las callbacks del usuario (`on_scroll`) pueden mutar el árbol: antes de mover
//! cada scroll se comprueba que siga conteniendo al foco.
//!
//! Sin scroller ancestro este módulo no mueve nada: el fallback de raíz
//! `2 × margen` es best-effort y solo desplaza `margen` con el contenido de
//! raíz centrado. Con `justify-content: flex-start` puede no mover el foco,
//! otras alineaciones no lo garantizan y el contenido alto/desbordado
//! necesita un scroller real para revelarse.

use crate::tree::{RevealOversize, RevealPlan, WidgetId, WidgetTree};

/// Revela el `focus` dentro de los scrolls que lo contienen.
///
/// Devuelve `true` SOLO si movió alguno. Un delta de revelado `0` no muta si el
/// offset ya está dentro de rango, pero un offset sobre-scrolleado se normaliza
/// y se clampa igualmente. La geometría se lee antes de mover nada; `on_scroll`
/// puede eliminar widgets sin provocar ids obsoletos en este módulo.
pub(crate) fn reveal_focus(
    tree: &mut WidgetTree,
    focus: WidgetId,
    viewport: [f32; 2],
    keyboard_inset: f32,
) -> bool {
    if !tree.contains(focus) || tree.focused() != Some(focus) {
        return false;
    }
    if nearest_scroll_ancestor(tree, focus).is_none() {
        // Sin scroller donde revelarse: el fallback de raíz (sin scroll) es
        // quien reserva espacio; este one-shot no tiene nada que mover.
        return false;
    }
    let Some(layout) = tree.layout(focus) else {
        return false;
    };
    let size = [layout.size.width, layout.size.height];
    let focus_origin = tree.absolute_rect(focus).map(|rect| [rect[0], rect[1]]);
    let caret_rect = tree
        .ime_caret_rect(focus)
        .zip(focus_origin)
        .map(|(caret, origin)| {
            [
                caret[0] - origin[0],
                caret[1] - origin[1],
                caret[2],
                caret[3],
            ]
        });
    let caret_rect = caret_rect.filter(|rect| {
        rect.iter().all(|value| value.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0
    });
    let is_caret = caret_rect.is_some();
    let target = caret_rect.unwrap_or([0.0, 0.0, size[0], size[1]]);
    let visible_height = (finite_extent(viewport[1]) - finite_extent(keyboard_inset)).max(0.0);
    // El aire que rodea al caret dentro de un campo de una línea. Como margen,
    // cede si no cabe.
    let air = if is_caret && tree.ime_reveal_whole(focus) {
        target[1].max(size[1] - target[1] - target[3])
    } else {
        0.0
    };
    let plan = RevealPlan {
        margin: air,
        // El margen de revelado del editor infla el borde inferior del target:
        // los tiradores de selección viven DEBAJO del caret y deben quedar
        // completos en la zona visible, no solo el rect del texto.
        inflate_bottom: tree.ime_reveal_bottom(focus),
        visible_extra: Some([0.0, 0.0, finite_extent(viewport[0]), visible_height]),
        // Y se desplaza lo mínimo y, si el target no cabe, se alinea por abajo.
        // X solo con el caret: es estrecho y no se mueve si ya se ve. Sin él el
        // target es el widget entero y se conserva el pan horizontal.
        axes: [is_caret, true],
        oversize: RevealOversize::End,
        // Se empieza en el PADRE del foco: el propio foco nunca es el scroll
        // seleccionado (conserva el scroll interno del TextArea).
        include_start: false,
        // Normaliza un offset sobre-scrolleado antes de calcular el delta y lo
        // clampa aunque el delta sea 0 (contrato IME previo).
        normalize_offset: true,
    };
    tree.reveal_rect_plan(focus, target, plan)
}

/// Primer ancestro ESTRICTO de `focus` que es un scroll container vivo.
///
/// Público dentro del crate: el fallback de raíz de
/// [`crate::tree::WidgetTree::set_ime_keyboard_inset`] necesita saber si el
/// foco tiene un scroller donde revelarse (si no lo tiene, actúa el fallback
/// sin scroll).
pub(crate) fn nearest_scroll_ancestor(tree: &WidgetTree, focus: WidgetId) -> Option<WidgetId> {
    let mut current = tree.parent(focus);
    while let Some(id) = current {
        if !tree.contains(id) {
            return None;
        }
        if tree.scrollable(id) {
            return Some(id);
        }
        current = tree.parent(id);
    }
    None
}

/// Intersección con área POSITIVA de dos rectángulos `[x, y, w, h]`.
#[cfg(test)]
fn intersect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    if !a.iter().chain(b.iter()).all(|value| value.is_finite())
        || a[2] <= 0.0
        || a[3] <= 0.0
        || b[2] <= 0.0
        || b[3] <= 0.0
    {
        return None;
    }
    let left = a[0].max(b[0]);
    let top = a[1].max(b[1]);
    let right = (a[0] + a[2]).min(b[0] + b[2]);
    let bottom = (a[1] + a[3]).min(b[1] + b[3]);
    let width = right - left;
    let height = bottom - top;
    if width > 0.0 && height > 0.0 {
        Some([left, top, width, height])
    } else {
        None
    }
}

/// Delta MÍNIMO que hay que sumar al `scroll_offset.y` para que `target` quede
/// visible. Positivo = subir el contenido (offset crece). Si el target es más
/// alto que la zona visible, prioriza alinear su borde inferior.
#[cfg(test)]
fn reveal_delta_y(target: [f32; 4], visible: [f32; 4]) -> f32 {
    if !target
        .iter()
        .chain(visible.iter())
        .all(|value| value.is_finite())
        || target[2] <= 0.0
        || target[3] <= 0.0
        || visible[2] <= 0.0
        || visible[3] <= 0.0
    {
        return 0.0;
    }
    let top_delta = target[1] - visible[1];
    let bottom_delta = (target[1] + target[3]) - (visible[1] + visible[3]);
    let fully_visible = top_delta >= 0.0 && bottom_delta <= 0.0;
    if fully_visible {
        0.0
    } else if target[3] > visible[3] {
        bottom_delta
    } else if top_delta.abs() <= bottom_delta.abs() {
        top_delta
    } else {
        bottom_delta
    }
}

/// Sanea una dimensión/inset: negativos y no finitos a `0`.
fn finite_extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::{intersect, reveal_delta_y};

    const VISIBLE: [f32; 4] = [0.0, 100.0, 320.0, 200.0];

    #[test]
    fn nearest_keeps_visible_target_still_and_moves_both_directions() {
        assert_eq!(reveal_delta_y([10.0, 120.0, 100.0, 40.0], VISIBLE), 0.0);
        assert_eq!(reveal_delta_y([10.0, 20.0, 100.0, 40.0], VISIBLE), -80.0);
        assert_eq!(reveal_delta_y([10.0, 280.0, 100.0, 60.0], VISIBLE), 40.0);
    }

    #[test]
    fn nearest_tall_target_prioritizes_bottom_edge() {
        assert_eq!(reveal_delta_y([10.0, 150.0, 100.0, 400.0], VISIBLE), 250.0);
    }

    #[test]
    fn degenerate_rects_are_rejected_without_nan() {
        assert_eq!(intersect([0.0, 0.0, 10.0, 10.0], [10.0; 4]), None);
        assert_eq!(reveal_delta_y([f32::NAN, 0.0, 10.0, 10.0], VISIBLE), 0.0);
        assert_eq!(
            reveal_delta_y([0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 0.0, 200.0]),
            0.0
        );
    }
}
