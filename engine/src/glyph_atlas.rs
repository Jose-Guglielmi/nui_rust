//! Atlas de glifos: claves, entradas y shelf-packer puro (sin GPU).
//!
//! # Decisiones de diseño del atlas
//!
//! * **Packer propio (shelf packing, ~100 líneas) en vez de `etagere`**: el
//!   problema es 1-dimensional y muy regular — rectángulos pequeños de glifo
//!   (8..64 px típicos) contra una textura de 512×512 por capa. Un shelf
//!   packer clásico (fila que crece a la derecha; shelf nuevo debajo; capa
//!   nueva cuando no cabe) da excelente ocupación con ese perfil y es
//!   trivialmente testeable sin GPU. `etagere` añadiría una dependencia para
//!   resolver casos (rotaciones, merges) que aquí no existen.
//! * **Crecimiento por CAPAS (`Texture2DArray`)**: el ancho/alto de la textura
//!   NUNCA cambia — solo el número de capas. Consecuencia clave: las UVs de
//!   las entradas ya asignadas (y por tanto las instancias ya empaquetadas en
//!   el buffer de la GPU) siguen válidas tras crecer; el renderer solo tiene
//!   que recrear la textura (copiando las capas viejas) y el bind group. Una
//!   re-alocación con dimensiones nuevas invalidaría TODAS las UVs.
//! * **Padding de 1 px por lado** alrededor del contenido de cada glifo: el
//!   sampler es `Linear` (anti-aliasing) y sin separación muestrearía tinta
//!   del glifo vecino del atlas (bleeding). El packer recibe el tamaño YA
//!   con padding y el llamador coloca el contenido 1 px adentro; el relleno
//!   queda a 0 (transparente) porque las regiones del atlas nunca se
//!   re-usan (sin evicción: documentado como límite v1).
//! * **Sin evicción LRU, pero con reset diagnosticable**: el atlas crece por
//!   capas (4 → 32) y cada entrada vive mientras el atlas no se vacíe. En UI
//!   real eso son pocos MiB. Cuando el packer llega al techo de
//!   [`ATLAS_MAX_LAYERS`] el caller aplica una **política segura**: vaciar el
//!   atlas completo con [`GlyphAtlas::clear`] y dejar que los glifos se
//!   re-rastericen on-demand en la siguiente pasada (un frame de repoblación)
//!   en vez de dejarlos invisibles para siempre. El LRU real (invalidar
//!   instancias ya empaquetadas) se deja documentado como trabajo futuro.
//! * **Atlas de COLOR independiente y LAZY**: los glifos a color
//!   ([`GlyphKind::Color`]) viven en un segundo asignador con capas propias
//!   (512² × 4 B = 1 MiB), crecimiento 1→2→4→8→16 y techo
//!   [`COLOR_MAX_LAYERS`] (16 MiB). No existe hasta el primer insert de color;
//!   su crecimiento y su [`GlyphAtlas::clear_color`] son independientes del
//!   atlas máscara. El `kind` lo decide la FUENTE al rasterizar
//!   (COLR/sbix ⇒ Color; outline ⇒ Mask), nunca el llamador por su cuenta: la
//!   clave identifica el raster y la entrada guarda `kind`.
//! * **Contadores de diagnóstico** ([`AtlasStats`]): [`GlyphAtlas::stats`]
//!   expone capas y bytes por atlas, rasterizaciones/hits/misses y resets
//!   independientes (mono/color). Los tests y la app pueden observar la
//!   política sin GPU.
//! * **Clave** ([`GlyphKey`]): identidad de fuente (id de blob + índice), id
//!   de glifo, tamaño raster en px físicos redondeado (`ppem`) y hash de las
//!   coordenadas de fuente variable. Tres de esos cuatro ejes son exactos; el
//!   `ppem` cuantizado hace que un cambio de escala de ventana cree entradas
//!   nuevas en vez de servir bitmaps borrosos.
//!
//! Todo este módulo es lógica pura (sin `wgpu`): los tests corren sin GPU. El
//! lado GPU (textura, `write_texture` por glifo, copia de capas al crecer)
//! vive en [`crate::renderer`].

use std::collections::HashMap;

use crate::text::GlyphKind;

/// Ancho y alto (px) de CADA capa del atlas. Fijo para siempre (ver la
/// decisión de crecimiento por capas).
pub const ATLAS_SIZE: u32 = 512;

/// Número inicial de capas.
pub const ATLAS_INITIAL_LAYERS: u32 = 4;

/// Capas iniciales del atlas de COLOR (lazy: no existe hasta el primer glifo
/// de color). 1 capa × 512² × 4 B = 1 MiB.
pub const COLOR_INITIAL_LAYERS: u32 = 1;

/// Techo de capas del atlas de COLOR: 16 × 512² × 4 B = 16 MiB. Al alcanzarlo
/// el llamador aplica el mismo Reset que en mono (vaciar SOLO el color y
/// re-rasterizar on-demand).
pub const COLOR_MAX_LAYERS: u32 = 16;

/// Techo de capas: 32 × 512×512 × 1 byte = 8 MiB de máscara. Alcanzado el
/// techo, [`GlyphAtlas::insert`] sigue devolviendo [`Inserted::NeedsGrow`] con
/// `grow_to_layers == layer_count` (señal de "no queda sitio"): el caller de
/// [`crate::renderer`] responde vaciando el atlas ([`GlyphAtlas::clear`]) para
/// que los glifos se re-rastericen on-demand. Lo mismo aplica al atlas color
/// con [`GLYPH_PADDING`] y [`COLOR_MAX_LAYERS`].
pub const ATLAS_MAX_LAYERS: u32 = 32;

/// Padding por lado alrededor del contenido de cada glifo (anti-bleeding del
/// sampler `Linear`).
pub const GLYPH_PADDING: u32 = 1;

/// Lado máximo (px) del CONTENIDO de un glifo que cabe en una capa: el tamaño
/// de capa menos el padding por ambos lados. Un bitmap mayor no puede
/// empaquetarse sin salirse de la capa y se descarta (glifo vacío).
pub const MAX_CONTENT_SIZE: u32 = ATLAS_SIZE - 2 * GLYPH_PADDING;

/// Clave RESERVADA del glifo vacío: ninguna fuente real puede producirla (los
/// ids de blob de fontique son un contador pequeño).
const EMPTY_KEY: GlyphKey = GlyphKey {
    font_key: u64::MAX,
    font_index: u32::MAX,
    glyph_id: u32::MAX,
    ppem: 0,
    coords_hash: 0,
};

/// Identidad EXACTA de un glifo rasterizado: los cuatro ejes que determinan
/// el bitmap (fuente, glifo, tamaño físico y variación).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    /// Id del blob de datos de la fuente ([`ResolvedFont::key`](crate::text::ResolvedFont::key)).
    pub font_key: u64,
    /// Índice de la fuente dentro del archivo/colección.
    pub font_index: u32,
    /// Id del glifo (16-bit, OpenType).
    pub glyph_id: u32,
    /// Tamaño de raster en px físicos REDONDEADO (`round(font_size · scale)`).
    pub ppem: u32,
    /// Hash de las coordenadas normalizadas de fuente variable (0 = sin
    /// variación).
    pub coords_hash: u64,
}

/// Rectángulo asignado en el atlas para un glifo.
///
/// `x`/`y` son la esquina del CONTENIDO (sin el padding); `left`/`top` son
/// los offsets de swash para posicionar el quad respecto a la pluma y al
/// baseline (misma semántica que [`crate::text::GlyphBitmap`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtlasEntry {
    /// Tipo de contenido y atlas en el que vive esta entrada.
    pub kind: GlyphKind,
    /// Capa del `Texture2DArray`.
    pub layer: u32,
    /// X del contenido dentro de la capa (px).
    pub x: u32,
    /// Y del contenido dentro de la capa (px).
    pub y: u32,
    /// Ancho del contenido (px).
    pub width: u32,
    /// Alto del contenido (px).
    pub height: u32,
    /// Offset horizontal de swash (pluma → borde izquierdo).
    pub left: i32,
    /// Offset vertical de swash (baseline → borde superior, hacia arriba).
    pub top: i32,
}

impl AtlasEntry {
    /// UV normalizadas del contenido: `[u0, v0, du, dv]` para el quad del
    /// glifo (el sampler es ClampToEdge; el padding queda fuera del quad).
    #[must_use]
    pub fn uv_rect(&self) -> [f32; 4] {
        let w = ATLAS_SIZE as f32;
        let h = ATLAS_SIZE as f32;
        let u0 = self.x as f32 / w;
        let v0 = self.y as f32 / h;
        let du = self.width as f32 / w;
        let dv = self.height as f32 / h;
        [u0, v0, du, dv]
    }
}

/// Resultado de una inserción en el atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Inserted {
    /// La clave ya estaba: se devuelve la entrada existente SIN re-pack.
    /// También es el resultado de un bitmap que excede
    /// [`MAX_CONTENT_SIZE`]: en ese caso la entrada es el glifo vacío del
    /// atlas `kind` (ver [`GlyphAtlas::stats`] y `oversized_drops`).
    Existing(AtlasEntry),
    /// Entrada nueva creada (el llamador debe subir el bitmap a la GPU).
    Created(AtlasEntry),
    /// No hay sitio: crecer a `grow_to_layers` capas y reintentar.
    NeedsGrow {
        /// Número de capas sugerido tras el crecimiento (duplicado, techo
        /// [`ATLAS_MAX_LAYERS`]). Si ya es el número actual, el atlas está
        /// en su techo y el glifo cae al glifo vacío.
        grow_to_layers: u32,
    },
}

/// Estadísticas observables del atlas (diagnóstico y tests, sin GPU).
///
/// Las llena [`GlyphAtlas::stats`] y las reexpone
/// [`crate::renderer::Renderer::atlas_stats`]. Los contadores son ACUMULADOS
/// y por atlas: [`GlyphAtlas::clear`] / [`GlyphAtlas::clear_color`] no los
/// reinician. Los campos históricos describen el atlas MONO (compatibilidad);
/// los `color_*` describen el atlas color lazy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AtlasStats {
    /// Entradas del atlas mono, INCLUYENDO la reserva del glifo vacío.
    pub entries: usize,
    /// Capas LÓGICAS del packer mono.
    ///
    /// Tras un reset el packer vuelve a INITIAL mientras la textura GPU
    /// conserva sus capas; [`crate::renderer::Renderer::atlas_stats`] sobrescribe
    /// este campo con las capas RESIDENTES para no subestimar la GPU.
    pub layers: u32,
    /// Inserciones rechazadas con el atlas mono en su techo.
    pub full_drops: u64,
    /// Veces que [`GlyphAtlas::clear`] vació el atlas mono.
    pub clears: u64,
    /// Entradas mono descartadas por resets (sin la reserva vacía).
    pub evictions: u64,
    /// Entradas del atlas color (0 si aún no existe).
    pub color_entries: usize,
    /// Capas LÓGICAS del packer color (0 si aún no existe).
    ///
    /// Igual que [`Self::layers`]: tras `clear_color` el packer queda en
    /// [`COLOR_INITIAL_LAYERS`] pero la textura residente no se encoge;
    /// [`crate::renderer::Renderer::atlas_stats`] reporta las residentes.
    pub color_layers: u32,
    /// Inserciones rechazadas con el atlas color en su techo.
    pub color_full_drops: u64,
    /// Veces que [`GlyphAtlas::clear_color`] vació el atlas color.
    pub color_clears: u64,
    /// Entradas color descartadas por resets (sin la reserva vacía).
    pub color_evictions: u64,
    /// Bytes LÓGICOS del atlas mono (`layers × 512² × 1`). Ver [`Self::layers`]:
    /// el renderer reporta los bytes de la textura RESIDENTE.
    pub mono_bytes: u64,
    /// Bytes LÓGICOS del atlas color (`color_layers × 512² × 4`). Ver
    /// [`Self::color_layers`]: el renderer reporta los residentes.
    pub color_bytes: u64,
    /// Bitmaps realmente empaquetados (sin reservas vacías).
    pub rasterizations: u64,
    /// Inserciones que encontraron una entrada ya existente.
    pub hits: u64,
    /// Inserciones que crearon un bitmap nuevo.
    pub misses: u64,
    /// Bitmaps descartados por exceder [`MAX_CONTENT_SIZE`] en ancho o alto
    /// (no caben en una capa del atlas). No se insertan, no se suben a la GPU
    /// y el glifo cae al glifo vacío; afecta a ambos atlas (mono y color).
    /// Acumulado: [`GlyphAtlas::clear`] no lo reinicia.
    pub oversized_drops: u64,
}

/// Un shelf (fila de empaque) dentro de una capa.
#[derive(Debug)]
struct Shelf {
    /// Y del borde superior del shelf dentro de la capa.
    y: u32,
    /// Alto del shelf (el del primer glifo que lo abrió).
    height: u32,
    /// X del próximo hueco libre (cursor de empaque).
    cursor_x: u32,
}

/// Estado de empaque de UNA capa.
#[derive(Debug)]
struct LayerState {
    shelves: Vec<Shelf>,
}

/// Estado completo del atlas de color (creado LAZY al primer glifo color).
///
/// Es un asignador INDEPENDIENTE del mono: mismas capas de [`ATLAS_SIZE`],
/// rects propios y política de crecimiento/reset propia (1→2→4→8→16).
#[derive(Debug)]
struct ColorAtlas {
    entries: HashMap<GlyphKey, AtlasEntry>,
    layers: Vec<LayerState>,
    empty_entry: AtlasEntry,
    full_drops: u64,
    clears: u64,
    evictions: u64,
}

impl ColorAtlas {
    fn new() -> Self {
        let mut atlas = Self {
            entries: HashMap::new(),
            layers: (0..COLOR_INITIAL_LAYERS)
                .map(|_| LayerState {
                    shelves: Vec::new(),
                })
                .collect(),
            empty_entry: AtlasEntry {
                kind: GlyphKind::Color,
                layer: 0,
                x: 0,
                y: 0,
                width: 1,
                height: 1,
                left: 0,
                top: 0,
            },
            full_drops: 0,
            clears: 0,
            evictions: 0,
        };
        if let Some(entry) = atlas.allocate_entry(EMPTY_KEY, 1, 1, 0, 0) {
            atlas.empty_entry = entry;
        }
        atlas
    }

    fn layer_count(&self) -> u32 {
        self.layers.len() as u32
    }

    fn insert(&mut self, key: GlyphKey, width: u32, height: u32, left: i32, top: i32) -> Inserted {
        if let Some(existing) = self.entries.get(&key) {
            return Inserted::Existing(*existing);
        }
        match self.allocate_entry(key, width, height, left, top) {
            Some(entry) => Inserted::Created(entry),
            None => {
                let grow_to_layers = (self.layer_count() * 2).clamp(1, COLOR_MAX_LAYERS);
                if grow_to_layers == self.layer_count() {
                    self.full_drops = self.full_drops.saturating_add(1);
                }
                Inserted::NeedsGrow { grow_to_layers }
            }
        }
    }

    fn allocate_entry(
        &mut self,
        key: GlyphKey,
        width: u32,
        height: u32,
        left: i32,
        top: i32,
    ) -> Option<AtlasEntry> {
        let width = width.clamp(1, MAX_CONTENT_SIZE);
        let height = height.clamp(1, MAX_CONTENT_SIZE);
        let (layer, x, y) = allocate(
            &mut self.layers,
            width + 2 * GLYPH_PADDING,
            height + 2 * GLYPH_PADDING,
        )?;
        let entry = AtlasEntry {
            kind: GlyphKind::Color,
            layer,
            x: x + GLYPH_PADDING,
            y: y + GLYPH_PADDING,
            width,
            height,
            left,
            top,
        };
        self.entries.insert(key, entry);
        Some(entry)
    }

    fn set_layer_count(&mut self, layers: u32) {
        let layers = layers.clamp(1, COLOR_MAX_LAYERS) as usize;
        self.layers.resize_with(layers, || LayerState {
            shelves: Vec::new(),
        });
    }

    fn clear(&mut self) {
        let dropped = self.entries.len().saturating_sub(1) as u64;
        let full_drops = self.full_drops;
        let clears = self.clears.saturating_add(1);
        let evictions = self.evictions.saturating_add(dropped);
        *self = Self::new();
        self.full_drops = full_drops;
        self.clears = clears;
        self.evictions = evictions;
    }
}

/// Shelf-packer + tabla de entradas del atlas de glifos (lógica pura).
pub struct GlyphAtlas {
    entries: HashMap<GlyphKey, AtlasEntry>,
    layers: Vec<LayerState>,
    /// Entrada "glifo vacío" (1×1 transparente) para glifos sin outline o
    /// con el atlas lleno: su empaquetado es estable y el quad no pinta nada.
    empty_entry: AtlasEntry,
    /// Inserciones rechazadas con el atlas ya en su techo (ver [`AtlasStats`]).
    full_drops: u64,
    /// Bitmaps rechazados por exceder [`MAX_CONTENT_SIZE`] (ver [`AtlasStats`]).
    oversized_drops: u64,
    /// Resets ejecutados con [`Self::clear`].
    clears: u64,
    /// Entradas descartadas por resets.
    evictions: u64,
    /// Atlas color LAZY: `None` hasta el primer bitmap de color.
    color: Option<ColorAtlas>,
    /// Bitmaps nuevos empaquetados (ambos atlas, sin reservas vacías).
    rasterizations: u64,
    /// Inserciones que encontraron entrada existente (ambos atlas).
    hits: u64,
    /// Inserciones que crearon entrada nueva real (ambos atlas).
    misses: u64,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self::new(ATLAS_INITIAL_LAYERS)
    }
}

impl GlyphAtlas {
    /// Atlas con `initial_layers` capas vacías de [`ATLAS_SIZE`]×[`ATLAS_SIZE`].
    ///
    /// El glifo vacío (1×1 transparente) se reserva por el packer con una
    /// clave que ninguna fuente real puede producir (`font_key == u64::MAX`):
    /// ocupa su propio hueco de 3×3 y su contenido es estable para siempre.
    #[must_use]
    pub fn new(initial_layers: u32) -> Self {
        let mut atlas = Self {
            entries: HashMap::new(),
            layers: (0..initial_layers.max(1))
                .map(|_| LayerState {
                    shelves: Vec::new(),
                })
                .collect(),
            empty_entry: AtlasEntry {
                kind: GlyphKind::Mask,
                layer: 0,
                x: 0,
                y: 0,
                width: 1,
                height: 1,
                left: 0,
                top: 0,
            },
            full_drops: 0,
            oversized_drops: 0,
            clears: 0,
            evictions: 0,
            color: None,
            rasterizations: 0,
            hits: 0,
            misses: 0,
        };
        // Reserva del glifo vacío a través del packer (contenido 1×1 en
        // (1,1) de la capa 0; nadie más escribirá ese texel).
        if let Inserted::Created(entry) = atlas.insert(EMPTY_KEY, 1, 1, 0, 0) {
            atlas.empty_entry = entry;
        }
        atlas
    }

    /// Capas actuales del atlas (y de la textura GPU que lo respalda).
    #[must_use]
    pub fn layer_count(&self) -> u32 {
        self.layers.len() as u32
    }

    /// Entradas asignadas (para tests/diagnóstico).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// ¿Atlas sin entradas de glifo (solo el glifo vacío inicial)?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Estadísticas acumuladas de ambos atlas (ver [`AtlasStats`]).
    #[must_use]
    pub fn stats(&self) -> AtlasStats {
        let color_layers = self.color.as_ref().map_or(0, ColorAtlas::layer_count);
        let texels = u64::from(ATLAS_SIZE) * u64::from(ATLAS_SIZE);
        AtlasStats {
            entries: self.entries.len(),
            layers: self.layer_count(),
            full_drops: self.full_drops,
            clears: self.clears,
            evictions: self.evictions,
            color_entries: self.color.as_ref().map_or(0, |color| color.entries.len()),
            color_layers,
            color_full_drops: self.color.as_ref().map_or(0, |color| color.full_drops),
            color_clears: self.color.as_ref().map_or(0, |color| color.clears),
            color_evictions: self.color.as_ref().map_or(0, |color| color.evictions),
            mono_bytes: texels * u64::from(self.layer_count()),
            color_bytes: texels * 4 * u64::from(color_layers),
            rasterizations: self.rasterizations,
            hits: self.hits,
            misses: self.misses,
            oversized_drops: self.oversized_drops,
        }
    }

    /// Entrada del glifo vacío (transparente, 1×1): se usa cuando el glifo
    /// no tiene outline o el atlas agotó su techo de capas.
    #[must_use]
    pub fn empty_entry(&self) -> AtlasEntry {
        self.empty_entry
    }

    /// Entrada vacía del atlas que corresponde a `kind` (la del color se crea
    /// lazy si hace falta).
    #[must_use]
    pub fn empty_entry_for(&mut self, kind: GlyphKind) -> AtlasEntry {
        match kind {
            GlyphKind::Mask => self.empty_entry,
            GlyphKind::Color => self.color_mut().empty_entry,
        }
    }

    /// Capas del atlas color (0 mientras no exista: es lazy).
    #[must_use]
    pub fn color_layer_count(&self) -> u32 {
        self.color.as_ref().map_or(0, ColorAtlas::layer_count)
    }

    /// Entrada existente para `key` en cualquiera de los dos atlas, sin tocar
    /// el packer. La clave identifica el raster completo; la entrada guarda
    /// su [`GlyphKind`] y el atlas en el que vive.
    #[must_use]
    pub fn peek(&self, key: &GlyphKey) -> Option<AtlasEntry> {
        self.entries
            .get(key)
            .copied()
            .or_else(|| self.color.as_ref()?.entries.get(key).copied())
    }

    fn color_mut(&mut self) -> &mut ColorAtlas {
        self.color.get_or_insert_with(ColorAtlas::new)
    }

    /// Asigna espacio para un glifo (tamaño de CONTENIDO `width`×`height`,
    /// offsets de swash `left`/`top`). El packer reserva el tamaño con
    /// padding y la entrada apunta al contenido 1 px adentro.
    ///
    /// Si la clave ya existe devuelve [`Inserted::Existing`] sin re-empacar;
    /// si no hay sitio devuelve [`Inserted::NeedsGrow`] con el número de
    /// capas sugerido (duplicado, techo [`ATLAS_MAX_LAYERS`]).
    pub fn insert(
        &mut self,
        key: GlyphKey,
        width: u32,
        height: u32,
        left: i32,
        top: i32,
    ) -> Inserted {
        self.insert_kind(key, GlyphKind::Mask, width, height, left, top)
    }

    /// Igual que [`Self::insert`] pero enruta al atlas que decide `kind`.
    ///
    /// El `kind` lo determina la FUENTE al rasterizar (COLR/sbix ⇒ Color,
    /// outline ⇒ Mask); `GlyphKey` ya identifica unívocamente el raster
    /// (fuente, glifo, ppem y variación), así que la misma clave no cambia de
    /// atlas. El atlas color se crea LAZY en el primer `Color`.
    ///
    /// Si `width` o `height` superan [`MAX_CONTENT_SIZE`], el bitmap no cabe
    /// en una capa: NO se inserta ni consume espacio, `oversized_drops`
    /// aumenta y se devuelve [`Inserted::Existing`] con el glifo vacío.
    pub fn insert_kind(
        &mut self,
        key: GlyphKey,
        kind: GlyphKind,
        width: u32,
        height: u32,
        left: i32,
        top: i32,
    ) -> Inserted {
        // Un bitmap que excede el contenido máximo de una capa no se empaqueta
        // NUNCA: el clamp de abajo dejaría la entrada más pequeña que el bitmap
        // y el upload escribiría fuera de la capa. Se descarta al glifo vacío
        // (sin tocar el packer) y se cuenta en `oversized_drops`.
        if width > MAX_CONTENT_SIZE || height > MAX_CONTENT_SIZE {
            self.oversized_drops = self.oversized_drops.saturating_add(1);
            return Inserted::Existing(self.empty_entry_for(kind));
        }
        if kind == GlyphKind::Color {
            let inserted = self.color_mut().insert(key, width, height, left, top);
            self.record_insert(key, inserted);
            return inserted;
        }
        if let Some(existing) = self.entries.get(&key).copied() {
            self.record_insert(key, Inserted::Existing(existing));
            return Inserted::Existing(existing);
        }
        // Tamaños degenerados: mínimo 1×1 de contenido.
        let width = width.clamp(1, MAX_CONTENT_SIZE);
        let height = height.clamp(1, MAX_CONTENT_SIZE);
        let padded_w = width + 2 * GLYPH_PADDING;
        let padded_h = height + 2 * GLYPH_PADDING;

        let inserted = match self.allocate(padded_w, padded_h) {
            Some((layer, x, y)) => {
                let entry = AtlasEntry {
                    kind: GlyphKind::Mask,
                    layer,
                    x: x + GLYPH_PADDING,
                    y: y + GLYPH_PADDING,
                    width,
                    height,
                    left,
                    top,
                };
                self.entries.insert(key, entry);
                Inserted::Created(entry)
            }
            None => {
                let grow_to_layers = (self.layer_count() * 2).clamp(1, ATLAS_MAX_LAYERS);
                // Crecer-a-lo-mismo == techo alcanzado: contador de diagnóstico
                // (`full_drops`); el caller decide la política (reset).
                if grow_to_layers == self.layer_count() {
                    self.full_drops = self.full_drops.saturating_add(1);
                }
                Inserted::NeedsGrow { grow_to_layers }
            }
        };
        self.record_insert(key, inserted);
        inserted
    }

    /// Cuenta hits/misses/rasterizaciones de una inserción real (la reserva
    /// interna del glifo vacío se excluye).
    fn record_insert(&mut self, key: GlyphKey, inserted: Inserted) {
        if key == EMPTY_KEY {
            return;
        }
        match inserted {
            Inserted::Existing(_) => self.hits = self.hits.saturating_add(1),
            Inserted::Created(_) => {
                self.misses = self.misses.saturating_add(1);
                self.rasterizations = self.rasterizations.saturating_add(1);
            }
            Inserted::NeedsGrow { .. } => {}
        }
    }

    /// Crece (o encoge) el número de capas. Las coordenadas de las entradas
    /// existentes NO cambian (decisión central del diseño): crecer solo añade
    /// capas vacías.
    pub fn set_layer_count(&mut self, layers: u32) {
        let layers = layers.clamp(1, ATLAS_MAX_LAYERS) as usize;
        self.layers.resize_with(layers, || LayerState {
            shelves: Vec::new(),
        });
    }

    /// Crece (o encoge) SOLO el atlas color. Sus coordenadas existentes no
    /// cambian (misma decisión central que el mono).
    pub fn set_color_layer_count(&mut self, layers: u32) {
        self.color_mut().set_layer_count(layers);
    }

    /// Vacía el atlas COMPLETO y lo devuelve a su estado inicial
    /// ([`ATLAS_INITIAL_LAYERS`] capas, solo la reserva del glifo vacío).
    ///
    /// # Política (la aplica el renderer al tocar el techo)
    ///
    /// Cuando [`Self::insert`] devuelve [`Inserted::NeedsGrow`] con
    /// `grow_to_layers == layer_count` (techo [`ATLAS_MAX_LAYERS`]), no queda
    /// sitio para glifos nuevos. En vez de dejarlos invisibles para siempre,
    /// el caller vacía el atlas con este método: TODAS las entradas se
    /// descartan y los glifos se re-rasterizan on-demand en la siguiente
    /// pasada de empaquetado (el renderer fuerza una), es decir, el coste es
    /// un frame de repoblación. Los contadores de [`Self::stats`] se conservan
    /// (acumulados); `evictions` suma las entradas descartadas (sin contar la
    /// reserva del glifo vacío, que se re-crea aquí).
    ///
    /// En GPU basta con re-subir cada bitmap cuando se re-inserte: el packer
    /// reasigna rects desde cero y cada entrada nueva hace `write_texture`
    /// sobre su rect, así que no quedan texels viejos visibles.
    pub fn clear(&mut self) {
        let dropped = self.entries.len().saturating_sub(1) as u64;
        let full_drops = self.full_drops;
        let oversized_drops = self.oversized_drops;
        let clears = self.clears.saturating_add(1);
        let evictions = self.evictions.saturating_add(dropped);
        // `/ new` re-crea la reserva del glifo vacío y deja capas en INITIAL;
        // el atlas COLOR y los contadores globales son INDEPENDIENTES.
        let color = self.color.take();
        let rasterizations = self.rasterizations;
        let hits = self.hits;
        let misses = self.misses;
        *self = Self::new(ATLAS_INITIAL_LAYERS);
        self.color = color;
        self.full_drops = full_drops;
        self.oversized_drops = oversized_drops;
        self.clears = clears;
        self.evictions = evictions;
        self.rasterizations = rasterizations;
        self.hits = hits;
        self.misses = misses;
    }

    /// Vacía SOLO el atlas color y lo devuelve a [`COLOR_INITIAL_LAYERS`]
    /// (política de techo independiente del mono). Las entradas mono y sus
    /// contadores no se tocan.
    pub fn clear_color(&mut self) {
        self.color_mut().clear();
    }

    /// Busca hueco para `(w, h)` (YA con padding) en shelfs existentes y
    /// devuelve `(capa, x, y)`; `None` si ninguna capa tiene sitio.
    fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32, u32)> {
        allocate(&mut self.layers, w, h)
    }
}

/// Shelf-packer compartido por ambos atlas: busca hueco para `(w, h)` (YA con
/// padding) en shelfs existentes y devuelve `(capa, x, y)`; `None` si ninguna
/// capa tiene sitio.
fn allocate(layers: &mut [LayerState], w: u32, h: u32) -> Option<(u32, u32, u32)> {
    if w > ATLAS_SIZE || h > ATLAS_SIZE {
        return None;
    }
    // 1) Hueco en un shelf existente (primera capa que lo tenga).
    for (layer_index, layer) in layers.iter_mut().enumerate() {
        for shelf in &mut layer.shelves {
            if h <= shelf.height && w <= ATLAS_SIZE - shelf.cursor_x {
                let x = shelf.cursor_x;
                shelf.cursor_x += w;
                return Some((layer_index as u32, x, shelf.y));
            }
        }
    }
    // 2) Shelf nuevo debajo de los existentes (capas en orden).
    for (layer_index, layer) in layers.iter_mut().enumerate() {
        let next_y = layer
            .shelves
            .last()
            .map(|shelf| shelf.y + shelf.height)
            .unwrap_or(0);
        if h <= ATLAS_SIZE - next_y {
            layer.shelves.push(Shelf {
                y: next_y,
                height: h,
                cursor_x: w,
            });
            return Some((layer_index as u32, 0, next_y));
        }
    }
    None
}

/// Hash FNV-1a 64-bit de las coordenadas normalizadas de una fuente variable
/// (parte de [`GlyphKey`]). FNV-1a porque es determinista, sin dependencias y
/// la colisión solo degradaría a un bitmap compartido entre variaciones.
#[must_use]
pub fn hash_coords(coords: &[i16]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for coord in coords {
        hash ^= u16::from_ne_bytes(coord.to_ne_bytes()) as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clave de prueba con id de glifo variable.
    fn key(glyph_id: u32) -> GlyphKey {
        GlyphKey {
            font_key: 7,
            font_index: 0,
            glyph_id,
            ppem: 32,
            coords_hash: 0,
        }
    }

    // ------------------------------------------------------------------
    // 1. El packer llena una capa y pide crecer; tras crecer sigue.
    // ------------------------------------------------------------------
    #[test]
    fn packer_fills_layer_then_requests_growth() {
        let mut atlas = GlyphAtlas::new(1);
        // Glifos de 64×64+padding: 512 / 66 = 7 por shelf y 7 shelfs por capa
        // (7·66 = 462 ≤ 512, 8·66 = 528 > 512) → 49 glifos por capa exactos.
        let mut assigned = 0;
        for glyph_id in 0..100u32 {
            match atlas.insert(key(glyph_id), 64, 64, -2, 50) {
                Inserted::Created(_) => assigned += 1,
                Inserted::Existing(_) => panic!("claves frescas no deben colisionar"),
                Inserted::NeedsGrow { grow_to_layers } => {
                    assert_eq!(
                        assigned, 49,
                        "una capa 512×512 cabe exactamente 49 glifos de 64 con padding"
                    );
                    atlas.set_layer_count(grow_to_layers);
                    assert_eq!(atlas.layer_count(), 2);
                    assert!(matches!(
                        atlas.insert(key(glyph_id), 64, 64, -2, 50),
                        Inserted::Created(_)
                    ));
                    assigned += 1;
                    break;
                }
            }
        }
        assert_eq!(assigned, 50, "se asignaron los 50 glifos pedidos");
        // La segunda capa sigue funcionando: quedó con el glifo 49 del retry
        // (49 por capa − 1 ya usado) y llena 48 más antes de agotarse.
        let mut second_layer = 0;
        for glyph_id in 100..200u32 {
            match atlas.insert(key(glyph_id), 64, 64, -2, 50) {
                Inserted::Created(_) => second_layer += 1,
                Inserted::NeedsGrow { .. } => break,
                Inserted::Existing(_) => panic!("claves frescas no colisionan"),
            }
        }
        assert_eq!(
            second_layer, 48,
            "la capa nueva se llena igual (−1 del retry)"
        );
    }

    // ------------------------------------------------------------------
    // 2. Clave repetida → misma entrada, sin re-pack (sin consumir espacio).
    // ------------------------------------------------------------------
    #[test]
    fn repeated_key_returns_same_entry_without_repacking() {
        let mut atlas = GlyphAtlas::new(1);
        let first = atlas.insert(key(42), 20, 20, -1, 15);
        let second = atlas.insert(key(42), 20, 20, -1, 15);
        assert!(
            matches!(first, Inserted::Created(_)),
            "la primera inserción crea"
        );
        assert!(
            matches!(second, Inserted::Existing(_)),
            "la segunda existía"
        );
        if let (Inserted::Created(a), Inserted::Existing(b)) = (first, second) {
            assert_eq!(a, b, "misma entrada EXACTA");
        }
        // El packer no consumió espacio extra: caben exactamente los mismos
        // glifos que cabrían en un atlas virgen.
        let mut atlas_fresh = GlyphAtlas::new(1);
        let mut capacity_fresh = 0;
        for glyph_id in 0..1000u32 {
            match atlas_fresh.insert(key(glyph_id), 20, 20, -1, 15) {
                Inserted::Created(_) => capacity_fresh += 1,
                Inserted::NeedsGrow { .. } => break,
                Inserted::Existing(_) => {}
            }
        }
        let mut capacity_repeated = 0;
        for glyph_id in 0..1000u32 {
            match atlas.insert(key(glyph_id), 20, 20, -1, 15) {
                Inserted::Created(_) => capacity_repeated += 1,
                Inserted::NeedsGrow { .. } => break,
                Inserted::Existing(_) => capacity_repeated += 1,
            }
        }
        assert_eq!(
            capacity_repeated, capacity_fresh,
            "re-insertar no consume capacidad"
        );
    }

    // ------------------------------------------------------------------
    // 3. Las entradas quedan dentro de la capa y el contenido respeta el
    //    padding (UVs dentro de 0..1).
    // ------------------------------------------------------------------
    #[test]
    fn entries_stay_in_bounds_and_uv_maps_content_rect() {
        let mut atlas = GlyphAtlas::new(2);
        for glyph_id in 0..60u32 {
            let entry = match atlas.insert(key(glyph_id), 40, 30, -3, 28) {
                Inserted::Created(entry) => entry,
                Inserted::NeedsGrow { grow_to_layers } => {
                    atlas.set_layer_count(grow_to_layers);
                    match atlas.insert(key(glyph_id), 40, 30, -3, 28) {
                        Inserted::Created(entry) => entry,
                        other => panic!("esperaba Created tras crecer, fue {other:?}"),
                    }
                }
                Inserted::Existing(_) => panic!("claves frescas no colisionan"),
            };
            assert!(entry.layer < atlas.layer_count());
            assert!(entry.x >= GLYPH_PADDING, "contenido separado del borde");
            assert!(entry.y >= GLYPH_PADDING);
            assert!(
                entry.x + entry.width + GLYPH_PADDING <= ATLAS_SIZE,
                "contenido + padding dentro del ancho"
            );
            assert!(
                entry.y + entry.height + GLYPH_PADDING <= ATLAS_SIZE,
                "contenido + padding dentro del alto"
            );
            let uv = entry.uv_rect();
            assert!(uv[0] >= 0.0 && uv[0] + uv[2] <= 1.0, "u0..u1 en 0..1");
            assert!(uv[1] >= 0.0 && uv[1] + uv[3] <= 1.0, "v0..v1 en 0..1");
            assert!(
                entry.left == -3 && entry.top == 28,
                "offsets de swash intactos"
            );
        }
    }

    // ------------------------------------------------------------------
    // 4. El hash de coords distingue variaciones y es estable.
    // ------------------------------------------------------------------
    #[test]
    fn coords_hash_is_stable_and_separates_variations() {
        assert_eq!(hash_coords(&[]), hash_coords(&[]));
        assert_ne!(hash_coords(&[0]), hash_coords(&[16384]));
        assert_eq!(hash_coords(&[300, -200]), hash_coords(&[300, -200]));
    }

    // ------------------------------------------------------------------
    // 5. El glifo vacío existe, es 1×1 y las claves colisionadas con él no
    //    re-empacan (entrada estable para glifos sin outline).
    // ------------------------------------------------------------------
    #[test]
    fn empty_entry_is_stable_one_pixel() {
        let atlas = GlyphAtlas::new(1);
        let empty = atlas.empty_entry();
        assert_eq!((empty.width, empty.height), (1, 1));
        let uv = empty.uv_rect();
        let texel = 1.0 / ATLAS_SIZE as f32;
        assert_eq!((uv[2], uv[3]), (texel, texel));
    }

    // ------------------------------------------------------------------
    // 6. Techo de capas: al llegar a ATLAS_MAX_LAYERS el crecimiento se
    //    clampea (el llamador detecta crecer-a-lo-mismo y usa el glifo vacío).
    // ------------------------------------------------------------------
    #[test]
    fn growth_is_capped_at_max_layers() {
        // Glifos de 500×500: uno por capa exacto (shelf de 502 y no cabe otro;
        // junto con el glifo vacío reservado). El baile crecer/reintentar se
        // repite hasta que una petición de crecimiento YA no crece el atlas.
        let mut atlas = GlyphAtlas::new(1);
        let mut glyph = 0u32;
        loop {
            glyph += 1;
            match atlas.insert(key(glyph), 500, 500, 0, 0) {
                Inserted::Created(_) => {}
                Inserted::NeedsGrow { grow_to_layers } => {
                    let before = atlas.layer_count();
                    atlas.set_layer_count(grow_to_layers);
                    if atlas.layer_count() == before {
                        break; // techo alcanzado: el crecimiento se clampeó.
                    }
                }
                Inserted::Existing(_) => panic!("claves frescas no colisionan"),
            }
        }
        assert_eq!(atlas.layer_count(), ATLAS_MAX_LAYERS);
        // Con el techo alcanzado y todas las capas ocupadas, el siguiente
        // glifo pide crecer a lo MISMO (clamp) — señal para el llamador de
        // rendirse y usar el glifo vacío.
        glyph += 1;
        assert_eq!(
            atlas.insert(key(glyph), 500, 500, 0, 0),
            Inserted::NeedsGrow {
                grow_to_layers: ATLAS_MAX_LAYERS
            },
            "el techo se clampea a ATLAS_MAX_LAYERS"
        );
        // Y set_layer_count respeta el techo por sí mismo.
        atlas.set_layer_count(ATLAS_MAX_LAYERS * 4);
        assert_eq!(atlas.layer_count(), ATLAS_MAX_LAYERS);
    }

    // ------------------------------------------------------------------
    // 7. Un glifo que NO cabe en el ancho restante del shelf (o es más alto
    //    que él) abre un shelf NUEVO debajo, sin solaparse con lo asignado.
    // ------------------------------------------------------------------
    #[test]
    fn glyph_that_does_not_fit_shelf_reminder_opens_new_shelf_below() {
        let mut atlas = GlyphAtlas::new(1);

        // Primer shelf de contenido: 30×10 → contenido en (1,4). (El shelf
        // y=0..3 de la capa 0 es la RESERVA del glifo vacío.)
        let first = match atlas.insert(key(1), 30, 10, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("primer glifo crea, fue {other:?}"),
        };
        assert_eq!((first.layer, first.x, first.y), (0, 1, 4));

        // Otro igual cabe al lado, en el MISMO shelf (mismo y).
        let second = match atlas.insert(key(2), 30, 10, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("segundo glifo crea, fue {other:?}"),
        };
        assert_eq!(second.y, first.y, "mismo shelf: misma altura");
        assert!(second.x > first.x + first.width, "a la derecha, sin tocar");

        // Más ALTO que el shelf (padded 22 > 12): no cabe en los shelfs
        // existentes → shelf nuevo debajo.
        let tall = match atlas.insert(key(3), 30, 20, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("tercer glifo crea, fue {other:?}"),
        };
        assert_eq!(tall.layer, 0, "cabe en la misma capa");
        assert!(
            tall.y >= first.y + first.height + GLYPH_PADDING,
            "el shelf nuevo empieza DEBAJO del anterior (+padding): {} vs {}",
            tall.y,
            first.y + first.height
        );

        // Llenar el shelf alto casi todo y pedir uno que no cabe en el
        // RESTANTE del ancho (padded 32 > 512 − cursor): otro shelf nuevo,
        // de vuelta en x = padding.
        let _ = atlas.insert(key(4), 400, 20, 0, 0);
        let wide = match atlas.insert(key(5), 495, 10, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("quinto glifo crea, fue {other:?}"),
        };
        assert_eq!(wide.x, GLYPH_PADDING, "shelf nuevo: x vuelve al padding");
        assert!(
            wide.y > tall.y + tall.height,
            "debajo del shelf donde no cupo el restante"
        );
    }

    // ------------------------------------------------------------------
    // 8. Glifo MAYOR que la capa completa: NO se inserta. 1G cierre: el
    //    contrato anterior escribía fuera de la capa. Ahora se descarta al
    //    glifo vacío sin crear entrada ni tocar el packer, y se cuenta en
    //    `oversized_drops`.
    // ------------------------------------------------------------------
    #[test]
    fn oversized_glyph_is_rejected_without_touching_the_atlas() {
        // 1G cierre: el contrato anterior escribía fuera de la capa.
        let mut atlas = GlyphAtlas::new(1);
        let before = atlas.stats();
        let before_len = atlas.len();
        let before_layers = atlas.layer_count();
        let empty = atlas.empty_entry();

        let entry = match atlas.insert(key(1), 4_000, 4_000, 0, 0) {
            Inserted::Existing(entry) => entry,
            other => panic!("un glifo mayor que la capa no se inserta: {other:?}"),
        };
        assert_eq!(entry, empty, "cae exactamente al glifo vacío");
        assert_eq!(atlas.len(), before_len, "no se crea entrada");
        assert_eq!(atlas.layer_count(), before_layers, "no se toca el packer");
        let stats = atlas.stats();
        assert_eq!(stats.oversized_drops, 1);
        assert_eq!(
            (stats.rasterizations, stats.misses, stats.hits),
            (before.rasterizations, before.misses, before.hits),
            "un descarte no cuenta como hit/miss"
        );
        assert_eq!(
            atlas.peek(&key(1)),
            None,
            "la clave sobredimensionada no queda registrada"
        );
    }

    // ------------------------------------------------------------------
    // 9. ppem distinto → clave distinta → entrada distinta: la nitidez por
    //    escala se logra con entradas separadas por `ppem` (round(size·
    //    scale)), nunca re-escalando un bitmap.
    // ------------------------------------------------------------------
    #[test]
    fn different_ppem_yields_different_entries() {
        let mut atlas = GlyphAtlas::new(1);
        let k16 = GlyphKey {
            ppem: 16,
            ..key(42)
        };
        let k32 = GlyphKey {
            ppem: 32,
            ..key(42)
        };
        assert_ne!(k16, k32, "el ppem es parte de la identidad del glifo");

        let e16 = match atlas.insert(k16, 10, 12, -1, 10) {
            Inserted::Created(entry) => entry,
            other => panic!("ppem 16 crea, fue {other:?}"),
        };
        let e32 = match atlas.insert(k32, 20, 24, -2, 20) {
            Inserted::Created(entry) => entry,
            other => panic!("ppem 32 crea (entrada propia), fue {other:?}"),
        };
        assert_eq!(
            atlas.insert(k16, 10, 12, -1, 10),
            Inserted::Existing(e16),
            "la clave ppem-16 ya estaba"
        );
        assert_eq!(atlas.peek(&k16), Some(e16));
        assert_eq!(atlas.peek(&k32), Some(e32));
        assert_ne!(
            (e16.x, e16.y),
            (e32.x, e32.y),
            "entradas independientes: el packer no re-usó el rect"
        );
        // Cada entrada conserva SUS offsets de swash.
        assert_eq!((e16.left, e16.top), (-1, 10));
        assert_eq!((e32.left, e32.top), (-2, 20));
    }

    // ------------------------------------------------------------------
    // 10. PROPIEDAD: un montón de glifos de tamaños surtidos (LCG
    //     determinista) queda SIN SOLAPES dentro de cada capa, contando el
    //     padding de 1 px — y crece por capas sin invalidar nada.
    // ------------------------------------------------------------------
    #[test]
    fn assorted_glyphs_never_overlap_within_a_layer() {
        let mut atlas = GlyphAtlas::new(1);
        let mut entries: Vec<(GlyphKey, AtlasEntry)> = Vec::new();

        // xorshift64 determinista (sin dependencias).
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let mut created = 0;
        let mut i = 0u32;
        while created < 250 {
            let width = 4 + (next() % 56) as u32;
            let height = 4 + (next() % 56) as u32;
            let glyph = GlyphKey {
                font_key: 9,
                font_index: 0,
                glyph_id: i,
                ppem: 16,
                coords_hash: 0,
            };
            i += 1;
            match atlas.insert(glyph, width, height, 0, 0) {
                Inserted::Created(entry) => {
                    entries.push((glyph, entry));
                    created += 1;
                }
                Inserted::NeedsGrow { grow_to_layers } => {
                    atlas.set_layer_count(grow_to_layers);
                    match atlas.insert(glyph, width, height, 0, 0) {
                        Inserted::Created(entry) => {
                            entries.push((glyph, entry));
                            created += 1;
                        }
                        other => panic!("tras crecer cabe, fue {other:?}"),
                    }
                }
                Inserted::Existing(_) => panic!("claves frescas no colisionan"),
            }
        }
        assert!(
            atlas.layer_count() >= 2,
            "250 glifos de hasta 60px necesitan >1 capa"
        );

        // Brute-force O(n²): rects CON padding disjuntos por capa.
        for (a, (key_a, entry_a)) in entries.iter().enumerate() {
            for (key_b, entry_b) in entries.iter().skip(a + 1) {
                if entry_a.layer != entry_b.layer {
                    continue;
                }
                let ax0 = entry_a.x - GLYPH_PADDING;
                let ay0 = entry_a.y - GLYPH_PADDING;
                let ax1 = entry_a.x + entry_a.width + GLYPH_PADDING;
                let ay1 = entry_a.y + entry_a.height + GLYPH_PADDING;
                let bx0 = entry_b.x - GLYPH_PADDING;
                let by0 = entry_b.y - GLYPH_PADDING;
                let bx1 = entry_b.x + entry_b.width + GLYPH_PADDING;
                let by1 = entry_b.y + entry_b.height + GLYPH_PADDING;
                // Disjuntos en sentido de TEXELS: tocar frontera (ax1 == bx0)
                // es adyacencia legal — los contenidos quedan a 2 px (1 px
                // de padding por lado), nunca se pisan.
                let disjoint = ax1 <= bx0 || bx1 <= ax0 || ay1 <= by0 || by1 <= ay0;
                assert!(
                    disjoint,
                    "{key_a:?} en {ax0}..{ax1}×{ay0}..{ay1} solapa con \
                     {key_b:?} en {bx0}..{bx1}×{by0}..{by1}"
                );
            }
        }

        // Y TODAS las entradas siguen dentro de su capa (con padding).
        for (_, entry) in &entries {
            assert!(entry.layer < atlas.layer_count());
            assert!(entry.x >= GLYPH_PADDING && entry.y >= GLYPH_PADDING);
            assert!(entry.x + entry.width + GLYPH_PADDING <= ATLAS_SIZE);
            assert!(entry.y + entry.height + GLYPH_PADDING <= ATLAS_SIZE);
        }
    }

    // ------------------------------------------------------------------
    // 11. Stats: entradas/capas coherentes y `full_drops` cuenta las
    //     inserciones rechazadas con el atlas YA en su techo.
    // ------------------------------------------------------------------
    /// Llena el atlas con glifos de 500×500 (uno por capa) hasta que una
    /// inserción pida crecer a lo MISMO que ya tiene (techo) y devuelve el id
    /// de glifo que no cupo.
    fn fill_to_ceiling(atlas: &mut GlyphAtlas) -> u32 {
        let mut glyph = 0u32;
        loop {
            glyph += 1;
            match atlas.insert(key(glyph), 500, 500, 0, 0) {
                Inserted::Created(_) => {}
                Inserted::NeedsGrow { grow_to_layers } => {
                    let before = atlas.layer_count();
                    atlas.set_layer_count(grow_to_layers);
                    if atlas.layer_count() == before {
                        return glyph; // techo alcanzado: este glifo no cupo.
                    }
                }
                Inserted::Existing(_) => panic!("claves frescas no colisionan"),
            }
        }
    }

    #[test]
    fn stats_are_consistent_and_full_drops_count_ceiling_rejections() {
        let mut atlas = GlyphAtlas::new(1);
        let fresh = atlas.stats();
        assert_eq!(fresh.layers, atlas.layer_count());
        assert_eq!(fresh.color_layers, 0, "color lazy");
        assert_eq!(fresh.mono_bytes, 512 * 512);
        assert_eq!(fresh.color_bytes, 0);
        assert_eq!(fresh.clears, 0);
        assert_eq!(atlas.full_drops, 0);
        assert_eq!(atlas.evictions, 0);

        let _rejected = fill_to_ceiling(&mut atlas);
        let full = atlas.stats();
        assert_eq!(full.layers, ATLAS_MAX_LAYERS);
        assert_eq!(atlas.full_drops, 1, "la ÚNICA inserción rechazada");
        assert_eq!(full.clears, 0);
        assert_eq!(atlas.evictions, 0);
        assert_eq!(full.misses, atlas.len() as u64 - 1, "reserva excluida");
        assert_eq!(full.rasterizations, full.misses);
    }

    // ------------------------------------------------------------------
    // 12. `clear()` devuelve el atlas a INITIAL y permite repoblar: el glifo
    //     que no cupo se re-asigna on-demand tras el reset.
    // ------------------------------------------------------------------
    #[test]
    fn insert_after_full_triggers_policy_and_clear_repopulates() {
        let mut atlas = GlyphAtlas::new(1);
        let rejected = fill_to_ceiling(&mut atlas);
        let before = atlas.stats();
        assert_eq!(before.layers, ATLAS_MAX_LAYERS);
        assert_eq!(atlas.full_drops, 1);
        let entries_before = atlas.len();
        assert!(entries_before > 1, "había glifos reales que descartar");

        // Política del caller: vaciar y dejar que se re-rasterice on-demand.
        atlas.clear();
        let after = atlas.stats();
        assert_eq!(atlas.layer_count(), ATLAS_INITIAL_LAYERS);
        assert_eq!(
            atlas.len(),
            1,
            "solo queda la reserva del glifo vacío tras el reset"
        );
        assert_eq!(after.layers, ATLAS_INITIAL_LAYERS);
        assert_eq!(after.clears, 1);
        assert_eq!(atlas.evictions, (entries_before - 1) as u64);
        assert_eq!(
            atlas.full_drops, 1,
            "los contadores son acumulados: clear no los reinicia"
        );
        assert_eq!(after.color_layers, 0, "mono clear no crea color");
        assert_eq!(
            (after.rasterizations, after.misses),
            (before.rasterizations, before.misses),
            "clear no pierde los contadores de rasterización"
        );

        // El glifo rechazado por el techo se re-asigna en la pasada siguiente.
        assert!(matches!(
            atlas.insert(key(rejected), 500, 500, 0, 0),
            Inserted::Created(_)
        ));
    }

    // ------------------------------------------------------------------
    // 13. `clear()` resetea SIEMPRE a INITIAL, aunque el atlas se creara con
    //     otro número de capas, y conserva el glifo vacío estable.
    // ------------------------------------------------------------------
    #[test]
    fn clear_resets_to_initial_layers() {
        let mut atlas = GlyphAtlas::new(8);
        let empty_before = atlas.empty_entry();
        for glyph_id in 0..10u32 {
            assert!(matches!(
                atlas.insert(key(glyph_id), 30, 10, 0, 0),
                Inserted::Created(_)
            ));
        }
        assert_eq!(atlas.layer_count(), 8);
        assert_eq!(atlas.evictions, 0);

        atlas.clear();
        assert_eq!(atlas.layer_count(), ATLAS_INITIAL_LAYERS);
        assert_eq!(atlas.len(), 1, "solo la reserva del glifo vacío");
        assert_eq!(atlas.evictions, 10);
        assert_eq!(atlas.stats().clears, 1);
        assert_eq!(
            atlas.empty_entry(),
            empty_before,
            "la reserva del glifo vacío se re-crea en el mismo rect estable"
        );
    }

    // ------------------------------------------------------------------
    // 14. `clear()` sobre un atlas sin glifos reales: no descuenta la
    //     reserva del glifo vacío (saturating_sub) y aun así cuenta el reset.
    // ------------------------------------------------------------------
    #[test]
    fn clear_on_empty_atlas_counts_reset_without_evictions() {
        let mut atlas = GlyphAtlas::new(ATLAS_INITIAL_LAYERS);
        assert_eq!(atlas.len(), 1, "solo la reserva del glifo vacío");

        atlas.clear();

        let stats = atlas.stats();
        assert_eq!(
            stats.clears, 1,
            "el reset se cuenta aunque no hubiera glifos"
        );
        assert_eq!(atlas.evictions, 0, "no se descarta la reserva del vacío");
        assert_eq!(atlas.full_drops, 0);
        assert_eq!(atlas.len(), 1);
        assert_eq!(stats.layers, ATLAS_INITIAL_LAYERS);
        // Un reset vacío no rompe el atlas: sigue sirviendo glifos nuevos.
        assert!(matches!(
            atlas.insert(key(1), 12, 12, 0, 0),
            Inserted::Created(_)
        ));
    }

    // ------------------------------------------------------------------
    // atlas_1g_*: atlas de COLOR independiente y LAZY.
    // ------------------------------------------------------------------
    fn color_key(glyph_id: u32) -> GlyphKey {
        GlyphKey {
            font_key: 21,
            font_index: 0,
            glyph_id,
            ppem: 32,
            coords_hash: 0,
        }
    }

    #[test]
    fn atlas_1g_color_is_lazy_until_first_color_glyph() {
        let mut atlas = GlyphAtlas::new(2);
        assert_eq!(atlas.stats().color_layers, 0);
        assert_eq!(atlas.stats().color_bytes, 0);
        assert!(atlas.color.is_none());

        assert!(matches!(
            atlas.insert(key(1), 16, 16, 0, 0),
            Inserted::Created(_)
        ));
        assert_eq!(atlas.stats().color_layers, 0, "mono no crea color");

        let entry = match atlas.insert_kind(color_key(1), GlyphKind::Color, 16, 16, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("primer color crea, fue {other:?}"),
        };
        assert_eq!(entry.kind, GlyphKind::Color);
        assert_eq!(atlas.stats().color_layers, COLOR_INITIAL_LAYERS);
        assert_eq!(atlas.stats().layers, 2, "mono intacto");
    }

    #[test]
    fn atlas_1g_color_reinsertion_is_hit() {
        let mut atlas = GlyphAtlas::new(1);
        let first = atlas.insert_kind(color_key(7), GlyphKind::Color, 20, 20, -1, 15);
        let second = atlas.insert_kind(color_key(7), GlyphKind::Color, 20, 20, -1, 15);
        let (a, b) = match (first, second) {
            (Inserted::Created(a), Inserted::Existing(b)) => (a, b),
            other => panic!("esperaba Created y luego Existing: {other:?}"),
        };
        assert_eq!(a, b);
        let stats = atlas.stats();
        assert_eq!((stats.rasterizations, stats.misses, stats.hits), (1, 1, 1));
    }

    #[test]
    fn atlas_1g_same_glyph_in_two_fonts_are_distinct_entries() {
        let mut atlas = GlyphAtlas::new(1);
        let a = color_key(5);
        let b = GlyphKey { font_key: 22, ..a };
        let ea = match atlas.insert_kind(a, GlyphKind::Color, 24, 24, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("fuente A crea, fue {other:?}"),
        };
        let eb = match atlas.insert_kind(b, GlyphKind::Color, 24, 24, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("fuente B crea, fue {other:?}"),
        };
        assert_ne!(ea, eb);
        assert_eq!(atlas.peek(&a), Some(ea));
        assert_eq!(atlas.peek(&b), Some(eb));
    }

    /// Llena el atlas color (500×500: uno por capa) hasta el techo y devuelve
    /// el glyph id rechazado.
    fn fill_color_to_ceiling(atlas: &mut GlyphAtlas) -> u32 {
        let mut glyph = 0u32;
        loop {
            glyph += 1;
            match atlas.insert_kind(color_key(glyph), GlyphKind::Color, 500, 500, 0, 0) {
                Inserted::Created(_) => {}
                Inserted::NeedsGrow { grow_to_layers } => {
                    let before = atlas.color_layer_count();
                    atlas.set_color_layer_count(grow_to_layers);
                    if atlas.color_layer_count() == before {
                        return glyph;
                    }
                }
                Inserted::Existing(_) => panic!("claves frescas no colisionan"),
            }
        }
    }

    #[test]
    fn atlas_1g_color_grows_to_ceiling_without_touching_mono() {
        let mut atlas = GlyphAtlas::new(1);
        let mono_layers = atlas.layer_count();
        let rejected = fill_color_to_ceiling(&mut atlas);
        assert_eq!(atlas.color_layer_count(), COLOR_MAX_LAYERS);
        assert_eq!(atlas.layer_count(), mono_layers, "mono intacto");
        assert_eq!(
            atlas.insert_kind(color_key(rejected), GlyphKind::Color, 500, 500, 0, 0),
            Inserted::NeedsGrow {
                grow_to_layers: COLOR_MAX_LAYERS
            }
        );
        atlas.set_color_layer_count(COLOR_MAX_LAYERS * 4);
        assert_eq!(atlas.color_layer_count(), COLOR_MAX_LAYERS);
        let bytes = (512u64 * 512 * 4) * u64::from(COLOR_MAX_LAYERS);
        assert_eq!(atlas.stats().color_bytes, bytes);
        assert_eq!(bytes, 16 * 1024 * 1024, "techo de 16 MiB");
    }

    #[test]
    fn atlas_1g_color_reset_is_independent_from_mono() {
        let mut atlas = GlyphAtlas::new(1);
        let mono = match atlas.insert(key(1), 20, 20, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("mono crea, fue {other:?}"),
        };
        let color = match atlas.insert_kind(color_key(1), GlyphKind::Color, 20, 20, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("color crea, fue {other:?}"),
        };
        assert_eq!(color.kind, GlyphKind::Color);
        let mono_layers = atlas.layer_count();
        let color_layers = atlas.color_layer_count();

        atlas.clear_color();
        assert_eq!(atlas.color_layer_count(), COLOR_INITIAL_LAYERS);
        assert_eq!(atlas.peek(&color_key(1)), None, "solo queda el vacío color");
        assert_eq!(atlas.peek(&key(1)), Some(mono), "mono intacto");
        assert_eq!(atlas.layer_count(), mono_layers);
        let stats = atlas.stats();
        assert_eq!((stats.color_clears, stats.clears), (1, 0));
        assert_eq!(stats.color_layers, COLOR_INITIAL_LAYERS, "lazy ya existe");

        // Reinsertar color y vaciar el MONO: el color sobrevive.
        let color = match atlas.insert_kind(color_key(1), GlyphKind::Color, 20, 20, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("recolor crea, fue {other:?}"),
        };
        atlas.clear();
        assert_eq!(atlas.layer_count(), ATLAS_INITIAL_LAYERS);
        assert_eq!(atlas.color_layer_count(), color_layers);
        assert_eq!(atlas.peek(&color_key(1)), Some(color), "color intacto");
        let stats = atlas.stats();
        assert_eq!((stats.clears, stats.color_clears), (1, 1));
        assert_eq!(stats.color_layers, color_layers);
    }

    #[test]
    fn atlas_1g_stats_report_layers_bytes_and_counters() {
        let mut atlas = GlyphAtlas::new(2);
        let _ = atlas.insert(key(1), 10, 10, 0, 0);
        let _ = atlas.insert(key(1), 10, 10, 0, 0);
        let _ = atlas.insert_kind(color_key(1), GlyphKind::Color, 10, 10, 0, 0);
        let stats = atlas.stats();
        assert_eq!(stats.layers, 2);
        assert_eq!(stats.color_layers, 1);
        assert_eq!(stats.mono_bytes, 2 * 512 * 512);
        assert_eq!(stats.color_bytes, 4 * 512 * 512);
        assert_eq!(stats.rasterizations, 2);
        assert_eq!(stats.misses, 2);
        assert_eq!(stats.hits, 1);
        assert_eq!((stats.clears, stats.color_clears), (0, 0));
    }

    // ------------------------------------------------------------------
    // 15. Bitmap mayor que una capa (600×600): NO se inserta ni sube; cae al
    //     glifo vacío y se cuenta en `oversized_drops` sin tocar el packer.
    // ------------------------------------------------------------------
    #[test]
    fn oversized_bitmap_falls_back_to_empty_without_touching_atlas() {
        let mut atlas = GlyphAtlas::new(1);
        let before = atlas.stats();
        let before_len = atlas.len();
        let before_layers = atlas.layer_count();
        let empty = atlas.empty_entry();

        let entry = match atlas.insert(key(1), 600, 600, -2, 50) {
            Inserted::Existing(entry) => entry,
            other => panic!("un bitmap mayor que la capa no se inserta: {other:?}"),
        };
        assert_eq!(entry, empty, "cae exactamente al glifo vacío mono");
        assert_eq!(atlas.len(), before_len, "no se crea entrada");
        assert_eq!(atlas.layer_count(), before_layers, "no se toca el packer");
        let stats = atlas.stats();
        assert_eq!(stats.oversized_drops, 1);
        assert_eq!(
            (stats.rasterizations, stats.misses, stats.hits),
            (before.rasterizations, before.misses, before.hits),
            "un descarte no cuenta como hit/miss"
        );
        assert_eq!(
            atlas.peek(&key(1)),
            None,
            "la clave sobredimensionada no queda registrada"
        );
        // Un glifo normal posterior se inserta con normalidad.
        assert!(matches!(
            atlas.insert(key(2), 20, 20, 0, 0),
            Inserted::Created(_)
        ));
    }

    #[test]
    fn oversized_color_bitmap_falls_back_to_color_empty_without_touching_atlas() {
        let mut atlas = GlyphAtlas::new(1);
        // Crea el atlas color lazy con un glifo normal para observar que el
        // bitmap sobredimensionado no altera capas ni entradas.
        let normal = match atlas.insert_kind(color_key(1), GlyphKind::Color, 16, 16, 0, 0) {
            Inserted::Created(entry) => entry,
            other => panic!("color normal crea, fue {other:?}"),
        };
        let before = atlas.stats();
        let empty = atlas.empty_entry_for(GlyphKind::Color);

        let entry = match atlas.insert_kind(color_key(2), GlyphKind::Color, 600, 600, 0, 0) {
            Inserted::Existing(entry) => entry,
            other => panic!("un color mayor que la capa no se inserta: {other:?}"),
        };
        assert_eq!(entry, empty, "cae al glifo vacío COLOR");
        assert_eq!(entry.kind, GlyphKind::Color);
        assert_eq!(atlas.stats().oversized_drops, 1);
        assert_eq!(
            atlas.stats().color_entries,
            before.color_entries,
            "no se crea entrada"
        );
        assert_eq!(
            atlas.color_layer_count(),
            before.color_layers,
            "no se toca el packer"
        );
        assert_eq!(atlas.peek(&color_key(2)), None);
        assert_eq!(
            atlas.peek(&color_key(1)),
            Some(normal),
            "la entrada color normal sigue viva"
        );
        // Un color normal posterior se inserta con normalidad.
        assert!(matches!(
            atlas.insert_kind(color_key(3), GlyphKind::Color, 20, 20, 0, 0),
            Inserted::Created(_)
        ));
    }
}
