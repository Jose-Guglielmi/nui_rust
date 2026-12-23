//! Snapshot de diagnóstico del subsistema de render: recursos GPU estimados,
//! contadores del último frame ENVIADO a `Queue::present` y tipos puros de
//! timings CPU/reporte para el observer F02.
//!
//! # Alcance y límites (deliberados)
//!
//! * **Sin tiempos de GPU**: este módulo no consulta timestamps, queries ni
//!   fences. Es un snapshot de contabilidad pura tomado a pedido por el
//!   llamador ([`crate::renderer::Renderer::render_stats`]).
//! * **Timings CPU opcionales (F02)**: [`FrameTimings`] y [`FrameReport`] son
//!   tipos puros para el observer de [`crate::run_with_observer`]. Las
//!   duraciones son de CPU (`std::time::Instant`) y solo se toman cuando hay
//!   observer configurado; no son tiempos de GPU ni incluyen el acquire de la
//!   superficie.
//! * **Bytes SOLICITADOS, no VRAM real**: [`GpuResourceStats`] suma el tamaño
//!   lógico con el que el renderer pide recursos a `wgpu` (capacity de sus
//!   buffers, capas del atlas, dimensiones de sus texturas). NO incluye las
//!   allocations internas del driver/allocator, la superficie ni el swapchain,
//!   pipelines, bind groups, samplers, staging ni copias internas del backend.
//!   Tampoco es RSS ni memoria residente del proceso.
//! * **Sin GPU ni `wgpu`**: todas las estimaciones son funciones puras sobre
//!   enteros; se pueden probar sin ventana ni device. El renderer solo aporta
//!   las capacidades/dimensiones vigentes.
//! * **Semántica de overflow**: todas las multiplicaciones y sumas se hacen en
//!   `u64` con aritmética SATURANTE. Si un cálculo excediera `u64::MAX`
//!   (irrealizable con los límites reales de `wgpu`), el campo queda en
//!   `u64::MAX` en vez de desbordar o devolver un error. El snapshot nunca
//!   falla.
//! * **Contadores exactos, no estimados**: [`FrameCounts`] se incrementa en el
//!   MISMO punto del render pass donde se emite cada `draw` (o donde se decide
//!   saltar una primitiva). No se infiere el número de draws del tamaño de la
//!   escena.
//!
//! # Contrato de [`FrameCounts`]
//!
//! Un [`FrameCounts`] describe UN frame enviado a `Queue::present`:
//!
//! * [`FrameCounts::spans_total`] cuenta TODOS los tramos recorridos
//!   ([`crate::scene::SceneSpan`]), incluidos los que se saltan.
//! * Un tramo saltado se clasifica en UNA sola razón: clip vacío
//!   ([`FrameCounts::spans_skipped_clip`]) o rango vacío
//!   ([`FrameCounts::spans_skipped_empty`]); el clip tiene precedencia. Por
//!   construcción `spans_skipped == spans_skipped_clip + spans_skipped_empty`,
//!   sin dobles conteos.
//! * Los contadores `*_skipped_*` de texturas y canvases son POR PRIMITIVA
//!   dentro de un tramo que sí se procesó: un tramo con clip vacío suma a
//!   `spans_skipped_clip`, no a los skips por primitiva.
//! * [`FrameCounts::draw_calls`] es EXACTO: se incrementa junto a cada
//!   `RenderPass::draw` emitido (un draw por tramo de rects/texto, uno por
//!   textura y uno por canvas dibujado).
//! * [`FrameCounts::rect_instances`] y [`FrameCounts::glyph_instances`] suman
//!   las instancias realmente dibujadas (el `len` del tramo, nunca el tamaño
//!   de la escena completa). [`FrameCounts::texture_quads`] cuenta un quad por
//!   draw de textura; [`FrameCounts::canvases_drawn`] y
//!   [`FrameCounts::canvas_segments_drawn`] cuentan canvases y segmentos
//!   efectivamente dibujados.

use std::time::{Duration, Instant};

use crate::glyph_atlas::ATLAS_SIZE;

/// Bytes por píxel de las texturas de aplicación: el renderer las crea como
/// `Rgba8UnormSrgb` (4 bytes por píxel, sin padding de fila).
const RGBA8_BYTES_PER_PIXEL: u64 = 4;

/// Bytes por texel del atlas de glifos: `R8Unorm` (1 byte por texel).
const ATLAS_BYTES_PER_TEXEL: u64 = 1;

/// Convierte un `usize` a `u64` saturando si la plataforma fuera más ancha que
/// `u64` (no ocurre en los targets soportados; el `unwrap_or` evita `unwrap`).
fn usize_to_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// Producto saturado `count × unit_bytes` en `u64`.
///
/// Se usa para todas las estimaciones: si el producto excede `u64::MAX`, el
/// resultado es `u64::MAX` (semántica explícita del módulo, nunca pánico).
#[must_use]
pub(crate) fn request_bytes(count: u64, unit_bytes: u64) -> u64 {
    count.saturating_mul(unit_bytes)
}

/// Bytes de un buffer de instancias: `capacity` (en instancias) × `stride`
/// (bytes por instancia). Es el tamaño LÓGICO pedido a
/// `Device::create_buffer`, no la allocation física del driver.
#[must_use]
pub(crate) fn buffer_bytes(capacity: usize, stride_bytes: usize) -> u64 {
    request_bytes(usize_to_u64(capacity), usize_to_u64(stride_bytes))
}

/// Bytes de la textura del atlas: `layers × ATLAS_SIZE² × 1 byte` (formato
/// `R8Unorm`). El ancho y alto de cada capa son fijos
/// ([`crate::glyph_atlas::ATLAS_SIZE`]).
#[must_use]
pub(crate) fn atlas_texture_bytes(layers: u32) -> u64 {
    let texels_per_layer = request_bytes(u64::from(ATLAS_SIZE), u64::from(ATLAS_SIZE));
    request_bytes(
        request_bytes(u64::from(layers), texels_per_layer),
        ATLAS_BYTES_PER_TEXEL,
    )
}

/// Bytes de una textura de aplicación `Rgba8UnormSrgb`: `ancho × alto × 4`.
/// `0 × 0` da 0; las dimensiones son las ya validadas por el renderer al
/// crear/actualizar la textura GPU.
#[must_use]
pub(crate) fn texture_payload_bytes(width: u32, height: u32) -> u64 {
    request_bytes(
        request_bytes(u64::from(width), u64::from(height)),
        RGBA8_BYTES_PER_PIXEL,
    )
}

/// Arranca un cronómetro de etapa SOLO si el observer está activo.
///
/// Es la puerta única del gating de timings: con `enabled == false` no se llama
/// a [`Instant::now`] (no hay reloj por frame sin observer). El llamador guarda
/// el `Option<Instant>` y lo pasa a [`timing_elapsed`] al terminar la etapa.
#[must_use]
pub(crate) fn timing_start(enabled: bool) -> Option<Instant> {
    if enabled { Some(Instant::now()) } else { None }
}

/// Cierra un cronómetro de etapa: `0` cuando la etapa no se midió.
///
/// `None` significa "observación desactivada o etapa no ejecutada"; no se
/// inventa una duración. Cuando hay `Some(start)`, devuelve el tiempo de CPU
/// realmente transcurrido desde [`timing_start`].
#[must_use]
pub(crate) fn timing_elapsed(start: Option<Instant>) -> Duration {
    start.map_or(Duration::ZERO, |start| start.elapsed())
}

/// Estimación de los recursos GPU que el renderer mantiene vivos, en el
/// momento de tomar el snapshot.
///
/// # Qué suma `total_bytes`
///
/// Solo las cuatro familias de recursos con tamaño lógico propio:
///
/// 1. buffers de instancias de rects, glifos y texturas (capacidad × stride);
/// 2. vertex buffer de cada canvas vivo (capacidad × stride de línea);
/// 3. textura del atlas (`capas × 512 × 512 × 1`);
/// 4. texturas de aplicación subidas (`ancho × alto × 4` cada una).
///
/// **Excluye** (a propósito) todo lo que no es un recurso con tamaño pedido
/// por el renderer: allocations del driver/allocator, superficie y swapchain,
/// pipelines, bind groups, samplers, staging, el uniform de proyección (16 B)
/// y RSS. Por eso `total_bytes` NO debe presentarse como "VRAM usada".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GpuResourceStats {
    /// Capacidad del buffer de instancias de rects, EN INSTANCIAS.
    pub rect_instance_capacity: u64,
    /// Bytes pedidos para el buffer de instancias de rects.
    pub rect_instance_buffer_bytes: u64,
    /// Capacidad del buffer de instancias de glifos, EN INSTANCIAS.
    pub glyph_instance_capacity: u64,
    /// Bytes pedidos para el buffer de instancias de glifos.
    pub glyph_instance_buffer_bytes: u64,
    /// Capacidad del buffer de instancias de textura, EN INSTANCIAS.
    pub texture_instance_capacity: u64,
    /// Bytes pedidos para el buffer de instancias de textura.
    pub texture_instance_buffer_bytes: u64,
    /// Número de canvases con vertex buffer vivo.
    pub canvas_buffers: u64,
    /// Suma de bytes pedidos para los vertex buffers de canvas.
    pub canvas_vertex_buffer_bytes: u64,
    /// Capas REALES de la textura GPU del atlas.
    ///
    /// Puede superar [`crate::glyph_atlas::AtlasStats::layers`] tras un reset
    /// del packer: el atlas lógico vuelve a
    /// [`crate::glyph_atlas::ATLAS_INITIAL_LAYERS`], pero la textura GPU
    /// conserva sus capas hasta el próximo crecimiento.
    pub atlas_layers: u32,
    /// Bytes pedidos para la textura `Texture2DArray` del atlas.
    pub atlas_texture_bytes: u64,
    /// Texturas de aplicación actualmente subidas a la GPU.
    pub uploaded_textures: u64,
    /// Suma de bytes de píxeles (`RGBA8`) de esas texturas de aplicación.
    pub texture_payload_bytes: u64,
    /// Suma saturada de todos los bytes pedidos por las cuatro familias
    /// anteriores. `u64::MAX` significa saturación (ver doc del módulo), no un
    /// tamaño real.
    pub total_bytes: u64,
}

impl GpuResourceStats {
    /// Construye el snapshot a partir de las capacidades/dimensiones vigentes.
    ///
    /// Es una función pura (sin `wgpu`): el renderer pasa sus `capacity` de
    /// buffers, el par `(stride de instancia de textura, stride de vértice de
    /// canvas)`, las capacidades de sus canvases, las capas reales de la
    /// textura del atlas y las dimensiones de las texturas subidas. En tests
    /// se pasan valores sintéticos con la misma semántica.
    ///
    /// Los iteradores se consumen UNA vez; no se aloca ni se guarda una lista
    /// intermedia.
    #[must_use]
    pub(crate) fn estimate(
        rect_instance_capacity: usize,
        glyph_instance_capacity: usize,
        texture_instance_capacity: usize,
        // `(texture_instance_stride, canvas_vertex_stride)`; se agrupan para
        // mantener la firma legible y usar los strides REALES del renderer.
        instance_strides: (usize, usize),
        canvas_capacities: impl IntoIterator<Item = usize>,
        atlas_layers: u32,
        textures: impl IntoIterator<Item = (u32, u32)>,
    ) -> Self {
        let (texture_instance_stride_bytes, canvas_vertex_stride_bytes) = instance_strides;
        let rect_instance_buffer_bytes =
            buffer_bytes(rect_instance_capacity, crate::scene::INSTANCE_SIZE_BYTES);
        let glyph_instance_buffer_bytes = buffer_bytes(
            glyph_instance_capacity,
            crate::scene::GLYPH_INSTANCE_SIZE_BYTES,
        );
        let texture_instance_buffer_bytes =
            buffer_bytes(texture_instance_capacity, texture_instance_stride_bytes);

        let mut canvas_buffers = 0u64;
        let mut canvas_vertex_buffer_bytes = 0u64;
        for capacity in canvas_capacities {
            canvas_buffers = canvas_buffers.saturating_add(1);
            canvas_vertex_buffer_bytes = canvas_vertex_buffer_bytes
                .saturating_add(buffer_bytes(capacity, canvas_vertex_stride_bytes));
        }

        let atlas_bytes = atlas_texture_bytes(atlas_layers);

        let mut uploaded_textures = 0u64;
        let mut uploaded_texture_bytes = 0u64;
        for (width, height) in textures {
            uploaded_textures = uploaded_textures.saturating_add(1);
            uploaded_texture_bytes =
                uploaded_texture_bytes.saturating_add(texture_payload_bytes(width, height));
        }

        let total_bytes = rect_instance_buffer_bytes
            .saturating_add(glyph_instance_buffer_bytes)
            .saturating_add(texture_instance_buffer_bytes)
            .saturating_add(canvas_vertex_buffer_bytes)
            .saturating_add(atlas_bytes)
            .saturating_add(uploaded_texture_bytes);

        Self {
            rect_instance_capacity: usize_to_u64(rect_instance_capacity),
            rect_instance_buffer_bytes,
            glyph_instance_capacity: usize_to_u64(glyph_instance_capacity),
            glyph_instance_buffer_bytes,
            texture_instance_capacity: usize_to_u64(texture_instance_capacity),
            texture_instance_buffer_bytes,
            canvas_buffers,
            canvas_vertex_buffer_bytes,
            atlas_layers,
            atlas_texture_bytes: atlas_bytes,
            uploaded_textures,
            texture_payload_bytes: uploaded_texture_bytes,
            total_bytes,
        }
    }
}

/// Contadores del ÚLTIMO frame ENVIADO a `Queue::present`.
///
/// # Semántica
///
/// * Se construyen en cero ([`FrameCounts::default`]) y el renderer los
///   REEMPLAZA al llegar a `Queue::present` (el nombre histórico `Presented`).
///   Ese punto NO confirma ejecución en GPU ni visualización: solo que el frame
///   se codificó, se envió a la queue y su textura se entregó a
///   `Queue::present`. Un frame saltado (timeout, ventana ocluida, superficie
///   desactualizada) o un error de adquisición NO los toca: el snapshot sigue
///   describiendo el último envío. Antes del primer envío todos los campos son
///   0.
/// * `spans_total` incluye los tramos saltados. `spans_skipped` es la suma
///   exacta de `spans_skipped_clip` y `spans_skipped_empty` (razones
///   excluyentes; el clip tiene precedencia).
/// * `draw_calls` se incrementa en el punto exacto de cada
///   `RenderPass::draw`; los contadores de instancias/segmentos solo suman lo
///   que ese draw cubre. El `clear` del render pass y `queue.submit` NO son
///   draws y no se cuentan.
/// * Los skips por primitiva (`textures_skipped_*`, `canvases_skipped_*`) se
///   cuentan solo dentro de tramos procesados; un tramo saltado por clip o
///   rango vacío no suma ahí (evita doble conteo).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameCounts {
    /// Tramos de la escena recorridos en el frame (incluye saltados).
    pub spans_total: u64,
    /// Tramos saltados completos (clip vacío o rango vacío).
    pub spans_skipped: u64,
    /// Subconjunto de `spans_skipped`: clip vacío (`SpanScissor::Skip`).
    pub spans_skipped_clip: u64,
    /// Subconjunto de `spans_skipped`: `len == 0` en un tramo.
    pub spans_skipped_empty: u64,
    /// Draw calls emitidos exactamente en este frame (todos los pipelines).
    pub draw_calls: u64,
    /// Instancias de rect dibujadas (suma de `len` de tramos dibujados).
    pub rect_instances: u64,
    /// Instancias de glifo dibujadas (suma de `len` de tramos dibujados).
    pub glyph_instances: u64,
    /// Quads de textura dibujados (un draw por textura; 1 instancia cada uno).
    pub texture_quads: u64,
    /// Canvases dibujados (un draw por canvas con geometría válida).
    pub canvases_drawn: u64,
    /// Segmentos de línea dibujados: suma el `segment_count` (`usize`) del
    /// canvas dibujado. Supuesto PREEXISTENTE (no se amplía en este slice): el
    /// renderer castea ese valor a `u32` para el rango de `draw`.
    pub canvas_segments_drawn: u64,
    /// Texturas saltadas: índice fuera de la escena o sin textura GPU
    /// (id ausente/upload saltado).
    pub textures_skipped_absent: u64,
    /// Texturas saltadas por rect degenerado (`ancho <= 0` o `alto <= 0`).
    pub textures_skipped_degenerate: u64,
    /// Canvases saltados: índice fuera de la escena o sin entrada GPU
    /// (handle ausente, buffer degenerado o sin segmentos válidos).
    pub canvases_skipped_absent: u64,
    /// Canvases saltados porque la entrada GPU existe pero no tiene segmentos.
    pub canvases_skipped_empty: u64,
    /// Canvases saltados porque la geometría cacheada se empaquetó para otro
    /// rect destino (supuesto "un handle = un rect").
    pub canvases_skipped_stale_rect: u64,
}

impl FrameCounts {
    /// Cuenta un tramo recorrido (antes de decidir si se dibuja o salta).
    pub(crate) fn count_span(&mut self) {
        self.spans_total = self.spans_total.saturating_add(1);
    }

    /// Cuenta un tramo saltado por clip vacío (precedencia sobre rango vacío).
    pub(crate) fn skip_span_clip(&mut self) {
        self.spans_skipped = self.spans_skipped.saturating_add(1);
        self.spans_skipped_clip = self.spans_skipped_clip.saturating_add(1);
    }

    /// Cuenta un tramo saltado por rango vacío (`len == 0`).
    pub(crate) fn skip_span_empty(&mut self) {
        self.spans_skipped = self.spans_skipped.saturating_add(1);
        self.spans_skipped_empty = self.spans_skipped_empty.saturating_add(1);
    }

    /// Registra un draw de rects con `instances` instancias.
    pub(crate) fn count_rect_draw(&mut self, instances: u32) {
        self.draw_calls = self.draw_calls.saturating_add(1);
        self.rect_instances = self.rect_instances.saturating_add(u64::from(instances));
    }

    /// Registra un draw de texto con `instances` glifos.
    pub(crate) fn count_glyph_draw(&mut self, instances: u32) {
        self.draw_calls = self.draw_calls.saturating_add(1);
        self.glyph_instances = self.glyph_instances.saturating_add(u64::from(instances));
    }

    /// Registra un draw de textura (un quad).
    pub(crate) fn count_texture_draw(&mut self) {
        self.draw_calls = self.draw_calls.saturating_add(1);
        self.texture_quads = self.texture_quads.saturating_add(1);
    }

    /// Registra una textura saltada por ausencia de recurso.
    pub(crate) fn count_texture_skip_absent(&mut self) {
        self.textures_skipped_absent = self.textures_skipped_absent.saturating_add(1);
    }

    /// Registra una textura saltada por rect degenerado.
    pub(crate) fn count_texture_skip_degenerate(&mut self) {
        self.textures_skipped_degenerate = self.textures_skipped_degenerate.saturating_add(1);
    }

    /// Registra un draw de canvas con `segments` segmentos.
    pub(crate) fn count_canvas_draw(&mut self, segments: usize) {
        self.draw_calls = self.draw_calls.saturating_add(1);
        self.canvases_drawn = self.canvases_drawn.saturating_add(1);
        self.canvas_segments_drawn = self
            .canvas_segments_drawn
            .saturating_add(usize_to_u64(segments));
    }

    /// Registra un canvas saltado por ausencia de recurso.
    pub(crate) fn count_canvas_skip_absent(&mut self) {
        self.canvases_skipped_absent = self.canvases_skipped_absent.saturating_add(1);
    }

    /// Registra un canvas saltado porque su entrada GPU no tiene segmentos.
    pub(crate) fn count_canvas_skip_empty(&mut self) {
        self.canvases_skipped_empty = self.canvases_skipped_empty.saturating_add(1);
    }

    /// Registra un canvas saltado porque su geometría cacheada apunta a otro
    /// rect destino.
    pub(crate) fn count_canvas_skip_stale_rect(&mut self) {
        self.canvases_skipped_stale_rect = self.canvases_skipped_stale_rect.saturating_add(1);
    }
}

/// Snapshot completo del renderer: atlas + recursos GPU estimados + contadores
/// del último frame enviado a `Queue::present`.
///
/// Es un valor `Copy` de tamaño fijo (sin `Vec` ni préstamos): el llamador
/// puede guardarlo, compararlo y mostrarlo sin retener el [`Renderer`].
///
/// [`Renderer`]: crate::renderer::Renderer
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderStats {
    /// Estadísticas acumuladas del atlas de glifos (misma estructura que
    /// [`crate::renderer::Renderer::atlas_stats`]). Sus capas son las LÓGICAS
    /// del packer; las REALES de la textura GPU están en
    /// [`GpuResourceStats::atlas_layers`].
    pub atlas: crate::glyph_atlas::AtlasStats,
    /// Estimación de recursos GPU vivos (bytes pedidos; ver
    /// [`GpuResourceStats`]).
    pub resources: GpuResourceStats,
    /// Contadores del último frame ENVIADO a `Queue::present` (cero hasta el
    /// primero; no confirma visualización).
    pub frame: FrameCounts,
}

/// Tiempos **CPU** de un intento de frame, medidos solo cuando hay un
/// [`FrameObserver`](crate::config::FrameObserver) configurado.
///
/// # Semántica
///
/// * Todas las duraciones son de CPU (`std::time::Instant`), NUNCA de GPU: no
///   se usan timestamps, queries ni fences, y no se espera a que el GPU termine
///   el frame.
/// * `layout` cubre el bloque de layout del intento: el chequeo
///   `needs_layout`, `compute_layout` si corre y el hook post-layout. Si el
///   intento retorna antes de ese bloque (p. ej. sin renderer), queda en `0`:
///   no se finge trabajo completo.
/// * `scene` cubre el chequeo `needs_scene` y `build_scene` cuando corre. Sin
///   esas llamadas en el intento, `0`.
/// * `pack` cubre el trabajo CPU del renderer tras adquirir la textura:
///   empaquetado, subida y sincronización de instancias/texturas/canvases,
///   incluidas las escrituras a la queue (`queue.write_buffer`). No incluye el
///   `get_current_texture` (acquire).
/// * `submit` cubre la codificación de comandos, `queue.submit` y
///   `queue.present`, todo en CPU; no espera al GPU ni lee resultados.
/// * Un frame saltado (timeout/ocluido/outdated) no ejecuta `pack` ni `submit`:
///   ambos quedan en `0`. El acquire no se atribuye a ninguna etapa, así que la
///   suma de estos campos NO es el tiempo total del frame.
/// * Sin observer no se toma ningún `Instant` y todos los campos son `0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameTimings {
    /// CPU del bloque de layout del intento (ver doc del tipo).
    pub layout: Duration,
    /// CPU del bloque de escena del intento (ver doc del tipo).
    pub scene: Duration,
    /// CPU de empaquetado/subida/sincronización y escrituras a la queue.
    pub pack: Duration,
    /// CPU de codificación de comandos + `queue.submit` + `queue.present`.
    pub submit: Duration,
}

/// Reporte de un intento de frame entregado al
/// [`FrameObserver`](crate::config::FrameObserver).
///
/// Es un valor puro `Copy` (sin préstamos): el observer puede guardarlo o
/// compararlo sin retener el renderer, el árbol ni la ventana — el callback no
/// recibe ninguno de esos objetos.
///
/// # Semántica de `stats` y `presented`
///
/// * `presented` describe **este** intento: `true` solo si se codificó el
///   frame y su textura se entregó a `Queue::present`.
/// * `stats.frame` describe el **último frame enviado a `Queue::present`**, no
///   necesariamente este intento. Si el intento actual se saltó
///   (`presented == false`), conserva el último envío anterior (queda "stale" a
///   propósito); antes del primer present todos sus contadores son cero.
///   `stats.atlas`/`stats.resources` son el estado del renderer en el momento
///   de construir el reporte (no un historial del último present).
/// * El snapshot de `stats` (incluidos los mapas de recursos) solo se construye
///   cuando hay observer activo; con `run` clásico no hay coste por frame.
///
/// Un panic del observer NO se captura: mismo contrato que
/// [`FrameHandler`](crate::config::FrameHandler).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameReport {
    /// ¿Este intento llegó a `Queue::present`?
    pub presented: bool,
    /// Snapshot del renderer al construir el reporte; su `frame` son los
    /// contadores del último envío a `Queue::present` (stale si este se saltó).
    pub stats: RenderStats,
    /// Tiempos CPU de este intento (cero en las etapas no ejecutadas).
    pub timings: FrameTimings,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::{LINE_INSTANCE_SIZE_BYTES, TEXTURE_INSTANCE_SIZE_BYTES};
    use crate::scene::{GLYPH_INSTANCE_SIZE_BYTES, INSTANCE_SIZE_BYTES};

    /// Stride del vertex buffer de canvas (constante REAL del renderer).
    const CANVAS_STRIDE: usize = LINE_INSTANCE_SIZE_BYTES;
    /// Stride del buffer de instancias de textura (constante REAL del renderer).
    const TEXTURE_STRIDE: usize = TEXTURE_INSTANCE_SIZE_BYTES;

    /// Snapshot determinista para probar los tipos de reporte sin GPU.
    fn sample_stats() -> RenderStats {
        RenderStats {
            atlas: crate::glyph_atlas::AtlasStats {
                entries: 3,
                layers: 2,
                full_drops: 4,
                clears: 1,
                evictions: 5,
                color_entries: 1,
                color_layers: 1,
                color_full_drops: 0,
                color_clears: 0,
                color_evictions: 0,
                mono_bytes: 2 * 512 * 512,
                color_bytes: 4 * 512 * 512,
                rasterizations: 3,
                hits: 0,
                misses: 3,
                oversized_drops: 0,
            },
            resources: GpuResourceStats {
                uploaded_textures: 2,
                total_bytes: 4096,
                ..GpuResourceStats::default()
            },
            frame: FrameCounts {
                spans_total: 7,
                draw_calls: 3,
                rect_instances: 9,
                ..FrameCounts::default()
            },
        }
    }

    #[test]
    fn frame_timings_default_is_zeroed() {
        let timings = FrameTimings::default();
        assert_eq!(timings.layout, Duration::ZERO);
        assert_eq!(timings.scene, Duration::ZERO);
        assert_eq!(timings.pack, Duration::ZERO);
        assert_eq!(timings.submit, Duration::ZERO);
    }

    #[test]
    fn frame_report_is_copy_and_keeps_last_presented_stats_on_skip() {
        let stats = sample_stats();
        let report = FrameReport {
            presented: false,
            stats,
            timings: FrameTimings {
                layout: Duration::from_micros(11),
                scene: Duration::from_micros(22),
                pack: Duration::ZERO,
                submit: Duration::ZERO,
            },
        };

        // `Copy`: el reporte se duplica sin mover ni alocar.
        let copy = report;
        assert_eq!(copy, report);
        assert!(!copy.presented);
        // En un frame saltado, `stats` sigue siendo el último presentado.
        assert_eq!(copy.stats, stats);
        assert_eq!(copy.stats.frame.draw_calls, 3);
        assert_eq!(copy.timings.pack, Duration::ZERO);
        assert_eq!(copy.timings.submit, Duration::ZERO);
    }

    #[test]
    fn optional_timing_helpers_are_gated_without_taking_a_clock() {
        // Desactivado: no se crea `Instant` alguno.
        assert!(timing_start(false).is_none());
        assert_eq!(timing_elapsed(None), Duration::ZERO);

        // Activado: se mide el tiempo real transcurrido (no una constante).
        let start = timing_start(true);
        assert!(start.is_some());
        assert!(timing_elapsed(start) < Duration::from_secs(60));
    }

    #[test]
    fn empty_estimate_is_all_zero() {
        let stats = GpuResourceStats::estimate(
            0,
            0,
            0,
            (TEXTURE_STRIDE, CANVAS_STRIDE),
            std::iter::empty::<usize>(),
            0,
            std::iter::empty::<(u32, u32)>(),
        );
        assert_eq!(stats, GpuResourceStats::default());
        assert_eq!(stats.total_bytes, 0);
        assert_eq!(stats.atlas_texture_bytes, 0);
        assert_eq!(stats.texture_payload_bytes, 0);
        assert_eq!(stats.canvas_vertex_buffer_bytes, 0);
    }

    #[test]
    fn estimate_uses_capacity_strides_and_atlas_layers() {
        let stats = GpuResourceStats::estimate(
            256,
            128,
            64,
            (TEXTURE_STRIDE, CANVAS_STRIDE),
            [2usize, 3],
            4,
            [(640u32, 360u32), (1, 1)],
        );

        assert_eq!(stats.rect_instance_capacity, 256);
        assert_eq!(
            stats.rect_instance_buffer_bytes,
            (256 * INSTANCE_SIZE_BYTES) as u64
        );
        assert_eq!(stats.glyph_instance_capacity, 128);
        assert_eq!(
            stats.glyph_instance_buffer_bytes,
            (128 * GLYPH_INSTANCE_SIZE_BYTES) as u64
        );
        assert_eq!(stats.texture_instance_capacity, 64);
        assert_eq!(
            stats.texture_instance_buffer_bytes,
            (64 * TEXTURE_STRIDE) as u64
        );

        assert_eq!(stats.canvas_buffers, 2);
        assert_eq!(
            stats.canvas_vertex_buffer_bytes,
            ((2 + 3) * CANVAS_STRIDE) as u64
        );

        assert_eq!(stats.atlas_layers, 4);
        assert_eq!(
            stats.atlas_texture_bytes,
            4 * u64::from(ATLAS_SIZE) * u64::from(ATLAS_SIZE)
        );

        assert_eq!(stats.uploaded_textures, 2);
        assert_eq!(stats.texture_payload_bytes, 640 * 360 * 4 + 4);

        let expected_total = stats.rect_instance_buffer_bytes
            + stats.glyph_instance_buffer_bytes
            + stats.texture_instance_buffer_bytes
            + stats.canvas_vertex_buffer_bytes
            + stats.atlas_texture_bytes
            + stats.texture_payload_bytes;
        assert_eq!(stats.total_bytes, expected_total);
    }

    #[test]
    fn estimate_saturates_instead_of_overflowing() {
        // `request_bytes` recibe u64: el overflow es portable a cualquier
        // plataforma (no depende del ancho de `usize`).
        assert_eq!(request_bytes(u64::MAX, 2), u64::MAX);
        assert_eq!(request_bytes(u64::MAX, 0), 0);
        assert_eq!(texture_payload_bytes(u32::MAX, u32::MAX), u64::MAX);
        // `u32` capas × 512² texels SÍ caben en u64 (≈2^50): el techo del
        // atlas es 32 capas, así que esta estimación no satura nunca.
        assert_eq!(
            atlas_texture_bytes(u32::MAX),
            u64::from(u32::MAX) * u64::from(ATLAS_SIZE) * u64::from(ATLAS_SIZE)
        );

        let huge = GpuResourceStats::estimate(
            usize::MAX,
            usize::MAX,
            usize::MAX,
            (usize::MAX, usize::MAX),
            [usize::MAX],
            u32::MAX,
            [(u32::MAX, u32::MAX)],
        );
        assert_eq!(
            huge.rect_instance_buffer_bytes,
            request_bytes(usize_to_u64(usize::MAX), usize_to_u64(INSTANCE_SIZE_BYTES))
        );
        assert_eq!(
            huge.glyph_instance_buffer_bytes,
            request_bytes(
                usize_to_u64(usize::MAX),
                usize_to_u64(GLYPH_INSTANCE_SIZE_BYTES)
            )
        );
        assert_eq!(
            huge.texture_instance_buffer_bytes,
            request_bytes(usize_to_u64(usize::MAX), usize_to_u64(usize::MAX))
        );
        assert_eq!(
            huge.canvas_vertex_buffer_bytes,
            request_bytes(usize_to_u64(usize::MAX), usize_to_u64(usize::MAX))
        );
        assert_eq!(
            huge.atlas_texture_bytes,
            u64::from(u32::MAX) * u64::from(ATLAS_SIZE) * u64::from(ATLAS_SIZE)
        );
        assert_eq!(huge.texture_payload_bytes, u64::MAX);
        assert_eq!(huge.total_bytes, u64::MAX);
    }

    #[test]
    fn frame_counts_partition_skips_and_count_only_emitted_draws() {
        let mut counts = FrameCounts::default();
        assert_eq!(counts, FrameCounts::default());
        assert_eq!(counts.spans_total, 0);
        assert_eq!(counts.draw_calls, 0);

        // Tres tramos recorridos: uno por clip, uno por rango vacío y uno
        // procesado; cada skip cae en UNA sola categoría.
        counts.count_span();
        counts.skip_span_clip();
        counts.count_span();
        counts.skip_span_empty();
        counts.count_span();

        assert_eq!(counts.spans_total, 3);
        assert_eq!(counts.spans_skipped, 2);
        assert_eq!(counts.spans_skipped_clip, 1);
        assert_eq!(counts.spans_skipped_empty, 1);
        assert_eq!(
            counts.spans_skipped,
            counts.spans_skipped_clip + counts.spans_skipped_empty,
            "las razones de skip son excluyentes"
        );

        // Draws exactos: rects con 3 instancias, texto con 5, una textura y un
        // canvas de 4 segmentos.
        counts.count_rect_draw(3);
        counts.count_glyph_draw(5);
        counts.count_texture_draw();
        counts.count_canvas_draw(4);

        assert_eq!(counts.draw_calls, 4);
        assert_eq!(counts.rect_instances, 3);
        assert_eq!(counts.glyph_instances, 5);
        assert_eq!(counts.texture_quads, 1);
        assert_eq!(counts.canvases_drawn, 1);
        assert_eq!(counts.canvas_segments_drawn, 4);

        // Los skips por primitiva son independientes y no tocan draw_calls.
        counts.count_texture_skip_absent();
        counts.count_texture_skip_absent();
        counts.count_texture_skip_degenerate();
        counts.count_canvas_skip_absent();
        counts.count_canvas_skip_empty();
        counts.count_canvas_skip_stale_rect();

        assert_eq!(counts.draw_calls, 4);
        assert_eq!(counts.textures_skipped_absent, 2);
        assert_eq!(counts.textures_skipped_degenerate, 1);
        assert_eq!(counts.canvases_skipped_absent, 1);
        assert_eq!(counts.canvases_skipped_empty, 1);
        assert_eq!(counts.canvases_skipped_stale_rect, 1);
        assert_eq!(counts.texture_quads, 1, "los skips no suman quads");
        assert_eq!(counts.canvases_drawn, 1, "los skips no suman canvases");
        assert_eq!(
            counts.spans_skipped, 2,
            "los skips por primitiva no son spans saltados"
        );
    }

    #[test]
    fn frame_counts_saturate_at_u64_max() {
        let mut counts = FrameCounts {
            draw_calls: u64::MAX,
            rect_instances: u64::MAX,
            canvas_segments_drawn: u64::MAX,
            ..FrameCounts::default()
        };
        counts.count_rect_draw(1);
        counts.count_canvas_draw(1);
        assert_eq!(counts.draw_calls, u64::MAX);
        assert_eq!(counts.rect_instances, u64::MAX);
        assert_eq!(counts.canvas_segments_drawn, u64::MAX);
    }
}
