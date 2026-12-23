//! Texto (Fase 3): shaping con `parley`, resolución de fuentes con
//! `fontique` y rasterización de glifos con `swash`.
//!
//! # Arquitectura (patrón Bevy: parley layout → swash raster → atlas propio)
//!
//! * [`TextSystem`] es el dueño de los tres contextos persistentes —
//!   `parley::FontContext` (base de datos de fuentes de `fontique`),
//!   `parley::LayoutContext` (scratch de shaping) y
//!   `swash::scale::ScaleContext` (caché de rasterización) — y vive DENTRO del
//!   [`crate::tree::WidgetTree`]: se crea una vez y NO se recrea por frame.
//! * [`TextSystem::layout_text`] corre el pipeline completo de parley
//!   (RangedBuilder → estilos → `break_all_lines` con bidi y wrap) y devuelve
//!   un [`TextLayout`] que posee el `parley::Layout<()>`. La variante interna
//!   `layout_text_with_wrap` permite `overflow-wrap: anywhere` SOLO para el
//!   nodo de texto del `TextArea` (palabras largas/URLs sin overflow X); el
//!   resto del engine conserva el wrap normal.
//! * El measure de hojas de taffy ([`crate::tree`]) cachea el [`TextLayout`]
//!   por widget (ver `WidgetData`): cuando solo cambia el ancho máximo usa
//!   [`TextLayout::rebreak`] — parley puede re-cortar líneas SIN re-shapear —
//!   y solo re-shapea cuando cambia texto o estilo tipográfico (fingerprint).
//! * [`TextSystem::rasterize_glyph`] rasteriza UN glifo con swash (outline a
//!   máscara alpha 8-bit o glifo a color RGBA) para el atlas del renderer
//!   ([`crate::renderer`]); el packer puro vive en [`crate::glyph_atlas`].
//!
//! # fontique → swash (la parte no obvia)
//!
//! parley entrega por run un `FontData` (`Blob<u8>` + `index`) que es
//! EXACTAMENTE lo que swash necesita: `swash::FontRef::from_index(bytes,
//! index)`. El detalle fino es la identidad de cache: `FontRef` lleva un
//! `CacheKey` interno que swash usa para no re-parsear proxies de fuente en
//! su `ScaleContext`; `FontRef::from_index` genera una clave NUEVA en cada
//! llamada, lo que vaciaría esa cache en cada glifo. [`TextSystem`] crea la
//! `FontRef` UNA vez por `(blob_id, index)`, guarda su `offset` y su `key`
//! (ambos `Copy`, sin lifetime) y reconstruye el `FontRef` con la MISMA clave
//! en cada rasterización. Los glifos variables viajan con las coordenadas
//! normalizadas de parley (`NormalizedCoord` de parley es f2.14 en `i16`,
//! idéntico al `pub type NormalizedCoord = i16` de swash 0.2).
//!
//! # Unidades
//!
//! * El layout de texto es en **píxeles lógicos** (escala 1.0 para parley,
//!   `quantize = true` para líneas de alto entero): la escala del monitor se
//!   aplica DESPUÉS, al rasterizar (`ppem = round(font_size · scale)`) y al
//!   posicionar los quads, igual que los rects de la escena.
//! * Las posiciones de glifos de [`TextLayout::scene_spans`] son relativas al
//!   ORIGEN del layout de texto (arriba-izquierda); la `y` de cada glifo es
//!   la coordenada de SU baseline. El primer baseline queda en el baseline de
//!   parley de la primera línea (≈ ascent + medio leading, semántica CSS
//!   `line-height: normal`), no en el ascent tipográfico pelado.
//!
//! # Glifos a color (emoji)
//!
//! [`TextSystem::rasterize_glyph`] prueba, en orden, `Source::ColorOutline(0)`
//! (COLR v0), `Source::ColorBitmap(StrikeWith::BestFit)` (sbix/CBDT) y
//! `Source::Outline`, siempre con `Format::Alpha`. Swash devuelve
//! [`GlyphKind::Color`] (RGBA, 4 B/px) para los dos primeros y
//! [`GlyphKind::Mask`] (alpha, 1 B/px) para el outline.
//!
//! swash entrega los colores en **sRGB** y con distinto premultiplicado según
//! la fuente: `ColorOutline` llega PREMULTIPLICADO (composición de
//! `bitmap::blit` sobre negro transparente) y `ColorBitmap` con ALFA RECTO.
//! Para que el atlas `Rgba8UnormSrgb` y el blending premultiplicado del motor
//! funcionen igual en ambos casos, la normalización en CPU (`normalize_color`)
//! deja SIEMPRE RGBA premultiplicado LINEAL pero re-codificado a sRGB:
//! `lin = srgb_to_linear(recto) · alpha` y cada canal se re-codifica con
//! `linear_to_srgb`; el alpha queda intacto. El shader muestrea el atlas sRGB
//! (la GPU deshace la codificación) y multiplica por el alpha del tinte.
//!
//! # Selección de familias de emoji (COLR v1)
//!
//! swash 0.2.10 rasteriza emoji `CBDT`/`sbix` y `COLR` v0, pero NO `COLR` v1
//! (p. ej. el `NotoColorEmoji.ttf` moderno de Android): con una familia
//! solo-`COLR`-v1 el raster sale vacío y el emoji no se dibuja. Por eso al
//! inicializar el estado compartido se enumeran UNA vez las familias cuyo
//! nombre contiene "emoji", se inspecciona la PRIMERA fuente de cada una con
//! `emoji_raster_support` y se conservan las que swash puede rasterizar:
//! bitmap (`CBDT`/`sbix`) antes que `COLR` v0 y, dentro de cada grupo, las
//! generales antes que las de banderas ("flag"), porque parley elige la
//! primera familia que cubre el cluster (así una bandera cae en `Flags` si la
//! familia general no la cubre). Esas familias se insertan como `Named` justo
//! antes de `Generic(Emoji)` en `fallback_font_family`; el genérico queda
//! como último recurso. Coste: una lectura de tablas por familia "emoji" al
//! iniciar el estado compartido, NO por carácter ni por shaping.
//!
//! ## Fallback desde el sistema (Android)
//!
//! Si esa enumeración no deja NINGUNA familia de emoji GENERAL rasterizable
//! (fuera de las de banderas), Android puede tener una fuente usable que
//! `fonts.xml` marca con `ignore="true"` (p. ej. `NotoColorEmojiLegacy.ttf`,
//! CBDT) y que por eso fontique no registra. En ese caso se escanea una sola
//! vez `/system/fonts` (función pura parametrizada por ruta, testeable),
//! buscando `.ttf`/`.otf` con "emoji" en el nombre (sin "flag"), se clasifica
//! el archivo con [`emoji_raster_support`] y se registra el PRIMER soportado
//! (bitmap/CBDT preferido) con la familia `NUI Emoji Fallback`, insertada
//! antes de las familias de banderas. Coste: leer ~9,5 MB una vez al iniciar
//! (solo en dispositivos sin emoji compatible); no se empaqueta ninguna
//! fuente, se usa la que ya trae el sistema.
//!
//! # Limitaciones documentadas (v1)
//!
//! * La síntesis faux-bold/oblique de fontique (`fontique::Synthesis`) se
//!   ignora: si
//!   la familia no tiene la_weight pedida, fontique elige la cara más
//!   cercana; no se embuten contornos.
//! * Min-content: el measure devuelve el ancho natural (no el ancho de la
//!   palabra más larga) para pases `MinimumContent` — suficiente para la UI
//!   de este motor y documentado como recorte.
//!
//! # Geometría multilínea (v1)
//!
//! [`TextLayout`] expone APIs ADITIVAS para el área de texto multilínea:
//! [`TextLayout::caret_rect`], [`TextLayout::caret_point`],
//! [`TextLayout::line_of_char`], [`TextLayout::line_bounds`],
//! [`TextLayout::index_at_point`] y [`TextLayout::selection_rects`]. Se apoyan
//! en las posiciones visuales de parley y en un mapa char↔byte
//! (`char_bytes`, sin duplicar el `String` del contenido), así que respetan
//! wraps, saltos explícitos (`\n`; parley trata CRLF/CR como un solo salto) y
//! los clústeres de grafema.
//!
//! Las APIs single-line históricas ([`TextLayout::caret_x`],
//! [`TextLayout::index_at_x`], [`TextLayout::selection_span`]) NO cambian: sus
//! `caret_xs` se siguen capturando de la primera línea. El componente
//! multilínea no las usa para geometría.
//!
//! Afinidad visual: en una frontera de wrap o de salto el MISMO índice de char
//! tiene dos posiciones (fin de la línea anterior = Upstream, inicio de la
//! siguiente = Downstream). [`TextLayout::caret_rect_with_affinity`],
//! [`TextLayout::line_at_cursor`] e
//! [`TextLayout::index_at_point_with_affinity`] hacen explícita esa afinidad;
//! el componente multilínea la guarda en su estado de cursor y la usa en
//! geometría, movimiento, hit-test y scroll. [`TextLayout::caret_rect`] y
//! [`TextLayout::index_at_point`] conservan la política DEFAULT
//! ([`TextLayout::default_caret_affinity`]: Downstream en 0/inicio de línea,
//! Upstream en el resto) para consumidores que sólo tienen el índice.
//!
//! Límite honesto v1: bidi/RTL shapea y se hit-testea con la geometría VISUAL
//! de parley, pero el modelo de cursor del motor es lógico por char y no se
//! promete afinidad visual perfecta en una frontera bidi (un mismo índice
//! lógico puede tener dos posiciones visuales). Los emoji a color (COLR v0 y
//! sbix/CBDT) SÍ se rasterizan; COLR v1 no está soportado por swash 0.2.10 y
//! sus familias se excluyen de la lista de fallback (ver arriba).

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use fontique::{Collection, CollectionOptions, SourceCache, SourceCacheOptions};
use parley::editing::{Cursor, Selection};
use parley::layout::{Affinity, BreakReason, PositionedLayoutItem};
use parley::{
    FontContext, FontData, FontFamily, FontFamilyName, FontWeight, GenericFamily, Layout,
    LayoutContext, LineHeight, OverflowWrap, StyleProperty, TextWrapMode,
};
use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::Format;
use unicode_segmentation::UnicodeSegmentation;

use crate::scene::{SceneGlyph, SceneTextSpan};

/// Referencia PROPIETARIA a una fuente resuelta por fontique/parley: los
/// bytes del archivo de fuente (`Blob<u8>`, `Arc` interno — clonar es barato)
/// y el índice dentro de la colección. Viaja dentro de los
/// [`SceneTextSpan`] para que el renderer pueda rasterizar cada glifo con la
/// MISMA fuente con la que se shapeó ([`TextSystem::rasterize_glyph`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedFont {
    /// Bytes + índice de la fuente (el `FontData` de parley/fontique).
    pub data: FontData,
}

impl ResolvedFont {
    /// Envuelve un `FontData` de parley.
    #[must_use]
    pub fn new(data: FontData) -> Self {
        Self { data }
    }

    /// Id del blob de datos: clave de cache estable para el atlas
    /// ([`crate::glyph_atlas::GlyphKey`]).
    #[must_use]
    pub fn key(&self) -> u64 {
        self.data.data.id()
    }

    /// Índice de la fuente dentro de la colección (0 en archivos simples).
    #[must_use]
    pub fn index(&self) -> u32 {
        self.data.index
    }
}

/// Estilo tipográfico de un [`Paint::Text`](crate::tree::Paint) (los datos
/// que el shaping necesita; el color lo lleva el paint y va al tinte).
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    /// Tamaño de fuente en px LÓGICOS.
    pub font_size: f32,
    /// Familia pedida (`None` = sans-serif del sistema vía fontique:
    /// `GenericFamily::SystemUi`).
    pub family: Option<String>,
    /// Peso CSS 100..=900 (`None` = 400).
    pub weight: Option<f32>,
}

/// Alineación horizontal del texto dentro de su ancho disponible.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TextAlign {
    /// Alinea al inicio lógico; respeta la dirección del texto.
    #[default]
    Start,
    /// Centra cada línea.
    Center,
    /// Alinea al final lógico; respeta la dirección del texto.
    End,
}

/// Opciones adicionales al estilo tipográfico de [`TextStyle`].
///
/// `line_height` es un múltiplo positivo del tamaño de fuente (por ejemplo,
/// `1.6`); `None` conserva el interlineado normal histórico. `max_lines`
/// trunca tras aplicar el wrap con elipsis sobre un grafema completo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextLayoutOptions {
    /// Interlineado como múltiplo de `font_size`; `None` = normal.
    pub line_height: Option<f32>,
    /// Alineación horizontal de las líneas.
    pub align: TextAlign,
    /// Permite cortes de línea automáticos.
    pub wrap: bool,
    /// Máximo de líneas visibles. Si el contenido excede el límite, se
    /// conserva el prefijo que cabe y se agrega `…` al final.
    pub max_lines: Option<usize>,
}

impl Default for TextLayoutOptions {
    fn default() -> Self {
        Self {
            line_height: None,
            align: TextAlign::Start,
            wrap: true,
            max_lines: None,
        }
    }
}

impl TextLayoutOptions {
    /// Normaliza valores inválidos antes de entrar en shaping o cachés.
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            line_height: self
                .line_height
                .filter(|value| value.is_finite() && *value > 0.0),
            max_lines: self.max_lines.filter(|value| *value > 0),
            ..self
        }
    }
}

/// Un glifo ya posicionado, en px lógicos RELATIVOS al origen del layout de
/// texto. `y` es la coordenada del baseline del glifo (y crece hacia abajo).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedGlyph {
    /// Id de glifo (16-bit en OpenType; parley lo trae como `u32`).
    pub id: u32,
    /// Avance horizontal del glifo (px lógicos).
    pub advance: f32,
    /// X del origen del glifo (px lógicos, relativo al layout).
    pub x: f32,
    /// Y del baseline del glifo (px lógicos, relativo al layout).
    pub y: f32,
}

/// Tipo de contenido del bitmap devuelto por swash (y de atlas destino).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlyphKind {
    /// Máscara alpha 8-bit: `width × height` bytes (1 B/px), atlas `R8Unorm`.
    Mask,
    /// Color RGBA 8-bit: `width × height × 4` bytes (4 B/px), atlas
    /// `Rgba8UnormSrgb`. El contenido está en RGBA premultiplicado LINEAL pero
    /// re-codificado a sRGB (ver [`normalize_color`]); el alpha es recto.
    Color,
}

/// Bitmap de un glifo rasterizado con swash (máscara alpha o color RGBA).
///
/// `left`/`top` son los offsets de swash: `left` va del origen del glifo
/// (pluma) hacia la derecha hasta el borde izquierdo del bitmap; `top` va del
/// baseline HACIA ARRIBA hasta el borde superior (positivo hacia arriba, y
/// crece hacia abajo en pantalla: `y_quad = y_baseline − top`).
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphBitmap {
    /// Offset horizontal (px, desde la pluma hacia la derecha).
    pub left: i32,
    /// Offset vertical (px, desde el baseline hacia ARRIBA).
    pub top: i32,
    /// Ancho del bitmap en px.
    pub width: u32,
    /// Alto del bitmap en px.
    pub height: u32,
    /// Contenido y atlas destino (máscara 1 B/px o color RGBA 4 B/px).
    pub kind: GlyphKind,
    /// Datos densos, fila por fila: `width × height` bytes para
    /// [`GlyphKind::Mask`] o `width × height × 4` para [`GlyphKind::Color`].
    pub data: Vec<u8>,
}

impl GlyphBitmap {
    /// Bitmap 1×1 totalmente transparente: la entrada "glifo vacío" del atlas
    /// para glifos que swash no puede rasterizar.
    pub fn empty() -> Self {
        Self {
            left: 0,
            top: 0,
            width: 1,
            height: 1,
            kind: GlyphKind::Mask,
            data: vec![0],
        }
    }
}

/// Convierte un canal sRGB a lineal (fórmula exacta de la transferencia IEC
/// 61966-2-1). Entradas fuera de `0..=1` se clampean.
#[must_use]
pub(crate) fn srgb_to_linear(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Convierte un canal lineal a sRGB (inversa de [`srgb_to_linear`]). Entradas
/// fuera de `0..=1` se clampean.
#[must_use]
pub(crate) fn linear_to_srgb(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// Normaliza un bitmap color de swash (RGBA sRGB) al formato que almacena el
/// atlas `Rgba8UnormSrgb`: RGB premultiplicado LINEAL re-codificado a sRGB y
/// alpha recto.
///
/// * `premultiplied_srgb == true` (`Source::ColorOutline`): el input ya está
///   premultiplicado, así que primero se des-premultiplica a alpha recto
///   (`rgb = rgb / alpha`; alpha 0 ⇒ rgb 0) para NO premultiplicar dos veces.
/// * `premultiplied_srgb == false` (`Source::ColorBitmap`): el input ya es de
///   alfa recto.
///
/// Luego, por canal: `lin = srgb_to_linear(recto) · alpha` y se re-codifica con
/// `linear_to_srgb` para que el muestreo sRGB de la GPU devuelva exactamente el
/// premultiplicado lineal. El byte de alpha NO se modifica.
pub(crate) fn normalize_color(data: &mut [u8], premultiplied_srgb: bool) {
    for pixel in data.as_chunks_mut::<4>().0 {
        let alpha = pixel[3] as f32 / 255.0;
        for channel in &mut pixel[..3] {
            let mut srgb = *channel as f32 / 255.0;
            if premultiplied_srgb {
                srgb = if alpha > 0.0 { srgb / alpha } else { 0.0 };
            }
            let linear = srgb_to_linear(srgb) * alpha;
            *channel = (linear_to_srgb(linear) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Afinidad VISUAL del caret en una frontera de texto (wrap o salto): el mismo
/// índice lógico puede pintarse al final del clúster anterior (Upstream) o al
/// inicio del siguiente (Downstream).
///
/// El editor single-line conserva su API histórica (`caret_x`,
/// `index_at_x`) y no usa este tipo. El componente multilínea lo usa para que
/// caret, línea visual, hit-test, movimiento y scroll acuerden la MISMA
/// posición en una frontera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaretAffinity {
    /// El caret se adhiere al clúster ANTERIOR (fin de la línea previa en un
    /// wrap).
    Upstream,
    /// El caret se adhiere al clúster SIGUIENTE (inicio de la línea siguiente
    /// en un wrap).
    Downstream,
}

impl CaretAffinity {
    fn to_parley(self) -> Affinity {
        match self {
            Self::Upstream => Affinity::Upstream,
            Self::Downstream => Affinity::Downstream,
        }
    }

    fn from_parley(affinity: Affinity) -> Self {
        match affinity {
            Affinity::Upstream => Self::Upstream,
            Affinity::Downstream => Self::Downstream,
        }
    }
}

/// Rectángulo en px lógicos RELATIVOS al origen del layout de texto
/// (arriba-izquierda). Se usa para caret, selección y bounds de línea
/// multilínea; `y` crece hacia abajo y `height` puede ser 0 en un layout
/// vacío.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextRect {
    /// Borde izquierdo (px lógicos).
    pub x: f32,
    /// Borde superior (px lógicos).
    pub y: f32,
    /// Ancho (px lógicos); nunca se fuerza a positivo aquí.
    pub width: f32,
    /// Alto (px lógicos).
    pub height: f32,
}

impl TextRect {
    /// Construye un rect a partir de sus componentes.
    #[must_use]
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Geometría y rango de UNA línea VISUAL del layout (un corte por wrap o por
/// salto explícito).
///
/// * `start_char..end_char` es el rango de chars de la línea; `end_char` es
///   EXCLUSIVO e incluye el `\n` final cuando `hard_break` es `true`. El
///   componente multilínea usa `end_char - 1` para "End de línea" (el caret
///   queda ANTES del salto, no al inicio de la línea siguiente).
/// * `rect` es la caja de la línea en px lógicos relativos al layout: `x` es
///   el inicio inline de su contenido y `width` su avance. Con texto vacío no
///   hay líneas y este tipo no se produce.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextLineBounds {
    /// Primer char de la línea (inclusive).
    pub start_char: usize,
    /// Último char de la línea (exclusive); incluye el salto si lo hay.
    pub end_char: usize,
    /// La línea termina en un salto EXPLÍCITO (`\n`), no en un wrap blando.
    pub hard_break: bool,
    /// Caja de la línea relativa al origen del layout.
    pub rect: TextRect,
}

/// Plantilla cacheada por [`TextLayout`]: los runs con origen/color NEUTROS
/// en un `Vec` PLANO (camino rápido sin filtrado: un clon + re-tinte) más el
/// índice de líneas que recorta ese rango plano para el culling vertical.
#[derive(Debug)]
struct CachedTextSpans {
    /// Todos los runs en orden de emisión, con glifos relativos al layout.
    spans: Vec<SceneTextSpan>,
    /// Índice por línea sobre `spans[start..end]` con su rango vertical.
    lines: Vec<CachedSceneLine>,
}

/// Una línea de la plantilla de spans cacheada por [`TextLayout`]: el rango
/// `start..end` de [`CachedTextSpans::spans`] que le pertenece, el rango
/// vertical de la línea en coordenadas del layout y el margen de overshoot
/// (font_size máximo de la línea).
#[derive(Debug)]
struct CachedSceneLine {
    /// Borde superior de la línea (coords del layout; incluye line-height y
    /// content box, ver [`TextLayout::line_bounds`]).
    top: f32,
    /// Borde inferior de la línea.
    bottom: f32,
    /// Margen de overshoot vertical (font_size máximo de los runs): cubre
    /// ascendentes/descendentes que exceden la caja de línea (emojis altos).
    margin: f32,
    /// Primer run de la línea en [`CachedTextSpans::spans`].
    start: usize,
    /// Fin EXCLUSIVO de los runs de la línea.
    end: usize,
}

/// Layout de texto ya shapeado, cortado en líneas y listo para emitir.
///
/// Envoltorio PROPIETARIO de un `parley::Layout<()>`: cacheado por widget en
/// el árbol (ver [`crate::tree`]), puede RE-CORTAR líneas sin re-shapear
/// ([`Self::rebreak`], la estrategia de cache de measure) y produce los
/// [`SceneTextSpan`] que consume el renderer vía [`Self::scene_spans`].
#[derive(Debug)]
pub struct TextLayout {
    /// El layout de parley (fuente de verdad de glifos/baselines/métricas).
    layout: Layout<()>,
    /// Ancho natural del contenido (px lógicos; `layout.width()` cacheado).
    width: f32,
    /// Alto total = suma de alturas de línea (px lógicos).
    height: f32,
    /// Número de líneas tras el último corte.
    line_count: usize,
    /// Posiciones del caret para el campo de texto (px lógicos, relativas al
    /// origen del layout). `caret_xs[i]` es la x del caret ANTES del char `i`
    /// para `i < char_len`, y `caret_xs[char_len]` conserva la semántica
    /// histórica de ancho del layout salvo que haya alineación explícita. Se
    /// capturan a partir de los clusters de parley de la PRIMERA línea: con
    /// contenido multi-línea solo reflejan esa línea. `rebreak` las recalcula
    /// tras aplicar un nuevo ancho/alineación.
    caret_xs: Vec<f32>,
    /// Cantidad de chars del contenido original (no de la primera línea).
    /// [`Self::char_count`] lo expone para que el llamador clampee índices.
    char_len: usize,
    /// Alineación aplicada tras cada corte de líneas.
    alignment: Option<parley::Alignment>,
    /// Solo la alineación explícita separa el caret final del ancho histórico.
    aligned_carets: bool,
    /// Byte de inicio de cada char (`char_bytes[i]`) más `content.len()` al
    /// final (`char_bytes[char_len]`). Permite convertir char↔byte O(log n)
    /// en las APIs multilínea SIN duplicar el `String` del contenido.
    char_bytes: Vec<usize>,
    /// Cache de spans de escena (E3.5): los glifos relativos + fuente +
    /// tamaño + coords de variable de ESTE layout, AGRUPADOS POR LÍNEA y
    /// guardados con origen y color NEUTROS, junto al rango vertical de su
    /// línea y el margen de overshoot (font_size máximo de la línea). Es la
    /// parte cara y origin-independiente de [`Self::scene_spans`] (recorrer
    /// el `Layout` de parley y alocar un `Vec<i16>` + un `Vec<SceneGlyph>`
    /// POR RUN): la posición (`origin`) y el tinte (`color`) cambian por
    /// llamada —el scroll mueve el origen en cada frame— pero los glifos son
    /// RELATIVOS al origen del layout, así que basta clonar SOLO las líneas
    /// visibles y re-aplicar origin/color al servirlas. Se invalida en
    /// [`Self::rebreak`] (el re-corte mueve glifos entre líneas); el shaping
    /// completo produce un `TextLayout` nuevo con cache vacía, y el
    /// `rebreak` NO toca los glifos de la plantilla hasta que se re-corta.
    /// `RefCell` porque la API que llama el árbol
    /// ([`Self::scene_spans_visible`]) toma `&self` (contrato fijo: el árbol
    /// la consume desde su cache de layout compartida).
    span_cache: RefCell<Option<CachedTextSpans>>,
    /// Hits de [`Self::span_cache`] desde la creación (observabilidad y
    /// tests de supervivencia de la cache entre builds con el mismo
    /// fingerprint de texto/estilo).
    span_cache_hits: Cell<u64>,
    /// Glifos `.notdef` (id 0) del shaping cuyo cluster NO es whitespace ni
    /// control. Es el diagnóstico de cobertura de fuentes: un carácter que
    /// ninguna familia del fallback resuelve cuenta aquí (ver
    /// [`Self::missing_glyphs`] y [`text_diagnostics`]).
    missing_glyphs: usize,
}

/// Resultado de un hit-test de CELDA sobre un [`TextLayout`] multilínea.
///
/// Distingue las tres situaciones que el consumidor táctil necesita separar:
/// un punto sobre una celda de texto, un punto dentro del layout pero fuera del
/// bloque de texto (padding/espacio vacío) y la ausencia total de geometría.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextPointHit {
    /// Celda (índice de char) bajo el punto.
    Cell(usize),
    /// Hay layout, pero el punto cae fuera del bloque de texto de su línea.
    OutsideText,
    /// No hay layout/origen que consultar (fallback conservador del llamador).
    NoGeometry,
}

impl TextLayout {
    /// Ancho natural del contenido (px lógicos): el avance máximo de línea
    /// excluyendo whitespace colgante.
    #[must_use]
    pub fn width(&self) -> f32 {
        self.width
    }

    /// Alto total del bloque de texto: suma de las alturas de línea de
    /// parley (con el line-height resuelto; `quantize` las deja en px enteros
    /// lógicos).
    #[must_use]
    pub fn height(&self) -> f32 {
        self.height
    }

    /// Número de líneas del último corte.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.line_count
    }

    /// Hits de la cache de spans ([`Self::scene_spans`] servidos desde la
    /// plantilla cacheada) desde la creación del layout. Un hit implica que
    /// NO se recorrió el `Layout` de parley ni se alocaron los `Vec` por
    /// run: es la métrica con la que se verifica que la cache sobrevive
    /// entre builds con el mismo fingerprint de texto/estilo.
    #[must_use]
    pub fn span_cache_hits(&self) -> u64 {
        self.span_cache_hits.get()
    }

    /// Cantidad de glifos `.notdef` (id 0) del shaping cuyo cluster no es
    /// whitespace ni control: diagnóstico de caracteres sin cobertura en la
    /// pila de fallback. Un carácter que ninguna fuente tiene produce al
    /// menos uno; los espacios de una fuente sin glifo de espacio no cuentan.
    #[must_use]
    pub fn missing_glyphs(&self) -> usize {
        self.missing_glyphs
    }

    /// Cantidad de chars del contenido original (conveniencia para que el
    /// llamador clampee índices externos). Cuenta chars Unicode, no bytes: en
    /// `"Hola ñandú"` la `ñ` cuenta 1.
    #[must_use]
    pub fn char_count(&self) -> usize {
        self.char_len
    }

    /// x (px, desde el origen del layout) donde debe dibujarse el caret en el
    /// borde tras los primeros `char_index` chars (`0..=char_count`; `0` es el
    /// inicio del texto y `char_count` el final). La coordenada incluye el
    /// offset de alineación y puede quedar dentro de un bloque ancho.
    ///
    /// Las posiciones se capturan de la PRIMERA línea del layout (métricas
    /// single-line para el campo de texto): con contenido multi-línea
    /// reflejan solo esa línea. En la configuración histórica el índice final
    /// conserva el ancho del layout; con alineación explícita refleja el borde
    /// real del texto alineado.
    #[must_use]
    pub fn caret_x(&self, char_index: usize) -> f32 {
        if self.char_len == 0 {
            return 0.0;
        }
        if !self.aligned_carets && char_index >= self.char_len {
            return self.width;
        }
        self.caret_xs
            .get(char_index.min(self.char_len))
            .copied()
            .unwrap_or(0.0)
    }

    /// Índice de char (`0..=char_count`) cuyo caret queda más cercano a la x
    /// dada (hit-test de click). Es el primer borde de caret con
    /// `x >= x_dado`; un click a la derecha del último glifo devuelve
    /// `char_count` y una x `<= 0` devuelve `0`.
    #[must_use]
    pub fn index_at_x(&self, x: f32) -> usize {
        if self.char_len == 0 {
            return 0;
        }
        // `partition_point` sobre bordes no decrecientes: primer borde que no
        // queda estrictamente a la izquierda del click.
        self.caret_xs
            .partition_point(|&caret| caret < x)
            .min(self.char_len)
    }

    /// `(x_inicio, ancho)` en px del subrango de chars `[start_char,
    /// end_char)` para pintar el rect de selección. Un rango vacío (o
    /// invertido) devuelve `(x_inicio, 0.0)`.
    ///
    /// Las posiciones se basan en [`Self::caret_x`] (misma semántica
    /// single-line y mismo clamp de índices).
    #[must_use]
    pub fn selection_span(&self, start_char: usize, end_char: usize) -> (f32, f32) {
        let start = self.caret_x(start_char);
        let end = self.caret_x(end_char);
        (start, (end - start).max(0.0))
    }

    // ------------------------------------------------------------------
    // Geometría MULTILÍNEA real (parley): caret, líneas visuales, hit-test y
    // selección por línea. Con contenido vacío no hay líneas: los métodos de
    // línea devuelven `None`/rect vacío y `index_at_point` devuelve 0.
    //
    // Límite bidi/RTL (honesto): parley entrega posiciones VISUALES correctas
    // para el shaping/bidi que resolvió, pero el modelo de cursor del motor es
    // lógico por char y no promete afinidad visual perfecta en fronteras
    // bidi/RTL (un mismo índice lógico puede tener dos posiciones visuales).
    // Afinidad v1 determinista: Downstream en el char 0 y en el PRIMER char
    // de cada línea visual, Upstream en el resto. Así caret pintado, hit y
    // `line_of_char` acuerdan la MISMA línea en una frontera de wrap/salto.
    // ------------------------------------------------------------------

    /// Afinidad determinista DEFAULT para `char_index` (la que usa
    /// [`Self::caret_rect`]): Downstream en 0 y en el primer char de una línea
    /// visual; Upstream en el resto.
    ///
    /// El componente multilínea puede pasar una afinidad EXPLÍCITA a
    /// [`Self::caret_rect_with_affinity`] para conservar "fin de la línea
    /// anterior" en un wrap.
    #[must_use]
    pub fn default_caret_affinity(&self, char_index: usize) -> CaretAffinity {
        if self.line_count == 0 {
            return CaretAffinity::Downstream;
        }
        let char_index = char_index.min(self.char_len);
        if char_index == 0 || self.is_visual_line_start(char_index) {
            CaretAffinity::Downstream
        } else {
            CaretAffinity::Upstream
        }
    }

    /// Rect del caret para `char_index` con la afinidad VISUAL explícita.
    ///
    /// En una frontera de wrap/salto `Upstream` pinta el fin de la línea
    /// anterior y `Downstream` el inicio de la siguiente. El índice se clampa
    /// y se snap-ea al inicio del clúster de parley.
    #[must_use]
    pub fn caret_rect_with_affinity(&self, char_index: usize, affinity: CaretAffinity) -> TextRect {
        if self.line_count == 0 {
            return TextRect::default();
        }
        let char_index = char_index.min(self.char_len);
        let cursor = Cursor::from_byte_index(
            &self.layout,
            self.byte_of_char(char_index),
            affinity.to_parley(),
        );
        let bbox = cursor.geometry(&self.layout, 0.0);
        TextRect::new(
            bbox.x0 as f32,
            bbox.y0 as f32,
            0.0,
            (bbox.y1 - bbox.y0).max(0.0) as f32,
        )
    }

    /// Rect del caret para `char_index` con la afinidad DEFAULT determinista
    /// (ver [`Self::default_caret_affinity`]).
    ///
    /// El índice se CLAMPEA a `0..=char_count` y se SNAP-ea al inicio del
    /// clúster de parley que lo contiene. Un índice en medio de un clúster
    /// multichar no inventa una posición intermedia.
    #[must_use]
    pub fn caret_rect(&self, char_index: usize) -> TextRect {
        let affinity = self.default_caret_affinity(char_index);
        self.caret_rect_with_affinity(char_index, affinity)
    }

    /// Línea VISUAL de la posición del caret con afinidad explícita.
    ///
    /// Es la operación que debe usar un editor multilínea para ↑/↓/Home/End:
    /// en una frontera `Upstream` pertenece a la línea anterior y
    /// `Downstream` a la siguiente, aunque `line_of_char` (basado sólo en el
    /// índice) devuelva la siguiente.
    #[must_use]
    pub fn line_at_cursor(&self, char_index: usize, affinity: CaretAffinity) -> Option<usize> {
        if self.line_count == 0 {
            return None;
        }
        let rect = self.caret_rect_with_affinity(char_index, affinity);
        let y = rect.y + rect.height * 0.5;
        let mut nearest: Option<(usize, f32)> = None;
        for index in 0..self.line_count {
            let Some(bounds) = self.line_bounds(index) else {
                continue;
            };
            let top = bounds.rect.y;
            let height = bounds.rect.height.max(1.0);
            if y >= top - 0.5 && y < top + height + 0.5 {
                return Some(index);
            }
            let center = top + height * 0.5;
            let distance = (y - center).abs();
            if nearest.is_none_or(|(_, best)| distance < best) {
                nearest = Some((index, distance));
            }
        }
        nearest.map(|(index, _)| index)
    }

    /// Índice de char y afinidad visual del caret más cercano a `(x, y)`.
    ///
    /// Deriva la afinidad del lado real del clúster que devuelve parley
    /// (`ClusterSide`/`Cursor`): en el borde derecho del último glifo de una
    /// línea con wrap devuelve Upstream (fin de esa línea), no Downstream
    /// (inicio de la siguiente). Base del click multilínea.
    #[must_use]
    pub fn index_at_point_with_affinity(&self, x: f32, y: f32) -> (usize, CaretAffinity) {
        if self.line_count == 0 {
            return (0, CaretAffinity::Downstream);
        }
        let x = if x.is_finite() { x } else { 0.0 };
        let y = if y.is_finite() { y } else { 0.0 };
        let cursor = Cursor::from_point(&self.layout, x, y);
        (
            self.char_of_byte(cursor.index()).min(self.char_len),
            CaretAffinity::from_parley(cursor.affinity()),
        )
    }

    /// Punto `[x, y]` del borde izquierdo y borde SUPERIOR de la línea del
    /// caret en `char_index`. Es la forma corta de [`Self::caret_rect`] para
    /// quien solo necesita posicionar un caret de ancho propio.
    #[must_use]
    pub fn caret_point(&self, char_index: usize) -> [f32; 2] {
        let rect = self.caret_rect(char_index);
        [rect.x, rect.y]
    }

    /// Índice de línea VISUAL (0-based) que contiene `char_index`, o `None` si
    /// el layout no tiene líneas (contenido vacío).
    ///
    /// Los saltos explícitos pertenecen a la línea que TERMINAN: en `"a\nb"`
    /// el char 1 (`\n`) está en la línea 0 y el char 2 (`b`) en la línea 1.
    /// Un `char_index` fuera de rango se clampa; el final del texto cae en la
    /// última línea (incluida la línea vacía tras un `\n` final).
    #[must_use]
    pub fn line_of_char(&self, char_index: usize) -> Option<usize> {
        if self.line_count == 0 {
            return None;
        }
        let char_index = char_index.min(self.char_len);
        let byte = self.byte_of_char(char_index);
        let mut empty_line = None;
        for (index, line) in self.layout.lines().enumerate() {
            let range = line.text_range();
            if byte >= range.start && byte < range.end {
                return Some(index);
            }
            // Línea visual vacía (p. ej. la línea final tras un `\n`): su
            // rango es `start..start` y solo la alcanza el caret al final.
            if range.start == range.end && byte == range.start {
                empty_line = Some(index);
            }
        }
        if char_index == self.char_len {
            return Some(self.line_count - 1);
        }
        empty_line
    }

    /// Rango de chars y caja de la línea VISUAL `line_index`, o `None` si el
    /// índice desborda (o el layout está vacío).
    ///
    /// `end_char` es EXCLUSIVO; con `hard_break == true` incluye el salto, así
    /// que "End de esta línea" para el editor es `end_char - 1`.
    #[must_use]
    pub fn line_bounds(&self, line_index: usize) -> Option<TextLineBounds> {
        let line = self.layout.get(line_index)?;
        let range = line.text_range();
        let start_char = self.char_of_byte(range.start);
        let end_char = self.char_of_byte(range.end);
        let hard_break = matches!(line.break_reason(), BreakReason::Explicit);
        let metrics = line.metrics();
        let top = metrics.block_min_coord.min(metrics.content_block_min_coord);
        let bottom = metrics.block_max_coord.max(metrics.content_block_max_coord);
        Some(TextLineBounds {
            start_char,
            end_char,
            hard_break,
            rect: TextRect::new(
                metrics.offset + metrics.inline_min_coord,
                top,
                metrics.advance.max(0.0),
                (bottom - top).max(0.0),
            ),
        })
    }

    /// Índice de char (`0..=char_count`) del caret más cercano al punto
    /// `(x, y)` en px lógicos relativos al layout. Base del click multilínea.
    ///
    /// Devuelve SÓLO el índice; para conservar la línea visual exacta en una
    /// frontera de wrap usa [`Self::index_at_point_with_affinity`], que además
    /// deriva Upstream/Downstream del lado real del clúster.
    ///
    /// * Coordenadas no finitas se tratan como `0` (un click inválido no
    ///   contamina el cursor con NaN).
    /// * Un punto fuera del bloque se resuelve como parley: arriba/izquierda
    ///   cae al primer caret, abajo/derecha al último. El índice devuelto es
    ///   una frontera de clúster (grafema) y se clampa a `0..=char_count`.
    #[must_use]
    pub fn index_at_point(&self, x: f32, y: f32) -> usize {
        self.index_at_point_with_affinity(x, y).0
    }

    /// Celda de char cuya caja visual contiene el punto `(x, y)` en px
    /// relativos al layout, o [`TextPointHit::OutsideText`] si hay layout pero
    /// el punto cae en padding/espacio vacío fuera del bloque de texto de su
    /// línea.
    ///
    /// Es la versión MULTILÍNEA de la semántica de celda: `index_at_point_*`
    /// devuelve la frontera de caret (primer borde a la derecha del punto), que
    /// en la mitad derecha de una letra apunta al separador siguiente. Para
    /// selección táctil se retrocede una celda cuando el punto queda
    /// estrictamente dentro de la celda que termina en esa frontera.
    ///
    /// El bloque se acota con la caja de la línea visual que contiene el punto
    /// ([`Self::line_at_cursor`] + [`Self::line_bounds`]): fuera de
    /// `left..=right` no hay celda que seleccionar aunque parley clampe al
    /// caret más cercano. Coordenadas no finitas o un layout sin líneas
    /// devuelven `OutsideText`.
    #[must_use]
    pub(crate) fn char_cell_at_point(&self, x: f32, y: f32) -> TextPointHit {
        if self.line_count == 0 || !x.is_finite() || !y.is_finite() {
            return TextPointHit::OutsideText;
        }
        let (boundary, affinity) = self.index_at_point_with_affinity(x, y);
        let Some(line) = self.line_at_cursor(boundary, affinity) else {
            return TextPointHit::OutsideText;
        };
        let Some(bounds) = self.line_bounds(line) else {
            return TextPointHit::OutsideText;
        };
        let left = bounds.rect.x;
        let right = bounds.rect.x + bounds.rect.width;
        if x < left || x > right {
            return TextPointHit::OutsideText;
        }
        let caret = self.caret_rect_with_affinity(boundary, affinity);
        if boundary > bounds.start_char && x < caret.x {
            TextPointHit::Cell(boundary - 1)
        } else {
            TextPointHit::Cell(boundary)
        }
    }

    /// Rectángulos de selección para el rango de chars `[start_char,
    /// end_char)`, uno por tramo de LÍNEA VISUAL (parley parte la selección al
    /// cruzar wraps y saltos). El rango se ordena y clampa a `0..=char_count`.
    ///
    /// Se omiten rectángulos con ancho o alto cero (un rango colapsado no
    /// produce selección). Las `y`/`height` son las del line box de cada línea,
    /// así que varias líneas producen varios rects con `y` creciente.
    #[must_use]
    pub fn selection_rects(&self, start_char: usize, end_char: usize) -> Vec<TextRect> {
        if self.line_count == 0 {
            return Vec::new();
        }
        let start = start_char.min(self.char_len);
        let end = end_char.min(self.char_len);
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if start == end {
            return Vec::new();
        }
        let anchor =
            Cursor::from_byte_index(&self.layout, self.byte_of_char(start), Affinity::Downstream);
        let focus =
            Cursor::from_byte_index(&self.layout, self.byte_of_char(end), Affinity::Upstream);
        Selection::new(anchor, focus)
            .geometry(&self.layout)
            .into_iter()
            .filter_map(|(bbox, _line_index)| {
                let width = (bbox.x1 - bbox.x0) as f32;
                let height = (bbox.y1 - bbox.y0) as f32;
                (width > 0.0 && height > 0.0)
                    .then(|| TextRect::new(bbox.x0 as f32, bbox.y0 as f32, width, height))
            })
            .collect()
    }

    /// ¿`char_index` es el PRIMER char de una línea VISUAL? (Incluye el 0 y
    /// los inicios tras un wrap o un salto explícito.)
    fn is_visual_line_start(&self, char_index: usize) -> bool {
        let Some(line_index) = self.line_of_char(char_index) else {
            return false;
        };
        self.line_bounds(line_index)
            .is_some_and(|bounds| bounds.start_char == char_index)
    }

    /// Byte de inicio del char `char_index` (clamp a `0..=char_count`).
    fn byte_of_char(&self, char_index: usize) -> usize {
        let char_index = char_index.min(self.char_len);
        self.char_bytes.get(char_index).copied().unwrap_or(0)
    }

    /// Char que CONTIENE (o cuyo inicio precede a) el byte `byte`. Parley
    /// entrega fronteras de clúster; para un byte no frontera se redondea al
    /// char anterior, que mantiene el índice dentro del texto.
    fn char_of_byte(&self, byte: usize) -> usize {
        if self.char_len == 0 {
            return 0;
        }
        match self.char_bytes.binary_search(&byte) {
            Ok(index) => index,
            Err(index) => index.saturating_sub(1),
        }
    }

    /// Re-corta las líneas con un ancho máximo nuevo SIN re-shapear (parley
    /// soporta re-linebreaking sobre el mismo layout mientras no cambien el
    /// texto ni los estilos). Es la operación que el cache de measure usa
    /// cuando solo cambió el ancho disponible.
    ///
    /// INVALIDA la cache de spans ([`Self::span_cache`]): el re-corte mueve
    /// glifos entre líneas (nuevas y de posiciones), así que la plantilla
    /// cacheada quedaría obsoleta. El re-shaping completo no pasa por aquí:
    /// produce un `TextLayout` nuevo, con la cache vacía de fábrica.
    pub fn rebreak(&mut self, max_width: Option<f32>) {
        // Un layout vacío NO se re-corta: parley crearía la línea de reemplazo
        // de un layout sin contenido y el contrato del engine es `""` → 0×0
        // (el measure de un `Paint::Text` vacío debe seguir midiendo cero al
        // cambiar el ancho; ver el test de cadena vacía).
        if self.char_len == 0 {
            self.span_cache.borrow_mut().take();
            return;
        }
        self.layout.break_all_lines(max_width);
        if let Some(alignment) = self.alignment {
            self.layout
                .align(alignment, parley::AlignmentOptions::default());
        }
        self.span_cache.borrow_mut().take();
        self.refresh_metrics();
        self.caret_xs = capture_caret_positions(
            &self.layout,
            &self.char_bytes,
            self.char_len,
            self.width,
            self.aligned_carets,
        );
    }

    /// Tamaño `(ancho, alto)` para el measure de taffy.
    pub(crate) fn measured_size(&self) -> taffy::Size<f32> {
        taffy::Size {
            width: self.width,
            height: self.height,
        }
    }

    /// Refresca las métricas cacheadas tras un corte de líneas.
    fn refresh_metrics(&mut self) {
        self.width = self.layout.width();
        self.height = self.layout.height();
        self.line_count = self.layout.len();
    }

    /// Emite los glifos como spans de escena: UN [`SceneTextSpan`] por run de
    /// parley (misma fuente), con `origin` como origen del bloque de texto y
    /// `color` sRGB que viaja intacto (el tinte lineal premultiplicado se
    /// calcula al empaquetar, igual que los rects).
    ///
    /// Las posiciones de glifo quedan RELATIVAS a `origin` (el origen del
    /// layout de texto; el llamador le suma el padding del widget).
    ///
    /// Equivale a [`Self::scene_spans_visible`] con `visible_y = None` (sin
    /// culling vertical): emite TODAS las líneas, como el contrato histórico.
    ///
    /// Es el CAMINO RÁPIDO para bloques completamente visibles: un único clon
    /// del `Vec` plano de la plantilla y un re-tinte, sin recorrer líneas ni
    /// construir estructuras intermedias.
    pub fn scene_spans(&self, origin: [f32; 2], color: [f32; 4]) -> Vec<SceneTextSpan> {
        let mut cache = self.span_cache.borrow_mut();
        if cache.is_some() {
            self.span_cache_hits.set(self.span_cache_hits.get() + 1);
        } else {
            *cache = Some(self.build_scene_template());
        }
        let template = cache.as_ref().expect("plantilla recién construida");
        let mut spans = template.spans.clone();
        for span in &mut spans {
            span.origin = origin;
            span.color = color;
        }
        spans
    }

    /// Igual que [`Self::scene_spans`] pero emite SOLO las líneas que
    /// intersectan la banda vertical visible `visible_y = (top, bottom)`,
    /// expresada en coordenadas LOCALES del layout (el llamador resta el
    /// origen absoluto del texto). La banda se expande por el overshoot de
    /// cada línea (`margin = font_size` máximo de la línea), de modo que un
    /// ascendente/emoji alto que sobresale de la caja de línea no se recorta.
    ///
    /// `None` (o una banda no finita) emite todas las líneas. La plantilla
    /// cacheada está agrupada por línea: en un hit se clonan SOLO los runs de
    /// las líneas visibles, no el layout completo. Ver [`Self::span_cache_hits`].
    pub fn scene_spans_visible(
        &self,
        origin: [f32; 2],
        color: [f32; 4],
        visible_y: Option<(f32, f32)>,
    ) -> Vec<SceneTextSpan> {
        // Banda finita y de altura positiva; no finita ⇒ sin culling
        // (conservador); vacía ⇒ nada visible.
        let visible_y = match visible_y {
            Some((top, bottom)) if top.is_finite() && bottom.is_finite() => {
                if bottom <= top {
                    return Vec::new();
                }
                Some((top, bottom))
            }
            _ => None,
        };

        let mut cache = self.span_cache.borrow_mut();
        if cache.is_some() {
            // HIT: plantilla válida (layout sin rebreak desde que se guardó).
            self.span_cache_hits.set(self.span_cache_hits.get() + 1);
        } else {
            // MISS: recorrer el layout de parley UNA vez y guardar la
            // plantilla con el índice de líneas.
            *cache = Some(self.build_scene_template());
        }
        let template = cache.as_ref().expect("plantilla recién construida");

        let Some((visible_top, visible_bottom)) = visible_y else {
            // Sin culling: mismo camino rápido plano que `scene_spans`.
            let mut spans = template.spans.clone();
            for span in &mut spans {
                span.origin = origin;
                span.color = color;
            }
            return spans;
        };

        let mut spans = Vec::new();
        for line in &template.lines {
            // Intersección con la banda expandida por el overshoot.
            if line.bottom + line.margin < visible_top || line.top - line.margin > visible_bottom {
                continue;
            }
            // Clonar SOLO los runs de esta línea y re-aplicar los datos
            // por-llamada (los glifos ya son relativos al origen).
            let start = spans.len();
            spans.extend(template.spans[line.start..line.end].iter().cloned());
            for span in &mut spans[start..] {
                span.origin = origin;
                span.color = color;
            }
        }
        spans
    }

    /// Construye la plantilla PLANa de spans (origen/color neutros) y el
    /// índice por línea con su rango vertical y su margen de overshoot
    /// (font_size máximo de la línea).
    fn build_scene_template(&self) -> CachedTextSpans {
        let mut spans = Vec::new();
        let mut lines = Vec::with_capacity(self.line_count);
        for line in self.layout.lines() {
            let metrics = line.metrics();
            let top = metrics.block_min_coord.min(metrics.content_block_min_coord);
            let bottom = metrics.block_max_coord.max(metrics.content_block_max_coord);
            let start = spans.len();
            let mut margin = 0.0_f32;
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue; // inline boxes: no hay en este motor todavía.
                };
                let run = glyph_run.run();
                let font = ResolvedFont::new(run.font().clone());
                // Coordenadas normalizadas de fuente variable: parley las
                // guarda como f2.14 en i16 — la MISMA representación que
                // espera el scaler de swash (ver docs del módulo).
                let coords: Vec<i16> = run
                    .normalized_coords()
                    .iter()
                    .map(|coord| coord.to_bits())
                    .collect();
                let glyphs: Vec<SceneGlyph> = glyph_run
                    .positioned_glyphs()
                    .map(|glyph| SceneGlyph {
                        id: glyph.id,
                        x: glyph.x,
                        y: glyph.y,
                    })
                    .collect();
                if glyphs.is_empty() {
                    continue;
                }
                let font_size = run.font_size();
                margin = margin.max(font_size);
                spans.push(SceneTextSpan {
                    origin: [0.0; 2],
                    color: [0.0; 4],
                    font,
                    font_size,
                    coords,
                    glyphs,
                });
            }
            lines.push(CachedSceneLine {
                top,
                bottom,
                margin,
                start,
                end: spans.len(),
            });
        }
        CachedTextSpans { spans, lines }
    }
}

/// Soporte de rasterización a color de una fuente, según las tablas OpenType
/// que swash 0.2.10 sabe interpretar.
///
/// Deliberadamente NO incluye `COLR` v1: swash 0.2.10 no lo rasteriza, así que
/// una familia que solo lo expone produce bitmaps vacíos y se excluye del
/// fallback (ver "Selección de familias de emoji" en los docs del módulo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmojiRaster {
    /// Glifos bitmap a color: `CBDT`/`CBLC` o `sbix`.
    Bitmap,
    /// `COLR` versión 0 (con `CPAL`) + contornos `glyf`.
    ColorV0,
    /// `COLR` versión 1 sin bitmap: swash 0.2.10 no la rasteriza.
    ColorV1Only,
    /// Sin tablas de color reconocibles.
    None,
}

/// Clasifica el soporte de rasterización a color de la fuente `index` dentro de
/// `data` inspeccionando SOLO el directorio de tablas (sin rasterizar).
///
/// Es una función pura y testeable con bytes sintéticos. La usan una vez por
/// familia "emoji" al crear el estado compartido de fuentes, nunca por
/// carácter.
fn emoji_raster_support(data: &[u8], index: u32) -> EmojiRaster {
    let Some(font) = swash::FontRef::from_index(data, index as usize) else {
        return EmojiRaster::None;
    };
    // Bitmap de color (CBDT/CBLC y sbix): swash los rasteriza con
    // `Source::ColorBitmap`.
    if font.table(swash::tag_from_bytes(b"CBDT")).is_some()
        || font.table(swash::tag_from_bytes(b"sbix")).is_some()
    {
        return EmojiRaster::Bitmap;
    }
    // COLR: los dos primeros bytes son la versión big-endian. swash solo
    // interpreta la v0; la v1 (o cualquier versión desconocida) se descarta.
    let Some(colr) = font.table(swash::tag_from_bytes(b"COLR")) else {
        return EmojiRaster::None;
    };
    match colr.get(..2) {
        Some([0, 0]) => EmojiRaster::ColorV0,
        Some([0, 1]) => EmojiRaster::ColorV1Only,
        _ => EmojiRaster::None,
    }
}

/// Busca en `font_dir` un archivo de fuente que swash pueda rasterizar a color
/// y devuelve sus bytes.
///
/// Criterios: extensión `.ttf`/`.otf`, nombre con "emoji" (case-insensitive) y
/// sin "flag" (las banderas usan una familia aparte), legible, y clasificado
/// por [`emoji_raster_support`] como [`EmojiRaster::Bitmap`] o
/// [`EmojiRaster::ColorV0`]. Se prefiere bitmap (`CBDT`/`sbix`) sobre `COLR` v0
/// y, dentro de cada grupo, el orden alfabético para que la elección sea
/// determinista aunque `read_dir` no lo sea. Entradas ilegibles o con tablas
/// no soportadas se ignoran (nunca panic).
///
/// Está parametrizada por ruta (sin hardcodear Android) y se compila en todas
/// las plataformas para testearse; la ruta real (`/system/fonts`) solo se
/// consulta al inicializar el estado compartido y únicamente si falta un emoji
/// general rasterizable.
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
fn find_system_emoji_font(font_dir: &Path) -> Option<Vec<u8>> {
    let mut candidates: Vec<(String, PathBuf)> = std::fs::read_dir(font_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.contains("emoji") || name.contains("flag") {
                return None;
            }
            let extension = entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .map(str::to_ascii_lowercase);
            matches!(extension.as_deref(), Some("ttf" | "otf")).then(|| (name, entry.path()))
        })
        .collect();
    candidates.sort_by(|(left, _), (right, _)| left.cmp(right));

    let mut color_v0 = None;
    for (_, path) in candidates {
        // Entrada ilegible (permisos, enlace roto, directorio con extensión
        // `.ttf`...): se ignora y se sigue con el resto.
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        match emoji_raster_support(&bytes, 0) {
            EmojiRaster::Bitmap => return Some(bytes),
            EmojiRaster::ColorV0 => {
                if color_v0.is_none() {
                    color_v0 = Some(bytes);
                }
            }
            EmojiRaster::ColorV1Only | EmojiRaster::None => {}
        }
    }
    color_v0
}

/// Estado de fuentes compartido por TODOS los [`TextSystem`] del proceso.
///
/// `Collection` y `SourceCache` se crean con `shared: true`: sus clones
/// comparten el store interno (sincronizado por fontique) en vez de
/// re-escanear las fuentes del sistema. El primero que llama a
/// [`TextSystem::new`] paga el escaneo en frío (~cientos de ms en macOS) y los
/// siguientes clonan en microsegundos.
///
/// Concurrencia: cada `TextSystem` tiene su propio `FontContext` (colección +
/// source cache clonadas) y sus propios scratches de shaping/render
/// (`LayoutContext`/`ScaleContext`), así que varios hilos/ventanas/árboles
/// pueden shapear y rasterizar en paralelo sin un `Mutex` global del motor:
/// la única sincronización es la interna del store compartido de fontique.
/// Destruir un `WidgetTree`/`TextSystem` NO libera este estado: el escaneo y
/// las fuentes registradas sobreviven hasta el fin del proceso (a propósito,
/// para no repetir el coste en el siguiente árbol).
struct SharedFonts {
    /// Base de datos compartida (familias del sistema + registradas).
    collection: Collection,
    /// Cache compartida de fuentes cargadas desde archivos.
    source_cache: SourceCache,
    /// Familias de símbolos de la plataforma que EXISTEN en la colección,
    /// resueltas una sola vez al crear el estado (sin escaneo por carácter).
    symbol_families: Vec<String>,
    /// Familias "emoji" que swash 0.2.10 PUEDE rasterizar a color (bitmap o
    /// COLR v0), ya ordenadas para el fallback: bitmap antes que COLR v0 y,
    /// dentro de cada grupo, generales antes que banderas. Si no queda ninguna
    /// general, puede empezar con la familia registrada desde el sistema
    /// (`NUI Emoji Fallback`, ver [`ensure_system_emoji_fallback`]). Se
    /// calculan una sola vez al crear el estado (ver "Selección de familias de
    /// emoji" en los docs del módulo).
    emoji_families: Vec<String>,
}

static SHARED_FONTS: OnceLock<SharedFonts> = OnceLock::new();
/// Fallback adicional configurable por la app (nombres de familia), global.
static APP_FALLBACK_FAMILIES: RwLock<Vec<String>> = RwLock::new(Vec::new());
/// Generación global de fuentes: sube al registrar fuentes o al cambiar la
/// lista de fallback de la app. Permite a los caches externos invalidarse.
#[cfg(not(test))]
static FONT_GENERATION: AtomicU64 = AtomicU64::new(0);
// En tests la generación es POR HILO. La generación real es global al
// proceso y los tests corren en paralelo: un test que llama
// `register_font_data`/`set_app_fallback_families` subía el contador mientras
// otro (p. ej. `perf_1g_caret_move_on_50kb_does_not_reshape`) comparaba
// shapings y fallaba de forma intermitente (pasaba aislado). Un `Cell` por
// hilo conserva la semántica de invalidación para el test que registra y
// aísla al resto.
#[cfg(test)]
thread_local! {
    static FONT_GENERATION_TLS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(not(test))]
fn bump_font_generation() {
    FONT_GENERATION.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
fn bump_font_generation() {
    FONT_GENERATION_TLS.with(|generation| generation.set(generation.get().wrapping_add(1)));
}

/// Shapings completos en todo el proceso (diagnóstico; el contador
/// por-instancia sigue existiendo en [`TextSystem::shaping_count`]).
static SHAPINGS_TOTAL: AtomicU64 = AtomicU64::new(0);
/// Glifos `.notdef` contados en todos los layouts del proceso.
static MISSING_GLYPHS_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Familias de símbolos de la plataforma que complementan el fallback por
/// escritura de fontique (no lo reemplazan). En Android son fuentes Noto
/// separadas de la UI; en macOS `Apple Symbols` cubre símbolos que la fuente
/// de texto no trae (p. ej. `⌕`).
fn platform_symbol_families() -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &["Apple Symbols"]
    }
    #[cfg(target_os = "android")]
    {
        &["Noto Sans Symbols", "Noto Sans Symbols 2", "Noto Sans Math"]
    }
    #[cfg(not(any(target_os = "macos", target_os = "android")))]
    {
        &[]
    }
}

/// Enumera (una sola vez al inicializar) las familias cuyo nombre contiene
/// "emoji" y cuya PRIMERA fuente swash puede rasterizar a color.
///
/// Orden resultante: bitmap (`CBDT`/`sbix`) → `COLR` v0; dentro de cada grupo
/// las generales → las de banderas ("flag"), conservando el orden de
/// descubrimiento. El orden importa porque parley elige la primera familia de
/// la lista que cubre el cluster: las banderas solo deben ganar cuando la
/// familia general no las cubre.
fn discover_rasterizable_emoji_families(
    collection: &mut Collection,
    source_cache: &mut SourceCache,
) -> Vec<String> {
    let ids: Vec<_> = collection.family_ids().collect();
    let mut bitmap = Vec::new();
    let mut color_v0 = Vec::new();
    for id in ids {
        let Some(family) = collection.family(id) else {
            continue;
        };
        let name = family.name();
        if !name.to_lowercase().contains("emoji") {
            continue;
        }
        let Some(info) = family.fonts().first() else {
            continue;
        };
        // `load` devuelve los bytes del archivo (lectura única al iniciar);
        // se inspeccionan solo las tablas de la PRIMERA fuente de la familia.
        let Some(bytes) = info.load(Some(&mut *source_cache)) else {
            continue;
        };
        match emoji_raster_support(bytes.data(), info.index()) {
            EmojiRaster::Bitmap => bitmap.push(name.to_owned()),
            EmojiRaster::ColorV0 => color_v0.push(name.to_owned()),
            EmojiRaster::ColorV1Only | EmojiRaster::None => {}
        }
    }
    // Orden ESTABLE (sort_by_key) dentro de cada grupo: generales antes que
    // banderas, conservando el descubrimiento en el resto.
    let is_flag = |name: &str| name.to_lowercase().contains("flag");
    bitmap.sort_by_key(|name| is_flag(name));
    color_v0.sort_by_key(|name| is_flag(name));
    bitmap.extend(color_v0);
    bitmap
}

/// Registra una fuente de emoji DEL SISTEMA como fallback si [`discover_rasterizable_emoji_families`]
/// no dejó ninguna familia general rasterizable (solo banderas o ninguna).
///
/// Android puede traer `NotoColorEmojiLegacy.ttf` (CBDT, cobertura completa)
/// marcada `ignore="true"` en `fonts.xml`, así que fontique no la ve; se usa
/// directamente del directorio del sistema, sin empaquetar fuentes. La familia
/// se registra con el nombre `NUI Emoji Fallback` (evita colisionar con
/// `Noto Color Emoji`, que puede ser solo-COLR-v1) y se inserta al inicio de
/// `families`, antes de las de banderas. En otras plataformas no hace nada:
/// la ruta real solo se consulta en Android. Corre una única vez por proceso.
fn ensure_system_emoji_fallback(collection: &mut Collection, families: &mut Vec<String>) {
    // General = no es una familia de banderas ("flag"). Las familias ya
    // vienen filtradas por `emoji_raster_support`, así que cualquiera que
    // quede es rasterizable.
    if families
        .iter()
        .any(|name| !name.to_ascii_lowercase().contains("flag"))
    {
        return;
    }
    #[cfg(target_os = "android")]
    {
        let Some(bytes) = find_system_emoji_font(Path::new("/system/fonts")) else {
            return;
        };
        let registered = collection.register_fonts(
            fontique::Blob::new(Arc::new(bytes)),
            Some(fontique::FontInfoOverride {
                family_name: Some("NUI Emoji Fallback"),
                width: None,
                style: None,
                weight: None,
                axes: None,
            }),
        );
        if !registered.is_empty() {
            families.insert(0, "NUI Emoji Fallback".to_owned());
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (collection, families);
    }
}

/// Crea (una sola vez en el proceso) o devuelve el estado compartido.
fn shared_fonts() -> &'static SharedFonts {
    SHARED_FONTS.get_or_init(|| {
        let collection = Collection::new(CollectionOptions {
            shared: true,
            system_fonts: true,
        });
        let source_cache = SourceCache::new(SourceCacheOptions { shared: true });
        let mut collection = collection;
        let mut source_cache = source_cache;
        let symbol_families: Vec<String> = platform_symbol_families()
            .iter()
            .copied()
            .filter(|name| collection.family_id(name).is_some())
            .map(str::to_owned)
            .collect();
        let mut emoji_families =
            discover_rasterizable_emoji_families(&mut collection, &mut source_cache);
        ensure_system_emoji_fallback(&mut collection, &mut emoji_families);
        SharedFonts {
            collection,
            source_cache,
            symbol_families,
            emoji_families,
        }
    })
}

/// Copia de la lista global de fallback de la app (lectura breve del lock;
/// nunca se mantiene durante shaping/render).
fn app_fallback_families() -> Vec<String> {
    APP_FALLBACK_FAMILIES
        .read()
        .map(|guard| guard.clone())
        .unwrap_or_else(|poison| poison.into_inner().clone())
}

/// Configura la lista GLOBAL de familias de fallback de la aplicación,
/// insertada justo después de la familia pedida por el estilo y antes del
/// fallback del sistema. Afecta a todos los [`TextSystem`] y a los shapings
/// siguientes (los layouts ya construidos no se re-shapean). Sube
/// [`font_generation`].
pub fn set_app_fallback_families(families: Vec<String>) {
    match APP_FALLBACK_FAMILIES.write() {
        Ok(mut guard) => *guard = families,
        Err(poison) => *poison.into_inner() = families,
    }
    bump_font_generation();
}

/// Generación global de fuentes: sube al registrar fuentes
/// ([`TextSystem::register_font_data`]) o al cambiar la lista de fallback de
/// la app ([`set_app_fallback_families`]). Útil para invalidar caches de
/// shaping/layout de nivel superior.
///
/// Bajo `cfg(test)` el contador es POR HILO (ver `FONT_GENERATION_TLS`): en
/// producción es global al proceso.
#[must_use]
pub fn font_generation() -> u64 {
    #[cfg(not(test))]
    {
        FONT_GENERATION.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        FONT_GENERATION_TLS.with(Cell::get)
    }
}

/// Diagnóstico acumulado del subsistema de texto del proceso.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextDiagnostics {
    /// Shapings completos ejecutados en todos los `TextSystem`.
    pub shapings: u64,
    /// Glifos `.notdef` (id 0) detectados en todos los layouts construidos.
    pub missing_glyphs_total: u64,
    /// Generación global de fuentes (ver [`font_generation`]).
    pub font_generation: u64,
}

/// Devuelve una instantánea coherente-por-campo del diagnóstico global.
#[must_use]
pub fn text_diagnostics() -> TextDiagnostics {
    TextDiagnostics {
        shapings: SHAPINGS_TOTAL.load(Ordering::Relaxed),
        missing_glyphs_total: MISSING_GLYPHS_TOTAL.load(Ordering::Relaxed),
        font_generation: font_generation(),
    }
}

/// Pila de familias para parley: pedida (si hay) → fallback de la app →
/// `SystemUi` → familias de emoji rasterizables → `Emoji` genérico →
/// símbolos de la plataforma. La lista COMPLEMENTA el fallback por escritura
/// de fontique (que sigue resolviendo ZWJ, VS15/VS16, modificadores y
/// combinantes por cobertura); nunca lo reemplaza.
fn fallback_font_family(family: Option<&str>) -> FontFamily<'static> {
    let mut names: Vec<FontFamilyName<'static>> = Vec::new();
    if let Some(family) = family {
        names.push(FontFamilyName::Named(Cow::Owned(family.to_owned())));
    }
    for fallback in app_fallback_families() {
        if !fallback.is_empty() {
            names.push(FontFamilyName::Named(Cow::Owned(fallback)));
        }
    }
    names.push(FontFamilyName::Generic(GenericFamily::SystemUi));
    // Familias de emoji que swash PUEDE rasterizar a color (bitmap o COLR v0)
    // antes del genérico: el `GenericFamily::Emoji` puede resolver a una
    // familia solo-COLR-v1 (NotoColorEmoji moderno en Android), que swash
    // 0.2.10 deja en bitmap vacío. Ver "Selección de familias de emoji" en
    // los docs del módulo. El genérico queda como último recurso.
    for family in &shared_fonts().emoji_families {
        names.push(FontFamilyName::Named(Cow::Borrowed(family.as_str())));
    }
    // Emoji ANTES que las fuentes de símbolos: parley elige la primera
    // familia de la lista que cubre el cluster; si los símbolos fueran antes,
    // un `☺️` (U+263A + VS16) caería en Apple Symbols (presentación de texto)
    // en lugar de la fuente de emoji. Los símbolos quedan para lo que ni la
    // fuente principal ni la de emoji cubren (p. ej. `⌕` U+2315).
    names.push(FontFamilyName::Generic(GenericFamily::Emoji));
    for symbol in &shared_fonts().symbol_families {
        names.push(FontFamilyName::Named(Cow::Owned(symbol.clone())));
    }
    FontFamily::List(Cow::Owned(names))
}

/// Contextos persistentes de texto (fontique + parley + swash) y la tabla de
/// identidades de fuente para swash.
///
/// Vive dentro del [`crate::tree::WidgetTree`]; crear UNA vez (el constructor
/// escanea las fuentes del sistema) y reutilizar en todo el árbol.
pub struct TextSystem {
    /// Base de datos de fuentes del sistema (fontique).
    font_cx: FontContext,
    /// Scratch de shaping/linebreaking de parley (reutiliza allocaciones);
    /// sin brush de parley: el tinte viaja por instancia en la escena.
    layout_cx: LayoutContext<()>,
    /// Caché de rasterización de swash (proxies de fuente, outlines…).
    scale_cx: ScaleContext,
    /// Identidad de fuente para swash: `(blob_id, índice) → (offset, cache
    /// key)`. Ver "fontique → swash" en la documentación del módulo: sin esta
    /// tabla, cada `FontRef::from_index` generaría una clave nueva y vaciaría
    /// la cache interna del `ScaleContext` glifo a glifo.
    swash_fonts: HashMap<(u64, u32), (u32, swash::CacheKey)>,
    /// Contador de shapings completos ejecutados (`layout_text` con contenido
    /// no vacío). Es la métrica de observabilidad de la cache de measure del
    /// árbol ([`crate::tree::TextLayoutCache`]): un re-measure que NO sube el
    /// contador fue hit puro o rebreak; el que sube re-shapeó.
    shapings: u64,
}

impl Default for TextSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for TextSystem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextSystem")
            .field("swash_fonts", &self.swash_fonts.len())
            .finish_non_exhaustive()
    }
}

impl TextSystem {
    /// Crea el sistema de texto. El escaneo de fuentes del sistema ocurre UNA
    /// sola vez por proceso (estado compartido en `OnceLock`); las instancias
    /// posteriores clonan `Collection`/`SourceCache` (barato) y NO vuelven a
    /// escanear. Varias ventanas/árboles pueden tener su propio `TextSystem`
    /// en paralelo: los scratches de shaping/render son por instancia y el
    /// store compartido de fontique se sincroniza internamente (sin `Mutex`
    /// global del motor). Destruir un `TextSystem` no libera el estado
    /// compartido.
    #[must_use]
    pub fn new() -> Self {
        let shared = shared_fonts();
        Self {
            font_cx: FontContext {
                collection: shared.collection.clone(),
                source_cache: shared.source_cache.clone(),
            },
            // `LayoutContext<()>`: sin brush de parley (el tinte va por
            // instancia en la escena, no en el estilo).
            layout_cx: LayoutContext::<()>::new(),
            scale_cx: ScaleContext::new(),
            swash_fonts: HashMap::new(),
            shapings: 0,
        }
    }

    /// Registra los bytes de una fuente en la colección COMPARTIDA (visible a
    /// todos los clones/FontContext del proceso: `register_fonts` es
    /// thread-safe dentro de fontique) y sube [`font_generation`].
    ///
    /// Devuelve la cantidad de familias registradas por esos bytes (0 si el
    /// archivo no contiene caras utilizables). La pila de símbolos de la
    /// plataforma se resolvió una sola vez al crear el estado compartido, así
    /// que una familia nueva se usa pidiéndola por nombre (o vía
    /// [`set_app_fallback_families`]), no automáticamente por símbolo.
    pub fn register_font_data(&mut self, bytes: Vec<u8>) -> usize {
        let families = self
            .font_cx
            .collection
            .register_fonts(fontique::Blob::new(Arc::new(bytes)), None);
        bump_font_generation();
        families.len()
    }

    /// Número de shapings completos ejecutados desde la creación (los hits de
    /// cache y los rebreaks NO lo incrementan). Los tests de invalidación del
    /// árbol lo usan para verificar QUÉ widget re-shapea y cuál sirve cache.
    #[must_use]
    pub fn shaping_count(&self) -> u64 {
        self.shapings
    }

    /// Número de familias de fuente encontradas en el sistema (test de humo
    /// de fontique).
    pub fn system_family_count(&mut self) -> usize {
        self.font_cx.collection.family_names().count()
    }

    /// Shapea y corta una cadena sin aplicar truncado por `max_lines`.
    fn shape_layout(
        &mut self,
        content: &str,
        style: &TextStyle,
        max_width: Option<f32>,
        wrap_anywhere: bool,
        letter_spacing: f32,
        options: TextLayoutOptions,
    ) -> Layout<()> {
        let mut builder: parley::RangedBuilder<'_, ()> =
            self.layout_cx
                .ranged_builder(&mut self.font_cx, content, 1.0, true);
        builder.push_default(StyleProperty::FontSize(style.font_size));
        if letter_spacing != 0.0 {
            builder.push_default(StyleProperty::LetterSpacing(letter_spacing));
        }
        builder.push_default(StyleProperty::FontFamily(fallback_font_family(
            style.family.as_deref(),
        )));
        if let Some(weight) = style.weight {
            builder.push_default(StyleProperty::FontWeight(FontWeight::new(weight)));
        }
        let line_height = options
            .line_height
            .map_or(LineHeight::NORMAL, LineHeight::FontSizeRelative);
        builder.push_default(StyleProperty::LineHeight(line_height));
        if !options.wrap {
            builder.push_default(StyleProperty::TextWrapMode(TextWrapMode::NoWrap));
        }
        if wrap_anywhere {
            builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        }

        let mut layout: Layout<()> = builder.build(content);
        layout.break_all_lines(max_width);
        let alignment = match options.align {
            TextAlign::Start => None,
            TextAlign::Center => Some(parley::Alignment::Center),
            TextAlign::End => Some(parley::Alignment::End),
        };
        if let Some(alignment) = alignment {
            layout.align(alignment, parley::AlignmentOptions::default());
        }
        self.shapings += 1;
        SHAPINGS_TOTAL.fetch_add(1, Ordering::Relaxed);
        layout
    }

    /// Shapea `content` con el `style` dado y corta líneas a `max_width`
    /// (px lógicos; `None` = sin corte, una sola línea por párrafo).
    ///
    /// Usa la política de wrap NORMAL de parley (las palabras largas y las
    /// URLs sin espacios no se parten por grafema). El [`crate::text_area`]
    /// no usa esta entrada: pide la variante interna con
    /// `OverflowWrap::Anywhere` para sus palabras largas.
    ///
    /// La cadena vacía produce un layout 0×0 válido (sin líneas, sin glifos)
    /// y NO toca los contextos — es un caso del measure, no una excepción.
    pub fn layout_text(
        &mut self,
        content: &str,
        style: &TextStyle,
        max_width: Option<f32>,
    ) -> TextLayout {
        self.layout_text_with_options(
            content,
            style,
            max_width,
            false,
            0.0,
            TextLayoutOptions::default(),
        )
    }

    /// Shapea texto con opciones de interlineado, alineación y wrap.
    ///
    /// `line_height` es un múltiplo de la fuente (`1.6` = interlineado 1.6×).
    /// Para alineación centrada o final, `max_width` debe ser el ancho del
    /// bloque. `wrap = false` mantiene el texto en una línea aunque ese ancho
    /// sea menor que su avance; es la opción usada por `TextField`.
    pub fn layout_text_with_options(
        &mut self,
        content: &str,
        style: &TextStyle,
        max_width: Option<f32>,
        wrap_anywhere: bool,
        letter_spacing: f32,
        options: TextLayoutOptions,
    ) -> TextLayout {
        let options = options.sanitized();
        if content.is_empty() {
            return TextLayout {
                layout: Layout::new(),
                width: 0.0,
                height: 0.0,
                line_count: 0,
                caret_xs: Vec::new(),
                char_len: 0,
                alignment: None,
                aligned_carets: false,
                char_bytes: Vec::new(),
                span_cache: RefCell::new(None),
                span_cache_hits: Cell::new(0),
                missing_glyphs: 0,
            };
        }

        let mut visible_text = content.to_owned();
        let mut layout = self.shape_layout(
            content,
            style,
            max_width,
            wrap_anywhere,
            letter_spacing,
            options,
        );
        if let Some(max_lines) = options.max_lines
            && layout.len() > max_lines
        {
            // La truncación respeta grafemas completos (acentos combinantes,
            // emoji ZWJ y modificadores) y prueba el ancho con el shaping real
            // de la fuente. Se usa búsqueda binaria para acotar los reshapes.
            let boundaries = content
                .grapheme_indices(true)
                .map(|(index, _)| index)
                .chain(std::iter::once(content.len()))
                .collect::<Vec<_>>();
            let graphemes = boundaries.len().saturating_sub(1);
            let mut low = 0usize;
            let mut high = graphemes;
            visible_text = "…".to_owned();
            layout = self.shape_layout(
                &visible_text,
                style,
                max_width,
                wrap_anywhere,
                letter_spacing,
                options,
            );
            while low < high {
                let middle = low + (high - low).div_ceil(2);
                let prefix = content[..boundaries[middle]].trim_end();
                let mut candidate = String::with_capacity(prefix.len() + "…".len());
                candidate.push_str(prefix);
                candidate.push('…');
                let trial = self.shape_layout(
                    &candidate,
                    style,
                    max_width,
                    wrap_anywhere,
                    letter_spacing,
                    options,
                );
                if trial.len() <= max_lines {
                    low = middle;
                    visible_text = candidate;
                    layout = trial;
                } else {
                    high = middle - 1;
                }
            }
        }

        let char_len = visible_text.chars().count();
        let mut char_bytes = Vec::with_capacity(char_len + 1);
        char_bytes.extend(visible_text.char_indices().map(|(byte, _)| byte));
        char_bytes.push(visible_text.len());
        let missing_glyphs = count_missing_glyphs(&visible_text, &layout);
        let alignment = match options.align {
            TextAlign::Start => None,
            TextAlign::Center => Some(parley::Alignment::Center),
            TextAlign::End => Some(parley::Alignment::End),
        };
        let mut text_layout = TextLayout {
            layout,
            width: 0.0,
            height: 0.0,
            line_count: 0,
            caret_xs: Vec::new(),
            char_len,
            alignment,
            aligned_carets: alignment.is_some(),
            char_bytes,
            span_cache: RefCell::new(None),
            span_cache_hits: Cell::new(0),
            missing_glyphs,
        };
        text_layout.refresh_metrics();
        text_layout.caret_xs = capture_caret_positions(
            &text_layout.layout,
            &text_layout.char_bytes,
            char_len,
            text_layout.width,
            text_layout.aligned_carets,
        );
        if missing_glyphs > 0 {
            MISSING_GLYPHS_TOTAL.fetch_add(missing_glyphs as u64, Ordering::Relaxed);
        }
        text_layout
    }

    /// Variante INTERNA de [`Self::layout_text`] que permite activar
    /// `overflow-wrap: anywhere` (`wrap_anywhere = true`): cada inicio de
    /// grafema es una oportunidad de corte, además de las normales, para que
    /// palabras largas/URLs sin espacios no generen overflow horizontal.
    ///
    /// La política viaja en los estilos del `Layout` de parley, así que un
    /// [`TextLayout::rebreak`] posterior (cambio solo de ancho) conserva el
    /// MISMO criterio sin re-shapear. Un grafema individual más ancho que la
    /// línea no se divide (parley consume el átomo completo): ese caso queda
    /// como clipping del viewport, nunca como texto alterado con saltos
    /// duros inventados.
    ///
    /// Es `pub(crate)`: el opt-in es del `TextArea`, no de la API pública de
    /// texto.
    pub(crate) fn layout_text_with_wrap(
        &mut self,
        content: &str,
        style: &TextStyle,
        max_width: Option<f32>,
        wrap_anywhere: bool,
    ) -> TextLayout {
        self.layout_text_with_wrap_and_spacing(content, style, max_width, wrap_anywhere, 0.0)
    }

    /// Variante con `letter-spacing` (px lógicos) para los nodos
    /// [`Paint::Text`](crate::tree::Paint). El espaciado se suma al avance de
    /// cada glifo en el shaping (y por tanto al ancho medido); `0` conserva el
    /// camino histórico BIT A BIT.
    pub(crate) fn layout_text_with_wrap_and_spacing(
        &mut self,
        content: &str,
        style: &TextStyle,
        max_width: Option<f32>,
        wrap_anywhere: bool,
        letter_spacing: f32,
    ) -> TextLayout {
        self.layout_text_with_options(
            content,
            style,
            max_width,
            wrap_anywhere,
            letter_spacing,
            TextLayoutOptions::default(),
        )
    }

    /// Rasteriza un glifo con swash en el tamaño `ppem` (píxeles por em, YA en
    /// px físicos: el llamador pasa `round(font_size · scale)`).
    ///
    /// Prueba `ColorOutline(0)` → `ColorBitmap(BestFit)` → `Outline` (ver docs
    /// del módulo). Los colores se normalizan en CPU a RGBA premultiplicado
    /// lineal re-codificado a sRGB ([`normalize_color`]); la máscara no cambia.
    ///
    /// Devuelve `None` solo si la fuente no es legible por swash (datos
    /// corruptos); un glifo sin outline ni bitmap de color (p. ej. espacio)
    /// también da `None` y el llamador usa [`GlyphBitmap::empty`].
    pub fn rasterize_glyph(
        &mut self,
        font: &ResolvedFont,
        glyph_id: u32,
        ppem: f32,
        coords: &[i16],
    ) -> Option<GlyphBitmap> {
        // Identidad de fuente estable (offset + cache key, ambos Copy — sin
        // lifetime atado a los datos; ver docs del módulo).
        let (offset, cache_key) = self.swash_font_entry(&font.data)?;
        // FontRef local: los bytes viven en el Blob del `ResolvedFont`
        // (Arc), que sobrevive a esta llamada.
        let font_ref = swash::FontRef {
            data: font.data.data.data(),
            offset,
            key: cache_key,
        };
        let mut scaler = self
            .scale_cx
            .builder(font_ref)
            .size(ppem.max(0.0))
            .normalized_coords(coords.iter().copied())
            .build();
        // Orden aprobado: COLR v0 → bitmap de color (sbix/CBDT) → outline.
        // Los ids de glifo son 16-bit en OpenType.
        let sources = [
            Source::ColorOutline(0),
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::Outline,
        ];
        Render::new(&sources)
            .format(Format::Alpha)
            .render(&mut scaler, (glyph_id & 0xFFFF) as u16)
            .and_then(|image| {
                let placement = image.placement;
                let (kind, data) = match image.content {
                    Content::Color => {
                        let mut data = image.data;
                        // ColorOutline ya viene premultiplicado; ColorBitmap
                        // (sbix/CBDT) viene con alpha recto.
                        let premultiplied = matches!(image.source, Source::ColorOutline(_));
                        normalize_color(&mut data, premultiplied);
                        (GlyphKind::Color, data)
                    }
                    Content::Mask => (GlyphKind::Mask, image.data),
                    // SubpixelMask no se pide (`Format::Alpha`): descartar en
                    // vez de tratarlo como máscara 1 B/px.
                    _ => return None,
                };
                Some(GlyphBitmap {
                    left: placement.left,
                    top: placement.top,
                    width: placement.width,
                    height: placement.height,
                    kind,
                    data,
                })
            })
    }

    /// Identidad de fuente para swash: `(offset, cache key)` de los datos de
    /// `font`, creando la `FontRef` UNA vez por fuente (docs del módulo:
    /// sin esta tabla, cada `FontRef::from_index` generaría una clave nueva
    /// y vaciaría la cache del `ScaleContext`).
    fn swash_font_entry(&mut self, font: &FontData) -> Option<(u32, swash::CacheKey)> {
        let cache_key = (font.data.id(), font.index);
        match self.swash_fonts.entry(cache_key) {
            Entry::Occupied(occupied) => Some(*occupied.get()),
            Entry::Vacant(vacant) => {
                // Validación + offset a la tabla de la fuente (índice dentro
                // de colecciones TTC) + clave de cache ÚNICA: se genera UNA
                // vez por fuente y se reutiliza siempre.
                let font_ref = swash::FontRef::from_index(font.data.data(), font.index as usize)?;
                let entry = (font_ref.offset, font_ref.key);
                vacant.insert(entry);
                Some(entry)
            }
        }
    }
}

/// Captura las posiciones del caret (bordes entre chars) de la PRIMERA línea
/// del layout, en px lógicos relativos al origen del texto.
///
/// Recorre los clusters de parley en orden visual: la x de cada cluster es el
/// offset de su glyph run más los advances acumulados de los clusters previos.
/// Un cluster puede abarcar varios chars (grapheme combinado o ligadura): todos
/// ellos comparten la x de inicio del cluster. El mapa char↔byte preexistente
/// evita crear otra tabla temporal durante shaping/rebreak. Los bordes sin
/// cluster propio (p. ej. chars de líneas siguientes) heredan la x anterior
/// para mantener la monotonía. El borde final conserva el ancho histórico,
/// excepto con alineación explícita, donde se usa el borde real del texto.
fn capture_caret_positions(
    layout: &Layout<()>,
    char_bytes: &[usize],
    char_len: usize,
    width: f32,
    aligned_carets: bool,
) -> Vec<f32> {
    // `None` = borde aún sin cluster (se rellena hacia delante al resolver).
    let mut caret_xs: Vec<Option<f32>> = vec![None; char_len + 1];
    let mut line_end = 0.0;

    if let Some(line) = layout.get(0) {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue; // inline boxes: no hay en este motor todavía.
            };
            // Origen del run en la línea + advances de sus clusters (visual:
            // izquierda → derecha para el texto LTR del campo de texto).
            let mut x = glyph_run.offset();
            for cluster in glyph_run.run().visual_clusters() {
                let range = cluster.text_range();
                let Ok(start_char) = char_bytes.binary_search(&range.start) else {
                    continue;
                };
                let start_char = start_char.min(char_len);
                let end_char = char_bytes
                    .binary_search(&range.end)
                    .ok()
                    .unwrap_or(char_len)
                    .min(char_len);
                // Borde izquierdo de cada char del cluster (ligadura/grapheme
                // combinado: todos comparten la x de inicio del cluster).
                for slot in caret_xs.iter_mut().take(end_char).skip(start_char) {
                    *slot = Some(x);
                }
                x += cluster.advance();
                line_end = x;
            }
        }
    }

    // Resolución: borde sin cluster hereda la x anterior.
    let mut resolved: Vec<f32> = Vec::with_capacity(char_len + 1);
    let mut last = 0.0f32;
    for slot in caret_xs {
        if let Some(x) = slot {
            last = x;
        }
        resolved.push(last);
    }
    if let Some(last) = resolved.last_mut() {
        *last = if aligned_carets { line_end } else { width };
    }
    resolved
}

/// Cuenta glifos `.notdef` (id 0) cuyo cluster no es whitespace ni control.
///
/// Se ejecuta UNA vez por shaping completo (no por carácter durante el
/// measure): recorre los glyph runs ya posicionados. Los clusters son offsets
/// de byte en `content`; un id 0 de espacio/control es un glifo invisible y no
/// se reporta como falta de cobertura.
fn count_missing_glyphs(content: &str, layout: &Layout<()>) -> usize {
    let mut missing = 0;
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            // Camino rápido: la inmensa mayoría de los runs no tiene `.notdef`;
            // recorrer solo los ids es mucho más barato que iterar clusters
            // (medido: ~1,7 ms por 50 KB con clusters, ~16 % del shaping).
            if !glyph_run.positioned_glyphs().any(|glyph| glyph.id == 0) {
                continue;
            }
            for cluster in glyph_run.run().clusters() {
                let notdef = cluster.glyphs().filter(|glyph| glyph.id == 0).count();
                if notdef == 0 {
                    continue;
                }
                let Some(ch) = content
                    .get(cluster.text_range().start..)
                    .and_then(|rest| rest.chars().next())
                else {
                    continue;
                };
                if !ch.is_whitespace() && !ch.is_control() {
                    missing += notdef;
                }
            }
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sistema de texto compartido por los tests (escaneo de fuentes una vez).
    fn text_system() -> TextSystem {
        TextSystem::new()
    }

    /// Estilo por defecto de los tests: 16px sans-serif del sistema.
    fn style(size: f32) -> TextStyle {
        TextStyle {
            font_size: size,
            family: None,
            weight: None,
        }
    }

    // ------------------------------------------------------------------
    // 1. Texto no vacío: tamaño medido > 0.
    // ------------------------------------------------------------------
    #[test]
    fn nonempty_text_measures_positive_size() {
        let mut system = text_system();
        let layout = system.layout_text("Hola mundo", &style(16.0), None);
        assert!(layout.width() > 0.0, "ancho natural > 0");
        assert!(layout.height() > 0.0, "alto de línea > 0");
        assert_eq!(layout.line_count(), 1, "sin constraint → una línea");
        let spans = layout.scene_spans([0.0, 0.0], [1.0; 4]);
        assert!(!spans.is_empty(), "al menos un run de glifos");
        assert!(
            spans.iter().all(|span| !span.glyphs.is_empty()),
            "cada span emitido lleva glifos"
        );
        let first_key = spans[0].font.key();
        assert!(
            spans.iter().all(|span| span.font.key() == first_key),
            "spans de la misma llamada comparten identidad de fuente"
        );
        for span in &spans {
            for glyph in &span.glyphs {
                assert!(glyph.x.is_finite() && glyph.y.is_finite());
            }
        }
    }

    // ------------------------------------------------------------------
    // 2. Wrap: constraint estrecho → varias líneas y ancho ≤ constraint.
    // ------------------------------------------------------------------
    #[test]
    fn narrow_constraint_wraps_to_multiple_lines_within_width() {
        let mut system = text_system();
        let text = "árbol rápido de zorros ñandúes çigüeñas, ligaduras fi-fl y más texto para forzar el corte";
        let natural = system.layout_text(text, &style(14.0), None);
        assert_eq!(natural.line_count(), 1, "sin constraint: una línea");

        let wrapped = system.layout_text(text, &style(14.0), Some(120.0));
        assert!(
            wrapped.line_count() > 1,
            "constraint de 120 px debe partir en {} líneas, no {}",
            natural.line_count() + 1,
            wrapped.line_count()
        );
        assert!(
            wrapped.width() <= 120.0 + f32::EPSILON,
            "el ancho envuelto ({}) respeta el constraint",
            wrapped.width()
        );
        assert!(
            wrapped.height() > natural.height(),
            "el alto crece con las líneas"
        );
    }

    // ------------------------------------------------------------------
    // 3. Rebreak SIN re-shapear: cambiar solo el ancho re-corta líneas
    //    (estrategia de cache del measure).
    // ------------------------------------------------------------------
    #[test]
    fn rebreak_relines_without_reshaping() {
        let mut system = text_system();
        let text = "texto suficiente para envolver en varias líneas con una restricción estrecha";
        let mut layout = system.layout_text(text, &style(14.0), Some(80.0));
        let lines_narrow = layout.line_count();
        assert!(lines_narrow > 1);

        layout.rebreak(Some(2000.0));
        assert_eq!(layout.line_count(), 1, "ancho amplio → vuelve a 1 línea");
        assert!(
            layout.height() < lines_narrow as f32 * layout.height().max(f32::EPSILON),
            "el alto bajó al re-cortar"
        );

        layout.rebreak(Some(80.0));
        assert_eq!(
            layout.line_count(),
            lines_narrow,
            "re-corte al ancho original: mismo número de líneas (determinismo)"
        );
    }

    #[test]
    fn aligned_caret_positions_follow_rebreak_without_changing_legacy_end() {
        let mut system = text_system();
        let text = "texto centrado que inicialmente se parte en varias líneas";
        let options = TextLayoutOptions {
            align: TextAlign::Center,
            ..TextLayoutOptions::default()
        };
        let mut aligned =
            system.layout_text_with_options(text, &style(16.0), Some(90.0), false, 0.0, options);
        assert!(aligned.line_count() > 1);

        aligned.rebreak(Some(1000.0));
        let fresh =
            system.layout_text_with_options(text, &style(16.0), Some(1000.0), false, 0.0, options);
        assert_eq!(aligned.line_count(), 1);
        for index in 0..=text.chars().count() {
            assert!(
                (aligned.caret_x(index) - fresh.caret_x(index)).abs() <= 0.01,
                "caret {index} debe actualizarse al rebreak: {} vs {}",
                aligned.caret_x(index),
                fresh.caret_x(index)
            );
        }

        let legacy = system.layout_text(text, &style(16.0), Some(90.0));
        assert_eq!(
            legacy.caret_x(legacy.char_count()),
            legacy.width(),
            "el caret final mantiene el ancho histórico sin alineación"
        );
    }

    // ------------------------------------------------------------------
    // 4. Cadena vacía: tamaño 0 válido, sin pánico.
    // ------------------------------------------------------------------
    #[test]
    fn empty_string_is_zero_sized_without_panicking() {
        let mut system = text_system();
        let layout = system.layout_text("", &style(16.0), Some(100.0));
        assert_eq!(layout.width(), 0.0);
        assert_eq!(layout.height(), 0.0);
        assert_eq!(layout.line_count(), 0);
        assert!(layout.scene_spans([0.0, 0.0], [1.0; 4]).is_empty());
    }

    // ------------------------------------------------------------------
    // 5. Fontique resuelve fuentes del sistema (smoke test macOS).
    // ------------------------------------------------------------------
    #[test]
    fn fontique_discovers_system_fonts() {
        let mut system = text_system();
        assert!(
            system.system_family_count() >= 1,
            "fontique debe encontrar al menos una familia en macOS"
        );
    }

    // ------------------------------------------------------------------
    // 6. Swash rasteriza 'A' a 16px: bitmap con alpha > 0.
    // ------------------------------------------------------------------
    #[test]
    fn swash_rasterizes_capital_a_with_alpha() {
        let mut system = text_system();
        let layout = system.layout_text("A", &style(16.0), None);
        let spans = layout.scene_spans([0.0, 0.0], [1.0; 4]);
        let span = spans.first().expect("'A' produce al menos un span");
        let glyph = span.glyphs.first().expect("'A' produce al menos un glifo");

        let bitmap = system
            .rasterize_glyph(&span.font, glyph.id, 16.0, &span.coords)
            .expect("swash debe rasterizar 'A' con outline");
        assert!(bitmap.width > 0 && bitmap.height > 0, "bitmap no vacío");
        assert_eq!(bitmap.data.len(), (bitmap.width * bitmap.height) as usize);
        let max_alpha = bitmap.data.iter().copied().max().unwrap_or(0);
        assert!(max_alpha > 0, "la 'A' debe dejar tinta (alpha máx > 0)");
    }

    // ------------------------------------------------------------------
    // 7. Los spans de escena llevan coords de fuente variable y posición
    //    relativa al origen pedido.
    // ------------------------------------------------------------------
    #[test]
    fn scene_spans_carry_font_identity_and_relative_positions() {
        let mut system = text_system();
        let layout = system.layout_text("Texto ñ", &style(13.0), None);
        let origin = [37.5, 42.0];
        let spans = layout.scene_spans(origin, [0.2, 0.4, 0.6, 1.0]);
        assert!(!spans.is_empty());
        for span in &spans {
            assert_eq!(span.color, [0.2, 0.4, 0.6, 1.0], "color viaja intacto");
            assert_eq!(span.origin, origin, "origen tal cual");
            for glyph in &span.glyphs {
                assert!(
                    glyph.x.abs() < 1.0e4 && glyph.y.abs() < 1.0e4,
                    "posiciones relativas (no desplazadas por el origin)"
                );
            }
        }
    }

    // ------------------------------------------------------------------
    // 8. Rebreak determinista en secuencia 200→100→200→50: el nº de líneas
    //    es coherente (monótono con el ancho, ida-y-vuelta estable) y los
    //    GLIFOS/IDS no cambian (el re-corte solo mueve líneas/posiciones).
    // ------------------------------------------------------------------
    #[test]
    fn rebreak_sequence_is_deterministic_and_preserves_glyphs() {
        let mut system = text_system();
        let text =
            "secuencia de anchos que va y viene para comprobar el re-corte determinista de líneas";

        // Multiset ordenado de ids de glifo del layout (identidad del shape).
        let glyph_ids = |layout: &TextLayout| -> Vec<u32> {
            let mut ids: Vec<u32> = layout
                .scene_spans([0.0, 0.0], [1.0; 4])
                .into_iter()
                .flat_map(|span| span.glyphs.into_iter().map(|glyph| glyph.id))
                .collect();
            ids.sort_unstable();
            ids
        };

        let mut layout = system.layout_text(text, &style(14.0), Some(200.0));
        let ids_200 = glyph_ids(&layout);
        assert!(!ids_200.is_empty());
        let lines_200 = layout.line_count();

        layout.rebreak(Some(100.0));
        let lines_100 = layout.line_count();
        assert_eq!(
            glyph_ids(&layout),
            ids_200,
            "rebreak NO cambia glifos ni ids (solo líneas/posiciones)"
        );
        assert!(lines_100 > lines_200, "100 px → más líneas que 200 px");

        layout.rebreak(Some(200.0));
        assert_eq!(
            layout.line_count(),
            lines_200,
            "ida y vuelta a 200: mismo nº de líneas (determinista)"
        );

        layout.rebreak(Some(50.0));
        assert!(
            layout.line_count() >= lines_100,
            "50 ≤ 100 → líneas(50) ≥ líneas(100) (monotonía)"
        );
        assert_eq!(
            glyph_ids(&layout),
            ids_200,
            "tras cuatro re-cortes el shape sigue intacto"
        );

        // Volver al ancho original restaura también las métricas exactas.
        layout.rebreak(Some(200.0));
        assert_eq!(layout.line_count(), lines_200);
    }

    // ------------------------------------------------------------------
    // 9. Ancho 0 (y negativo): comportamiento DEFINIDO sin pánico. Con
    //    ancho 0 parley solo puede cortar en oportunidades de corte, así
    //    que cada palabra queda en SU propia línea (el texto no
    //    desaparece); con ancho negativo se comporta igual que 0.
    //    Documentado: un constraint imposible no destruye el shape.
    // ------------------------------------------------------------------
    #[test]
    fn zero_and_negative_width_rebreak_is_defined_without_panicking() {
        let mut system = text_system();
        let text = "palabras que no caben";
        let mut layout = system.layout_text(text, &style(14.0), Some(100.0));
        let ids_100: Vec<u32> = {
            let mut ids: Vec<u32> = layout
                .scene_spans([0.0, 0.0], [1.0; 4])
                .into_iter()
                .flat_map(|span| span.glyphs.into_iter().map(|glyph| glyph.id))
                .collect();
            ids.sort_unstable();
            ids
        };
        let lines_100 = layout.line_count();
        assert!(lines_100 >= 2, "100 px ya parte el texto en ≥2 líneas");

        // Ancho 0: sin pánico, el texto sigue (una línea por palabra),
        // métricas finitas y los glifos intactos.
        layout.rebreak(Some(0.0));
        assert_eq!(
            layout.line_count(),
            4,
            "ancho 0 → una línea por palabra (4 palabras, sin cortes intra-palabra)"
        );
        assert!(layout.height().is_finite() && layout.height() > 0.0);
        assert!(layout.width().is_finite() && layout.width() > 0.0);
        let mut ids_zero: Vec<u32> = layout
            .scene_spans([0.0, 0.0], [1.0; 4])
            .into_iter()
            .flat_map(|span| span.glyphs.into_iter().map(|glyph| glyph.id))
            .collect();
        ids_zero.sort_unstable();
        assert_eq!(ids_zero, ids_100, "glifos intactos con ancho 0");

        // Ancho negativo: mismo comportamiento definido que 0 (sin pánico).
        layout.rebreak(Some(-10.0));
        assert_eq!(layout.line_count(), 4, "negativo se comporta como 0");

        // Vuelta al ancho original: determinismo.
        layout.rebreak(Some(100.0));
        assert_eq!(layout.line_count(), lines_100);
    }

    // ------------------------------------------------------------------
    // 10. Alto del bloque = líneas × alto-de-línea (cuantizado) y los
    //     baselines son UNO por línea, estrictamente crecientes y dentro
    //     del bloque (ascent arriba, descent debajo del último).
    // ------------------------------------------------------------------
    #[test]
    fn multi_line_baselines_increase_and_height_matches_line_count() {
        let mut system = text_system();
        let text = "cuatro palabras cortadas a cincuenta pixeles exactos ya";
        let mut layout = system.layout_text(text, &style(14.0), Some(50.0));
        let lines = layout.line_count();
        assert!(lines >= 3, "el texto cabe en ≥3 líneas de 50 px ({lines})");

        // Alto por línea: con un solo corte amplio, height ES el alto de
        // línea; con el corte estrecho, height == líneas × alto-de-línea.
        layout.rebreak(Some(4000.0));
        let per_line = layout.height();
        assert_eq!(layout.line_count(), 1);
        assert!(
            per_line >= 14.0,
            "alto de línea ≥ 1em (line-height normal): {per_line}"
        );
        layout.rebreak(Some(50.0));
        assert_eq!(layout.line_count(), lines, "vuelta al corte original");
        let per_line_narrow = layout.height() / lines as f32;
        assert!(
            (per_line_narrow - per_line).abs() <= 1.0,
            "todas las líneas miden lo mismo (cuantizado): {per_line_narrow} vs {per_line}"
        );

        // Baselines: uno distinto por línea, crecientes, dentro del bloque.
        let mut baselines: Vec<f32> = layout
            .scene_spans([0.0, 0.0], [1.0; 4])
            .into_iter()
            .flat_map(|span| span.glyphs.into_iter().map(|glyph| glyph.y))
            .collect();
        baselines.sort_by(|a, b| a.partial_cmp(b).expect("baselines finitas"));
        baselines.dedup_by(|a, b| (*a - *b).abs() <= 0.5);
        assert_eq!(
            baselines.len(),
            lines,
            "un baseline distinto por línea (todas las líneas tienen glifos)"
        );
        for pair in baselines.windows(2) {
            assert!(pair[1] > pair[0], "baseline línea N+1 > línea N");
        }
        assert!(
            baselines[0] > 0.0,
            "primer baseline > 0 (hay ascent arriba)"
        );
        let last = baselines[baselines.len() - 1];
        assert!(
            last < layout.height(),
            "el último baseline queda DENTRO del bloque (queda descent debajo)"
        );
    }

    // ------------------------------------------------------------------
    // 11. max_width INFINITY ≡ None: misma línea, mismas métricas exactas
    //     (es la equivalencia que el cache del measure explota con
    //     `some_width`/`same_width`).
    // ------------------------------------------------------------------
    #[test]
    fn infinite_max_width_is_equivalent_to_none() {
        let mut system = text_system();
        let text = "equivalencia entre sin constraint e infinito en el corte de líneas";
        let none = system.layout_text(text, &style(14.0), None);
        let inf = system.layout_text(text, &style(14.0), Some(f32::INFINITY));
        assert_eq!(none.line_count(), inf.line_count(), "una línea en ambos");
        assert_eq!(none.width(), inf.width(), "mismo ancho natural");
        assert_eq!(none.height(), inf.height(), "mismo alto");
        let glyphs_none = none.scene_spans([0.0, 0.0], [1.0; 4]);
        let glyphs_inf = inf.scene_spans([0.0, 0.0], [1.0; 4]);
        assert_eq!(
            glyphs_none, glyphs_inf,
            "mismos glifos en la misma posición"
        );
    }

    // ------------------------------------------------------------------
    // 12. Unicode real: acentos combinantes, CJK, emoji, ZWJ, banderas y
    //     RTL (árabe/hebreo). NO-pánico + métricas coherentes (sin
    //     aserciones de orden visual ni valores px exactos).
    //
    //     Documentado (macOS, fuentes del sistema):
    //     * "e" + U+0301 mide lo mismo que "é" precompuesto (clúster
    //       equivalente) y puede emitir 2 glifos (base + marca).
    //     * Los ideógrafos CJK avanzan 1 em completo (ancho por char mayor
    //       que el latino). ICU4X puede LOGUEAR "No segmentation model"
    //       al cortar líneas CJK: es un aviso del segmentador, no un
    //       panic, y las métricas salen coherentes.
    //     * Un emoji (y una secuencia ZWJ completa) shapean a 1 glifo por
    //       clúster; el raster con `Source::Outline` no panic-a (con
    //       fuentes a color el atlas usa el glifo vacío si no hay
    //       outline — limitación v1 documentada en el módulo).
    // ------------------------------------------------------------------
    #[test]
    fn unicode_accented_cjk_emoji_zwj_and_rtl_shape_without_panicking() {
        let mut system = text_system();
        let style14 = style(14.0);

        // Acento combinante (descompuesto) ≡ precompuesto: métricas
        // positivas y ancho equivalente (mismo clúster visual).
        let decomposed = system.layout_text("e\u{301}", &style14, None);
        assert!(decomposed.line_count() == 1);
        assert!(decomposed.width() > 0.0 && decomposed.height() > 0.0);
        let precomposed = system.layout_text("é", &style14, None);
        assert!(
            (decomposed.width() - precomposed.width()).abs() < 1.0,
            "base+combining ≈ precompuesto ({:.3} vs {:.3})",
            decomposed.width(),
            precomposed.width()
        );

        // CJK: cada ideógrafo es ancho completo (~1 em), más que el latino.
        let cjk = system.layout_text("你好世界", &style14, None);
        let latin = system.layout_text("abcd", &style14, None);
        let cjk_glyphs: usize = cjk
            .scene_spans([0.0, 0.0], [1.0; 4])
            .iter()
            .map(|span| span.glyphs.len())
            .sum();
        assert_eq!(cjk_glyphs, 4, "un glifo por ideógrafo");
        assert!(cjk.width() > latin.width(), "CJK ancho completo > latino");
        assert!(
            cjk.width() >= 4.0 * 14.0 * 0.9,
            "4 ideógrafos ≈ 4 em: {:.2}",
            cjk.width()
        );

        // Emoji, secuencia ZWJ (familia) y bandera regional: shapean sin
        // pánico, con glifos y métricas finitas (el raster a color es la
        // limitación v1 documentada, no un fallo de shaping).
        for content in ["👍", "👨\u{200D}👩\u{200D}👧\u{200D}👦", "🇦🇷 x"] {
            let layout = system.layout_text(content, &style14, None);
            assert_eq!(layout.line_count(), 1, "'{content}' en una línea");
            assert!(layout.width().is_finite(), "'{content}' ancho finito");
            let glyphs: usize = layout
                .scene_spans([0.0, 0.0], [1.0; 4])
                .iter()
                .map(|span| span.glyphs.len())
                .sum();
            assert!(glyphs > 0, "'{content}' produce glifos");
        }

        // RTL (árabe y hebreo) y bidi mixto: sin pánico, glifos > 0, ancho
        // > 0. SIN aserciones de orden visual (el bidi lo resuelve parley).
        for content in ["مرحبا بالعالم", "שלום עולם", "Hola مرحبا 123"] {
            let layout = system.layout_text(content, &style14, None);
            assert!(layout.width() > 0.0, "'{content}' mide > 0");
            assert!(layout.height() > 0.0);
            let glyphs: usize = layout
                .scene_spans([0.0, 0.0], [1.0; 4])
                .iter()
                .map(|span| span.glyphs.len())
                .sum();
            assert!(glyphs > 0, "'{content}' produce glifos");
        }
    }

    // ------------------------------------------------------------------
    // 13. El glifo de un emoji rasteriza SIN pánico y con densidad coherente
    //     a su `kind` (1 B/px máscara, 4 B/px color); el llamador usa el
    //     glifo vacío si no hay outline ni bitmap de color.
    // ------------------------------------------------------------------
    #[test]
    fn emoji_glyph_rasterization_is_coherent() {
        let mut system = text_system();
        let layout = system.layout_text("👍", &style(32.0), None);
        let span = &layout.scene_spans([0.0, 0.0], [1.0; 4])[0];
        let glyph = span.glyphs[0];
        match system.rasterize_glyph(&span.font, glyph.id, 32.0, &span.coords) {
            None => {} // sin outline ni color: el atlas usará GlyphBitmap::empty.
            Some(bitmap) => {
                assert!(bitmap.width > 0 && bitmap.height > 0);
                let bytes_per_pixel = match bitmap.kind {
                    GlyphKind::Mask => 1,
                    GlyphKind::Color => 4,
                };
                assert_eq!(
                    bitmap.data.len(),
                    (bitmap.width * bitmap.height * bytes_per_pixel) as usize,
                    "datos densos según el kind"
                );
            }
        }
    }

    /// 'a' (outline) debe producir una máscara, no un bitmap de color.
    #[test]
    fn letter_a_rasterizes_as_mask() {
        let mut system = text_system();
        let layout = system.layout_text("a", &style(16.0), None);
        let span = &layout.scene_spans([0.0, 0.0], [1.0; 4])[0];
        let glyph = span.glyphs[0];
        let bitmap = system
            .rasterize_glyph(&span.font, glyph.id, 16.0, &span.coords)
            .expect("'a' tiene outline");
        assert_eq!(bitmap.kind, GlyphKind::Mask);
        assert_eq!(
            bitmap.data.len(),
            (bitmap.width * bitmap.height) as usize,
            "máscara alpha 8-bit"
        );
    }

    /// En macOS, 😀 (Apple Color Emoji, sbix) debe salir como `Color` RGBA con
    /// alfa en los bordes y tinta en el centro.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_emoji_rasterizes_as_color_rgba() {
        let mut system = text_system();
        let layout = system.layout_text("😀", &style(32.0), None);
        let span = &layout.scene_spans([0.0, 0.0], [1.0; 4])[0];
        let glyph = span.glyphs[0];
        let bitmap = system
            .rasterize_glyph(&span.font, glyph.id, 32.0, &span.coords)
            .expect("😀 debe tener bitmap de color en Apple Color Emoji");
        assert_eq!(bitmap.kind, GlyphKind::Color);
        assert!(bitmap.width > 0 && bitmap.height > 0);
        assert_eq!(
            bitmap.data.len(),
            (bitmap.width * bitmap.height * 4) as usize,
            "RGBA denso (4 B/px)"
        );
        let alphas: Vec<u8> = bitmap
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[3])
            .collect();
        let center = ((bitmap.height / 2) * bitmap.width + bitmap.width / 2) as usize;
        assert!(alphas[center] > 0, "el centro del emoji tiene tinta");
        assert!(
            alphas.iter().any(|&a| a > 0 && a < 255),
            "hay bordes con alfa parcial"
        );
    }

    // ------------------------------------------------------------------
    // 13b. Matemática de conversión sRGB ↔ lineal y normalización de color:
    //      opaco, alfa 0, alfa 0.5 premult lineal, COLR premult→recto→premult
    //      lineal ida y vuelta y ausencia de doble premultiplicación.
    // ------------------------------------------------------------------
    #[test]
    fn srgb_linear_roundtrip_is_stable() {
        for value in [0.0f32, 0.02, 0.214_041, 0.5, 0.9, 1.0] {
            let roundtrip = linear_to_srgb(srgb_to_linear(value));
            assert!(
                (roundtrip - value).abs() < 1e-5,
                "ida y vuelta sRGB falló en {value}: {roundtrip}"
            );
        }
        assert!(srgb_to_linear(0.0).abs() < f32::EPSILON);
        assert!((srgb_to_linear(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn normalize_color_opaque_is_premultiplied_linear() {
        // Alpha 1: premultiplicar no cambia el canal; el resultado debe ser
        // la codificación sRGB del valor LINEAL.
        let mut data = vec![128, 64, 255, 255];
        normalize_color(&mut data, false);
        assert_eq!(data[3], 255, "alpha intacto");
        for (channel, &stored) in data[..3].iter().enumerate() {
            let original = [128.0, 64.0, 255.0][channel] / 255.0;
            let expected = (linear_to_srgb(srgb_to_linear(original)) * 255.0).round() as u8;
            assert_eq!(stored, expected, "canal {channel}");
        }
    }

    #[test]
    fn normalize_color_zero_alpha_is_transparent_black() {
        let mut data = vec![200, 100, 50, 0];
        normalize_color(&mut data, false);
        assert_eq!(&data[..3], &[0, 0, 0], "alfa 0 ⇒ rgb 0");
        assert_eq!(data[3], 0, "alpha intacto");
    }

    #[test]
    fn normalize_color_half_alpha_premultiplies_linear_once() {
        let mut data = vec![128, 128, 128, 128];
        normalize_color(&mut data, false);
        let expected =
            (linear_to_srgb(srgb_to_linear(128.0 / 255.0) * (128.0 / 255.0)) * 255.0).round() as u8;
        assert_eq!(data[0], expected, "lin = srgb_to_linear(c) · a");
        assert_eq!(data[3], 128, "alpha sin tocar");
    }

    #[test]
    fn normalize_color_colr_premultiplied_roundtrips_without_double_premultiply() {
        // COLR: (0.5 recto, alpha 0.5) llega premultiplicado en sRGB ≈ 0.25.
        let premultiplied_srgb = 64u8; // ≈ 0.25 en byte (0.5 · alpha 0.5)
        let mut data = vec![
            premultiplied_srgb,
            premultiplied_srgb,
            premultiplied_srgb,
            128,
        ];
        normalize_color(&mut data, true);
        let stored = data[0];
        let stored_linear = srgb_to_linear(stored as f32 / 255.0);
        let straight_srgb = linear_to_srgb((stored_linear / (128.0 / 255.0)).min(1.0));
        let roundtrip_premultiplied = straight_srgb * (128.0 / 255.0) * 255.0;
        assert!(
            (roundtrip_premultiplied - premultiplied_srgb as f32).abs() <= 2.0,
            "COLR premult → recto → premult lineal ida y vuelta: {} vs {}",
            roundtrip_premultiplied,
            premultiplied_srgb
        );
        // Si se hubiera premultiplicado dos veces, el valor lineal almacenado
        // sería aproximadamente la mitad (alpha² en vez de alpha).
        let expected_once = srgb_to_linear(0.5) * 0.5;
        assert!(
            (stored_linear - expected_once).abs() < 0.01,
            "una sola premultiplicación: {} vs {}",
            stored_linear,
            expected_once
        );
    }

    // ------------------------------------------------------------------
    // 14. La tabla de identidad swash `(blob_id, index) → (offset, key)`
    //     crea UNA entrada por fuente y la reutiliza: rasterizar el mismo
    //     glifo dos veces (o a otro ppem) NO añade identidades y da el
    //     MISMO bitmap (cache del ScaleContext estable).
    // ------------------------------------------------------------------
    #[test]
    fn swash_font_identity_is_cached_and_rasterization_is_stable() {
        let mut system = text_system();
        let layout = system.layout_text("Ñandú", &style(18.0), None);
        let span = &layout.scene_spans([0.0, 0.0], [1.0; 4])[0];
        let glyph = span.glyphs[0];

        let first = system.rasterize_glyph(&span.font, glyph.id, 18.0, &span.coords);
        assert!(first.is_some(), "'Ñ' tiene outline");
        let entries_after_first = system.swash_fonts.len();
        assert_eq!(entries_after_first, 1, "UNA identidad para esta fuente");

        // Repetir la rasterización: mismo bitmap, CERO identidades nuevas.
        let second = system.rasterize_glyph(&span.font, glyph.id, 18.0, &span.coords);
        assert_eq!(first, second, "mismo glifo + fuente + ppem → mismo bitmap");
        assert_eq!(system.swash_fonts.len(), entries_after_first);

        // Otro ppem: MISMOS (offset, cache key) — el ppem es parte de la
        // clave del ATLAS, no de la identidad de la fuente.
        let _ = system.rasterize_glyph(&span.font, glyph.id, 24.0, &span.coords);
        assert_eq!(system.swash_fonts.len(), entries_after_first);
    }

    // ------------------------------------------------------------------
    // 15. Métricas de caret/selección single-line: bordes monótonos, round-
    //     trip click↔caret, clamp a la derecha y ancho de selección. Con
    //     fuente del sistema se usan tolerancias y aserciones relacionales.
    // ------------------------------------------------------------------
    #[test]
    fn caret_and_selection_metrics_are_coherent() {
        let mut system = text_system();
        let text = "Hola ñandú";
        let layout = system.layout_text(text, &style(16.0), None);

        let char_count = text.chars().count();
        assert_eq!(layout.char_count(), char_count, "la ñ cuenta 1 char");
        assert!(
            (layout.caret_x(0) - 0.0).abs() <= 0.5,
            "caret al inicio en x≈0: {}",
            layout.caret_x(0)
        );
        assert!(
            (layout.caret_x(char_count) - layout.width()).abs() <= 0.5,
            "caret al final == width: {} vs {}",
            layout.caret_x(char_count),
            layout.width()
        );

        // Monotonía no decreciente en TODOS los índices.
        let mut previous = layout.caret_x(0);
        for n in 1..=char_count {
            let x = layout.caret_x(n);
            assert!(
                x >= previous - 0.5,
                "caret_x({n}) = {x} retrocede respecto a {previous}"
            );
            previous = x;
        }

        // Round-trip click ↔ caret en todos los bordes.
        for n in 0..=char_count {
            assert_eq!(
                layout.index_at_x(layout.caret_x(n)),
                n,
                "index_at_x(caret_x({n})) debe devolver {n}"
            );
        }
        assert_eq!(
            layout.index_at_x(layout.width() + 1000.0),
            char_count,
            "click a la derecha del último glifo → char_count"
        );

        // Selección: ancho = diferencia de carets; rango vacío → 0.
        let (sel_x, sel_w) = layout.selection_span(1, 4);
        assert!((sel_x - layout.caret_x(1)).abs() <= 1.0e-4);
        assert!(
            (sel_w - (layout.caret_x(4) - layout.caret_x(1))).abs() <= 1.0e-4,
            "ancho de selección = caret_x(4) - caret_x(1)"
        );
        let (_, empty_w) = layout.selection_span(2, 2);
        assert_eq!(empty_w, 0.0, "rango vacío sin ancho");
    }

    // ------------------------------------------------------------------
    // 16. Cache de spans (E3.5): supervivencia entre llamadas con el MISMO
    //     fingerprint (texto + estilo + corte de líneas) — el segundo
    //     `scene_spans` se sirve de la plantilla y produce EXACTAMENTE los
    //     mismos spans que una recomputación, con origen/color re-aplicados.
    // ------------------------------------------------------------------
    #[test]
    fn span_cache_survives_between_calls_and_matches_fresh_computation() {
        let mut system = text_system();
        let text = "cache de spans que sobrevive entre builds con el mismo fingerprint";
        let layout = system.layout_text(text, &style(15.0), Some(300.0));

        let first = layout.scene_spans([10.0, 20.0], [0.1, 0.2, 0.3, 1.0]);
        assert!(!first.is_empty());
        assert_eq!(layout.span_cache_hits(), 0, "primera llamada: miss");

        // Segunda llamada (mismo layout, mismo fingerprint): HIT, y el
        // resultado debe ser IDÉNTICO al camino completo.
        let second = layout.scene_spans([10.0, 20.0], [0.1, 0.2, 0.3, 1.0]);
        assert_eq!(second, first, "hit == recompute exacto");
        assert!(layout.span_cache_hits() >= 1, "la segunda llamada fue hit");

        // Origen y color cambian POR LLAMADA (el scroll los mueve): el hit
        // debe re-aplicarlos, jamás servir los de la llamada anterior.
        let moved = layout.scene_spans([500.0, 700.0], [1.0, 0.0, 0.0, 1.0]);
        for span in &moved {
            assert_eq!(span.origin, [500.0, 700.0], "origin re-aplicado en el hit");
            assert_eq!(
                span.color,
                [1.0, 0.0, 0.0, 1.0],
                "color re-aplicado en el hit"
            );
            for glyph in &span.glyphs {
                assert!(
                    glyph.x.abs() < 1.0e4 && glyph.y.abs() < 1.0e4,
                    "glifos RELATIVOS al origen (la posición vive en origin)"
                );
            }
        }

        // Equivalencia dura: un layout FRESCO (mismo texto/estilo/corte,
        // re-shapeado) produce los mismos spans que el cacheado.
        let fresh = system.layout_text(text, &style(15.0), Some(300.0));
        assert_eq!(
            fresh.scene_spans([10.0, 20.0], [0.1, 0.2, 0.3, 1.0]),
            first,
            "plantilla cacheada == shaping fresco del mismo contenido"
        );
    }

    // ------------------------------------------------------------------
    // 17. Invalidación de la cache de spans por `rebreak`: el re-corte
    //     mueve glifos entre líneas, así que tras un `rebreak` los spans
    //     deben reflejar el NUEVO corte (no la plantilla vieja).
    // ------------------------------------------------------------------
    #[test]
    fn span_cache_is_invalidated_by_rebreak() {
        let mut system = text_system();
        let text = "texto que se corta en varias líneas estrechas y luego vuelve a una sola";
        let mut layout = system.layout_text(text, &style(14.0), Some(80.0));
        assert!(layout.line_count() > 1, "setup: corte estrecho multi-línea");

        let narrow = layout.scene_spans([0.0, 0.0], [1.0; 4]);
        assert!(!narrow.is_empty());
        assert_eq!(layout.span_cache_hits(), 0, "primera llamada: miss");

        // Re-corte a una sola línea: el hit ANTERIOR no puede sobrevivir.
        layout.rebreak(Some(4000.0));
        assert_eq!(layout.line_count(), 1);
        let wide = layout.scene_spans([0.0, 0.0], [1.0; 4]);
        assert_eq!(
            wide,
            system
                .layout_text(text, &style(14.0), Some(4000.0))
                .scene_spans([0.0, 0.0], [1.0; 4]),
            "tras rebreak, spans == shaping fresco del NUEVO corte (plantilla invalidada)"
        );
        assert_ne!(
            wide, narrow,
            "el re-corte realmente cambió los spans (setup del invalidatorio)"
        );

        // Un baselines-distinto por línea en el corte amplio: la plantilla
        // vieja (multi-línea) habría roto esta aserción.
        let mut baselines: Vec<f32> = wide
            .iter()
            .flat_map(|span| span.glyphs.iter().map(|glyph| glyph.y))
            .collect();
        baselines.sort_by(|a, b| a.partial_cmp(b).expect("baselines finitas"));
        baselines.dedup_by(|a, b| (*a - *b).abs() <= 0.5);
        assert_eq!(baselines.len(), 1, "una sola línea tras el rebreak");
    }

    // ------------------------------------------------------------------
    // 18. La cache de spans es POR LAYOUT (por fingerprint): un layout
    //     nuevo (otro texto) arranca con hits 0 y su propia plantilla —
    //     el cambio de texto NO puede contaminar la cache del anterior.
    // ------------------------------------------------------------------
    #[test]
    fn span_cache_is_per_layout_and_not_polluted_by_other_text() {
        let mut system = text_system();
        let a = system.layout_text("primero", &style(16.0), None);
        let b = system.layout_text("segundo con más contenido", &style(16.0), None);

        let spans_a = a.scene_spans([1.0, 2.0], [0.5; 4]);
        let spans_b = b.scene_spans([1.0, 2.0], [0.5; 4]);
        assert_ne!(spans_a, spans_b, "textos distintos → spans distintos");
        assert_eq!(
            b.span_cache_hits(),
            0,
            "cada layout tiene su propia cache (sin contaminación cruzada)"
        );
        // Y el layout `a` sigue sirviendo SU contenido tras los hits de `b`.
        assert_eq!(
            a.scene_spans([1.0, 2.0], [0.5; 4]),
            spans_a,
            "la cache de `a` intacta tras usar `b`"
        );
        assert!(a.span_cache_hits() >= 1);
    }

    // ------------------------------------------------------------------
    // 19. Hard newline: parley produce DOS líneas visuales (`\n` incluido en
    //     el rango de la primera), el caret de la segunda línea queda debajo
    //     y el hit-test de un punto de la segunda devuelve su char de inicio.
    // ------------------------------------------------------------------
    #[test]
    fn hard_newline_has_two_visual_lines_and_second_line_hit() {
        let mut system = text_system();
        let layout = system.layout_text("a\nb", &style(16.0), None);
        assert_eq!(layout.line_count(), 2, "un hard newline = dos líneas");
        assert_eq!(layout.char_count(), 3);

        let first = layout.line_bounds(0).expect("línea 0");
        let second = layout.line_bounds(1).expect("línea 1");
        assert_eq!(first.start_char, 0);
        assert!(first.hard_break, "la línea 0 termina en salto explícito");
        assert_eq!(
            first.end_char, 2,
            "el rango de la línea incluye el '\\n' (char 1)"
        );
        assert_eq!(second.start_char, 2, "la 'b' empieza en el char 2");
        assert_eq!(second.end_char, 3);
        assert!(!second.hard_break, "la última línea no termina en salto");
        assert!(
            second.rect.y > first.rect.y,
            "la segunda línea está debajo: {} vs {}",
            second.rect.y,
            first.rect.y
        );
        assert!(second.rect.height > 0.0 && first.rect.height > 0.0);

        let caret_first = layout.caret_rect(0);
        let caret_newline = layout.caret_rect(1);
        let caret_second = layout.caret_rect(2);
        assert!(
            (caret_newline.y - first.rect.y).abs() <= 0.5,
            "el caret antes del '\\n' sigue en la primera línea"
        );
        assert!(
            caret_second.y >= second.rect.y - 0.5
                && caret_second.y < second.rect.y + second.rect.height + 0.5,
            "el caret de 'b' se PINTA en la segunda línea"
        );
        assert!(caret_second.y > caret_first.y);
        assert_eq!(layout.caret_point(2), [caret_second.x, caret_second.y]);

        let y = second.rect.y + second.rect.height * 0.5;
        assert_eq!(
            layout.index_at_point(0.0, y),
            2,
            "click al inicio de la segunda línea → 'b'"
        );
        assert_eq!(layout.line_of_char(1), Some(0), "el '\\n' es de la línea 0");
        assert_eq!(layout.line_of_char(2), Some(1));
        assert_eq!(layout.line_of_char(usize::MAX), Some(1), "clamp al final");
    }

    // ------------------------------------------------------------------
    // 20. Wrap + rebreak: las líneas visuales tienen rangos contiguos y `y`
    //     creciente; el hit-test al inicio de cada línea devuelve su char de
    //     inicio, y un rebreak recalcula la geometría de forma coherente.
    // ------------------------------------------------------------------
    #[test]
    fn wrapped_lines_and_rebreak_have_coherent_geometry() {
        let mut system = text_system();
        let text = "texto que envuelve en varias líneas con un ancho bastante estrecho";
        let mut layout = system.layout_text(text, &style(14.0), Some(80.0));
        let line_count = layout.line_count();
        assert!(line_count > 1, "el ancho estrecho envuelve");
        assert_eq!(layout.char_count(), text.chars().count());

        let mut previous_start = None;
        let mut previous_y = f32::NEG_INFINITY;
        for index in 0..line_count {
            let bounds = layout.line_bounds(index).expect("línea del wrap");
            if let Some(previous_start) = previous_start {
                assert_eq!(
                    bounds.start_char, previous_start,
                    "los rangos de líneas son contiguos (sin huecos)"
                );
            }
            assert!(bounds.rect.y > previous_y, "y crece por línea visual");
            previous_y = bounds.rect.y;
            previous_start = Some(bounds.end_char);

            let y = bounds.rect.y + bounds.rect.height * 0.5;
            assert_eq!(
                layout.index_at_point(0.0, y),
                bounds.start_char,
                "click al inicio de la línea {index} → su primer char"
            );
            assert_eq!(layout.line_of_char(bounds.start_char), Some(index));
        }
        assert_eq!(previous_start, Some(layout.char_count()));

        // Rebreak a una sola línea: la geometría multilínea refleja el NUEVO
        // corte (no una plantilla vieja).
        layout.rebreak(Some(4000.0));
        assert_eq!(layout.line_count(), 1);
        let one = layout.line_bounds(0).expect("una línea");
        assert_eq!(one.start_char, 0);
        assert_eq!(one.end_char, layout.char_count());
        assert!(layout.caret_rect(layout.char_count()).y >= one.rect.y);

        // Vuelta al ancho estrecho: mismo número de líneas y hit coherente.
        layout.rebreak(Some(80.0));
        assert_eq!(layout.line_count(), line_count);
        let last = layout
            .line_bounds(line_count - 1)
            .expect("última línea tras rebreak");
        let y = last.rect.y + last.rect.height * 0.5;
        assert_eq!(layout.index_at_point(0.0, y), last.start_char);
    }

    // ------------------------------------------------------------------
    // 20b. Frontera de WRAP: el índice compartido es el INICIO de la línea
    //      siguiente y caret PINTADO, hit y `line_of_char` acuerdan esa misma
    //      línea (afinidad Downstream determinista).
    // ------------------------------------------------------------------
    #[test]
    fn wrap_boundary_caret_hit_and_line_agree() {
        let mut system = text_system();
        let text = "texto que envuelve en varias líneas con un ancho bastante estrecho";
        let layout = system.layout_text(text, &style(14.0), Some(80.0));
        let line_count = layout.line_count();
        assert!(line_count >= 2, "el ancho estrecho envuelve");

        for index in 0..line_count - 1 {
            let line = layout.line_bounds(index).expect("línea del wrap");
            if line.hard_break {
                continue; // el fixture es sólo wrap blando
            }
            let next = layout.line_bounds(index + 1).expect("línea siguiente");
            assert_eq!(
                line.end_char, next.start_char,
                "el fin de una línea con wrap ES el inicio de la siguiente"
            );

            let boundary = line.end_char;
            assert_eq!(
                layout.line_of_char(boundary),
                Some(index + 1),
                "la frontera pertenece a la línea siguiente"
            );

            let caret = layout.caret_rect(boundary);
            assert!(
                (caret.x - next.rect.x).abs() <= 0.5,
                "Carets en el inicio de la línea: {} vs {}",
                caret.x,
                next.rect.x
            );
            assert!(
                caret.y >= next.rect.y - 0.5 && caret.y < next.rect.y + next.rect.height + 0.5,
                "El caret de la frontera se PINTA en la línea siguiente, no deja la anterior"
            );

            let y = next.rect.y + next.rect.height * 0.5;
            assert_eq!(
                layout.index_at_point(caret.x, y),
                boundary,
                "Hit en el inicio de la línea siguiente → la misma frontera"
            );
        }
    }

    // ------------------------------------------------------------------
    // 20c. Afinidad explícita: el MISMO índice de frontera se pinta en la
    //      línea anterior (Upstream) o siguiente (Downstream); el hit deriva
    //      la afinidad del lado del clúster.
    // ------------------------------------------------------------------
    #[test]
    fn explicit_affinity_distinguishes_wrap_boundary() {
        let mut system = text_system();
        let text = "texto que envuelve en varias líneas con un ancho bastante estrecho";
        let layout = system.layout_text(text, &style(14.0), Some(80.0));
        assert!(layout.line_count() >= 2);
        let line0 = layout.line_bounds(0).expect("línea 0");
        let line1 = layout.line_bounds(1).expect("línea 1");
        assert!(!line0.hard_break, "fixture: wrap blando");
        assert_eq!(line0.end_char, line1.start_char);
        let boundary = line0.end_char;

        assert_eq!(layout.line_of_char(boundary), Some(1));
        assert_eq!(
            layout.default_caret_affinity(boundary),
            CaretAffinity::Downstream
        );
        assert_eq!(
            layout.line_at_cursor(boundary, CaretAffinity::Upstream),
            Some(0),
            "Upstream pertenece a la línea anterior"
        );
        assert_eq!(
            layout.line_at_cursor(boundary, CaretAffinity::Downstream),
            Some(1),
            "Downstream pertenece a la línea siguiente"
        );

        let up = layout.caret_rect_with_affinity(boundary, CaretAffinity::Upstream);
        let down = layout.caret_rect_with_affinity(boundary, CaretAffinity::Downstream);
        assert!(
            up.y >= line0.rect.y - 0.5 && up.y < line0.rect.y + line0.rect.height + 0.5,
            "Upstream pinta en la línea 0"
        );
        assert!(
            down.y >= line1.rect.y - 0.5 && down.y < line1.rect.y + line1.rect.height + 0.5,
            "Downstream pinta en la línea 1"
        );
        assert!(up.y < down.y);

        // Click en la mitad derecha del último glifo de la línea 0 → el
        // índice frontera con afinidad Upstream (fin de ESA línea).
        let y0 = line0.rect.y + line0.rect.height * 0.5;
        let (hit_end, aff_end) =
            layout.index_at_point_with_affinity(line0.rect.x + line0.rect.width - 0.2, y0);
        assert_eq!(hit_end, boundary);
        assert_eq!(aff_end, CaretAffinity::Upstream);

        // Click al inicio de la línea 1 → mismo índice, Downstream.
        let y1 = line1.rect.y + line1.rect.height * 0.5;
        let (hit_start, aff_start) = layout.index_at_point_with_affinity(line1.rect.x + 0.2, y1);
        assert_eq!(hit_start, boundary);
        assert_eq!(aff_start, CaretAffinity::Downstream);
    }

    #[test]
    fn explicit_affinity_hard_newline_and_unicode() {
        let mut system = text_system();
        let layout = system.layout_text("añ\n👍🏻", &style(16.0), None);
        assert_eq!(layout.line_count(), 2);
        let line0 = layout.line_bounds(0).expect("línea 0");
        let line1 = layout.line_bounds(1).expect("línea 1");
        assert!(line0.hard_break);
        let newline_char = line0.end_char - 1;
        assert_eq!(
            layout.line_at_cursor(newline_char, CaretAffinity::Upstream),
            Some(0)
        );
        let caret = layout.caret_rect_with_affinity(newline_char, CaretAffinity::Upstream);
        assert!(caret.y >= line0.rect.y - 0.5);
        assert!(caret.y < line0.rect.y + line0.rect.height + 0.5);
        assert_eq!(
            layout.line_at_cursor(line1.start_char, CaretAffinity::Downstream),
            Some(1)
        );
        assert_eq!(
            layout.line_at_cursor(line1.start_char, CaretAffinity::Upstream),
            Some(1),
            "en hard newline el inicio de línea 1 no es fin de la línea 0"
        );
    }

    // ------------------------------------------------------------------
    // 21. Selección multilínea: un rect por línea visual, `y` creciente, y
    //     un rango colapsado no produce rects.
    // ------------------------------------------------------------------
    #[test]
    fn multiline_selection_produces_one_rect_per_visual_line() {
        let mut system = text_system();
        let layout = system.layout_text("aa\nbb\ncc", &style(16.0), None);
        assert_eq!(layout.line_count(), 3);
        assert_eq!(layout.char_count(), 8);

        let rects = layout.selection_rects(0, 8);
        assert!(
            rects.len() >= 3,
            "la selección cruza 3 líneas y debe emitir al menos 3 rects (obtuve {})",
            rects.len()
        );
        let mut previous_y = f32::NEG_INFINITY;
        for rect in &rects {
            assert!(rect.width > 0.0 && rect.height > 0.0);
            assert!(rect.y > previous_y, "rects ordenados por línea visual");
            previous_y = rect.y;
        }
        assert!(layout.selection_rects(4, 4).is_empty());
        assert!(
            layout.selection_rects(2, 2).is_empty(),
            "un rango colapsado no pinta selección"
        );

        // Rango invertido se ordena, no se descarta.
        let reversed = layout.selection_rects(8, 0);
        assert_eq!(reversed.len(), rects.len());
    }

    // ------------------------------------------------------------------
    // 22. Multilínea + Unicode: grafemas multichar no rompen el clamp, el
    //     segundo renglón se hit-testea y las coordenadas no finitas son 0.
    // ------------------------------------------------------------------
    #[test]
    fn multiline_unicode_geometry_clamps_and_handles_nan() {
        let mut system = text_system();
        let layout = system.layout_text("añ\n👍🏻", &style(16.0), None);
        assert_eq!(layout.line_count(), 2);
        assert_eq!(layout.char_count(), 5, "a, ñ, \\n, emoji y modificador");

        let second = layout.line_bounds(1).expect("segunda línea");
        assert_eq!(second.start_char, 3, "el emoji empieza tras el '\\n'");
        assert_eq!(second.end_char, 5);

        let caret = layout.caret_rect(usize::MAX);
        assert!(caret.x.is_finite() && caret.y.is_finite());
        assert!(caret.y >= second.rect.y - 0.5, "clamp al final del texto");

        let y = second.rect.y + second.rect.height * 0.5;
        assert_eq!(layout.index_at_point(-10_000.0, y), 3);
        assert_eq!(layout.index_at_point(f32::NAN, f32::NAN), 0);
        assert_eq!(layout.line_of_char(2), Some(0), "el '\\n' cierra línea 0");
    }

    // ------------------------------------------------------------------
    // 23. Layout vacío: sin líneas, sin caret, sin selección y hit 0. Las
    //     APIs multilínea no inventan geometría.
    // ------------------------------------------------------------------
    #[test]
    fn empty_layout_multiline_geometry_is_empty() {
        let mut system = text_system();
        let mut layout = system.layout_text("", &style(16.0), Some(100.0));
        assert_eq!(layout.line_count(), 0);
        layout.rebreak(Some(10.0));
        assert_eq!(
            layout.line_count(),
            0,
            "re-break de un layout vacío sigue midiendo 0×0"
        );
        assert_eq!(layout.line_of_char(0), None);
        assert_eq!(layout.line_bounds(0), None);
        assert!(layout.selection_rects(0, 0).is_empty());
        assert_eq!(layout.caret_rect(0), TextRect::default());
        assert_eq!(layout.caret_point(0), [0.0, 0.0]);
        assert_eq!(layout.index_at_point(50.0, 50.0), 0);
    }

    // ------------------------------------------------------------------
    // 24. Estado de fuentes compartido: un segundo `TextSystem::new`
    //     reutiliza el MISMO `OnceLock` (sin re-escanear) y ve las mismas
    //     familias. Sin umbrales de tiempo: se compara el estado compartido
    //     y el conteo de familias.
    // ------------------------------------------------------------------
    #[test]
    fn text_systems_share_the_same_font_scan() {
        let mut first = TextSystem::new();
        let families = first.system_family_count();
        assert!(families >= 1, "debe haber familias del sistema");
        let shared_first = std::ptr::from_ref(shared_fonts());

        let mut second = TextSystem::new();
        assert_eq!(
            second.system_family_count(),
            families,
            "el segundo TextSystem ve las MISMAS familias (clon del store)"
        );
        assert!(
            std::ptr::eq(shared_first, shared_fonts()),
            "el OnceLock compartido no se recrea entre instancias"
        );
    }

    // ------------------------------------------------------------------
    // 25. Diagnóstico `.notdef`: un carácter sin cobertura en TODAS las
    //     fuentes cuenta como glifo faltante, sin pánico, y suma al total
    //     global. U+10FFFD es un privado del plano 16 sin fuente esperada.
    // ------------------------------------------------------------------
    #[test]
    fn missing_glyphs_counts_uncovered_private_use_char() {
        let mut system = text_system();
        let before = text_diagnostics().missing_glyphs_total;
        let layout = system.layout_text("\u{10FFFD}", &style(16.0), None);
        assert!(
            layout.missing_glyphs() >= 1,
            "U+10FFFD no debe tener cobertura: missing = {}",
            layout.missing_glyphs()
        );
        assert!(
            text_diagnostics().missing_glyphs_total > before,
            "el total global acumula los glifos faltantes"
        );
    }

    // ------------------------------------------------------------------
    // 26. `register_font_data` registra en la colección compartida y sube
    //     `font_generation` (los bytes salen de una fuente del sistema ya
    //     resuelta: no depende del filesystem ni de una ruta concreta).
    // ------------------------------------------------------------------
    #[test]
    fn register_font_data_bumps_font_generation() {
        let mut system = text_system();
        let layout = system.layout_text("A", &style(16.0), None);
        let span = layout
            .scene_spans([0.0, 0.0], [1.0; 4])
            .into_iter()
            .next()
            .expect("'A' produce un span");
        let bytes = span.font.data.data.data().to_vec();
        let before = font_generation();
        let families = system.register_font_data(bytes);
        assert!(
            families >= 1,
            "los bytes de una fuente registran familia(s)"
        );
        assert!(
            font_generation() > before,
            "registrar fuentes sube la generación global"
        );
    }

    fn all_glyphs(layout: &TextLayout) -> Vec<SceneGlyph> {
        layout
            .scene_spans([0.0, 0.0], [1.0; 4])
            .into_iter()
            .flat_map(|span| span.glyphs)
            .collect()
    }

    fn first_font_key(layout: &TextLayout) -> u64 {
        layout
            .scene_spans([0.0, 0.0], [1.0; 4])
            .first()
            .expect("layout con al menos un run")
            .font
            .key()
    }

    fn distinct_font_keys(layout: &TextLayout) -> Vec<u64> {
        let mut keys: Vec<u64> = layout
            .scene_spans([0.0, 0.0], [1.0; 4])
            .iter()
            .map(|span| span.font.key())
            .collect();
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    // ------------------------------------------------------------------
    // 27. Fallback de símbolos macOS: `⌕` (U+2315) resuelve por Apple
    //     Symbols, sin `.notdef`.
    // ------------------------------------------------------------------
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_symbol_fallback_covers_telephone_recorder() {
        let mut system = text_system();
        let layout = system.layout_text("\u{2315}", &style(16.0), None);
        let glyphs = all_glyphs(&layout);
        assert_eq!(glyphs.len(), 1, "'⌕' produce un glifo");
        assert_ne!(glyphs[0].id, 0, "Apple Symbols cubre '⌕' (sin .notdef)");
        assert_eq!(layout.missing_glyphs(), 0);
    }

    // ------------------------------------------------------------------
    // 28. Texto latino + emoji: al menos 2 runs con fuentes distintas; la
    //     lista de fallback no colapsa todo a una única familia.
    // ------------------------------------------------------------------
    #[cfg(target_os = "macos")]
    #[test]
    fn mixed_latin_and_emoji_use_distinct_fonts() {
        let mut system = text_system();
        let layout = system.layout_text("Hola \u{1F600}", &style(16.0), None);
        let keys = distinct_font_keys(&layout);
        assert!(
            keys.len() >= 2,
            "latino y emoji deben usar ≥2 fuentes distintas: {keys:?}"
        );
        assert_eq!(layout.missing_glyphs(), 0);
    }

    // ------------------------------------------------------------------
    // 29. Selectores de variación: U+2665 + VS15 (♥︎) sigue en presentación
    //     de texto (fuente NO emoji); U+2665 + VS16 (❤️) usa la fuente de
    //     emoji (la misma que 😀).
    // ------------------------------------------------------------------
    #[cfg(target_os = "macos")]
    #[test]
    fn variation_selectors_preserve_text_and_emoji_presentation() {
        let mut system = text_system();
        let text_presentation = system.layout_text("\u{2665}\u{FE0E}", &style(16.0), None);
        // Limitación de parley 0.12 (preexistente, también con familia única):
        // si la fuente primaria cubre la base, VS16 NO fuerza la fuente de
        // emoji (`♥️` U+2665+FE0F queda en la fuente de texto). Por eso la
        // presentación emoji se verifica con U+2764+FE0F (❤️) y U+263A+FE0F.
        let emoji_presentation = system.layout_text("\u{2764}\u{FE0F}", &style(16.0), None);
        let smiley_presentation = system.layout_text("\u{263A}\u{FE0F}", &style(16.0), None);
        let emoji_reference = system.layout_text("\u{1F600}", &style(16.0), None);

        let text_key = first_font_key(&text_presentation);
        let emoji_key = first_font_key(&emoji_presentation);
        let reference_key = first_font_key(&emoji_reference);
        assert_ne!(
            text_key, emoji_key,
            "VS15 (texto) y VS16 (emoji) resuelven fuentes distintas"
        );
        assert_eq!(
            emoji_key, reference_key,
            "❤️ usa la misma fuente de emoji que 😀"
        );
        assert_eq!(
            first_font_key(&smiley_presentation),
            reference_key,
            "☺️ (VS16) usa la fuente de emoji, no la de símbolos"
        );
        assert_eq!(text_presentation.missing_glyphs(), 0);
        assert_eq!(emoji_presentation.missing_glyphs(), 0);
    }

    // ------------------------------------------------------------------
    // 30. Secuencias emoji (ZWJ, modificador de tono, bandera e keycap):
    //     UNA ligadura = 1 glifo, sin `.notdef`, y el fallback por
    //     escritura de fontique sigue operando dentro de la lista.
    // ------------------------------------------------------------------
    #[cfg(target_os = "macos")]
    #[test]
    fn emoji_sequences_shape_to_a_single_glyph() {
        let mut system = text_system();
        for content in [
            "\u{1F468}\u{200D}\u{1F4BB}", // 👨‍💻
            "\u{1F44D}\u{1F3FD}",         // 👍🏽
            "\u{1F1E6}\u{1F1F7}",         // 🇦🇷
            "1\u{FE0F}\u{20E3}",          // 1️⃣
        ] {
            let layout = system.layout_text(content, &style(16.0), None);
            let glyphs = all_glyphs(&layout);
            assert_eq!(
                glyphs.len(),
                1,
                "'{content}' debe shapear a 1 glifo; obtuve {}",
                glyphs.len()
            );
            assert_ne!(glyphs[0].id, 0, "'{content}' no debe ser .notdef");
            assert_eq!(layout.missing_glyphs(), 0);
        }
    }

    // ------------------------------------------------------------------
    // 31. `emoji_raster_support`: clasificación pura desde el directorio de
    //     tablas OpenType (bytes sintéticos, sin depender de fuentes del
    //     sistema). CBDT/sbix ⇒ Bitmap (tiene prioridad); COLR v0 ⇒ ColorV0;
    //     COLR v1 sin bitmap ⇒ ColorV1Only; sin tablas de color ⇒ None.
    // ------------------------------------------------------------------
    /// Construye un sfnt mínimo: offset table + un table record por entrada y
    /// los datos de cada tabla con offsets válidos (sin checksums reales).
    fn synthetic_sfnt(tables: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let num_tables = tables.len() as u16;
        let records_len = 16usize * tables.len();
        let mut offset = (12 + records_len) as u32;
        let mut records = Vec::with_capacity(tables.len());
        for (tag, bytes) in tables {
            records.push((*tag, offset, bytes.len() as u32));
            offset += bytes.len() as u32;
        }

        let mut data = Vec::with_capacity(offset as usize);
        data.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // sfntVersion
        data.extend_from_slice(&num_tables.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes()); // searchRange
        data.extend_from_slice(&0u16.to_be_bytes()); // entrySelector
        data.extend_from_slice(&0u16.to_be_bytes()); // rangeShift
        for (tag, table_offset, length) in &records {
            data.extend_from_slice(*tag);
            data.extend_from_slice(&0u32.to_be_bytes()); // checksum
            data.extend_from_slice(&table_offset.to_be_bytes());
            data.extend_from_slice(&length.to_be_bytes());
        }
        for (_, bytes) in tables {
            data.extend_from_slice(bytes);
        }
        data
    }

    #[test]
    fn emoji_raster_support_classifies_color_tables() {
        let cbdt = synthetic_sfnt(&[(b"CBDT", &[0u8; 8])]);
        assert_eq!(emoji_raster_support(&cbdt, 0), EmojiRaster::Bitmap);

        let sbix = synthetic_sfnt(&[(b"sbix", &[0u8; 8])]);
        assert_eq!(emoji_raster_support(&sbix, 0), EmojiRaster::Bitmap);

        let colr_v0 = synthetic_sfnt(&[(b"COLR", &[0, 0])]);
        assert_eq!(emoji_raster_support(&colr_v0, 0), EmojiRaster::ColorV0);

        let colr_v1 = synthetic_sfnt(&[(b"COLR", &[0, 1])]);
        assert_eq!(
            emoji_raster_support(&colr_v1, 0),
            EmojiRaster::ColorV1Only,
            "COLR v1 (NotoColorEmoji moderno) NO es rasterizable por swash"
        );

        let no_color = synthetic_sfnt(&[(b"glyf", &[0u8; 4])]);
        assert_eq!(emoji_raster_support(&no_color, 0), EmojiRaster::None);

        // Bitmap tiene prioridad sobre COLR v1 si la fuente trae ambos.
        let both = synthetic_sfnt(&[(b"COLR", &[0, 1]), (b"CBDT", &[0u8; 4])]);
        assert_eq!(emoji_raster_support(&both, 0), EmojiRaster::Bitmap);
    }

    // ------------------------------------------------------------------
    // 32. Fallback de emoji desde un directorio del sistema: elige una fuente
    //     CBDT sobre una COLR v1, ignora archivos no candidatos/banderas,
    //     entradas ilegibles y bytes no soportados (sin panic), y devuelve
    //     `None` si no hay candidatos.
    // ------------------------------------------------------------------
    /// Directorio temporal único por test; se borra al soltar el guard.
    struct TempFontDir(PathBuf);

    impl TempFontDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ui_rust_emoji_scan_{label}_{}_{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("crear directorio temporal del test");
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempFontDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn system_emoji_scan_prefers_cbdt_and_ignores_unsupported_files() {
        let dir = TempFontDir::new("prefers_cbdt");
        let cbdt = synthetic_sfnt(&[(b"CBDT", &[0u8; 8])]);
        let colr_v1 = synthetic_sfnt(&[(b"COLR", &[0, 1])]);
        std::fs::write(dir.path().join("FakeColorEmoji.ttf"), &colr_v1)
            .expect("escribir COLR v1 sintética");
        std::fs::write(dir.path().join("FakeEmojiLegacy.ttf"), &cbdt)
            .expect("escribir CBDT sintética");

        let found = find_system_emoji_font(dir.path())
            .expect("debe encontrar la fuente CBDT aunque la COLR v1 ordene antes");
        assert_eq!(found, cbdt, "se elige la fuente rasterizable (CBDT)");
        assert_eq!(emoji_raster_support(&found, 0), EmojiRaster::Bitmap);
    }

    #[test]
    fn system_emoji_scan_returns_none_without_candidates() {
        let dir = TempFontDir::new("no_candidates");
        std::fs::write(
            dir.path().join("SystemText.ttf"),
            synthetic_sfnt(&[(b"glyf", &[0u8; 4])]),
        )
        .expect("escribir fuente no emoji");
        // Una familia de banderas se excluye aunque sea rasterizable.
        std::fs::write(
            dir.path().join("FakeEmojiFlags.ttf"),
            synthetic_sfnt(&[(b"CBDT", &[0u8; 8])]),
        )
        .expect("escribir fuente de banderas");
        // Una fuente emoji solo-COLR-v1 no es usable por swash.
        std::fs::write(
            dir.path().join("UnsupportedEmoji.ttf"),
            synthetic_sfnt(&[(b"COLR", &[0, 1])]),
        )
        .expect("escribir fuente COLR v1");

        assert!(
            find_system_emoji_font(dir.path()).is_none(),
            "sin candidatos generales soportados no hay fallback"
        );
    }

    #[test]
    fn system_emoji_scan_ignores_unreadable_entries_without_panicking() {
        let dir = TempFontDir::new("unreadable");
        // Un directorio con extensión `.ttf`: la lectura falla y se ignora.
        std::fs::create_dir(dir.path().join("BrokenEmoji.ttf")).expect("crear entrada ilegible");
        assert!(
            find_system_emoji_font(dir.path()).is_none(),
            "una entrada ilegible sola no produce fallback ni panic"
        );

        // Bytes no-font: `emoji_raster_support` devuelve None y se ignora.
        std::fs::write(dir.path().join("GarbageEmoji.ttf"), b"no es una fuente")
            .expect("escribir bytes inválidos");
        let cbdt = synthetic_sfnt(&[(b"CBDT", &[0u8; 8])]);
        std::fs::write(dir.path().join("RecoveredEmoji.ttf"), &cbdt).expect("escribir CBDT válida");

        assert_eq!(
            find_system_emoji_font(dir.path()),
            Some(cbdt),
            "las entradas inválidas no impiden encontrar la válida"
        );
    }

    // ------------------------------------------------------------------
    // 33. macOS: Apple Color Emoji (sbix) entra en `emoji_families` y se
    //     clasifica como Bitmap, así que el fallback la usa antes del
    //     `GenericFamily::Emoji`.
    // ------------------------------------------------------------------
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_color_emoji_is_a_rasterizable_bitmap_family() {
        let mut system = text_system();
        let ids: Vec<_> = system.font_cx.collection.family_ids().collect();
        let mut apple_is_bitmap = false;
        for id in ids {
            let Some(family) = system.font_cx.collection.family(id) else {
                continue;
            };
            if family.name() != "Apple Color Emoji" {
                continue;
            }
            let Some(info) = family.fonts().first() else {
                continue;
            };
            let Some(bytes) = info.load(Some(&mut system.font_cx.source_cache)) else {
                continue;
            };
            apple_is_bitmap =
                emoji_raster_support(bytes.data(), info.index()) == EmojiRaster::Bitmap;
        }
        assert!(
            apple_is_bitmap,
            "Apple Color Emoji debe exponer sbix (EmojiRaster::Bitmap)"
        );
        assert!(
            shared_fonts()
                .emoji_families
                .iter()
                .any(|name| name == "Apple Color Emoji"),
            "emoji_families debe incluir Apple Color Emoji"
        );
    }

    // ------------------------------------------------------------------
    // 34. Culling vertical por LÍNEA de `scene_spans_visible`: una banda de
    //     100 px sobre 1000 líneas emite solo las visibles (+margen), nunca
    //     0, y `visible_y = None` conserva el contrato histórico exacto.
    // ------------------------------------------------------------------
    #[test]
    fn scene_spans_visible_culls_lines_and_matches_unfiltered_without_band() {
        let mut system = text_system();
        let text = (0..1000)
            .map(|index| format!("linea {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let layout = system.layout_text(&text, &style(14.0), None);
        assert_eq!(layout.line_count(), 1000, "una línea por salto explícito");

        let full: Vec<SceneTextSpan> = layout.scene_spans([2.0, 3.0], [0.4, 0.5, 0.6, 1.0]);
        let full_glyphs: usize = full.iter().map(|span| span.glyphs.len()).sum();
        assert!(full_glyphs > 0);

        let first_top = layout.line_bounds(0).expect("línea 0").rect.y;
        let visible: Vec<SceneTextSpan> = layout.scene_spans_visible(
            [2.0, 3.0],
            [0.4, 0.5, 0.6, 1.0],
            Some((first_top, first_top + 100.0)),
        );
        let visible_glyphs: usize = visible.iter().map(|span| span.glyphs.len()).sum();
        assert!(visible_glyphs > 0, "nunca 0 con contenido visible");
        assert!(
            visible_glyphs < full_glyphs / 4,
            "solo ~líneas visibles (+margen): {visible_glyphs} de {full_glyphs}"
        );

        // Sin banda = contrato histórico (todas las líneas, mismo orden).
        assert_eq!(
            layout.scene_spans_visible([2.0, 3.0], [0.4, 0.5, 0.6, 1.0], None),
            full
        );

        // Banda muy por encima del bloque: nada que emitir.
        let above = layout.scene_spans_visible(
            [0.0; 2],
            [1.0; 4],
            Some((first_top - 10_000.0, first_top - 9_000.0)),
        );
        assert!(above.is_empty(), "fuera del bloque no emite glifos");
    }

    // ------------------------------------------------------------------
    // 35. Overshoot: un emoji alto en la última línea visible no se recorta.
    //     La banda termina 1 px ANTES del borde superior de esa línea; el
    //     margen (= font_size) la conserva.
    // ------------------------------------------------------------------
    #[test]
    fn scene_spans_visible_keeps_high_emoji_line_via_overshoot_margin() {
        let mut system = text_system();
        let layout = system.layout_text("linea uno\n\u{1F600}", &style(16.0), None);
        assert_eq!(layout.line_count(), 2, "dos líneas explícitas");
        let first = layout.line_bounds(0).expect("línea 0").rect;
        let second = layout.line_bounds(1).expect("línea con emoji").rect;
        assert!(second.y > first.y, "la línea del emoji está debajo");

        let visible =
            layout.scene_spans_visible([0.0; 2], [1.0; 4], Some((first.y, second.y - 1.0)));
        assert!(!visible.is_empty());
        // Baselines únicos: la línea del emoji se emite pese a quedar su caja
        // por debajo de la banda, gracias al margen de overshoot.
        let mut baselines: Vec<f32> = visible
            .iter()
            .flat_map(|span| span.glyphs.iter().map(|glyph| glyph.y))
            .collect();
        baselines.sort_by(|a, b| a.partial_cmp(b).expect("baselines finitas"));
        baselines.dedup_by(|a, b| (*a - *b).abs() <= 0.5);
        assert_eq!(
            baselines.len(),
            2,
            "la línea del emoji alto se emite (no se recorta)"
        );
    }
}
