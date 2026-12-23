//! Vista de composición compartida por `TextField`/`TextArea`.
//!
//! Módulo PRIVADO del crate: no exporta API pública. Traduce
//! [`TextEditState`] a texto de presentación, caret, selección y rango de
//! preedit en índices de CHAR, y deriva subrayados usando la geometría real de
//! [`TextLayout`]. No conoce GPU, canvas ni árbol.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use crate::text::{TextAlign, TextLayout, TextLayoutOptions, TextRect, TextStyle, TextSystem};
use crate::text_edit::TextEditState;

/// Grosor lógico del subrayado de composición (px).
const UNDERLINE_THICKNESS: f32 = 1.0;

/// Texto que se shapea con una entrada de estado.
///
/// El estado es el MISMO para ambas variantes, pero el texto no: navegación y
/// medición usan el confirmado; el pintado/caret usan la presentación
/// (confirmado + preedit). Debe formar parte de la clave para que ninguna ruta
/// reciba el layout de la otra.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum ShapingText {
    Confirmed,
    Presentation,
}

/// Clave de caché de layout por editor.
///
/// Contiene TODAS las entradas que cambian el shaping de presentación:
/// variante de texto shapeado, revisión del texto confirmado, firma de
/// composición (preedit + cursor + rango reemplazado), estilo tipográfico,
/// política de wrap, ancho efectivo y generación global de fuentes. Mover
/// caret/selección sin composición NO la cambia. Un cambio SOLO de
/// `width_bits` permite `TextLayout::rebreak`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextLayoutKey {
    pub(crate) shaping_text: ShapingText,
    pub(crate) text_revision: u64,
    pub(crate) composition: u64,
    pub(crate) font_size_bits: u32,
    pub(crate) family_hash: u64,
    pub(crate) weight_bits: u32,
    pub(crate) wrap_anywhere: bool,
    pub(crate) options: Option<(Option<u32>, TextAlign, bool)>,
    pub(crate) width_bits: u32,
    pub(crate) font_generation: u64,
}

impl TextLayoutKey {
    /// Construye la clave desde el estado, el texto shapeado y el estilo.
    pub(crate) fn new(
        state: &TextEditState,
        style: &TextStyle,
        width: f32,
        wrap_anywhere: bool,
        options: Option<TextLayoutOptions>,
        shaping_text: ShapingText,
    ) -> Self {
        let mut family = DefaultHasher::new();
        style.family.hash(&mut family);
        Self {
            shaping_text,
            text_revision: state.revision(),
            composition: composition_signature(state),
            font_size_bits: style.font_size.to_bits(),
            family_hash: family.finish(),
            weight_bits: style.weight.map_or(u32::MAX, f32::to_bits),
            wrap_anywhere,
            options: options.map(|options| {
                (
                    options.line_height.map(f32::to_bits),
                    options.align,
                    options.wrap,
                )
            }),
            width_bits: width.to_bits(),
            font_generation: crate::text::font_generation(),
        }
    }

    /// ¿El shaping es reutilizable y solo cambió el ancho (rebreak)?
    pub(crate) fn same_shape(&self, other: &Self) -> bool {
        self.shaping_text == other.shaping_text
            && self.text_revision == other.text_revision
            && self.composition == other.composition
            && self.font_size_bits == other.font_size_bits
            && self.family_hash == other.family_hash
            && self.weight_bits == other.weight_bits
            && self.wrap_anywhere == other.wrap_anywhere
            && self.options == other.options
            && self.font_generation == other.font_generation
    }
}

/// Firma barata de las entradas de presentación del preedit.
///
/// La revisión confirmada viaja aparte. Sin preedit, la selección/caret no
/// alteran el texto de presentación; con rango explícito tampoco. Solo la
/// composición legada (sin `composition_range`) depende de la selección.
pub(crate) fn composition_signature(state: &TextEditState) -> u64 {
    let mut hasher = DefaultHasher::new();
    match state.preedit() {
        None => 0u8.hash(&mut hasher),
        Some(preedit) => {
            1u8.hash(&mut hasher);
            preedit.text.hash(&mut hasher);
            preedit.cursor.hash(&mut hasher);
            let range = state.composition_range();
            range.hash(&mut hasher);
            if range.is_none() {
                state.anchored_selection().hash(&mut hasher);
            }
        }
    }
    hasher.finish()
}

/// Una entrada de layout cacheada por variante de texto.
type LayoutSlot = Option<(TextLayoutKey, Rc<TextLayout>)>;

/// Caché de layout compartida entre clones del editor.
///
/// Hay una ranura por [`ShapingText`]: alternar pintado (presentación) con
/// navegación/medición (confirmado) no expulsa el shaping del otro texto.
#[derive(Default)]
pub(crate) struct EditorLayoutCacheInner {
    confirmed: LayoutSlot,
    presentation: LayoutSlot,
}

impl EditorLayoutCacheInner {
    fn slot(&self, shaping_text: ShapingText) -> &LayoutSlot {
        match shaping_text {
            ShapingText::Confirmed => &self.confirmed,
            ShapingText::Presentation => &self.presentation,
        }
    }

    fn slot_mut(&mut self, shaping_text: ShapingText) -> &mut LayoutSlot {
        match shaping_text {
            ShapingText::Confirmed => &mut self.confirmed,
            ShapingText::Presentation => &mut self.presentation,
        }
    }
}

/// Caché de layout compartida entre clones del editor.
pub(crate) type EditorLayoutCache = Rc<RefCell<EditorLayoutCacheInner>>;

/// Crea una caché de layout vacía.
#[must_use]
pub(crate) fn new_editor_layout_cache() -> EditorLayoutCache {
    Rc::new(RefCell::new(EditorLayoutCacheInner::default()))
}

/// Devuelve el layout de `text` reutilizando la caché del editor.
///
/// `shaping_text` debe describir el `text` recibido: [`ShapingText::Confirmed`]
/// para el texto confirmado y [`ShapingText::Presentation`] para la
/// presentación con preedit. Cada variante tiene su propia ranura; sin preedit
/// ambos textos coinciden y comparten la ranura confirmada.
///
/// * Clave igual → hit (sin tocar el `TextSystem`).
/// * Misma clave de shaping y solo ancho distinto → [`TextLayout::rebreak`]
///   (re-corta sin re-shapear) si el layout no está prestado a nadie más.
/// * Resto → shaping completo.
///
/// Parámetros sueltos (no un struct) porque cada llamador ya los tiene a mano
/// y la función es interna del crate.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_cached(
    cache: &EditorLayoutCache,
    text_system: &mut TextSystem,
    state: &TextEditState,
    text: &str,
    style: &TextStyle,
    width: Option<f32>,
    wrap_anywhere: bool,
    shaping_text: ShapingText,
) -> Rc<TextLayout> {
    layout_cached_impl(
        cache,
        text_system,
        state,
        text,
        style,
        width,
        wrap_anywhere,
        None,
        shaping_text,
    )
}

/// Variante de [`layout_cached`] para editores con opciones tipográficas
/// explícitas.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_cached_with_options(
    cache: &EditorLayoutCache,
    text_system: &mut TextSystem,
    state: &TextEditState,
    text: &str,
    style: &TextStyle,
    width: Option<f32>,
    wrap_anywhere: bool,
    options: TextLayoutOptions,
    shaping_text: ShapingText,
) -> Rc<TextLayout> {
    layout_cached_impl(
        cache,
        text_system,
        state,
        text,
        style,
        width,
        wrap_anywhere,
        Some(options.sanitized()),
        shaping_text,
    )
}

/// Núcleo común de caché: `None` conserva la clave y el camino de shaping
/// previos para editores sin overrides de layout.
#[allow(clippy::too_many_arguments)]
fn layout_cached_impl(
    cache: &EditorLayoutCache,
    text_system: &mut TextSystem,
    state: &TextEditState,
    text: &str,
    style: &TextStyle,
    width: Option<f32>,
    wrap_anywhere: bool,
    options: Option<TextLayoutOptions>,
    shaping_text: ShapingText,
) -> Rc<TextLayout> {
    // Sin preedit, presentación y confirmado son el MISMO texto: comparten
    // ranura para no duplicar el shaping.
    let shaping_text = if state.preedit().is_none() {
        ShapingText::Confirmed
    } else {
        shaping_text
    };
    let key = TextLayoutKey::new(
        state,
        style,
        width.unwrap_or(f32::INFINITY),
        wrap_anywhere,
        options,
        shaping_text,
    );
    let hit = {
        let cache = cache.borrow();
        cache
            .slot(shaping_text)
            .as_ref()
            .and_then(|(cached, layout)| {
                if *cached == key {
                    Some(Rc::clone(layout))
                } else {
                    None
                }
            })
    };
    if let Some(layout) = hit {
        return layout;
    }
    let rebreaked = {
        let mut cache = cache.borrow_mut();
        let slot = cache.slot_mut(shaping_text);
        if let Some((cached, layout)) = slot.as_mut()
            && cached.same_shape(&key)
        {
            let rebreaked = Rc::get_mut(layout).map(|inner| inner.rebreak(width));
            if rebreaked.is_some() {
                *cached = key;
                Some(Rc::clone(layout))
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(layout) = rebreaked {
        return layout;
    }
    let layout = Rc::new(match options {
        Some(options) => {
            text_system.layout_text_with_options(text, style, width, wrap_anywhere, 0.0, options)
        }
        None => text_system.layout_text_with_wrap(text, style, width, wrap_anywhere),
    });
    *cache.borrow_mut().slot_mut(shaping_text) = Some((key, Rc::clone(&layout)));
    layout
}

/// Vista de presentación del editor para consumidores de texto.
///
/// Con preedit y `CompositionPresentation::cursor() == Some`, caret/selección
/// se toman del cursor del IME (rango ordenado). Sin cursor, se usa la
/// selección confirmada `anchor/caret` mapeada a presentación, conservando su
/// dirección.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorView {
    /// Texto de presentación con el preedit CRUDO.
    pub(crate) text: String,
    /// Caret en chars de PRESENTACIÓN.
    pub(crate) caret_char: usize,
    /// Rango de preedit en chars de PRESENTACIÓN, o `None`.
    pub(crate) preedit: Option<(usize, usize)>,
    /// Selección en chars de PRESENTACIÓN `(anchor, caret)`; con cursor de
    /// preedit es un rango ordenado, sin cursor conserva la dirección
    /// confirmada. `None` si no hay selección.
    pub(crate) selection: Option<(usize, usize)>,
}

impl EditorView {
    /// Construye la vista desde el estado de edición.
    ///
    /// Con preedit, todos los índices son de presentación (confirmado con el
    /// preedit injertado). Sin preedit, coinciden con el texto confirmado.
    #[must_use]
    pub(crate) fn from_state(state: &TextEditState) -> Self {
        if let Some(presentation) = state.composition_presentation() {
            let (preedit_start, preedit_end) = presentation.preedit_range();
            let (anchor_presentation, caret_presentation) = match presentation.cursor() {
                // El cursor del IME manda mientras hay preedit; es ordenado.
                Some((start, end)) => (start, end),
                None => {
                    let (anchor, caret) = state.anchored_selection();
                    (
                        presentation.presentation_index(anchor),
                        presentation.presentation_index(caret),
                    )
                }
            };
            Self {
                text: presentation.text().to_string(),
                caret_char: caret_presentation,
                preedit: Some((preedit_start, preedit_end)),
                selection: (anchor_presentation != caret_presentation)
                    .then_some((anchor_presentation, caret_presentation)),
            }
        } else {
            let (anchor, caret) = state.anchored_selection();
            Self {
                text: state.text().to_string(),
                caret_char: caret,
                preedit: None,
                selection: (anchor != caret).then_some((anchor, caret)),
            }
        }
    }

    /// Subrayados del preedit en coordenadas del layout (px lógicos relativos
    /// a su origen), uno por tramo de línea visual.
    ///
    /// `layout` debe corresponder a [`EditorView::text`]. Usa
    /// [`TextLayout::selection_rects`] como geometría real y recorta cada caja
    /// a una franja inferior de [`UNDERLINE_THICKNESS`] px. Sin preedit o con
    /// rango colapsado devuelve vacío.
    #[must_use]
    pub(crate) fn underline_rects(&self, layout: &TextLayout) -> Vec<TextRect> {
        match self.preedit {
            Some(range) => underline_rects_for(layout, range),
            None => Vec::new(),
        }
    }
}

/// Subrayados para un rango de chars de PRESENTACIÓN.
///
/// La geometría viene de [`TextLayout::selection_rects`]; cada rect de línea
/// se reduce a su franja inferior. Rangos invertidos/colapsados o layout vacío
/// devuelven vacío.
#[must_use]
pub(crate) fn underline_rects_for(layout: &TextLayout, range: (usize, usize)) -> Vec<TextRect> {
    let (start, end) = if range.0 <= range.1 {
        range
    } else {
        (range.1, range.0)
    };
    if start == end {
        return Vec::new();
    }
    layout
        .selection_rects(start, end)
        .into_iter()
        .map(|rect| {
            let thickness = UNDERLINE_THICKNESS.min(rect.height.max(0.0));
            TextRect::new(
                rect.x,
                rect.y + (rect.height - thickness).max(0.0),
                rect.width,
                thickness,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{TextLayout, TextStyle, TextSystem};
    use crate::text_edit::TextEditState;

    fn layout(text: &str, width: Option<f32>) -> TextLayout {
        let mut system = TextSystem::new();
        let style = TextStyle {
            font_size: 16.0,
            family: None,
            weight: None,
        };
        system.layout_text(text, &style, width)
    }

    #[test]
    fn editor_view_matches_presentation_and_direction() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "X".to_string(), None);
        state.set_selection(4, 2);
        let view = EditorView::from_state(&state);
        assert_eq!(view.text, "hXlo");
        assert_eq!(view.preedit, Some((1, 2)));
        assert_eq!(view.caret_char, 2);
        assert_eq!(view.selection, Some((3, 2)));
    }

    #[test]
    fn editor_view_uses_composition_cursor_as_source_of_truth() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((5, 5), "に".to_string(), Some((0, 3)));
        let view = EditorView::from_state(&state);
        assert_eq!(view.text, "helloに");
        assert_eq!(view.preedit, Some((5, 6)));
        assert_eq!(view.caret_char, 6);
        assert_eq!(view.selection, Some((5, 6)));

        state.set_composition((5, 5), "に".to_string(), Some((3, 3)));
        let view = EditorView::from_state(&state);
        assert_eq!(view.caret_char, 6);
        assert_eq!(view.selection, None, "cursor final colapsado");

        state.set_composition((5, 5), "😀".to_string(), Some((4, 4)));
        let view = EditorView::from_state(&state);
        assert_eq!(view.text, "hello😀");
        assert_eq!(view.preedit, Some((5, 6)));
        assert_eq!(view.caret_char, 6);
        assert_eq!(view.selection, None);
    }

    #[test]
    fn editor_view_without_preedit_keeps_confirmed_indices() {
        let mut state = TextEditState::with_text("abc");
        state.set_selection(2, 0);
        let view = EditorView::from_state(&state);
        assert_eq!(view.text, "abc");
        assert_eq!(view.caret_char, 0);
        assert_eq!(view.preedit, None);
        assert_eq!(view.selection, Some((2, 0)));
    }

    #[test]
    fn underline_rects_follow_multiline_layout_and_empty() {
        let layout_text = layout("hello world wrap", Some(40.0));
        let rects = underline_rects_for(&layout_text, (1, 12));
        assert!(!rects.is_empty());
        assert!(
            rects
                .iter()
                .all(|rect| rect.width > 0.0 && rect.height > 0.0)
        );
        assert!(rects.iter().all(|rect| rect.height <= UNDERLINE_THICKNESS));

        let empty = layout("", Some(40.0));
        assert!(underline_rects_for(&empty, (0, 0)).is_empty());
        let view = EditorView {
            text: String::new(),
            caret_char: 0,
            preedit: None,
            selection: None,
        };
        assert!(view.underline_rects(&empty).is_empty());
    }

    #[test]
    fn editor_view_empty_preedit_has_collapsed_range() {
        let mut state = TextEditState::with_text("abc");
        state.set_composition((1, 2), String::new(), None);
        let view = EditorView::from_state(&state);
        assert_eq!(view.text, "ac");
        assert_eq!(view.preedit, Some((1, 1)));
        assert_eq!(view.selection, None);
        let layout_text = layout(&view.text, Some(80.0));
        assert!(view.underline_rects(&layout_text).is_empty());
    }

    #[test]
    fn underline_rects_use_preedit_range() {
        let mut state = TextEditState::with_text("hello");
        state.set_composition((1, 3), "el".to_string(), None);
        let view = EditorView::from_state(&state);
        let layout_text = layout(&view.text, Some(200.0));
        let rects = view.underline_rects(&layout_text);
        assert!(!rects.is_empty());
        assert!(rects.iter().all(|rect| rect.height <= UNDERLINE_THICKNESS));
    }
}
