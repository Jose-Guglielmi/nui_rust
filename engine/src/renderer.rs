//! Renderer: superficie `wgpu`, pipelines de rects, de TEXTO, de TEXTURAS y de
//! LÍNEAS (canvas).
//!
//! Fase 0: inicialización de instance/adapter/device/surface y reconfiguración
//! por resize con DPI correcto.
//! Fase 1: pipeline de instancias para pintar la [`Scene`](crate::scene::Scene)
//! — quads instanciados con SDF de rect redondeado en el fragment — en UN
//! render pass (`draw(0..6, start..start+len)` por tramo; ver z-order).
//!
//! # Decisiones de render (gamma y blending)
//!
//! * **Gamma**: la superficie usa un formato `*Srgb` cuando está disponible.
//!   El clear color y los colores de la escena llegan en sRGB y se convierten
//!   a LINEAL en CPU (curva exacta de [`crate::color`]); el GPU re-codifica a
//!   sRGB al escribir, así que lo pedido en hex es lo que sale en pantalla.
//! * **Colorspace**: la señal escrita es sRGB (la codifica el formato
//!   `*Srgb`), pero en macOS el tag del compositor NO lo pone
//!   [`SurfaceColorSpace`] — `Srgb` es un no-op en Metal y `ExtendedSrgb` lo
//!   rechaza la validación de wgpu para formatos 8-bit — sino el retag del
//!   `CAMetalLayer` que hace [`crate::colorspace`] tras cada `configure`.
//!   Ver el comentario en `Renderer::new` y la doc del módulo
//!   [`crate::colorspace`] para la cadena completa (QA midió #4EA8DE →
//!   #10abe3 cuando el layer heredaba Display P3).
//! * **Blending**: alpha PREMULTIPLICADO — `src: One`, `dst: OneMinusSrcAlpha`
//!   (`wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING`). Los colores se
//!   premultiplican al empaquetar ([`crate::scene::premultiplied_linear_from_srgb`]),
//!   y el fragment multiplica rgb y alpha por la cobertura (SDF para rects,
//!   máscara del atlas para glifos), que es exactamente el "over"
//!   premultiplicado: asociativo y sin halo oscuro. El TEXTO usa el MISMO
//!   blending: la máscara R8 del atlas es la cobertura y el tinte de instancia
//!   viaja lineal premultiplicado — `rgb·coverage, alpha·coverage` — sin
//!   franjas oscuras en los bordes de los glifos.
//! * **Texturas**: la textura GPU es `Rgba8UnormSrgb`, así que
//!   `textureSample` devuelve RGBA LINEAL (el GPU decodifica sRGB→lineal al
//!   muestrear) y el fragment solo premultiplica (`rgb·a, a`) antes del
//!   blending premultiplicado: los bytes RGBA8 subidos por la app salen por
//!   pantalla exactamente como se subieron — misma cadena de gamma que
//!   rects/texto, sin doble conversión.
//! * **Proyección**: ortho 2D en un uniform de 16 bytes actualizado en resize
//!   a partir del tamaño físico del framebuffer, con `y = 0` ARRIBA
//!   (`clip = px · (2/w, -2/h) + (-1, +1)`). La comparten los pipelines de
//!   rects, texto, texturas y líneas (un bind group por pipeline sobre el
//!   MISMO buffer; el de líneas reutiliza el bind group de rects, porque su
//!   grupo 0 también es solo el uniform).
//!
//! # Atlas de glifos (lado GPU)
//!
//! El packer puro vive en [`crate::glyph_atlas`] (decisiones de packing y
//! crecimiento documentadas ahí). Este módulo posee la textura
//! `R8Unorm`[`TextureViewDimension::D2Array`] de
//! [`ATLAS_SIZE`]×[`ATLAS_SIZE`] capas, usages `TEXTURE_BINDING | COPY_DST`,
//! y:
//! * sube cada glifo NUEVO con `queue.write_texture` al vuelo (sin staging
//!   buffer: `write_texture` no exige el alignment de 256 de los copies);
//! * al crecer crea una textura con el doble de capas, copia las capas viejas
//!   con `copy_texture_to_texture` (las UVs de las entradas ya asignadas NO
//!   cambian — decisión central del diseño por capas) y recrea la vista y el
//!   bind group;
//! * techo de 32 capas: agotado, el renderer aplica una **política segura y
//!   diagnosticable** — vacía el atlas ([`GlyphAtlas::clear`]) y fuerza una
//!   pasada de repoblación, de modo que los glifos se re-rasterizan on-demand
//!   en vez de quedar invisibles para siempre. El evento se registra UNA vez
//!   con `[gpu]` (`atlas_full_logged`) y queda contado en
//!   [`Renderer::atlas_stats`] (`full_drops`/`clears`/`evictions`).
//! * un bitmap mayor que una capa (`MAX_CONTENT_SIZE`) NO se empaqueta ni se
//!   sube: cae al glifo vacío, se avisa UNA vez (`oversized_glyph_logged`) y
//!   se cuenta en `oversized_drops`.
//!
//! # Estadísticas de render (F02)
//!
//! [`Renderer::render_stats`] devuelve un snapshot ADITIVO (sin cambios de API
//! en `EngineConfig`/`FrameInfo`/`Renderer::render`): [`RenderStats`] con las
//! [`AtlasStats`], una estimación de los recursos GPU vivos
//! ([`GpuResourceStats`]: bytes SOLICITADOS de buffers/atlas/texturas/canvas,
//! NO VRAM real) y los [`FrameCounts`] del último frame ENVIADO a
//! `Queue::present`. Los contadores se instrumentan dentro de
//! [`Renderer::draw_and_present`] en el mismo punto en que se emite cada
//! `draw` (nunca se estiman a partir de `Scene::len`); se publican al enviar el
//! frame a `Queue::present`, que NO confirma ejecución en GPU ni visualización
//! (el compositor/vsync pueden ser asíncronos). Un frame saltado o un error de
//! adquisición conserva el último snapshot. El nombre `Presented` se mantiene
//! con ese significado: frame codificado y entregado a la queue. Antes del
//! primer envío, [`FrameCounts`] es todo cero.
//!
//! F02 añade además timings CPU **opt-in** para el observer de
//! [`crate::run_with_observer`]: `Renderer::set_timings_enabled` los activa y
//! `Renderer::last_timings` expone `(pack, submit)`. Solo se toma un
//! `Instant` cuando están activos; el acquire de la superficie no se atribuye a
//! ninguna etapa y no hay lecturas de GPU.
//!
//! # Errores de GPU (device)
//!
//! `wgpu` PANIQUEA por defecto ante cualquier error no capturado
//! (`default_error_handler`, `wgpu-core`): un error de validación asíncrono o
//! la pérdida del device tumbarían el proceso. En [`Renderer::new`] se instala
//! `Device::on_uncaptured_error` con un handler que NO paniquea: imprime el
//! tipo y detalle con prefijo `[gpu]` y marca un flag compartido
//! (`AtomicBool`, porque el handler puede correr en otro hilo). Además se
//! instala `Device::set_device_lost_callback` para la pérdida asíncrona del
//! device (`DeviceLostReason`, p. ej. reset del driver): ambos caminos latchean
//! el MISMO flag. [`Renderer::device_lost`] lo expone (solo lectura) para que
//! la app decida recrear el renderer; la política vive en `app.rs` (otra
//! misión). Nota: `on_uncaptured_error` por sí solo ya evita el panic de
//! errores no capturados; el callback de device lost añade la señal explícita
//! de pérdida asíncrona, y ambos son `Send + 'static` sin complicación.
//!
//! # Z-order y draw calls
//!
//! Un SOLO render pass por frame con cuatro pipelines (rects, texto, texturas
//! y líneas de canvas).
//! La [`Scene`] entrega sus tramos ([`SceneSpan`]) en orden de z-order EXACTO y
//! el renderer hace un draw call por tramo (`draw(0..6, start..end)` sobre el
//! buffer de instancias correspondiente): los glifos quedan sobre SU rect y
//! bajo los rects posteriores, tal como emite el árbol. En UI real los tramos
//! son pocos (los contenedores agrupan); el caso degenerado "alternancia total"
//! degradaría a un draw call por primitiva — limitación documentada, no
//! alcanzable con UIs normales.
//!
//! # Texturas (Fase 12)
//!
//! Un tercer pipeline dibuja quads texturizados ([`SceneTexture`]) en el MISMO
//! render pass, en la posición que ocupan en el z-order. Por textura:
//!
//! * **Formato**: `wgpu::Texture` `Rgba8UnormSrgb` de `w × h` (los bytes de
//!   [`crate::texture::CpuTexture`] son sRGB, fila por fila desde arriba —
//!   exactamente el orden que espera `write_texture`), usages
//!   `TEXTURE_BINDING | COPY_DST`. Bind group propio (grupo 0: proyección +
//!   textura 2D + sampler `Linear`/ClampToEdge): la vista de la textura entra
//!   en el bind group, así que no se puede compartir entre texturas.
//! * **Upload perezoso por generación**: `Self::gpu_textures` guarda por
//!   [`crate::texture::TextureId`] la textura, su bind group y la generación
//!   ya subida — es la cache `uploaded: HashMap<TextureId, u32>` del contrato,
//!   fusionada con la entrada para no mantener dos mapas en sincronía. En cada
//!   frame se compara con [`crate::texture::TextureStore::generation`] y solo
//!   las que cambiaron se re-suben con `queue.write_texture` (sin staging
//!   buffer: `write_texture` no exige el alignment de 256 bytes por fila de
//!   los copies). Si además cambian las DIMENSIONES (un video que pasa de
//!   640×360 a 1080p) la textura GPU se re-crea: su tamaño es inmutable.
//! * **Un draw call por textura** (`draw(0..6, i..i+1)` por cada índice del
//!   tramo): v1 sin batching — pocas texturas por frame en UI real (preview de
//!   video, thumbnails).
//! * **Clip**: `SceneSpan::Texture` lleva su clip (`Option<ClipRect>`, px
//!   lógicos) igual que los tramos de rects y texto, y se aplica con el mismo
//!   `set_scissor_rect` por tramo; la copia de [`SceneTexture::clip`] es de
//!   solo lectura.
//! * **Degradación**: una textura que el store no tiene (id eliminado o nunca
//!   emitido), con dimensiones 0 o con datos inconsistentes SALTA el draw: v1
//!   no mantiene un quad blanco de reemplazo (decisión: saltar es más simple
//!   y no miente con un color).
//! * **Memoria**: `TextureStore::remove` libera la GPU en el siguiente frame
//!   (`Self::sync_textures` destruye las entradas cuyo id ya no está en el
//!   store). Los handles son monotónicos, así que un id ausente no revive.
//!
//! # Canvas / líneas (Fase 13)
//!
//! Un cuarto pipeline dibuja los segmentos de un
//! [`CanvasStore`](crate::canvas::CanvasStore) en el MISMO render pass y en la
//! posición que ocupan en el z-order. Es un ESPEJO del patrón de texturas
//! (Fase 12):
//!
//! * **Instancias**: cada [`CanvasLine`](crate::canvas::CanvasLine) viaja como
//!   UNA instancia de 36 bytes ([`LineInstance`]: `p1`, `p2`, ancho + color) y
//!   la expansión a quad ocurre en el VERTEX shader (`line.wgsl`): `dir =
//!   normalize(p2 − p1)`, `perp = (−dir.y, dir.x)`, esquinas `p1 ± perp·half`
//!   y `p2 ± perp·half`. `draw(0..6, 0..n)` pinta un canvas completo en un
//!   draw call.
//! * **Escalado buffer→rect**: el canvas tiene sus propias dimensiones
//!   (`CanvasBuffer::width/height`) y el [`SceneCanvas`](crate::scene::SceneCanvas)
//!   su rect lógico de destino. Al empaquetar se mapea
//!   `x = rect.x + x1 · rect.w / buffer.width` (ídem Y, y el ancho con la
//!   escala X) y el resultado lógico se pasa a px físicos con
//!   [`logical_to_px`]. Un buffer de `0 × 0` no tiene nada que escalar: su
//!   tramo se salta.
//! * **Upload perezoso por generación**: `Self::gpu_canvases` guarda por
//!   [`CanvasHandle`](crate::canvas::CanvasHandle) su vertex buffer, la
//!   generación ya subida, el número de segmentos y el rect/escala con el que
//!   se empaquetó. En cada frame se compara con
//!   [`CanvasStore::generation`](crate::canvas::CanvasStore::generation) y solo
//!   los que cambiaron se re-empaquetan y re-escriben (misma política que
//!   [`Self::sync_textures`], que tampoco la cortocircuita [`Self::uploaded_key`]
//!   porque el contenido puede cambiar sin tocar la revisión de la escena).
//!   `generation == 0` (handle eliminado o nunca emitido) destruye la entrada.
//! * **Buffer por canvas**: a diferencia de rects/glifos/texturas (un buffer
//!   global con `draw(start..end)`), cada canvas tiene su PROPIO vertex buffer
//!   con índices de instancia `0..segment_count`: el tamaño de un canvas no
//!   depende de los demás y un canvas que no cambió no re-escribe nada. La
//!   capacidad crece con [`grown_capacity`], igual que el resto.
//! * **Un draw call por canvas del tramo**: el tramo
//!   [`SceneSpan::Canvas`](crate::scene::SceneSpan::Canvas) lleva su clip
//!   (`Option<ClipRect>`, px lógicos) y se aplica con el mismo
//!   `set_scissor_rect` por tramo que rects/texto/texturas. Un canvas sin
//!   líneas (o con `generation == 0`) se salta: v1 no pinta un marco de
//!   reemplazo.
//! * **Degradación**: handles ausentes del store, buffers degenerados o líneas
//!   con valores no finitos se saltan sin pánico (el empaquetador descarta
//!   esas líneas, y con cero segmentos el draw no se emite).
//! * **Supuesto de uso**: un mismo `CanvasHandle` se pinta UNA vez por frame.
//!   Si dos [`SceneCanvas`](crate::scene::SceneCanvas) compartieran handle con
//!   rects distintos, la cache (por handle) solo puede guardar una geometría
//!   escalada; el segundo rect re-empaquetaría con el suyo en cada frame. Es un
//!   caso que el emisor del árbol no produce (un canvas = un widget).
//!
//! # Clip por tramo (Fase 4: scroll)
//!
//! Cada tramo lleva un clip opcional en px LÓGICOS ([`SceneSpan`]): el
//! renderer lo convierte a px FÍSICOS ([`span_scissor`]) y aplica
//! `RenderPass::set_scissor_rect` antes del draw (solo cuando el scissor
//! CAMBIA entre tramos). El clip es recorte de GPU: las instancias ya
//! empaquetadas no se tocan — el desplazamiento de scroll ocurre en CPU al
//! re-empaquetar spans, y un tramo con clip vacío se SALTA (un scissor de
//! tamaño 0 paniquearía en la validación de wgpu).
//!
//! # Orientación del display (F14a)
//!
//! QA (Android) midió contenido girado 90° al cambiar la orientación del
//! display. La causa NO es un campo de configuración olvidado: en wgpu
//! 30.0.1 NO EXISTE la vía de pre-transform. Verificado en source:
//! `SurfaceConfiguration` tiene exactamente 9 campos y ninguno es
//! `pre_transform` (`wgpu-types-30.0.1/src/surface.rs:899-977`),
//! `SurfaceCapabilities` tampoco lo reporta (`:506-534`), no hay
//! `Surface::get_current_transform` y no existe ningún enum `Transform`. El
//! API de pre-transform existió en wgpu 0.20–22 y fue ELIMINADO en la 23:
//! desde entonces la rotación del display no se negocia con wgpu desde la
//! app. Además, el backend Vulkan (el de Android) HARD-CODEA
//! `pre_transform = IDENTITY` al crear el swapchain
//! (`wgpu-hal-30.0.1/src/vulkan/swapchain/native.rs:224`): nunca consulta
//! `current_transform`. Con ese contrato las imágenes del swapchain viven en
//! el espacio orientado de la VENTANA y es el compositor de Android quien
//! aplica la rotación del display al componer — lo cual sale CORRECTO solo
//! si el extent configurado (`config.width/height`) coincide en todo
//! momento con el tamaño físico vigente de la ventana. Si el extent queda
//! VIEJO tras una rotación (el sistema invalida la superficie sin que
//! llegue un `Resized` útil, o el evento llega coalescido/degenerado), el
//! compositor compensa la rotación sobre un buffer con el aspecto
//! incorrecto: contenido girado — el síntoma exacto del bug de QA.
//!
//! La defensa de este módulo es, por tanto, de extents (no de transforms):
//!
//! * [`Renderer::resize`] re-verifica en cada evento el tamaño VIVO de la
//!   ventana (`window.inner_size()`, fuente de verdad sobre el evento) y
//!   las capabilities FRESCAS (`get_capabilities` re-query al driver) para
//!   reparar formato/present/alpha caídos; solo re-configura si algo cambió.
//! * El frame que encuentra la superficie `Outdated`/`Suboptimal`
//!   ([`Renderer::render`]) re-sincroniza el extent desde
//!   `window.inner_size()` ANTES de reconfigurar: es el camino por el que
//!   pasa Android al rotar, y así la superficie renace con el extent ya
//!   rotado aunque el evento `Resized` no haya llegado.
//!
//! wgpu 30.0.1 no ajusta NINGUNA dimensión por su cuenta (identity
//! pre-transform: sin swaps ni compensación interna): `config.width/height`
//! SON los px del framebuffer y los px visibles de la ventana — ver la
//! relación buffer↔viewport en [`Renderer::logical_size`].
//!
//! Fase 2: la escena la llena cada frame el árbol de UI
//! ([`crate::tree::WidgetTree`]) vía `app.rs`; [`Self::logical_size`] entrega
//! la viewport lógica que el árbol necesita para el layout.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use wgpu::{
    Adapter, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BlendState, Buffer, BufferBindingType,
    BufferDescriptor, BufferUsages, ColorTargetState, ColorWrites, CommandEncoder,
    CommandEncoderDescriptor, CurrentSurfaceTexture, Device, Extent3d, FragmentState, Instance,
    InstanceDescriptor, LoadOp, MultisampleState, Operations, Origin3d, PipelineCompilationOptions,
    PipelineLayoutDescriptor, PowerPreference, PresentMode, PrimitiveState, Queue,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor,
    RequestAdapterOptions, Sampler, SamplerBindingType, SamplerDescriptor, ShaderModuleDescriptor,
    ShaderSource, StoreOp, Surface, SurfaceCapabilities, SurfaceColorSpace, SurfaceConfiguration,
    SurfaceTexture, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect,
    TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
    TextureView, TextureViewDescriptor, TextureViewDimension, VertexAttribute, VertexBufferLayout,
    VertexFormat, VertexState, VertexStepMode,
};
use winit::dpi::PhysicalSize;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

use crate::canvas::{CanvasBuffer, CanvasHandle, CanvasLine, CanvasStore};
use crate::color::srgb_to_linear;
use crate::error::EngineError;
use crate::glyph_atlas::{
    ATLAS_INITIAL_LAYERS, ATLAS_MAX_LAYERS, ATLAS_SIZE, AtlasEntry, AtlasStats, COLOR_MAX_LAYERS,
    GlyphAtlas, GlyphKey, Inserted, MAX_CONTENT_SIZE, hash_coords,
};
use crate::gpu_profile::{GpuProfile, RectShader, pipeline_result};
use crate::render_stats::{
    FrameCounts, GpuResourceStats, RenderStats, timing_elapsed, timing_start,
};
use crate::scene::{
    ClipShape, ColorMatrix, FilterStep, GLYPH_INSTANCE_SIZE_BYTES, GlyphInstance,
    INSTANCE_SIZE_BYTES, LayerParams, MIN_INSTANCE_CAPACITY, RectInstance,
    SHADOW_INSTANCE_SIZE_BYTES, Scene, SceneCanvas, SceneDropShadow, SceneSpan, SceneTextSpan,
    SceneTexture, ShadowInstance, SpanScissor, grown_capacity, logical_to_px,
    premultiplied_linear_from_srgb, span_scissor,
};
use crate::text::{GlyphBitmap, GlyphKind, TextSystem};
use crate::texture::{CpuTexture, TextureId, TextureStore};

/// Shader de rects: quad instanciado + SDF redondeado con AA (ver módulo).
///
/// Variante f16 (ruta optimizada); la compatible y la elección están en
/// [`crate::gpu_profile`].
#[cfg(test)]
const RECTS_WGSL: &str = crate::gpu_profile::RECTS_F16_WGSL;

/// Atributos de instancia del pipeline de rects: UNO solo para las dos
/// variantes del shader ([`crate::gpu_profile::RectShader`]), que leen el mismo
/// buffer de [`RectInstance`] (80 bytes, ver su tabla de offsets).
pub(crate) const RECT_VERTEX_ATTRIBUTES: [VertexAttribute; 5] = [
    // location 0 ← pos_size (x, y, w, h)
    VertexAttribute {
        format: VertexFormat::Float32x4,
        offset: 0,
        shader_location: 0,
    },
    // location 1 ← color (rgba lineal premultiplicado)
    VertexAttribute {
        format: VertexFormat::Float32x4,
        offset: 16,
        shader_location: 1,
    },
    // location 2 ← border_color (rgba lineal premultiplicado)
    VertexAttribute {
        format: VertexFormat::Float32x4,
        offset: 32,
        shader_location: 2,
    },
    // location 3 ← shape (radius bits, grosores f16, flags)
    VertexAttribute {
        format: VertexFormat::Uint32x4,
        offset: 48,
        shader_location: 3,
    },
    // location 4 ← stop final del gradiente
    VertexAttribute {
        format: VertexFormat::Float32x4,
        offset: 64,
        shader_location: 4,
    },
];

/// Shader de sombras (F7): rect redondeado con desenfoque gaussiano analítico
/// y variante inset.
pub(crate) const SHADOW_WGSL: &str = include_str!("shaders/shadow.wgsl");

/// Shader de texto: quad instanciado por glifo + máscara del atlas (Fase 3).
pub(crate) const TEXT_WGSL: &str = include_str!("shaders/text.wgsl");

/// Shader de texturas: quad instanciado con UVs 0..1 sobre una textura 2D
/// `Rgba8UnormSrgb` (Fase 12).
pub(crate) const TEXTURE_WGSL: &str = include_str!("shaders/texture.wgsl");

/// Shader de LÍNEAS (Fase 13: canvas): segmento instanciado cuya expansión a
/// quad (dirección + perpendicular + medio ancho) ocurre en el vertex shader.
pub(crate) const LINE_WGSL: &str = include_str!("shaders/line.wgsl");

/// Shader de composición de CAPAS de opacidad (fase 3a-U2): quad sobre la
/// textura offscreen, escalado por `opacity` (premultiplicado).
pub(crate) const LAYER_WGSL: &str = include_str!("shaders/layer.wgsl");

/// Shader de DESENFOQUE separable (F7-U2 tanda B): quad a pantalla completa
/// que aplica una pasada horizontal o vertical con pares de taps lineales.
pub(crate) const BLUR_WGSL: &str = include_str!("shaders/blur.wgsl");

/// Shader de MÁSCARA TEÑIDA para `drop-shadow` (F7-U2 tanda C).
pub(crate) const DROP_SHADOW_WGSL: &str = include_str!("shaders/drop_shadow.wgsl");

/// Shader del paso de MATRIZ DE COLOR (F7-U2 tanda D): quad a pantalla completa
/// que aplica una matriz 4×5 sobre el color des-premultiplicado.
pub(crate) const COLOR_MATRIX_WGSL: &str = include_str!("shaders/color_matrix.wgsl");

/// Shader de COMPOSICIÓN de un paso `drop-shadow`: contenido `over` la sombra
/// desplazada (ambos premultiplicados) en una textura nueva.
pub(crate) const DROP_SHADOW_COMPOSE_WGSL: &str = include_str!("shaders/drop_shadow_compose.wgsl");

/// Tamaño del uniform de proyección: un `vec4<f32>` (scale_offset).
const UNIFORM_SIZE_BYTES: u64 = 16;

/// Uniform del paso de matriz de color: 5 `vec4` (columnas 4×5) + `uv_scale`
/// (8 B) + padding = 96 B.
const COLOR_MATRIX_UNIFORM_SIZE_BYTES: usize = 96;

/// Uniform de composición de `drop-shadow`: `offset_uv` + dos `uv_scale` +
/// padding = 32 B.
const DROP_SHADOW_COMPOSE_UNIFORM_SIZE_BYTES: usize = 32;

/// Tamaño en bytes de una instancia de TEXTURA: un `vec4<f32>` (`pos_size`)
/// = 16. Es el `array_stride` del vertex buffer de quads texturizados.
///
/// `pub(crate)` para que el snapshot de diagnóstico use el MISMO stride al
/// estimar los bytes del buffer (sin duplicar el valor).
pub(crate) const TEXTURE_INSTANCE_SIZE_BYTES: usize = 16;

/// Tamaño en bytes de una instancia de LÍNEA: `p1` + `p2` (2 × `vec2` = 16) +
/// `width_color` (`vec4` = 16) + `alpha` (`f32` = 4) = 36. Es el `array_stride`
/// del vertex buffer de segmentos y el tamaño del staging serializado.
///
/// El contrato pedía "32 B con ancho + color RGBA"; ancho (1) + RGBA (4) no
/// caben junto a los dos extremos (4) en 32 B, así que el color se reparte en
/// `width_color = (ancho, r, g, b)` + un `alpha` suelto (ver [`LineInstance`]).
///
/// `pub(crate)` para que el snapshot de diagnóstico use el MISMO stride al
/// estimar los bytes de los vertex buffers de canvas (sin duplicar el valor).
pub(crate) const LINE_INSTANCE_SIZE_BYTES: usize = 36;

/// Tamaño en bytes de una instancia de CAPA: `pos_size` (`vec4` = 16) +
/// `opacity` (4) + padding (4, por la alineación de `vec2`) + `uv_scale`
/// (`vec2` = 8) + dos columnas de la matriz (`vec2` × 2 = 16) + traslación
/// (`vec2` = 8) + padding (8) + matriz de color 4×5 (`vec4` × 5 = 80) + flag
/// `has_color_matrix` (4) + homografía 3×3 (`vec3` × 3 = 36) + flag `is_3d`
/// (4) + padding (4) = 192.
pub(crate) const LAYER_INSTANCE_SIZE_BYTES: usize = 192;

/// Cantidad máxima de vértices de un `clip-path: polygon()` que el shader de
/// capas recibe en su storage buffer. El árbol trunca formas mayores al
/// fijarlas (`ClipPath::MAX_POLYGON_VERTICES`).
pub(crate) const CLIP_POLYGON_MAX_VERTICES: usize = 32;

/// Bytes del storage buffer de recorte por capa: cabecera (`u32` × 4 = 16) +
/// rect (`vec4` = 16) + params (`vec4` = 16) + 32 puntos `vec2` (256) = 304.
pub(crate) const CLIP_DATA_SIZE_BYTES: usize = 48 + CLIP_POLYGON_MAX_VERTICES * 8;

/// Tipos de forma del storage buffer de recorte (contrato con `layer.wgsl`).
const CLIP_KIND_NONE: u32 = 0;
const CLIP_KIND_INSET: u32 = 1;
const CLIP_KIND_CIRCLE: u32 = 2;
const CLIP_KIND_ELLIPSE: u32 = 3;
const CLIP_KIND_POLYGON: u32 = 4;

/// Radio máximo (en px físicos) del kernel gaussiano separable. Acota el
/// costo del blur: `3·sigma` se recorta a este valor (sigma grande se ve algo
/// más nítido que la gaussiana ideal, pero el kernel sigue normalizado).
const MAX_BLUR_RADIUS: f32 = 32.0;

/// Pares de taps lineales máximos: centro + `ceil(radius/2)`.
const MAX_BLUR_PAIRS: usize = 17;

/// Bytes del uniform de una pasada de blur: `vec2 texel_step` (8) +
/// `f32 sigma` (4) + `u32 pair_count` (4) + `vec2 uv_scale` (8) + padding
/// (8) + `array<vec4<f32>, 17>` (272) = 304. El array arranca en 32 (alineado
/// a 16 B).
const BLUR_UNIFORM_SIZE_BYTES: usize = 32 + MAX_BLUR_PAIRS * 16;

/// Sigma física a partir de la cual se baja a la mitad la resolución del
/// temporal de blur (mantiene acotado el número de texels).
const BLUR_DOWNSAMPLE_THRESHOLD: f32 = 8.0;

/// Bytes del uniform del pase de máscara de `drop-shadow`: `vec4 color` (16) +
/// `vec2 uv_scale` (8) + `vec2 local_size` (8) = 32 (alineado a 16 B).
const DROP_SHADOW_UNIFORM_SIZE_BYTES: usize = 32;

/// Frames que una textura del pool de capas puede quedar sin usarse antes de
/// liberarse. Evita alocar/destruir cada frame sin retener capas viejas.
const LAYER_POOL_TTL_FRAMES: u64 = 120;

/// Tope de memoria de las texturas offscreen del pool (64 MiB). Al superarlo
/// se desalojan las menos usadas recientemente (LRU).
const LAYER_POOL_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Alineación del ancho/alto de cada textura de capa. Redondear hacia arriba
/// permite reutilizar texturas algo mayores y evita crear/destruir por cada
/// cambio de 1 px.
const LAYER_TARGET_ALIGN: u32 = 64;

/// Bytes por píxel de una textura de capa (los formatos de superficie usan 4).
const LAYER_BYTES_PER_PIXEL: u64 = 4;

/// `NonZeroU64(16)` en const: el uniform SIEMPRE tiene tamaño fijo no nulo.
const UNIFORM_BINDING_SIZE: NonZeroU64 = match NonZeroU64::new(UNIFORM_SIZE_BYTES) {
    Some(size) => size,
    None => panic!("UNIFORM_SIZE_BYTES debe ser distinto de cero"),
};

/// Instancia del vertex buffer de TEXTURAS: la geometría del quad en px
/// FÍSICOS. Las UVs NO viajan por instancia — el quad siempre cubre la textura
/// completa (0..1) y el vertex shader las deriva de `@builtin(vertex_index)`.
///
/// Vive aquí (y no en `crate::scene`) porque es un detalle interno del
/// renderer: la escena describe el rect LÓGICO ([`SceneTexture`]) y la
/// conversión lógico→físico ocurre al empaquetar, igual que en los rects.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TextureInstance {
    /// `[x, y, ancho, alto]` en píxeles físicos.
    pos_size: [f32; 4],
}

impl TextureInstance {
    /// Empaqueta el rect LÓGICO de una [`SceneTexture`] a px físicos.
    ///
    /// Los tamaños negativos se aplastan a 0 (un quad degenerado no rasteriza
    /// nada; el renderer además salta el draw) y los NaN también: `max`
    /// devuelve el otro operando cuando hay NaN por medio.
    fn new(rect: [f32; 4], scale_factor: f64) -> Self {
        Self {
            pos_size: [
                logical_to_px(rect[0], scale_factor),
                logical_to_px(rect[1], scale_factor),
                logical_to_px(rect[2], scale_factor).max(0.0),
                logical_to_px(rect[3], scale_factor).max(0.0),
            ],
        }
    }

    /// Serializa la instancia en sus [`TEXTURE_INSTANCE_SIZE_BYTES`] bytes
    /// (native-endian), el contrato de `queue.write_buffer`.
    fn to_bytes(self) -> [u8; TEXTURE_INSTANCE_SIZE_BYTES] {
        let mut bytes = [0u8; TEXTURE_INSTANCE_SIZE_BYTES];
        for (index, value) in self.pos_size.iter().enumerate() {
            bytes[index * 4..][..4].copy_from_slice(&value.to_ne_bytes());
        }
        bytes
    }
}

/// Instancia del vertex buffer de CAPAS: geometría del quad + alpha de
/// composición + matriz afín que transforma el quad en el vertex shader.
///
/// El quad local es `pos_size.xy + corner * pos_size.zw` (px físicos del
/// espacio de emisión de la capa) y se transforma con
/// `x' = col0.x·x + col1.x·y + translation.x`, `y' = col0.y·x + col1.y·y +
/// translation.y` (columnas de la matriz CSS). Para capas de opacidad puras la
/// matriz es la identidad y la traslación es cero: `pos_size` ya está en px
/// físicos del target padre.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LayerInstance {
    /// `[x, y, ancho, alto]` del quad local en píxeles físicos.
    pos_size: [f32; 4],
    /// Alpha de composición (`0..=1`).
    opacity: f32,
    /// Escala UV de la sub-región usada dentro de la textura asignada
    /// (`[used_width / alloc_width, used_height / alloc_height]`).
    uv_scale: [f32; 2],
    /// Primera columna lineal `[a, b]` de la matriz (`x' = a·x + c·y + tx`).
    transform_col0: [f32; 2],
    /// Segunda columna lineal `[c, d]`.
    transform_col1: [f32; 2],
    /// Traslación `[tx, ty]` en píxeles físicos.
    translation: [f32; 2],
    /// Matriz de color 4×5 (orden de filas) de los filtros CSS de color.
    /// `None` = sin filtros de color: el shader conserva el camino histórico.
    color_matrix: Option<[f32; 20]>,
    /// Homografía 3×3 row-major `[h00..h22]` que proyecta el plano de la capa
    /// (px físicos locales) a la escena. `None` = capa 2D: el shader usa la
    /// matriz afín histórica sin cambios (camino bit a bit).
    homography: Option<[f32; 9]>,
}

impl LayerInstance {
    /// Serializa la instancia en sus [`LAYER_INSTANCE_SIZE_BYTES`] bytes
    /// (native-endian). Offsets: `pos_size` 0..16, `opacity` 16..20, padding
    /// 20..24, `uv_scale` 24..32, columnas 32..48, traslación 48..56, padding
    /// 56..64, matriz de color 64..144, flag `has_color_matrix` 144..148,
    /// homografía (3 filas `vec3`) 148..184 y flag `is_3d` 184..188.
    fn to_bytes(self) -> [u8; LAYER_INSTANCE_SIZE_BYTES] {
        let mut bytes = [0u8; LAYER_INSTANCE_SIZE_BYTES];
        let values = [
            (0, self.pos_size[0]),
            (4, self.pos_size[1]),
            (8, self.pos_size[2]),
            (12, self.pos_size[3]),
            (16, self.opacity),
            (24, self.uv_scale[0]),
            (28, self.uv_scale[1]),
            (32, self.transform_col0[0]),
            (36, self.transform_col0[1]),
            (40, self.transform_col1[0]),
            (44, self.transform_col1[1]),
            (48, self.translation[0]),
            (52, self.translation[1]),
        ];
        for (offset, value) in values {
            bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        if let Some(matrix) = self.color_matrix {
            // La matriz de escena es 4×5 por filas; el shader la recibe por
            // columnas (5 `vec4`): slot `col` = valores de fila 0..3 de esa
            // columna.
            for col in 0..5 {
                for row in 0..4 {
                    let value = matrix[row * 5 + col];
                    let offset = 64 + (col * 4 + row) * 4;
                    bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
                }
            }
            bytes[144..148].copy_from_slice(&1.0f32.to_ne_bytes());
        }
        if let Some(homography) = self.homography {
            // Tres filas `vec3` en 148/160/172; el shader las recibe como
            // `Float32x3` (offsets múltiplos de 4).
            for row in 0..3 {
                for col in 0..3 {
                    let value = homography[row * 3 + col];
                    let offset = 148 + row * 12 + col * 4;
                    bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
                }
            }
            bytes[184..188].copy_from_slice(&1.0f32.to_ne_bytes());
        }
        bytes
    }
}

/// Convierte la homografía LÓGICA local→escena de una capa 3D al espacio de
/// píxeles FÍSICOS de su textura offscreen.
///
/// La textura se renderiza con el origen físico `origin_px` restado por la
/// proyección de la capa: un punto local lógico `(u, v)` cae en el píxel
/// `t = (u·dpi - origin_px.x, v·dpi - origin_px.y)`. El shader recibe `t` como
/// coordenada del quad y debe producir `p = (X, Y, W)` en px físicos de escena
/// para que `clip_pos = (X, Y, 0, W)` dé la interpolación con corrección de
/// perspectiva. Por tanto:
///
/// ```text
/// u = (t.x + ox)/dpi, v = (t.y + oy)/dpi
/// X_h = dpi·(h00·u + h01·v + h02) = h00·(t.x+ox) + h01·(t.y+oy) + dpi·h02
/// Y_h = h10·(t.x+ox) + h11·(t.y+oy) + dpi·h12
/// W   = (h20·(t.x+ox) + h21·(t.y+oy))/dpi + h22
/// ```
///
/// La fila `W` se divide por `dpi` porque la homografía lógica espera
/// coordenadas lógicas; las dos primeras filas se multiplican por `dpi` al
/// pasar a px físicos de escena.
fn layer_instance_homography(
    homography: [f32; 9],
    origin_px: [f32; 2],
    scale_factor: f32,
) -> [f32; 9] {
    let [h00, h01, h02, h10, h11, h12, h20, h21, h22] = homography;
    let dpi = if scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let [ox, oy] = origin_px;
    [
        h00,
        h01,
        h00 * ox + h01 * oy + dpi * h02,
        h10,
        h11,
        h10 * ox + h11 * oy + dpi * h12,
        h20 / dpi,
        h21 / dpi,
        (h20 * ox + h21 * oy) / dpi + h22,
    ]
}

/// Serializa la forma de `clip-path` al storage buffer del shader de capas.
///
/// `scale` convierte px lógicos → físicos y `origin_px` es la esquina física
/// (redondeada) de la textura de la capa: ambos dejan la geometría en px
/// LOCALES del quad. Layout: cabecera 0..16, `rect` 16..32, `params` 32..48 y
/// hasta [`CLIP_POLYGON_MAX_VERTICES`] puntos `vec2` desde 48 (8 B cada uno).
/// Una forma ausente deja `kind = 0` y el shader usa cobertura 1.
fn clip_data_bytes(
    shape: Option<&ClipShape>,
    scale: f32,
    origin_px: [f32; 2],
) -> [u8; CLIP_DATA_SIZE_BYTES] {
    fn put_f32(bytes: &mut [u8], offset: usize, value: f32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
    }
    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
    }
    let to_local = |point: [f32; 2]| {
        [
            point[0] * scale - origin_px[0],
            point[1] * scale - origin_px[1],
        ]
    };
    let mut bytes = [0u8; CLIP_DATA_SIZE_BYTES];
    match shape {
        None => put_u32(&mut bytes, 0, CLIP_KIND_NONE),
        Some(ClipShape::Inset { rect, radius }) => {
            put_u32(&mut bytes, 0, CLIP_KIND_INSET);
            let top_left = to_local([rect[0], rect[1]]);
            let bottom_right = to_local([rect[2], rect[3]]);
            for (index, value) in [top_left[0], top_left[1], bottom_right[0], bottom_right[1]]
                .into_iter()
                .enumerate()
            {
                put_f32(&mut bytes, 16 + index * 4, value);
            }
            put_f32(&mut bytes, 32, *radius * scale);
        }
        Some(ClipShape::Circle { center, radius }) => {
            put_u32(&mut bytes, 0, CLIP_KIND_CIRCLE);
            let center = to_local(*center);
            put_f32(&mut bytes, 32, center[0]);
            put_f32(&mut bytes, 36, center[1]);
            put_f32(&mut bytes, 40, *radius * scale);
        }
        Some(ClipShape::Ellipse { center, radii }) => {
            put_u32(&mut bytes, 0, CLIP_KIND_ELLIPSE);
            let center = to_local(*center);
            put_f32(&mut bytes, 32, center[0]);
            put_f32(&mut bytes, 36, center[1]);
            put_f32(&mut bytes, 40, radii[0] * scale);
            put_f32(&mut bytes, 44, radii[1] * scale);
        }
        Some(ClipShape::Polygon(points)) => {
            put_u32(&mut bytes, 0, CLIP_KIND_POLYGON);
            let count = points.len().min(CLIP_POLYGON_MAX_VERTICES);
            put_u32(&mut bytes, 4, count as u32);
            for (index, &point) in points[..count].iter().enumerate() {
                let point = to_local(point);
                let offset = 48 + index * 8;
                put_f32(&mut bytes, offset, point[0]);
                put_f32(&mut bytes, offset + 4, point[1]);
            }
        }
    }
    bytes
}

/// Instancia del vertex buffer de LÍNEAS: un segmento ya convertido a px
/// FÍSICOS y escalado del espacio del buffer del canvas a su rect de destino.
///
/// Vive aquí (y no en `crate::scene`) porque es un detalle interno del
/// renderer, igual que [`TextureInstance`]: la escena solo referencia el canvas
/// ([`SceneCanvas`]) y la expansión a quad ocurre en `line.wgsl`.
///
/// # Layout exacto (36 bytes, 9 × `f32`, native-endian)
///
/// | offset | campo | significado |
/// |--------|-------|-------------|
/// | 0  | `p1[0]` | x del extremo inicial, px físicos |
/// | 4  | `p1[1]` | y del extremo inicial, px físicos (y=0 arriba) |
/// | 8  | `p2[0]` | x del extremo final, px físicos |
/// | 12 | `p2[1]` | y del extremo final, px físicos |
/// | 16 | `width` | ancho del trazo, px físicos (>= 0) |
/// | 20 | `color[0]` | r **sRGB** recto |
/// | 24 | `color[1]` | g sRGB recto |
/// | 28 | `color[2]` | b sRGB recto |
/// | 32 | `color[3]` | alpha sRGB recto (el fragment premultiplica) |
///
/// En WGSL `width` y los tres canales RGB viajan en `width_color`
/// (`@location(2)`, offset 16) y el alpha en `@location(3)` (offset 32).
#[derive(Debug, Clone, Copy, PartialEq)]
struct LineInstance {
    /// Extremo inicial del segmento en px físicos.
    p1: [f32; 2],
    /// Extremo final del segmento en px físicos.
    p2: [f32; 2],
    /// Ancho del trazo en px físicos (>= 0).
    width: f32,
    /// Color RGBA **sRGB** recto (la conversión a lineal va en el fragment).
    color: [f32; 4],
}

impl LineInstance {
    /// Empaqueta una [`CanvasLine`] del espacio del buffer del canvas al rect
    /// LÓGICO del [`SceneCanvas`], y de ahí a px físicos.
    ///
    /// Mapeo (sin letterbox: el rect estira el buffer en cada eje):
    /// `x = rect.x + x1 · rect.w / buffer.width` e `y = rect.y + y1 ·
    /// rect.h / buffer.height`. El ANCHO del trazo se escala con el eje X
    /// (`rect.w / buffer.width`): en un canvas de aspecto preservado ambas
    /// escalas coinciden, y con estiramiento no uniforme un grosor "correcto"
    /// es ambiguo (decisión documentada en la cabecera).
    ///
    /// Devuelve [`None`] para líneas no pintables (buffer degenerado, valores
    /// no finitos o ancho <= 0): el empaquetador las descarta sin pánico y el
    /// `segment_count` refleja solo las válidas.
    fn new(
        line: &CanvasLine,
        buffer: &CanvasBuffer,
        rect: [f32; 4],
        scale_factor: f64,
    ) -> Option<Self> {
        // Sin dimensiones de buffer no hay sistema de coordenadas que mapear.
        // El chequeo de finitud cubre también los NaN (una comparación `<=`
        // con NaN es falsa y se colaría).
        if !buffer.width.is_finite()
            || !buffer.height.is_finite()
            || buffer.width <= 0.0
            || buffer.height <= 0.0
        {
            return None;
        }
        let scale_x = rect[2] / buffer.width;
        let scale_y = rect[3] / buffer.height;
        let to_px = |buffer_coord: f32, origin: f32, scale: f32| {
            logical_to_px(origin + buffer_coord * scale, scale_factor)
        };
        let x1 = to_px(line.x1, rect[0], scale_x);
        let y1 = to_px(line.y1, rect[1], scale_y);
        let x2 = to_px(line.x2, rect[0], scale_x);
        let y2 = to_px(line.y2, rect[1], scale_y);
        let width = logical_to_px(line.width * scale_x, scale_factor);
        if ![x1, y1, x2, y2, width]
            .iter()
            .all(|value| value.is_finite())
            || !line.color.iter().all(|value| value.is_finite())
        {
            return None;
        }
        if width <= 0.0 {
            return None; // grosor nulo: el quad tendría área 0.
        }
        Some(Self {
            p1: [x1, y1],
            p2: [x2, y2],
            width,
            color: line.color,
        })
    }

    /// Serializa la instancia en sus [`LINE_INSTANCE_SIZE_BYTES`] bytes
    /// (native-endian), el contrato de `queue.write_buffer`.
    fn to_bytes(self) -> [u8; LINE_INSTANCE_SIZE_BYTES] {
        let mut bytes = [0u8; LINE_INSTANCE_SIZE_BYTES];
        let values = [
            self.p1[0],
            self.p1[1],
            self.p2[0],
            self.p2[1],
            self.width,
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
        ];
        for (index, value) in values.iter().enumerate() {
            bytes[index * 4..][..4].copy_from_slice(&value.to_ne_bytes());
        }
        bytes
    }
}

/// Canvas vivo en la GPU: el vertex buffer de instancias de UN
/// [`CanvasHandle`](crate::canvas::CanvasHandle) y el estado con el que se
/// empaquetó.
///
/// La `generation` es la cache `uploaded: HashMap<CanvasHandle, u32>` del
/// contrato, fusionada con la entrada (igual que [`GpuTexture`]) para no
/// mantener dos mapas en sincronía. `rect` y `scale_bits` también se cachean:
/// la geometría empaquetada depende de ellos, así que un cambio de rect o de
/// escala obliga a re-empaquetar aunque la generación no cambie.
struct GpuCanvas {
    /// Vertex buffer de instancias de línea (`step_mode: Instance`).
    vertex_buffer: Buffer,
    /// Generación del [`CanvasStore`](crate::canvas::CanvasStore) ya subida.
    generation: u32,
    /// Segmentos válidos empaquetados en [`Self::vertex_buffer`].
    segment_count: usize,
    /// Capacidad del buffer, EN INSTANCIAS (política [`grown_capacity`]).
    capacity: usize,
    /// Rect lógico del [`SceneCanvas`] con el que se escaló (detección de
    /// cambio de destino).
    rect: [f32; 4],
    /// Bits del scale factor usado al empaquetar (detección de cambio de DPI).
    scale_bits: u64,
}

/// Textura viva en la GPU: el `wgpu::Texture` de un
/// [`TextureId`](crate::texture::TextureId), su bind group y la generación del
/// store que refleja el contenido ya subido.
///
/// La `generation` es la cache `uploaded: HashMap<TextureId, u32>` del contrato,
/// fusionada con la entrada para no mantener dos mapas que se puedan
/// desincronizar. El bind group NO se comparte entre texturas: incluye la vista
/// de ESTA textura.
struct GpuTexture {
    /// Textura GPU `Rgba8UnormSrgb` de `width × height`.
    texture: Texture,
    /// Vista de [`Self::texture`]; se reutiliza al crear bind groups con la
    /// proyección de una capa offscreen (texturas dentro de `opacity < 1`).
    view: TextureView,
    /// Bind group del pipeline de texturas: proyección + ESTA vista + sampler.
    bind_group: BindGroup,
    /// Generación del [`TextureStore`] ya subida a [`Self::texture`].
    generation: u32,
    /// Ancho en px de la textura GPU (para detectar cambios de tamaño).
    width: u32,
    /// Alto en px de la textura GPU.
    height: u32,
}

/// Textura offscreen reutilizable para componer una CAPA de opacidad
/// (`SceneSpan::LayerBegin`), con su proyección y bind groups por target.
///
/// La textura tiene el MISMO formato que la superficie y se dibuja con el
/// blending premultiplicado habitual; la composición final solo multiplica por
/// `opacity`. Se agrupan por tamaño en [`Renderer::layer_pool`] y se liberan
/// tras [`LAYER_POOL_TTL_FRAMES`] frames sin uso.
struct LayerTarget {
    /// Se mantiene viva explícitamente; la vista no garantiza posesión.
    _texture: Texture,
    view: TextureView,
    /// Tamaño ASIGNADO de la textura (múltiplo de [`LAYER_TARGET_ALIGN`]).
    width: u32,
    height: u32,
    /// Sub-región realmente usada dentro de la textura asignada. La
    /// proyección y las UV se ajustan a ella; el resto queda sin muestrear.
    used_width: u32,
    used_height: u32,
    /// Origen físico del bounds dentro del target padre (para la proyección y
    /// el scissor en coordenadas locales de la capa).
    origin_px: [f32; 2],
    /// Uniform de proyección propio de esta capa.
    projection_buffer: Buffer,
    /// Storage buffer con la forma de `clip-path` de ESTA composición
    /// ([`CLIP_DATA_SIZE_BYTES`]). Se reescribe antes de cada draw; el bind
    /// group cacheado lo referencia.
    clip_buffer: Buffer,
    /// Uniform PERSISTENTE de una pasada de blur que escriba en esta textura
    /// (destino). Se reescribe por frame, pero el buffer/bind group cacheados
    /// evitan crear recursos por pasada.
    blur_uniform_buffer: Buffer,
    /// Uniform PERSISTENTE del pase de máscara de `drop-shadow` (destino).
    drop_shadow_uniform_buffer: Buffer,
    /// Uniform PERSISTENTE del paso de matriz de color (destino).
    color_matrix_uniform_buffer: Buffer,
    /// Uniform PERSISTENTE de la composición de un paso `drop-shadow` (destino).
    drop_shadow_compose_uniform_buffer: Buffer,
    /// Bind group del uniform para rects y líneas (canvas).
    rect_bind_group: BindGroup,
    /// Bind group de texto (uniform + atlas + sampler).
    text_bind_group: BindGroup,
    /// Último frame en el que la textura se alquiló (podado del pool).
    last_used_frame: u64,
}

impl LayerTarget {
    /// Bytes estimados de la textura asignada (4 B/px para los formatos de
    /// superficie habituales).
    fn bytes(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * LAYER_BYTES_PER_PIXEL
    }
}

/// Target de un render pass: la superficie o una textura de capa del pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DrawTarget {
    Surface,
    Layer(usize),
}

/// Datos inmutables de un frame que necesita el recorrido de spans: las
/// listas de la escena y la vista/extent de la superficie.
struct DrawContext<'a> {
    spans: &'a [SceneSpan],
    textures: &'a [SceneTexture],
    canvases: &'a [SceneCanvas],
    /// Formas de `clip-path` referenciadas por índice desde los spans.
    clip_shapes: &'a [ClipShape],
    /// Parámetros de capa referenciados por índice desde los `LayerBegin`.
    layer_params: &'a [LayerParams],
    surface: [u32; 2],
    surface_view: &'a TextureView,
}

/// Vistas de la escena que necesita [`Renderer::draw_and_present`]. Agruparlas
/// evita una firma con demasiados argumentos cuando crecen las tablas laterales
/// (`clip_shapes`, `layer_params`).
#[derive(Clone, Copy)]
struct FrameScene<'a> {
    spans: &'a [SceneSpan],
    textures: &'a [SceneTexture],
    canvases: &'a [SceneCanvas],
    clip_shapes: &'a [ClipShape],
    layer_params: &'a [LayerParams],
}

/// Datos de una composición de capa: target padre, índice de la textura
/// offscreen y alpha de mezcla. Agrupa parámetros para no engordar la firma de
/// [`Renderer::composite_layer`].
#[derive(Clone, Copy, Debug)]
struct CompositeJob<'a> {
    parent: DrawTarget,
    layer: usize,
    opacity: f32,
    /// Matriz afín local→padre de la capa (`None` = capa de opacidad pura).
    transform: Option<[f32; 6]>,
    /// Homografía 3D local→escena de la capa (`None` = capa 2D).
    homography: Option<[f32; 9]>,
    /// Clip del target padre que se aplica con scissor a la composición.
    clip: Option<[f32; 4]>,
    /// Matriz de color 4×5 de los filtros CSS (`None` = sin filtros de color).
    color_matrix: Option<[f32; 20]>,
    /// Forma de `clip-path` en coordenadas de la capa (`None` = sin recorte).
    clip_shape: Option<&'a ClipShape>,
}

/// Recursos por frame que deben vivir hasta `queue.submit`: instancias de capa
/// acumuladas (se suben UNA vez al buffer global con índices estables). Los
/// bind groups de capa se cachean en el [`Renderer`] y viven más de un frame.
#[derive(Default)]
struct FrameScratch {
    layer_instances: Vec<LayerInstance>,
}

/// Estado de render del motor: posee la superficie y el device de `wgpu`.
///
/// Se crea una vez que la ventana existe (dentro del event loop) y se mantiene
/// mientras viva la ventana. Todos los tamaños que maneja son **píxeles físicos**
/// (`PhysicalSize`), que en pantallas Retina (scale 2x) son el doble de los
/// puntos lógicos.
pub struct Renderer {
    surface: Surface<'static>,
    device: Device,
    queue: Queue,
    config: SurfaceConfiguration,
    /// Adaptador de la superficie (F14a): `Surface::get_capabilities` lo
    /// exige y es la única vía de wgpu 30.0.1 para RE-VERIFICAR en resize si
    /// el display sigue soportando el formato/present/alpha configurados
    /// (la caps pública NO expone ni la transform del display ni el extent
    /// actual — ver la sección "Orientación del display" de la doc del
    /// módulo).
    adapter: Adapter,
    /// Ventana dueña de la superficie: su `inner_size()` vivo es la fuente
    /// de verdad del extent al re-sincronizar tras una rotación del display
    /// (F14a) cuando el evento `Resized` no llegó o llegó degenerado. La
    /// superficie ya retiene su propio `Arc<Window>`, así que este segundo
    /// Arc no alarga ninguna vida útil de forma nueva.
    window: Arc<Window>,
    /// ¿El framebuffer de la superficie usa un formato `*Srgb`?
    ///
    /// Decide si [`Self::render`] convierte los colores sRGB → lineal:
    /// con un framebuffer `*Srgb` el GPU re-codifica a sRGB al escribir;
    /// sin la conversión habría doble gamma (ver [`crate::color`]).
    format_is_srgb: bool,
    scale_factor: f64,
    /// Layout del bind group del pipeline de rects (solo el uniform de
    /// proyección). Se CONSERVA en el struct porque el rebuild por cambio de
    /// formato ([`Self::rebuild_format_resources`]) necesita re-crear el
    /// pipeline de rects sobre el MISMO layout — y el pipeline de líneas lo
    /// comparte — sin invalidar el `bind_group` existente: los bind groups
    /// NO dependen del formato (solo lo que enlazan: buffers/texturas/
    /// samplers), así que re-usar el layout evita re-crearlos todos.
    rect_bind_group_layout: BindGroupLayout,
    /// Formato con el que se construyeron los pipelines vigentes.
    ///
    /// La validación de wgpu exige que el `ColorTargetState.format` de cada
    /// pipeline COINCIDA con el formato del attachment del render pass; si
    /// `config.format` cambia en runtime (reparación de caps tras una
    /// rotación del display, [`refresh_presentation`]), los pipelines hay
    /// que reconstruirlos. Comparar contra este campo (y no contra el formato
    /// original de arranque) es lo que evita reconstruir en cada resize
    /// inofensivo.
    pipeline_format: wgpu::TextureFormat,
    /// Pipeline de rects (Fase 1).
    rect_pipeline: RenderPipeline,
    /// Variante del shader de rects elegida para este adaptador en
    /// [`Self::new`] (P073); el rebuild por formato reutiliza la misma.
    rect_shader: RectShader,
    /// Pipeline de sombras (F7): rect redondeado con blur gaussiano/inset.
    shadow_pipeline: RenderPipeline,
    /// Pipeline de texto (Fase 3): quads de glifo con UVs del atlas.
    text_pipeline: RenderPipeline,
    /// Pipeline de TEXTURAS (Fase 12): quads con UVs 0..1 sobre una
    /// `Rgba8UnormSrgb`, una por [`TextureId`].
    texture_pipeline: RenderPipeline,
    /// Pipeline de LÍNEAS (Fase 13): segmentos instanciados con la expansión a
    /// quad en el vertex shader (`line.wgsl`).
    canvas_pipeline: RenderPipeline,
    /// Pipeline de COMPOSICIÓN de capas de opacidad (fase 3a-U2):
    /// `texture.wgsl`-like pero multiplicando rgb y alpha por `opacity`.
    layer_pipeline: RenderPipeline,
    /// Pipeline de DESENFOQUE separable (F7-U2): pasada horizontal/vertical
    /// sobre la textura de la capa.
    blur_pipeline: RenderPipeline,
    /// Layout del bind group de blur (uniform + textura + sampler).
    blur_bind_group_layout: BindGroupLayout,
    /// Pipeline de MÁSCARA TEÑIDA de `drop-shadow` (F7-U2 tanda C).
    drop_shadow_pipeline: RenderPipeline,
    /// Layout del bind group de la máscara de `drop-shadow`.
    drop_shadow_bind_group_layout: BindGroupLayout,
    /// Pipeline del paso de MATRIZ DE COLOR (F7-U2 tanda D).
    color_matrix_pipeline: RenderPipeline,
    /// Layout del bind group del paso de matriz de color.
    color_matrix_bind_group_layout: BindGroupLayout,
    /// Pipeline de COMPOSICIÓN de un paso `drop-shadow` (contenido sobre
    /// sombra) en una textura nueva.
    drop_shadow_compose_pipeline: RenderPipeline,
    /// Layout del bind group de composición de `drop-shadow`.
    drop_shadow_compose_bind_group_layout: BindGroupLayout,
    /// Layout del bind group de texto (uniform + textura + sampler).
    text_bind_group_layout: BindGroupLayout,
    /// Layout del bind group de texturas (uniform + texture_2d + sampler).
    texture_bind_group_layout: BindGroupLayout,
    /// Layout del bind group de COMPOSICIÓN de capas: proyección + textura +
    /// sampler + storage de `clip-path` (binding 3, solo fragment).
    layer_bind_group_layout: BindGroupLayout,
    /// Uniform de proyección ortho (16 bytes), reescrito en resize. LO
    /// comparten los cuatro pipelines (un bind group por pipeline sobre el
    /// mismo buffer; el de líneas reutiliza el de rects).
    projection_buffer: Buffer,
    /// Bind group del pipeline de rects (grupo 0, binding 0: proyección).
    bind_group: BindGroup,
    /// Bind group del pipeline de texto: proyección + atlas + sampler.
    text_bind_group: BindGroup,
    /// Sampler de texturas: `Linear` + ClampToEdge (mismo criterio que el
    /// atlas). Es UNO solo, compartido por todas las texturas.
    texture_sampler: Sampler,
    /// Texturas subidas a la GPU, indexadas por [`TextureId`]. Cada entrada
    /// guarda su generación ya subida (la cache `uploaded` del contrato); ver
    /// [`Self::sync_textures`].
    gpu_textures: HashMap<TextureId, GpuTexture>,
    /// Canvas subidos a la GPU, indexados por [`CanvasHandle`]. Cada entrada
    /// guarda su generación ya subida y el vertex buffer de sus segmentos; ver
    /// [`Self::sync_canvases`].
    gpu_canvases: HashMap<CanvasHandle, GpuCanvas>,
    /// Textura del atlas de glifos (`R8Unorm`, `Texture2DArray`).
    atlas_texture: Texture,
    /// Capas REALES de [`Self::atlas_texture`].
    ///
    /// Puede superar temporalmente `Self::atlas.layer_count()` tras un reset
    /// del packer ([`GlyphAtlas::clear`] vuelve a [`ATLAS_INITIAL_LAYERS`],
    /// pero la textura GPU no se encoge hasta el próximo crecimiento). El
    /// snapshot de recursos usa ESTE valor para no subestimar la textura viva.
    atlas_texture_layers: u32,
    /// Vista del atlas como array 2D (recreada al crecer capas).
    atlas_view: TextureView,
    /// Sampler del atlas: `Linear` (AA horneado + subpixel) + ClampToEdge.
    atlas_sampler: Sampler,
    /// Estado puro del atlas (packer + entradas), en [`Self::atlas`].
    atlas: GlyphAtlas,
    /// Textura del atlas de COLOR (lazy): `None` hasta el primer glifo color.
    /// `Rgba8UnormSrgb`, `Texture2DArray`, mismas dimensiones por capa.
    color_atlas_texture: Option<Texture>,
    /// Capas REALES de la textura color (0 mientras sea lazy).
    color_atlas_layers: u32,
    /// Vista del atlas color o placeholder 1×1×1 transparente mientras no
    /// exista (el bind group siempre está completo).
    color_atlas_view: TextureView,
    /// Aviso `[gpu]` de atlas color lleno (una vez).
    color_atlas_full_logged: bool,
    /// Resets del atlas color en la pasada actual (independiente del mono).
    color_atlas_resets_this_pass: u8,
    /// Vertex buffer de instancias de rects, `step_mode: Instance`, capacidad
    /// `instance_capacity` rects. Re-alocado (más grande) por
    /// [`Self::ensure_instance_capacity`] cuando la escena crece.
    instance_buffer: Buffer,
    /// Capacidad actual de [`Self::instance_buffer`], EN INSTANCIAS.
    instance_capacity: usize,
    /// Vertex buffer de instancias de SOMBRA (64 bytes, misma política).
    shadow_buffer: Buffer,
    /// Capacidad actual de [`Self::shadow_buffer`], EN INSTANCIAS.
    shadow_capacity: usize,
    /// Vertex buffer de instancias de glifos (misma política de crecimiento).
    glyph_buffer: Buffer,
    /// Capacidad actual de [`Self::glyph_buffer`], EN INSTANCIAS.
    glyph_capacity: usize,
    /// Vertex buffer de instancias de TEXTURA (16 bytes cada una, misma
    /// política de crecimiento).
    texture_buffer: Buffer,
    /// Capacidad actual de [`Self::texture_buffer`], EN INSTANCIAS.
    texture_capacity: usize,
    /// Vertex buffer de instancias de CAPA (32 bytes), un draw por capa.
    layer_buffer: Buffer,
    /// Capacidad actual de [`Self::layer_buffer`], EN INSTANCIAS.
    layer_capacity: usize,
    /// Pool de texturas offscreen por tamaño, reutilizadas entre frames.
    layer_pool: Vec<LayerTarget>,
    /// Contador de frames usado para alquilar/podar [`Self::layer_pool`].
    layer_frame: u64,
    /// Bind groups (proyección de capa + textura de escena) cacheados por
    /// `(índice de capa, TextureId)`. Se invalidan al desalojar capas o al
    /// recrear una textura GPU.
    layer_texture_bind_groups: HashMap<(usize, TextureId), BindGroup>,
    /// Bind groups de COMPOSICIÓN cacheados por `(target padre, capa)`.
    /// También se invalidan al desalojar cualquier capa (los índices cambian).
    layer_composite_bind_groups: HashMap<(DrawTarget, usize), BindGroup>,
    /// Bind groups de blur cacheados por `(destino, fuente)`. El uniform vive
    /// en el destino ([`LayerTarget::blur_uniform_buffer`]) y el bind group se
    /// invalida al desalojar capas.
    blur_bind_groups: HashMap<(usize, usize), BindGroup>,
    /// Bind groups de la máscara de `drop-shadow` por `(destino, fuente)`.
    drop_shadow_bind_groups: HashMap<(usize, usize), BindGroup>,
    /// Bind groups del paso de matriz de color por `(destino, fuente)`.
    color_matrix_bind_groups: HashMap<(usize, usize), BindGroup>,
    /// Bind groups de composición de `drop-shadow` por
    /// `(destino, contenido, sombra)`.
    drop_shadow_compose_bind_groups: HashMap<(usize, usize, usize), BindGroup>,
    /// Staging de instancias de rects empaquetadas del último frame
    /// (reutilizado para no alocar por frame).
    packed: Vec<RectInstance>,
    /// Staging de instancias de glifos empaquetadas del último frame.
    packed_glyphs: Vec<GlyphInstance>,
    /// Staging de instancias de sombra del último frame.
    packed_shadows: Vec<ShadowInstance>,
    /// Staging de instancias de textura empaquetadas del último frame, en el
    /// MISMO orden que `Scene::textures()` (los spans las indexan así).
    packed_textures: Vec<TextureInstance>,
    /// Staging serializado de [`Self::packed`] para `queue.write_buffer`.
    instance_bytes: Vec<u8>,
    /// Staging serializado de [`Self::packed_glyphs`].
    glyph_bytes: Vec<u8>,
    /// Staging serializado de [`Self::packed_shadows`].
    shadow_bytes: Vec<u8>,
    /// Staging serializado de [`Self::packed_textures`].
    texture_bytes: Vec<u8>,
    /// Staging serializado de las instancias de capa del frame.
    layer_bytes: Vec<u8>,
    /// Staging serializado de las instancias de línea del canvas que se está
    /// subiendo (reutilizado entre canvas y frames para no alocar).
    canvas_bytes: Vec<u8>,
    /// Clave de la última subida a la GPU: `(revisión de escena, bits del
    /// scale factor)`. Si coincide, el frame reutiliza las instancias ya
    /// subidas sin re-empaquetar ni `write_buffer` (el uniform de proyección
    /// solo depende del tamaño físico, no de la escala). Cubre rects, glifos y
    /// texturas: la revisión de la escena sube con cualquier push. El CONTENIDO
    /// de las texturas NO entra aquí: `TextureStore::upload` no toca la
    /// revisión, así que su sincronización va por generación en cada frame
    /// ([`Self::sync_textures`]). Los canvas tampoco: su geometría va por
    /// generación ([`Self::sync_canvases`]).
    uploaded_key: Option<(u64, u64)>,
    /// Flag latcheado (desde cualquier hilo) por el handler de errores no
    /// capturados y por el callback de pérdida del device. Contrato: `true`
    /// significa que hubo un error de GPU no capturado; la app debe RECREAR
    /// el renderer. Se expone con [`Self::device_lost`] (solo lectura).
    device_error: Arc<AtomicBool>,
    /// ¿Ya se registró el aviso de atlas lleno? Evita `eprintln` por frame.
    atlas_full_logged: bool,
    /// ¿Ya se registró el aviso de bitmap sobredimensionado? Una vez por
    /// proceso/renderer (mismo patrón que [`Self::atlas_full_logged`]).
    oversized_glyph_logged: bool,
    /// Resets de atlas ejecutados en la pasada de empaquetado actual: limita
    /// la política a UN reset por frame (sin thrash clear/re-fill).
    atlas_resets_this_pass: u8,
    /// La pasada actual vació el atlas: fuerza re-subir las instancias en el
    /// frame siguiente (repoblación) aunque `scene.revision()` no cambie.
    atlas_reset_pending: bool,
    /// Contadores del ÚLTIMO frame ENVIADO a `Queue::present`
    /// ([`FrameCounts`]).
    ///
    /// Se reemplazan SOLO al llegar a `Queue::present` (el
    /// [`FrameOutcome::Presented`] histórico: comandos codificados y textura
    /// entregada a la queue). Eso NO confirma que la GPU haya ejecutado el
    /// frame ni que el compositor lo haya mostrado. Un frame saltado
    /// (timeout/ocluido/outdated) o un error de adquisición NO los borra ni los
    /// actualiza, así que [`Self::render_stats`] sigue describiendo el último
    /// envío. Antes del primer envío es todo cero.
    last_frame: FrameCounts,
    /// ¿Medir timings CPU de `pack`/`submit` en este renderer?
    ///
    /// Lo activa `app.rs` solo cuando hay un
    /// [`FrameObserver`](crate::config::FrameObserver) configurado
    /// ([`Self::set_timings_enabled`]). Con `false` no se toma ningún
    /// `Instant` en [`Self::render`]/[`Self::draw_and_present`].
    timings_enabled: bool,
    /// CPU del último `pack` (empaquetado/subidas/sync + escrituras a queue).
    last_pack: Duration,
    /// CPU del último `submit` (encode + `queue.submit` + `queue.present`).
    last_submit: Duration,
}

/// Resultado de un frame renderizado: si llegó a **presentarse** o se saltó.
///
/// Distingue ambos casos porque la app muestra la ventana oculta solo tras un
/// present confirmado (`set_visible(true)` con contenido ya en el swapchain):
/// un frame saltado no dejó nada pintado y no cuenta como "primer frame".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameOutcome {
    /// Se codificó el render pass y la queue presentó la textura.
    Presented,
    /// Frame saltado sin presentar (timeout, superficie ocluida o
    /// desactualizada). No es un error: el event loop volverá a pedir redraw.
    Skipped,
}

/// Extent válido de superficie a partir de un tamaño físico crudo: `None`
/// cuando algún eje es 0 (ventana minimizada / transición de rotación en
/// Android), para no configurar el swapchain con dimensiones degeneradas.
fn valid_extent(width: u32, height: u32) -> Option<(u32, u32)> {
    (width > 0 && height > 0).then_some((width, height))
}

/// Decide si el extent de la config debe ADOPTAR el tamaño vivo
/// (`live_width, live_height`, normalmente `window.inner_size()`):
/// devuelve `Some` solo si el candidato es válido ([`valid_extent`]) y
/// DIFIERE del actual — la señal exacta para re-configurar la superficie
/// (F14a: tras una rotación del display el extent configurado puede quedar
/// viejo, y el compositor de Android compensa la rotación sobre ese buffer
/// con el aspecto incorrecto — contenido girado en pantalla).
fn adopt_extent(
    config_width: u32,
    config_height: u32,
    live_width: u32,
    live_height: u32,
) -> Option<(u32, u32)> {
    let candidate = valid_extent(live_width, live_height)?;
    (candidate != (config_width, config_height)).then_some(candidate)
}

/// Re-verifica contra capabilities FRESCAS los campos de presentación de la
/// config (formato, `present_mode`, `alpha_mode`) y REPARA los que el
/// display ya no soporta: al girar el display Android puede cambiar el
/// driver/report subyacente y configurar con un valor caído paniquearía en
/// la validación de wgpu. Repara al PRIMERO de cada lista (el preferido del
/// driver, mismo criterio que [`Renderer::new`]). Devuelve `true` si reparó
/// algo (→ hay que re-configurar). Con listas vacías (superficie
/// incompatible) no toca nada: no hay con qué reparar.
fn refresh_presentation(config: &mut SurfaceConfiguration, caps: &SurfaceCapabilities) -> bool {
    let mut changed = false;
    if !caps.formats.is_empty() && !caps.formats.contains(&config.format) {
        config.format = caps.formats[0];
        changed = true;
    }
    if !caps.present_modes.is_empty() && !caps.present_modes.contains(&config.present_mode) {
        config.present_mode = caps.present_modes[0];
        changed = true;
    }
    if !caps.alpha_modes.is_empty() && !caps.alpha_modes.contains(&config.alpha_mode) {
        config.alpha_mode = caps.alpha_modes[0];
        changed = true;
    }
    changed
}

/// Igual que [`span_scissor`], pero para un target offscreen: el clip lógico se
/// convierte a px físicos GLOBALES y se le resta el origen físico de la capa;
/// el framebuffer es el tamaño de la textura de la capa.
fn layer_span_scissor(
    clip: Option<[f32; 4]>,
    scale_factor: f64,
    origin_px: [f32; 2],
    framebuffer: [u32; 2],
) -> SpanScissor {
    let Some([x, y, width, height]) = clip else {
        return SpanScissor::Full;
    };
    let scale = if scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let fb_w = f64::from(framebuffer[0]);
    let fb_h = f64::from(framebuffer[1]);
    let left = (f64::from(x) * scale).floor() - f64::from(origin_px[0]);
    let top = (f64::from(y) * scale).floor() - f64::from(origin_px[1]);
    let right = (f64::from(x + width) * scale).ceil() - f64::from(origin_px[0]);
    let bottom = (f64::from(y + height) * scale).ceil() - f64::from(origin_px[1]);
    let left = left.max(0.0).min(fb_w);
    let top = top.max(0.0).min(fb_h);
    let right = right.max(0.0).min(fb_w);
    let bottom = bottom.max(0.0).min(fb_h);
    let x0 = left as u32;
    let y0 = top as u32;
    let x1 = (right as u32).max(x0);
    let y1 = (bottom as u32).max(y0);
    if x1 == x0 || y1 == y0 {
        return SpanScissor::Skip;
    }
    SpanScissor::Rect(x0, y0, x1 - x0, y1 - y0)
}

/// Redondea una dimensión de textura de capa hacia arriba a un múltiplo de
/// [`LAYER_TARGET_ALIGN`]. El mínimo es 1 px (nunca 0).
fn rounded_layer_dim(value: u32) -> u32 {
    let aligned = value.max(1).div_ceil(LAYER_TARGET_ALIGN);
    aligned.saturating_mul(LAYER_TARGET_ALIGN)
}

/// Pesos gaussianos 1D normalizados para `radius` taps positivos (el centro
/// es `weights[0]`; el índice `k` corresponde a `k` texeles). La suma total
/// `w0 + 2·Σw[k]` es 1, de modo que el shader puede acumular sin renormalizar.
fn gaussian_weights(sigma: f32, radius: u32) -> Vec<f32> {
    let sigma = sigma.max(1.0e-4);
    let mut weights: Vec<f32> = (0..=radius)
        .map(|k| {
            let x = k as f32 / sigma;
            (-0.5 * x * x).exp()
        })
        .collect();
    let total = weights[0] + 2.0 * weights[1..].iter().sum::<f32>();
    if total > 0.0 && total.is_finite() {
        for weight in &mut weights {
            *weight /= total;
        }
    }
    weights
}

/// Convierte el kernel gaussiano en pares de taps para muestreo lineal.
///
/// Cada par `[offset, weight]` se muestrea en `uv ± offset·texel_step`; el
/// centro usa `offset = 0` con la mitad del peso para que las dos muestras
/// sumen `w0`. Los pares interiores combinan dos taps enteros en un único
/// muestreo (técnica estándar de pares lineales).
fn gaussian_blur_pairs(sigma: f32) -> Vec<[f32; 2]> {
    let sigma = if sigma.is_finite() {
        sigma.max(0.0)
    } else {
        0.0
    };
    if sigma <= 0.0 {
        // Identidad: el centro se muestrea dos veces (±0), peso 0.5 cada una.
        return vec![[0.0, 0.5]];
    }
    let radius = (3.0 * sigma).ceil().clamp(1.0, MAX_BLUR_RADIUS) as u32;
    let weights = gaussian_weights(sigma, radius);
    let mut pairs = Vec::with_capacity(MAX_BLUR_PAIRS);
    pairs.push([0.0, weights[0] * 0.5]);
    let mut k = 1u32;
    while k <= radius {
        if k < radius {
            let left = weights[k as usize];
            let right = weights[k as usize + 1];
            let weight = left + right;
            if weight > 0.0 {
                let offset = (k as f32 * left + (k as f32 + 1.0) * right) / weight;
                pairs.push([offset, weight]);
            }
        } else {
            pairs.push([k as f32, weights[k as usize]]);
        }
        k += 2;
    }
    pairs.truncate(MAX_BLUR_PAIRS);
    pairs
}

/// Serializa el uniform de una pasada de blur (native-endian).
fn blur_uniform_bytes(
    texel_step: [f32; 2],
    sigma: f32,
    uv_scale: [f32; 2],
    pairs: &[[f32; 2]],
) -> Vec<u8> {
    let mut bytes = vec![0u8; BLUR_UNIFORM_SIZE_BYTES];
    bytes[0..4].copy_from_slice(&texel_step[0].to_ne_bytes());
    bytes[4..8].copy_from_slice(&texel_step[1].to_ne_bytes());
    bytes[8..12].copy_from_slice(&sigma.to_ne_bytes());
    let count = pairs.len().min(MAX_BLUR_PAIRS) as u32;
    bytes[12..16].copy_from_slice(&count.to_ne_bytes());
    bytes[16..20].copy_from_slice(&uv_scale[0].to_ne_bytes());
    bytes[20..24].copy_from_slice(&uv_scale[1].to_ne_bytes());
    for (index, pair) in pairs.iter().take(MAX_BLUR_PAIRS).enumerate() {
        let offset = 32 + index * 16;
        bytes[offset..offset + 4].copy_from_slice(&pair[0].to_ne_bytes());
        bytes[offset + 4..offset + 8].copy_from_slice(&pair[1].to_ne_bytes());
    }
    bytes
}

/// Serializa el uniform del pase de máscara de `drop-shadow` (native-endian).
/// `local_size` (px físicos usados de la fuente) permite evaluar la cobertura
/// de `clip-path` a partir de las UV del quad.
fn drop_shadow_uniform_bytes(
    color: [f32; 4],
    uv_scale: [f32; 2],
    local_size: [f32; 2],
) -> [u8; DROP_SHADOW_UNIFORM_SIZE_BYTES] {
    let mut bytes = [0u8; DROP_SHADOW_UNIFORM_SIZE_BYTES];
    for (index, value) in color.iter().enumerate() {
        let offset = index * 4;
        bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
    }
    bytes[16..20].copy_from_slice(&uv_scale[0].to_ne_bytes());
    bytes[20..24].copy_from_slice(&uv_scale[1].to_ne_bytes());
    bytes[24..28].copy_from_slice(&local_size[0].to_ne_bytes());
    bytes[28..32].copy_from_slice(&local_size[1].to_ne_bytes());
    bytes
}

/// Serializa el uniform del paso de matriz de color (native-endian).
///
/// La matriz de escena es 4×5 por FILAS; el shader la recibe por COLUMNAS
/// (5 `vec4`), igual que [`LayerInstance::to_bytes`]: `col c` = coeficientes de
/// la fila `r` en `m[r·5 + c]`.
fn color_matrix_uniform_bytes(
    matrix: ColorMatrix,
    uv_scale: [f32; 2],
) -> [u8; COLOR_MATRIX_UNIFORM_SIZE_BYTES] {
    let mut bytes = [0u8; COLOR_MATRIX_UNIFORM_SIZE_BYTES];
    for col in 0..5usize {
        for row in 0..4usize {
            let offset = (col * 4 + row) * 4;
            bytes[offset..offset + 4].copy_from_slice(&matrix[row * 5 + col].to_ne_bytes());
        }
    }
    bytes[80..84].copy_from_slice(&uv_scale[0].to_ne_bytes());
    bytes[84..88].copy_from_slice(&uv_scale[1].to_ne_bytes());
    bytes
}

/// Serializa el uniform de composición de un paso `drop-shadow`
/// (native-endian). `offset_uv` está en UV del contenido (px / tamaño usado).
fn drop_shadow_compose_uniform_bytes(
    offset_uv: [f32; 2],
    content_uv_scale: [f32; 2],
    shadow_uv_scale: [f32; 2],
) -> [u8; DROP_SHADOW_COMPOSE_UNIFORM_SIZE_BYTES] {
    let mut bytes = [0u8; DROP_SHADOW_COMPOSE_UNIFORM_SIZE_BYTES];
    bytes[0..4].copy_from_slice(&offset_uv[0].to_ne_bytes());
    bytes[4..8].copy_from_slice(&offset_uv[1].to_ne_bytes());
    bytes[8..12].copy_from_slice(&content_uv_scale[0].to_ne_bytes());
    bytes[12..16].copy_from_slice(&content_uv_scale[1].to_ne_bytes());
    bytes[16..20].copy_from_slice(&shadow_uv_scale[0].to_ne_bytes());
    bytes[20..24].copy_from_slice(&shadow_uv_scale[1].to_ne_bytes());
    bytes
}

/// Región física `[x, y, ancho, alto]` que necesita la textura de una capa.
///
/// `clamp_to_surface` recorta al framebuffer SOLO cuando los bounds ya están
/// en espacio de pantalla (capas de opacidad sin transform). Una capa con
/// transform vive en su espacio LOCAL: recortarla contra la superficie
/// perdería las esquinas que la matriz lleva a pantalla (p. ej. un nodo a 180°
/// junto al borde derecho). En su lugar se limita el tamaño a
/// `max_texture_dimension`: si no cabe, `None` (la capa no se puede asignar).
fn layer_region(
    bounds: [f32; 4],
    scale: f32,
    clamp_to_surface: bool,
    surface: [u32; 2],
    max_texture_dimension: u32,
) -> Option<[f64; 4]> {
    if !bounds.iter().all(|value| value.is_finite()) || bounds[2] <= 0.0 || bounds[3] <= 0.0 {
        return None;
    }
    let scale = if scale > 0.0 { f64::from(scale) } else { 1.0 };
    let left = (f64::from(bounds[0]) * scale).floor();
    let top = (f64::from(bounds[1]) * scale).floor();
    let right = (f64::from(bounds[0] + bounds[2]) * scale).ceil();
    let bottom = (f64::from(bounds[1] + bounds[3]) * scale).ceil();
    let (left, top, right, bottom) = if clamp_to_surface {
        let max_x = f64::from(surface[0]);
        let max_y = f64::from(surface[1]);
        (
            left.max(0.0).min(max_x),
            top.max(0.0).min(max_y),
            right.max(0.0).min(max_x),
            bottom.max(0.0).min(max_y),
        )
    } else {
        (left, top, right, bottom)
    };
    if right <= left || bottom <= top {
        return None;
    }
    let width = right - left;
    let height = bottom - top;
    let max_dimension = f64::from(max_texture_dimension);
    if width > max_dimension || height > max_dimension {
        return None;
    }
    Some([left, top, width, height])
}

/// Índices a desalojar (de más antiguo a más reciente) para que la suma de
/// `entries` no supere `max_bytes`. `entries` es `(bytes, last_used_frame)`.
/// Devuelve índices sobre el slice ORIGINAL; el llamador debe borrarlos en
/// orden descendente.
fn lru_eviction_indices(entries: &[(u64, u64)], max_bytes: u64) -> Vec<usize> {
    let mut total: u64 = entries.iter().map(|(bytes, _)| *bytes).sum();
    if total <= max_bytes {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by_key(|&index| entries[index].1);
    let mut victims = Vec::new();
    for index in order {
        if total <= max_bytes {
            break;
        }
        total = total.saturating_sub(entries[index].0);
        victims.push(index);
    }
    victims
}

/// Busca el inicio de la próxima capa en `start..end`.
fn next_layer_begin(spans: &[SceneSpan], start: usize, end: usize) -> Option<usize> {
    (start..end).find(|&index| matches!(spans[index], SceneSpan::LayerBegin { .. }))
}

/// Índice del [`SceneSpan::LayerEnd`] que cierra la capa abierta en `begin`
/// (anidamiento LIFO). Si la escena viniera inconsistente, devuelve `end`.
fn matching_layer_end(spans: &[SceneSpan], begin: usize, end: usize) -> usize {
    let mut depth = 0i32;
    for (index, span) in spans.iter().enumerate().take(end).skip(begin) {
        match span {
            SceneSpan::LayerBegin { .. } => depth += 1,
            SceneSpan::LayerEnd => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
    }
    end
}

/// Decide si los pipelines deben reconstruirse tras un (re)`configure`.
///
/// La validación de wgpu exige que el `ColorTargetState.format` con el que se
/// creó cada render pipeline COINCIDA con el formato del attachment del
/// render pass: si la superficie terminó configurada con un formato distinto
/// al de los pipelines vigentes, el siguiente `begin_render_pass` fallaría
/// con un error de validación (panic vía uncaptured error). Es la decisión
/// exacta que [`Renderer::reconfigure`] aplica antes de presentar.
fn pipeline_rebuild_needed(pipeline_format: TextureFormat, config_format: TextureFormat) -> bool {
    pipeline_format != config_format
}

/// Decide si un frame `Suboptimal` justifica re-configurar la superficie.
///
/// `Suboptimal` solo ADVERTIE que el swapchain está degradado; si la
/// re-sincronización del extent ([`Renderer::sync_display_extent`]) no cambió
/// nada, re-configurar es puro costo (`configure` espera GPU idle) sin
/// beneficio: el siguiente frame volvería a ser subóptimo igualmente y el
/// driver lo re-señalará si de verdad hace falta. Solo un extent adoptado
/// (rotación/resize no notificado) amerita el `configure` inmediato.
fn suboptimal_needs_reconfigure(extent_changed: bool) -> bool {
    extent_changed
}

/// Crea el flag compartido que el handler de errores de `wgpu` latchea.
///
/// Va en un `Arc<AtomicBool>` (y no en un `bool` del struct) porque
/// `Device::on_uncaptured_error` exige `Send + Sync + 'static`: el callback
/// puede ejecutarse en el hilo de la queue o en uno del driver.
fn new_device_error_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// Lee el flag de error de device. `true` significa que hubo un error no
/// capturado o una pérdida de device: la app debe recrear el renderer.
fn device_error_latched(flag: &AtomicBool) -> bool {
    flag.load(Ordering::SeqCst)
}

/// Acción a tomar cuando el packer del atlas devuelve
/// [`Inserted::NeedsGrow`].
///
/// Decisión PURA (testeable sin GPU) de la política del atlas:
/// * `suggested > current` → crecer la textura (`Grow`).
/// * `suggested == current` (techo [`ATLAS_MAX_LAYERS`]) y aún no se reseteó
///   en esta pasada → vaciar el atlas (`Reset`, un frame de repoblación).
/// * techo y ya se reseteó en esta pasada → rendirse con el glifo vacío
///   (`GiveUp`), para no hacer thrash de clear/re-fill dentro del mismo frame
///   ante una escena patológica que no cabe ni en 32 capas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtlasPressure {
    /// Crecer el atlas a `suggested` capas.
    Grow(u32),
    /// Vaciar el atlas completo ([`GlyphAtlas::clear`]) y reintentar.
    Reset,
    /// Caer al glifo vacío hasta el próximo frame.
    GiveUp,
}

/// Decide [`AtlasPressure`] a partir del estado del atlas y de cuántos resets
/// lleva esta pasada de empaquetado.
fn atlas_pressure(
    current_layers: u32,
    suggested_layers: u32,
    resets_this_pass: u8,
) -> AtlasPressure {
    if suggested_layers > current_layers {
        AtlasPressure::Grow(suggested_layers)
    } else if resets_this_pass == 0 {
        AtlasPressure::Reset
    } else {
        AtlasPressure::GiveUp
    }
}

/// Decide si `grow_atlas`/`grow_color_atlas` deben crear una textura nueva.
///
/// Tras un reset el packer vuelve a INITIAL pero la textura GPU conserva sus
/// capas (no se encoge). La primera inserción posterior pide crecer (p.ej.
/// 1→2); si la textura residente YA cubre la petición, crear/reducir no
/// aporta nada y el packer debe adoptar las capas residentes (`Some(resident)`)
/// — sin esta re-sincronización `glyph_entry` reintentaría pidiendo crecer a 2
/// indefinidamente (bucle infinito del atlas color).
fn grow_or_resync(texture_layers: u32, requested_layers: u32) -> Option<u32> {
    (requested_layers <= texture_layers).then_some(texture_layers)
}

/// Recorta el extent de `write_texture` al rect de la ENTRADA para que nunca
/// escriba fuera de la capa del atlas.
///
/// Devuelve `(width, height, bytes_per_row)` ya clampeados; `None` si el
/// bitmap o la entrada son degenerados. Defensa en profundidad: `glyph_entry`
/// ya rechaza los bitmaps mayores que [`MAX_CONTENT_SIZE`].
fn clamped_upload_extent(
    entry_width: u32,
    entry_height: u32,
    bitmap_width: u32,
    bitmap_height: u32,
    bytes_per_pixel: u32,
) -> Option<(u32, u32, u32)> {
    let width = bitmap_width.min(entry_width);
    let height = bitmap_height.min(entry_height);
    (width > 0 && height > 0).then_some((width, height, width.saturating_mul(bytes_per_pixel)))
}

/// Repeticiones máximas de una pasada de glifos tras un reset de atlas.
///
/// Cada atlas resetea como mucho UNA vez por pasada ([`atlas_pressure`]) y hay
/// dos atlas (mono/color): la pasada inicial más dos repeticiones cubren el
/// peor caso sin riesgo de bucle.
const MAX_GLYPH_PASS_RESTARTS: u32 = 2;

/// Ejecuta una pasada de empaquetado de glifos (`emit_pass`) y la REPITE
/// desde cero si la pasada informa que algún atlas se reseteó a mitad.
///
/// Un reset descarta TODAS las entradas y recicla sus texels para los glifos
/// siguientes: las instancias ya emitidas conservarían `layer`/UV obsoletos
/// (glifos equivocados durante un frame). Re-emitir la pasada completa
/// garantiza que cada instancia final referencia una entrada VIVA del atlas.
///
/// `out` se vacía antes de cada intento; `emit_pass` lo rellena y devuelve
/// `true` si la pasada disparó un reset de atlas.
fn pack_glyph_passes<F>(out: &mut Vec<GlyphInstance>, mut emit_pass: F)
where
    F: FnMut(&mut Vec<GlyphInstance>) -> bool,
{
    for _ in 0..=MAX_GLYPH_PASS_RESTARTS {
        out.clear();
        if !emit_pass(out) {
            return;
        }
    }
}

/// Sobrescribe las capas/bytes LÓGICOS del packer con las capas REALES de las
/// texturas GPU.
///
/// Tras un reset el packer vuelve a INITIAL mientras la textura residente
/// conserva sus capas: el diagnóstico no debe subestimar la GPU.
fn stats_with_resident_layers(
    mut stats: AtlasStats,
    mono_resident_layers: u32,
    color_resident_layers: u32,
) -> AtlasStats {
    let texels = u64::from(ATLAS_SIZE) * u64::from(ATLAS_SIZE);
    stats.layers = mono_resident_layers;
    stats.mono_bytes = texels * u64::from(mono_resident_layers);
    stats.color_layers = color_resident_layers;
    stats.color_bytes = texels * 4 * u64::from(color_resident_layers);
    stats
}

impl Renderer {
    /// Crea instance + adapter + device + surface para `window`.
    ///
    /// `display_handle` debe ser el `OwnedDisplayHandle` del event loop
    /// (`event_loop.owned_display_handle()`); `wgpu` 30 lo exige en
    /// [`InstanceDescriptor`].
    pub fn new(
        window: Arc<Window>,
        display_handle: OwnedDisplayHandle,
    ) -> Result<Self, EngineError> {
        let scale_factor = window.scale_factor();

        let instance = Instance::new(InstanceDescriptor::new_with_display_handle(Box::new(
            display_handle,
        )));

        // El surface retiene su propio `Arc<Window>`, por lo que es 'static
        // independiente del borrow de la ventana en el estado de la app.
        let surface = instance.create_surface(window.clone())?;

        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            apply_limit_buckets: false,
        }))
        .map_err(|_| EngineError::NoAdapter)?;

        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("engine.device"),
                ..wgpu::DeviceDescriptor::default()
            }))?;

        // P073: la variante del shader de rects sale de las capacidades
        // reales de ESTE adaptador, una vez por renderer.
        let gpu_profile = GpuProfile::of(&adapter);
        gpu_profile.log();
        let rect_shader = gpu_profile.rect_shader;

        // ---- Política de errores de GPU (NO paniquear) -------------------
        // wgpu paniquea por defecto ante errores no capturados
        // (`default_error_handler` de wgpu-core). Instalamos un handler que
        // registra y latchea un flag, y otro para la pérdida asíncrona del
        // device. Mismo flag para ambos caminos: la app consulta
        // [`Self::device_lost`] y recrea el renderer (política en app.rs).
        let device_error = new_device_error_flag();
        {
            let flag = Arc::clone(&device_error);
            device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
                let kind = match &error {
                    wgpu::Error::OutOfMemory { .. } => "out-of-memory",
                    wgpu::Error::Validation { .. } => "validación",
                    wgpu::Error::Internal { .. } => "interno",
                };
                eprintln!("[gpu] error de device no capturado ({kind}): {error}");
                flag.store(true, Ordering::SeqCst);
            }));
        }
        {
            let flag = Arc::clone(&device_error);
            device.set_device_lost_callback(
                move |reason: wgpu::DeviceLostReason, message: String| {
                    // `Destroyed` es la pérdida al soltar el Device en el
                    // apagado normal: inofensiva, no hay nada que recrear.
                    eprintln!("[gpu] device perdido ({reason:?}): {message}");
                    if reason != wgpu::DeviceLostReason::Destroyed {
                        flag.store(true, Ordering::SeqCst);
                    }
                },
            );
        }

        let capabilities = surface.get_capabilities(&adapter);
        // DECISIÓN DE DISEÑO (gamma): preferimos un formato de superficie
        // `*Srgb` (en Metal, `Bgra8UnormSrgb`). Con un framebuffer sRGB el
        // GPU codifica a sRGB al escribir, de modo que los colores —
        // especificados en sRGB y convertidos a lineal en [`Self::render`] —
        // salen por pantalla exactamente como se pidieron. Si el adaptador no
        // ofreciera ningún formato sRGB (no ocurre en backends actuales),
        // caemos al primero disponible y pasamos el sRGB sin convertir.
        let first_format = capabilities
            .formats
            .first()
            .ok_or(EngineError::NoSurfaceFormat)?;
        let format = capabilities
            .formats
            .iter()
            .find(|candidate| candidate.is_srgb())
            .unwrap_or(first_format);
        let format = *format;
        let alpha_mode = *capabilities
            .alpha_modes
            .first()
            .ok_or(EngineError::NoAlphaMode)?;

        // Tamaño FÍSICO en píxeles: `inner_size()` ya devuelve px reales,
        // así que en Retina la superficie cubre toda la ventana sin blur.
        let size = window.inner_size();
        // DECISIÓN DE DISEÑO (colorspace): la cadena completa es
        //
        //   framebuffer `Bgra8UnormSrgb` (bytes sRGB, los codifica el GPU)
        //     + `CAMetalLayer` etiquetado `kCGColorSpaceExtendedSRGB`
        //   → el compositor INTERPRETA los bytes como sRGB estándar
        //   → color-match al gamut del display → colores exactos en P3.
        //
        // 1) Por qué `color_space: Srgb` y no `ExtendedSrgb`: en wgpu-hal
        //    30.0.1 la variante `Srgb` mapea `colorspace_name = None`
        //    (`src/metal/surface.rs:289-290`) → `setColorspace(nil)`
        //    (líneas 326-327): NO-OP — el layer hereda el colorspace del
        //    display (P3) y los bytes sRGB se leen como coordenadas P3
        //    (QA: #4EA8DE capturado como #10ABE3; el comentario upstream
        //    "the layer's default, which treats contents as sRGB" es falso
        //    en pantallas P3). Y `ExtendedSrgb` — que SÍ mapea
        //    `kCGColorSpaceExtendedSRGB` (surface.rs:295-297) — lo rechaza
        //    `validate_surface_configuration` de wgpu-core
        //    (`src/device/surface_config.rs:126-135`): las caps de Metal
        //    (`src/metal/adapter.rs:407-415`) solo reportan `EXTENDED_SRGB`
        //    para `Rgba16Float`, así que con `Bgra8UnormSrgb` el configure
        //    PANIQUEARÍA en runtime (`UnsupportedColorSpace` vía
        //    `handle_error_nolabel`, `wgpu src/backend/wgpu_core.rs:3979`).
        //    La única combinación aceptada sería pasar el framebuffer a
        //    fp16 — un cambio de pipeline completo (el shader tendría que
        //    codificar sRGB a mano, el blending pasaría a espacio gamma)
        //    que invalida el render 8-bit bit-exacto verificado por QA.
        // 2) La alternativa (ver [`crate::colorspace`]): tras CADA
        //    `configure` retaggeamos el `CAMetalLayer` de wgpu con
        //    `kCGColorSpaceExtendedSRGB` — el mismo estado de layer que la
        //    variante `ExtendedSrgb` habría producido, sin tocar el
        //    pipeline. El re-tag tras cada configure es imprescindible
        //    porque el configure de wgpu-hal lo resetea a `nil`.
        // 3) En Vulkan/GLES (Android fase futura) el tag `Srgb` del
        //    swapchain es real y suficiente: ver la doc de
        //    [`crate::colorspace`] — el retag es no-op fuera de Apple.
        // F14a (orientación del display): a diferencia de wgpu 0.20–22, la
        // `SurfaceConfiguration` de wgpu 30.0.1 NO tiene campo `pre_transform`
        // (verificado en `wgpu-types-30.0.1/src/surface.rs:899-977`: la
        // struct tiene exactamente los 9 campos de abajo; el API de
        // pre-transform fue eliminado en wgpu 23) y `Surface` no expone la
        // transform vigente del display. El backend Vulkan hard-codea
        // `pre_transform = IDENTITY` al crear el swapchain
        // (`wgpu-hal-30.0.1/src/vulkan/swapchain/native.rs:224`): el buffer
        // queda en el espacio orientado de la VENTANA y la rotación del
        // display la aplica el compositor de Android — correcto SOLO si el
        // extent configurado coincide con el tamaño físico vigente. La
        // defensa del engine vive en [`Self::resize`] y en el manejo de
        // `Outdated`/`Suboptimal` de [`Self::render`] (re-sincronización del
        // extent), ver la sección "Orientación del display" de la doc del
        // módulo.
        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: SurfaceColorSpace::Srgb,
            width: size.width.max(1),
            height: size.height.max(1),
            // Fifo = vsync, el único modo garantizado en todos los backends.
            present_mode: PresentMode::Fifo,
            alpha_mode,
            desired_maximum_frame_latency: 2,
            view_formats: vec![],
        };

        surface.configure(&device, &config);
        // El tag del layer que el configure de Metal NO puso (punto 2).
        crate::colorspace::retag_layer_extended_srgb(&surface);

        // Los errores de validación al crear pipelines y recursos se capturan
        // aquí y se devuelven como `EngineError::GpuPipeline`: un shader que el
        // adaptador rechaza no deja un renderer inválido.
        let validation_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (rect_pipeline, rect_bind_group_layout, projection_buffer, bind_group, instance_buffer) =
            Self::create_rect_resources(&device, format, rect_shader);
        // Las sombras comparten el bind group de rects (solo proyección).
        let shadow_pipeline =
            Self::create_shadow_pipeline(&device, format, &rect_bind_group_layout);
        let shadow_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("engine.shadow_instances"),
            size: (MIN_INSTANCE_CAPACITY * SHADOW_INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let text_bind_group_layout = Self::create_text_bind_group_layout(&device);
        let text_pipeline = Self::create_text_pipeline(&device, format, &text_bind_group_layout);
        let (atlas_texture, atlas_view, atlas_sampler) =
            Self::create_atlas_texture(&device, ATLAS_INITIAL_LAYERS);
        // Placeholder 1×1×1 transparente: el binding color siempre está
        // enlazado aunque la textura real todavía no exista (lazy).
        let color_atlas_view = Self::create_color_placeholder_view(&device);
        let text_bind_group = Self::create_text_bind_group(
            &device,
            &text_bind_group_layout,
            &projection_buffer,
            &atlas_view,
            &atlas_sampler,
            &color_atlas_view,
        );
        let glyph_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("engine.glyph_instances"),
            size: (MIN_INSTANCE_CAPACITY * GLYPH_INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let texture_bind_group_layout = Self::create_texture_bind_group_layout(&device);
        let texture_pipeline =
            Self::create_texture_pipeline(&device, format, &texture_bind_group_layout);
        let texture_sampler = Self::create_texture_sampler(&device);
        let texture_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("engine.texture_instances"),
            size: (MIN_INSTANCE_CAPACITY * TEXTURE_INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Fase 3a-U2/F7-U3: composición de capas. Añade al layout de texturas
        // un storage buffer con la forma de `clip-path` (binding 3).
        let layer_bind_group_layout = Self::create_layer_bind_group_layout(&device);
        let layer_pipeline = Self::create_layer_pipeline(&device, format, &layer_bind_group_layout);
        // F7-U2: blur separable sobre la textura de capa.
        let blur_bind_group_layout = Self::create_blur_bind_group_layout(&device);
        let blur_pipeline = Self::create_blur_pipeline(&device, format, &blur_bind_group_layout);
        // F7-U2 tanda C: máscara teñida de drop-shadow.
        let drop_shadow_bind_group_layout = Self::create_drop_shadow_bind_group_layout(&device);
        let drop_shadow_pipeline =
            Self::create_drop_shadow_pipeline(&device, format, &drop_shadow_bind_group_layout);
        // F7-U2 tanda D: pasos ordenados de filtro (matriz de color y
        // composición de drop-shadow intermedio).
        let color_matrix_bind_group_layout = Self::create_color_matrix_bind_group_layout(&device);
        let color_matrix_pipeline = Self::create_fullscreen_effect_pipeline(
            &device,
            format,
            &color_matrix_bind_group_layout,
            COLOR_MATRIX_WGSL,
            "engine.color_matrix_shader",
            "engine.color_matrix_pipeline",
        );
        let drop_shadow_compose_bind_group_layout =
            Self::create_drop_shadow_compose_bind_group_layout(&device);
        let drop_shadow_compose_pipeline = Self::create_fullscreen_effect_pipeline(
            &device,
            format,
            &drop_shadow_compose_bind_group_layout,
            DROP_SHADOW_COMPOSE_WGSL,
            "engine.drop_shadow_compose_shader",
            "engine.drop_shadow_compose_pipeline",
        );
        let layer_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("engine.layer_instances"),
            size: (MIN_INSTANCE_CAPACITY * LAYER_INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Fase 13: el pipeline de líneas comparte el layout del grupo 0 de
        // rects (solo el uniform de proyección) y, por tanto, su bind group.
        let canvas_pipeline =
            Self::create_canvas_pipeline(&device, format, &rect_bind_group_layout);
        let validation_error = pollster::block_on(validation_scope.pop());
        if let Some(error) = &validation_error {
            eprintln!(
                "[gpu] error al crear los pipelines (rects {}): {error}",
                rect_shader.name()
            );
        }
        pipeline_result(rect_shader, validation_error.map(|error| error.to_string()))?;

        let renderer = Self {
            surface,
            device,
            queue,
            config,
            adapter,
            window,
            format_is_srgb: format.is_srgb(),
            scale_factor,
            rect_bind_group_layout,
            pipeline_format: format,
            rect_pipeline,
            rect_shader,
            shadow_pipeline,
            text_pipeline,
            texture_pipeline,
            canvas_pipeline,
            layer_pipeline,
            blur_pipeline,
            blur_bind_group_layout,
            drop_shadow_pipeline,
            drop_shadow_bind_group_layout,
            color_matrix_pipeline,
            color_matrix_bind_group_layout,
            drop_shadow_compose_pipeline,
            drop_shadow_compose_bind_group_layout,
            text_bind_group_layout,
            texture_bind_group_layout,
            layer_bind_group_layout,
            projection_buffer,
            bind_group,
            text_bind_group,
            texture_sampler,
            gpu_textures: HashMap::new(),
            gpu_canvases: HashMap::new(),
            atlas_texture,
            atlas_texture_layers: ATLAS_INITIAL_LAYERS,
            atlas_view,
            atlas_sampler,
            atlas: GlyphAtlas::new(ATLAS_INITIAL_LAYERS),
            color_atlas_texture: None,
            color_atlas_layers: 0,
            color_atlas_view,
            color_atlas_full_logged: false,
            color_atlas_resets_this_pass: 0,
            instance_buffer,
            instance_capacity: MIN_INSTANCE_CAPACITY,
            shadow_buffer,
            shadow_capacity: MIN_INSTANCE_CAPACITY,
            glyph_buffer,
            glyph_capacity: MIN_INSTANCE_CAPACITY,
            texture_buffer,
            texture_capacity: MIN_INSTANCE_CAPACITY,
            layer_buffer,
            layer_capacity: MIN_INSTANCE_CAPACITY,
            layer_pool: Vec::new(),
            layer_frame: 0,
            layer_texture_bind_groups: HashMap::new(),
            layer_composite_bind_groups: HashMap::new(),
            blur_bind_groups: HashMap::new(),
            drop_shadow_bind_groups: HashMap::new(),
            color_matrix_bind_groups: HashMap::new(),
            drop_shadow_compose_bind_groups: HashMap::new(),
            packed: Vec::new(),
            packed_glyphs: Vec::new(),
            packed_shadows: Vec::new(),
            packed_textures: Vec::new(),
            instance_bytes: Vec::new(),
            glyph_bytes: Vec::new(),
            shadow_bytes: Vec::new(),
            texture_bytes: Vec::new(),
            layer_bytes: Vec::new(),
            canvas_bytes: Vec::new(),
            uploaded_key: None,
            device_error,
            atlas_full_logged: false,
            oversized_glyph_logged: false,
            atlas_resets_this_pass: 0,
            atlas_reset_pending: false,
            last_frame: FrameCounts::default(),
            // El observer (si lo hay) activa los timings tras crear el
            // renderer, desde app.rs (mismo punto en `resumed` y recovery).
            timings_enabled: false,
            last_pack: Duration::ZERO,
            last_submit: Duration::ZERO,
        };
        // Proyección inicial acorde al tamaño físico de arranque.
        renderer.update_projection();
        Ok(renderer)
    }

    /// Crea el bind group layout del pipeline de rects (solo el uniform de
    /// proyección, leído por el vertex stage).
    ///
    /// Es un método aparte para que [`Self::rebuild_format_resources`] pueda
    /// re-crear pipelines sobre el layout YA EXISTENTE: el layout no depende
    /// del formato de la superficie, así que re-crearlo invalidaría
    /// innecesariamente los bind groups que lo usan.
    fn create_rect_bind_group_layout(device: &Device) -> BindGroupLayout {
        device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("engine.rects_bind_group_layout"),
            // Solo el vertex stage lee la proyección.
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: Some(UNIFORM_BINDING_SIZE),
                },
                count: None,
            }],
        })
    }

    /// Crea el pipeline de rects sobre un bind group layout DADO (el mismo
    /// que usa el pipeline de líneas como grupo 0).
    ///
    /// Separado de [`Self::create_rect_resources`] para que el rebuild por
    /// cambio de formato ([`Self::rebuild_format_resources`]) pueda re-crear
    /// SOLO el pipeline — lo único que depende del formato vía
    /// `ColorTargetState` — sin tocar layout, bind group ni buffers.
    fn create_rect_pipeline(
        device: &Device,
        format: wgpu::TextureFormat,
        bind_group_layout: &BindGroupLayout,
        rect_shader: RectShader,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(rect_shader.label()),
            source: ShaderSource::Wgsl(rect_shader.source().into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("engine.rects_pipeline_layout"),
            // wgpu 30: `bind_group_layouts` es `&[Option<&BindGroupLayout>]`.
            bind_group_layouts: &[Some(bind_group_layout)],
            // Sin datos inmediatos (ex push constants): solo el uniform.
            immediate_size: 0,
        });

        // DECISIÓN DE DISEÑO (blending): `PREMULTIPLIED_ALPHA_BLENDING` es
        // exactamente `(One, OneMinusSrcAlpha)` en color y alpha — el "over"
        // premultiplicado. Casar con la premultiplicación en CPU de
        // [`crate::scene::premultiplied_linear_from_srgb`] y con la cobertura
        // del SDF en el fragment: rgb y alpha se desvanecen por igual.
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("engine.rects_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                // wgpu 30: `buffers` es `&[Option<VertexBufferLayout>]`.
                buffers: &[Some(VertexBufferLayout {
                    array_stride: INSTANCE_SIZE_BYTES as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &RECT_VERTEX_ATTRIBUTES,
                })],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            // Sin multiview: render 2D a una sola capa.
            multiview_mask: None,
            cache: None,
        })
    }

    /// Crea el pipeline de SOMBRAS (F7) sobre el layout de rects (solo el
    /// uniform de proyección). Instancias de 64 bytes ([`ShadowInstance`]) con
    /// el mismo layout de atributos que [`RectInstance`]; el shader
    /// `shadow.wgsl` resuelve blur gaussiano e inset analíticamente.
    fn create_shadow_pipeline(
        device: &Device,
        format: TextureFormat,
        bind_group_layout: &BindGroupLayout,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("engine.shadow_shader"),
            source: ShaderSource::Wgsl(SHADOW_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("engine.shadow_pipeline_layout"),
            bind_group_layouts: &[Some(bind_group_layout)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("engine.shadow_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: SHADOW_INSTANCE_SIZE_BYTES as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &[
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 0,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 1,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 32,
                            shader_location: 2,
                        },
                        VertexAttribute {
                            format: VertexFormat::Uint32x4,
                            offset: 48,
                            shader_location: 3,
                        },
                    ],
                })],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Crea los recursos de GPU del pipeline de rects: shader + pipeline,
    /// uniform de proyección, su bind group, el buffer de instancias inicial y
    /// el layout del bind group.
    ///
    /// Layout de la instancia: ver [`RectInstance`] (80 bytes: cuatro
    /// `Float32x4` en locations 0..=2 y 4, y un `Uint32x4` en la 3); el
    /// `step_mode` es `Instance`, así que `draw(0..6, 0..n)` pinta n rects en
    /// un draw call.
    ///
    /// El layout se devuelve porque el pipeline de LÍNEAS (Fase 13) lo
    /// reutiliza: su grupo 0 también es solo el uniform de proyección.
    fn create_rect_resources(
        device: &Device,
        format: wgpu::TextureFormat,
        rect_shader: RectShader,
    ) -> (RenderPipeline, BindGroupLayout, Buffer, BindGroup, Buffer) {
        let bind_group_layout = Self::create_rect_bind_group_layout(device);
        let pipeline = Self::create_rect_pipeline(device, format, &bind_group_layout, rect_shader);

        let projection_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("engine.projection_uniform"),
            size: UNIFORM_SIZE_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("engine.rects_bind_group"),
            layout: &bind_group_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: projection_buffer.as_entire_binding(),
            }],
        });

        let instance_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("engine.rect_instances"),
            size: (MIN_INSTANCE_CAPACITY * INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        (
            pipeline,
            bind_group_layout,
            projection_buffer,
            bind_group,
            instance_buffer,
        )
    }

    /// Crea el pipeline de TEXTO sobre un bind group layout DADO.
    ///
    /// Instancias de 56 bytes ([`GlyphInstance`], `step_mode: Instance`);
    /// mismo blending premultiplicado y misma proyección que los rects. El
    /// grupo 0 lleva 3 bindings (uniform + atlas + sampler), declarados en
    /// `shaders/text.wgsl` y creados por [`Self::create_text_bind_group_layout`].
    /// El layout se pasa como parámetro para que el rebuild por cambio de
    /// formato ([`Self::rebuild_format_resources`]) re-use el vigente.
    fn create_text_pipeline(
        device: &Device,
        format: TextureFormat,
        bind_group_layout: &BindGroupLayout,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("engine.text_shader"),
            source: ShaderSource::Wgsl(TEXT_WGSL.into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("engine.text_pipeline_layout"),
            // wgpu 30: `bind_group_layouts` es `&[Option<&BindGroupLayout>]`.
            bind_group_layouts: &[Some(bind_group_layout)],
            immediate_size: 0,
        });

        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("engine.text_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                // wgpu 30: `buffers` es `&[Option<VertexBufferLayout>]`.
                buffers: &[Some(VertexBufferLayout {
                    array_stride: GLYPH_INSTANCE_SIZE_BYTES as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &[
                        // location 0 ← pos_size (x, y, w, h), px físicos
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 0,
                        },
                        // location 1 ← uv_rect (u0, v0, du, dv)
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 1,
                        },
                        // location 2 ← layer_meta (capa como u32 PLANO en el
                        // shader: `@interpolate(flat)` es obligatorio para un
                        // entero que cruza etapas en WGSL moderno).
                        VertexAttribute {
                            format: VertexFormat::Uint32x2,
                            offset: 32,
                            shader_location: 2,
                        },
                        // location 3 ← color (rgba lineal premultiplicado)
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 40,
                            shader_location: 3,
                        },
                    ],
                })],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    // MISMO blending premultiplicado que los rects (docs del
                    // módulo): sin franjas oscuras en los bordes del glifo.
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Crea el bind group layout del pipeline de TEXTO (uniform + atlas +
    /// sampler). Aparte del pipeline para que el rebuild por cambio de
    /// formato re-use el layout vigente (no depende del formato).
    fn create_text_bind_group_layout(device: &Device) -> BindGroupLayout {
        device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("engine.text_bind_group_layout"),
            entries: &[
                // 0: proyección (compartida con rects; otro bind group sobre
                // el mismo buffer).
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: Some(UNIFORM_BINDING_SIZE),
                    },
                    count: None,
                },
                // 1: atlas de glifos como Texture2DArray filtrable.
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                // 2: sampler lineal (AA horneado + subpixel positioning).
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                // 3: atlas de COLOR (Rgba8UnormSrgb) como Texture2DArray.
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        })
    }

    /// Crea la textura del atlas (`R8Unorm`, `Texture2DArray`, usages
    /// `TEXTURE_BINDING | COPY_DST`), su vista como array 2D y el sampler
    /// lineal. Las dimensiones por capa son SIEMPRE [`ATLAS_SIZE`]²: crecer
    /// añade capas y las UVs de las entradas existentes no cambian.
    fn create_atlas_texture(device: &Device, layers: u32) -> (Texture, TextureView, Sampler) {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("engine.glyph_atlas"),
            size: Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: layers.max(1),
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            // TEXTURE_BINDING para muestrear en el pipeline de texto;
            // COPY_DST para subir los bitmaps (`write_texture`); COPY_SRC
            // para que el crecimiento pueda copiar estas capas a la textura
            // nueva (sin él, el primer grow PANIQUEARÍA en la validación).
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor {
            label: Some("engine.glyph_atlas_view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..TextureViewDescriptor::default()
        });
        // Linear: la máscara ya trae el AA horneado (cobertura 8-bit de
        // swash); Linear suaviza el subpixel positioning sin aliasing. Con
        // ClampToEdge, las UVs del contenido jamás ven el borde de la capa.
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("engine.glyph_atlas_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..SamplerDescriptor::default()
        });
        (texture, view, sampler)
    }

    /// Crea el bind group del pipeline de texto (proyección + atlas mono +
    /// sampler + atlas color).
    fn create_text_bind_group(
        device: &Device,
        layout: &BindGroupLayout,
        projection_buffer: &Buffer,
        atlas_view: &TextureView,
        atlas_sampler: &Sampler,
        color_atlas_view: &TextureView,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("engine.text_bind_group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: projection_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(atlas_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(atlas_sampler),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(color_atlas_view),
                },
            ],
        })
    }

    /// Crea la textura color (`Rgba8UnormSrgb`, `Texture2DArray`,
    /// `TEXTURE_BINDING | COPY_DST | COPY_SRC`) y su vista.
    fn create_color_atlas_texture(device: &Device, layers: u32) -> (Texture, TextureView) {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("engine.glyph_atlas_color"),
            size: Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: layers.max(1),
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor {
            label: Some("engine.glyph_atlas_color_view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..TextureViewDescriptor::default()
        });
        (texture, view)
    }

    /// Placeholder 1×1×1 transparente para el binding color mientras el atlas
    /// real no existe (lazy).
    fn create_color_placeholder_view(device: &Device) -> TextureView {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("engine.glyph_atlas_color_placeholder"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        texture.create_view(&TextureViewDescriptor {
            label: Some("engine.glyph_atlas_color_placeholder_view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..TextureViewDescriptor::default()
        })
    }

    /// Recrea el bind group de texto con la vista color vigente (placeholder
    /// o textura real).
    fn rebuild_text_bind_group(&mut self) {
        self.text_bind_group = Self::create_text_bind_group(
            &self.device,
            &self.text_bind_group_layout,
            &self.projection_buffer,
            &self.atlas_view,
            &self.atlas_sampler,
            &self.color_atlas_view,
        );
        // Las capas offscreen también dibujan texto: sus bind groups
        // referencian las vistas del atlas y quedan obsoletos al crecer.
        for target in &mut self.layer_pool {
            target.text_bind_group = Self::create_text_bind_group(
                &self.device,
                &self.text_bind_group_layout,
                &target.projection_buffer,
                &self.atlas_view,
                &self.atlas_sampler,
                &self.color_atlas_view,
            );
        }
    }

    /// Crea el pipeline de TEXTURAS (Fase 12) sobre un bind group layout DADO.
    ///
    /// Instancias de 16 bytes ([`TextureInstance`], `step_mode: Instance`): un
    /// `draw(0..6, i..i+1)` por [`SceneTexture`]. Mismo blending premultiplicado
    /// y misma proyección que rects/texto. El grupo 0 lleva 3 bindings
    /// (uniform + textura 2D + sampler), declarados en `shaders/texture.wgsl`
    /// y creados por [`Self::create_texture_bind_group_layout`]. El layout se
    /// pasa como parámetro para que el rebuild por cambio de formato re-use el
    /// vigente.
    fn create_texture_pipeline(
        device: &Device,
        format: TextureFormat,
        bind_group_layout: &BindGroupLayout,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("engine.texture_shader"),
            source: ShaderSource::Wgsl(TEXTURE_WGSL.into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("engine.texture_pipeline_layout"),
            // wgpu 30: `bind_group_layouts` es `&[Option<&BindGroupLayout>]`.
            bind_group_layouts: &[Some(bind_group_layout)],
            immediate_size: 0,
        });

        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("engine.texture_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                // wgpu 30: `buffers` es `&[Option<VertexBufferLayout>]`.
                buffers: &[Some(VertexBufferLayout {
                    array_stride: TEXTURE_INSTANCE_SIZE_BYTES as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &[
                        // location 0 ← pos_size (x, y, w, h), px físicos.
                        // Las UVs las deriva el shader de la esquina.
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 0,
                        },
                    ],
                })],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    // MISMO blending premultiplicado que rects y texto (docs
                    // del módulo): el fragment premultiplica el texel.
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Crea el pipeline de COMPOSICIÓN de capas (fase 3a-U2/F7-U3) sobre el
    /// layout propio de capas (uniform + textura 2D + sampler + storage de
    /// `clip-path`).
    ///
    /// Instancias de 192 bytes ([`LayerInstance`]): quad local + `opacity` +
    /// matriz afín 2x3 + matriz de color 4x5 + homografía 3x3 + flags. El
    /// blending es premultiplicado como el resto; el fragment NO premultiplica
    /// de nuevo porque la textura de capa ya contiene color premultiplicado,
    /// solo aplica (si hay) la matriz de color y escala por `opacity`.
    fn create_layer_pipeline(
        device: &Device,
        format: TextureFormat,
        bind_group_layout: &BindGroupLayout,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("engine.layer_shader"),
            source: ShaderSource::Wgsl(LAYER_WGSL.into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("engine.layer_pipeline_layout"),
            // wgpu 30: `bind_group_layouts` es `&[Option<&BindGroupLayout>]`.
            bind_group_layouts: &[Some(bind_group_layout)],
            immediate_size: 0,
        });

        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("engine.layer_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: LAYER_INSTANCE_SIZE_BYTES as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &[
                        // location 0 ← pos_size (x, y, w, h), px físicos.
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 0,
                        },
                        // location 1 ← opacity.
                        VertexAttribute {
                            format: VertexFormat::Float32,
                            offset: 16,
                            shader_location: 1,
                        },
                        // location 2 ← uv_scale (vec2 alineado a 8 → offset 24).
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 24,
                            shader_location: 2,
                        },
                        // location 3 ← primera columna de la matriz (offset 32).
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 32,
                            shader_location: 3,
                        },
                        // location 4 ← segunda columna (offset 40).
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 40,
                            shader_location: 4,
                        },
                        // location 5 ← traslación en px físicos (offset 48).
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 48,
                            shader_location: 5,
                        },
                        // locations 6..10 ← matriz de color 4×5 (offset 64,
                        // cinco `vec4` = 80 B).
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 64,
                            shader_location: 6,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 80,
                            shader_location: 7,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 96,
                            shader_location: 8,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 112,
                            shader_location: 9,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 128,
                            shader_location: 10,
                        },
                        // location 11 ← flag `has_color_matrix` (offset 144).
                        VertexAttribute {
                            format: VertexFormat::Float32,
                            offset: 144,
                            shader_location: 11,
                        },
                        // locations 12..14 ← homografía 3×3 (3 filas `vec3` en
                        // 148/160/172). Solo se usan si el flag `is_3d` está
                        // activo.
                        VertexAttribute {
                            format: VertexFormat::Float32x3,
                            offset: 148,
                            shader_location: 12,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x3,
                            offset: 160,
                            shader_location: 13,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x3,
                            offset: 172,
                            shader_location: 14,
                        },
                        // location 15 ← flag `is_3d` (offset 184).
                        VertexAttribute {
                            format: VertexFormat::Float32,
                            offset: 184,
                            shader_location: 15,
                        },
                    ],
                })],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Crea el bind group layout del blur: uniform (visible en vertex y
    /// fragment) + textura 2D filtrable + sampler.
    fn create_blur_bind_group_layout(device: &Device) -> BindGroupLayout {
        device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("engine.blur_bind_group_layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(BLUR_UNIFORM_SIZE_BYTES as u64),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        })
    }

    /// Pipeline de blur separable: quad a pantalla completa generado en el
    /// vertex shader y sumatorio de pares de taps en el fragment.
    fn create_blur_pipeline(
        device: &Device,
        format: TextureFormat,
        bind_group_layout: &BindGroupLayout,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("engine.blur_shader"),
            source: ShaderSource::Wgsl(BLUR_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("engine.blur_pipeline_layout"),
            bind_group_layouts: &[Some(bind_group_layout)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("engine.blur_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    // El temporal se reescribe entero: sin mezcla.
                    blend: Some(BlendState::REPLACE),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Crea el bind group layout del pase de máscara de `drop-shadow`:
    /// uniform + textura 2D filtrable + sampler + storage con la forma de
    /// `clip-path` (misma cobertura que el compositor de capas).
    fn create_drop_shadow_bind_group_layout(device: &Device) -> BindGroupLayout {
        device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("engine.drop_shadow_bind_group_layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(DROP_SHADOW_UNIFORM_SIZE_BYTES as u64),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(CLIP_DATA_SIZE_BYTES as u64),
                    },
                    count: None,
                },
            ],
        })
    }

    /// Pipeline de máscara de `drop-shadow`: quad a pantalla completa que
    /// escribe `color·alpha` premultiplicado en una textura temporal.
    fn create_drop_shadow_pipeline(
        device: &Device,
        format: TextureFormat,
        bind_group_layout: &BindGroupLayout,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("engine.drop_shadow_shader"),
            source: ShaderSource::Wgsl(DROP_SHADOW_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("engine.drop_shadow_pipeline_layout"),
            bind_group_layouts: &[Some(bind_group_layout)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("engine.drop_shadow_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    // La máscara se reescribe entera: sin mezcla.
                    blend: Some(BlendState::REPLACE),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Layout del paso de matriz de color: uniform (96 B) + textura 2D +
    /// sampler. Mismo contrato que el del blur, con su propio tamaño de
    /// uniform.
    fn create_color_matrix_bind_group_layout(device: &Device) -> BindGroupLayout {
        device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("engine.color_matrix_bind_group_layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(COLOR_MATRIX_UNIFORM_SIZE_BYTES as u64),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        })
    }

    /// Layout de la composición de un paso `drop-shadow`: uniform + textura del
    /// contenido + sampler + textura de la sombra.
    fn create_drop_shadow_compose_bind_group_layout(device: &Device) -> BindGroupLayout {
        device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("engine.drop_shadow_compose_bind_group_layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            DROP_SHADOW_COMPOSE_UNIFORM_SIZE_BYTES as u64,
                        ),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        })
    }

    /// Pipeline de un pase de efecto a PANTALLA COMPLETA que reescribe el
    /// destino (sin mezcla). Compartido por el paso de matriz de color y la
    /// composición de `drop-shadow`.
    fn create_fullscreen_effect_pipeline(
        device: &Device,
        format: TextureFormat,
        bind_group_layout: &BindGroupLayout,
        wgsl: &str,
        shader_label: &str,
        pipeline_label: &str,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(shader_label),
            source: ShaderSource::Wgsl(wgsl.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(pipeline_label),
            bind_group_layouts: &[Some(bind_group_layout)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(pipeline_label),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    // El destino se reescribe entero: sin mezcla.
                    blend: Some(BlendState::REPLACE),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Crea el bind group layout del pipeline de TEXTURAS (uniform + textura
    /// 2D + sampler). Aparte del pipeline para que el rebuild por cambio de
    /// formato re-use el layout vigente: NO depende del formato, y re-crearlo
    /// invalidaría todos los bind groups del mapa `gpu_textures`.
    fn create_texture_bind_group_layout(device: &Device) -> BindGroupLayout {
        device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("engine.texture_bind_group_layout"),
            entries: &[
                // 0: proyección (compartida con los otros pipelines; otro bind
                // group sobre el MISMO buffer).
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: Some(UNIFORM_BINDING_SIZE),
                    },
                    count: None,
                },
                // 1: la textura 2D de ESTA entrada (filtrable: `Rgba8UnormSrgb`).
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                // 2: sampler lineal (escalado suave de la imagen).
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        })
    }

    /// Layout del bind group de COMPOSICIÓN de capas: reutiliza los tres
    /// bindings de textura (proyección, textura 2D y sampler) y añade en el
    /// binding 3 el storage buffer de solo lectura con la forma de
    /// `clip-path` de la capa. Fragment-only: la geometría se evalúa por píxel.
    fn create_layer_bind_group_layout(device: &Device) -> BindGroupLayout {
        device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("engine.layer_bind_group_layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: Some(UNIFORM_BINDING_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: Some(
                            NonZeroU64::new(CLIP_DATA_SIZE_BYTES as u64)
                                .expect("CLIP_DATA_SIZE_BYTES > 0"),
                        ),
                    },
                    count: None,
                },
            ],
        })
    }

    /// Crea el bind group de composición de una capa: proyección del padre,
    /// vista de la capa, sampler y su storage de `clip-path`.
    fn create_layer_bind_group(
        device: &Device,
        layout: &BindGroupLayout,
        projection_buffer: &Buffer,
        layer_view: &TextureView,
        sampler: &Sampler,
        clip_buffer: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("engine.layer_composite_bind_group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: projection_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(layer_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: clip_buffer.as_entire_binding(),
                },
            ],
        })
    }

    /// Crea el pipeline de LÍNEAS (Fase 13: canvas).
    ///
    /// Instancias de 36 bytes ([`LineInstance`], `step_mode: Instance`): un
    /// `draw(0..6, 0..segment_count)` por canvas, con la expansión del quad en
    /// `line.wgsl`. Mismo blending premultiplicado que el resto y la MISMA
    /// proyección: reutiliza el layout del grupo 0 de rects (solo el uniform),
    /// así que en el draw se enlaza el `bind_group` de rects.
    fn create_canvas_pipeline(
        device: &Device,
        format: TextureFormat,
        bind_group_layout: &BindGroupLayout,
    ) -> RenderPipeline {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("engine.line_shader"),
            source: ShaderSource::Wgsl(LINE_WGSL.into()),
        });

        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("engine.canvas_pipeline_layout"),
            // wgpu 30: `bind_group_layouts` es `&[Option<&BindGroupLayout>]`.
            bind_group_layouts: &[Some(bind_group_layout)],
            immediate_size: 0,
        });

        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("engine.canvas_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                // wgpu 30: `buffers` es `&[Option<VertexBufferLayout>]`.
                buffers: &[Some(VertexBufferLayout {
                    array_stride: LINE_INSTANCE_SIZE_BYTES as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &[
                        // location 0 ← p1 (x, y), px físicos
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 0,
                            shader_location: 0,
                        },
                        // location 1 ← p2 (x, y), px físicos
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 8,
                            shader_location: 1,
                        },
                        // location 2 ← width_color = (ancho, r, g, b sRGB)
                        VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 2,
                        },
                        // location 3 ← alpha sRGB recto
                        VertexAttribute {
                            format: VertexFormat::Float32,
                            offset: 32,
                            shader_location: 3,
                        },
                    ],
                })],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: PipelineCompilationOptions::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    // MISMO blending premultiplicado que rects/texto/texturas:
                    // el fragment premultiplica tras decodificar sRGB→lineal.
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            // Sin cull: el winding del quad depende de la dirección del
            // segmento (ver la cabecera de `line.wgsl`).
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Sampler de texturas: `Linear` (escalado suave de imágenes) +
    /// ClampToEdge en los tres ejes — mismo criterio que el atlas de glifos.
    /// Sin mips (v1): las texturas se muestrean a nivel 0.
    fn create_texture_sampler(device: &Device) -> Sampler {
        device.create_sampler(&SamplerDescriptor {
            label: Some("engine.texture_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..SamplerDescriptor::default()
        })
    }

    /// Bind group de UNA textura: proyección (compartida, mismo buffer) + la
    /// vista de esa textura + el sampler global. La vista entra en el bind
    /// group, así que cada `TextureId` necesita el suyo.
    fn create_texture_bind_group(
        device: &Device,
        layout: &BindGroupLayout,
        projection_buffer: &Buffer,
        texture_view: &TextureView,
        sampler: &Sampler,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("engine.texture_bind_group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: projection_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(texture_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// Crece la textura del atlas a `new_layers` capas: crea la textura
    /// nueva, copia las capas viejas (mismo tamaño por capa — las UVs de las
    /// entradas ya asignadas NO cambian) y recrea vista y bind group.
    ///
    /// Llamar SOLO cuando el packer no cabe y el crecimiento es posible
    /// ([`atlas_pressure`] → `Grow`; [`GlyphAtlas::insert`] →
    /// [`Inserted::NeedsGrow`]).
    ///
    /// # Riesgo documentado (menor)
    ///
    /// La textura vieja se `destroy()`a tras `queue.submit` SIN esperar a que
    /// la GPU termine: wgpu difiere la liberación real hasta que los comandos
    /// encolados la dejan de usar, y la copia va encolada ANTES del destroy,
    /// así que en la práctica es seguro. Se deja documentado porque un
    /// `poll(Wait)` explícito aquí bloquearía el hilo UI (política: no esperar
    /// a la GPU en el camino de render).
    fn grow_atlas(&mut self, new_layers: u32) {
        let new_layers = new_layers.min(ATLAS_MAX_LAYERS);
        if let Some(resident) = grow_or_resync(self.atlas_texture_layers, new_layers) {
            // No-op: la textura residente ya cubre la petición. Tras un reset
            // el packer quedó en INITIAL; re-sincronizarlo con las capas
            // reales evita peticiones de crecimiento estériles en bucle y
            // que `stats` subestime la textura.
            self.atlas.set_layer_count(resident);
            return;
        }
        let old_layers = self.atlas_texture_layers;

        let new_texture = self.device.create_texture(&TextureDescriptor {
            label: Some("engine.glyph_atlas"),
            size: Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: new_layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            // COPY_SRC: al crecer OTRA vez, ESTA textura será la fuente de la
            // copia de capas (usages idénticos a create_atlas_texture).
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });

        // Copiar las capas con contenido. El copy queda encolado DESPUÉS de
        // cualquier write_texture previo (la queue ordena por invocación) y
        // la textura vieja vive hasta que los comandos terminan.
        if old_layers > 0 {
            let mut encoder = self
                .device
                .create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("engine.atlas_grow"),
                });
            encoder.copy_texture_to_texture(
                TexelCopyTextureInfo {
                    texture: &self.atlas_texture,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                TexelCopyTextureInfo {
                    texture: &new_texture,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                Extent3d {
                    width: ATLAS_SIZE,
                    height: ATLAS_SIZE,
                    depth_or_array_layers: old_layers,
                },
            );
            self.queue.submit(Some(encoder.finish()));
        }

        self.atlas_texture.destroy();
        self.atlas_view = new_texture.create_view(&TextureViewDescriptor {
            label: Some("engine.glyph_atlas_view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..TextureViewDescriptor::default()
        });
        self.atlas_texture = new_texture;
        self.atlas_texture_layers = new_layers;
        self.rebuild_text_bind_group();
        // SOLO tras el crecimiento en GPU: el packer registra las capas nuevas.
        self.atlas.set_layer_count(new_layers);
    }

    /// Crea la textura color con `layers` capas y la instala en el bind group.
    fn install_color_atlas(&mut self, layers: u32) {
        let layers = layers.clamp(1, COLOR_MAX_LAYERS);
        let (texture, view) = Self::create_color_atlas_texture(&self.device, layers);
        if let Some(old) = self.color_atlas_texture.replace(texture) {
            old.destroy();
        }
        self.color_atlas_view = view;
        self.color_atlas_layers = layers;
        self.atlas.set_color_layer_count(layers);
        self.rebuild_text_bind_group();
    }

    /// Garantiza que el atlas color existe con al menos `layers` capas
    /// (creación LAZY o crecimiento).
    fn ensure_color_atlas(&mut self, layers: u32) {
        if self.color_atlas_texture.is_none() {
            self.install_color_atlas(layers);
        } else if layers > self.color_atlas_layers {
            self.grow_color_atlas(layers);
        }
    }

    /// Crece la textura color copiando las capas viejas (UVs intactas) y
    /// recreando vista + bind group. Política idéntica al atlas mono.
    fn grow_color_atlas(&mut self, new_layers: u32) {
        let new_layers = new_layers.clamp(1, COLOR_MAX_LAYERS);
        if let Some(resident) = grow_or_resync(self.color_atlas_layers, new_layers) {
            // No-op: la textura color residente ya cubre la petición. Tras
            // `clear_color` el packer volvió a 1 capa; sin esta re-sincronización
            // el reintento de `glyph_entry` pediría crecer a 2 para siempre.
            self.atlas.set_color_layer_count(resident);
            return;
        }
        let old_layers = self.color_atlas_layers;
        let Some(old_texture) = self.color_atlas_texture.take() else {
            self.install_color_atlas(new_layers);
            return;
        };
        let (new_texture, new_view) = Self::create_color_atlas_texture(&self.device, new_layers);
        if old_layers > 0 {
            let mut encoder = self
                .device
                .create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("engine.atlas_color_grow"),
                });
            encoder.copy_texture_to_texture(
                TexelCopyTextureInfo {
                    texture: &old_texture,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                TexelCopyTextureInfo {
                    texture: &new_texture,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                Extent3d {
                    width: ATLAS_SIZE,
                    height: ATLAS_SIZE,
                    depth_or_array_layers: old_layers,
                },
            );
            self.queue.submit(Some(encoder.finish()));
        }
        old_texture.destroy();
        self.color_atlas_texture = Some(new_texture);
        self.color_atlas_view = new_view;
        self.color_atlas_layers = new_layers;
        self.atlas.set_color_layer_count(new_layers);
        self.rebuild_text_bind_group();
    }

    /// Sube el bitmap de un glifo a su rect del atlas con
    /// `queue.write_texture` al vuelo.
    ///
    /// `write_texture` NO exige el alignment de 256 bytes por fila que piden
    /// los copies (ver `TexelCopyBufferLayout`), así que la máscara ajustada
    /// `width × height` se sube tal cual. Los texels del padding alrededor
    /// quedan a 0 (regiones jamás re-usadas: sin evicción, decisión
    /// documentada en [`crate::glyph_atlas`]).
    ///
    /// Defensa en profundidad: el extent (`width`/`height`/`bytes_per_row`) se
    /// recorta SIEMPRE al rect de `entry`, para que un bitmap inconsistente no
    /// pueda escribir fuera de la capa del atlas (wgpu devolvería
    /// `Error::Validation` y se latchearía `device_lost`).
    fn upload_glyph_bitmap(&mut self, entry: &AtlasEntry, bitmap: &GlyphBitmap) {
        let bytes_per_pixel: u32 = match entry.kind {
            GlyphKind::Mask => 1,
            GlyphKind::Color => 4,
        };
        let Some((width, height, bytes_per_row)) = clamped_upload_extent(
            entry.width,
            entry.height,
            bitmap.width,
            bitmap.height,
            bytes_per_pixel,
        ) else {
            return; // bitmap o entrada degenerados: el glifo queda transparente.
        };
        let expected = (bitmap.width as usize)
            .saturating_mul(bitmap.height as usize)
            .saturating_mul(bytes_per_pixel as usize);
        if bitmap.data.len() < expected {
            return; // datos incompletos: no se sube nada.
        }
        if entry.kind == GlyphKind::Color {
            // Lazy: la textura existe antes de la primera subida color.
            self.ensure_color_atlas(self.atlas.color_layer_count());
        }
        let texture = match entry.kind {
            GlyphKind::Mask => &self.atlas_texture,
            GlyphKind::Color => self
                .color_atlas_texture
                .as_ref()
                .expect("atlas color creado antes de subir"),
        };
        self.queue.write_texture(
            TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: Origin3d {
                    x: entry.x,
                    y: entry.y,
                    z: entry.layer,
                },
                aspect: TextureAspect::All,
            },
            &bitmap.data,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: None,
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Entrada de atlas para un glifo: `peek` (ya asignado) → rasterizar con
    /// swash SOLO si es nuevo → asignar en el atlas (creciendo la textura si
    /// toca) → subir el bitmap.
    ///
    /// # Política al tocar el techo
    ///
    /// Un glifo sin outline cae al glifo vacío transparente. Si el atlas llega
    /// a su techo ([`atlas_pressure`] devuelve `Reset`), se vacía con
    /// [`GlyphAtlas::clear`] / [`GlyphAtlas::clear_color`] y se reintenta; la
    /// pasada completa se re-emite desde cero ([`pack_glyph_passes`]) para que
    /// ninguna instancia conserve una entrada descartada. El crecimiento
    /// posterior re-sincroniza el packer con las capas residentes de la
    /// textura ([`grow_or_resync`]). Se registra UNA vez con `[gpu]`. Si una
    /// segunda inserción vuelve a chocar en la misma pasada (`GiveUp`), el
    /// glifo cae al vacío hasta el próximo frame: sin thrash.
    fn glyph_entry(
        &mut self,
        key: &GlyphKey,
        span: &SceneTextSpan,
        glyph_id: u32,
        text: &mut TextSystem,
    ) -> AtlasEntry {
        if let Some(entry) = self.atlas.peek(key) {
            return entry;
        }
        // Tamaño de raster en px FÍSICOS: la escala de la ventana decide la
        // nitidez (Retina = bitmaps al doble). Un cambio de escala produce
        // claves nuevas (ppem distinto) → bitmaps nuevos nítidos.
        let ppem = (span.font_size as f64 * self.scale_factor).round().max(1.0);
        let bitmap = text
            .rasterize_glyph(&span.font, glyph_id, ppem as f32, &span.coords)
            .unwrap_or_else(GlyphBitmap::empty);
        // El kind lo decide la fuente (COLR/sbix ⇒ Color; outline ⇒ Mask).
        let kind = bitmap.kind;

        // Un bitmap mayor que una capa NO puede empaquetarse: el packer lo
        // clampearía a MAX_CONTENT_SIZE y `write_texture` escribiría fuera de
        // la capa (Error::Validation → device_lost en bucle). Es un caso
        // terminal: glifo vacío, sin empaquetar ni subir.
        if bitmap.width > MAX_CONTENT_SIZE || bitmap.height > MAX_CONTENT_SIZE {
            if !self.oversized_glyph_logged {
                self.oversized_glyph_logged = true;
                eprintln!(
                    "[gpu] glifo de {}×{} px excede la capa del atlas (máx {MAX_CONTENT_SIZE}): \
                     se usa el glifo vacío",
                    bitmap.width, bitmap.height
                );
            }
            // `insert_kind` contabiliza el descarte en `oversized_drops` y
            // devuelve el glifo vacío (sin tocar el packer).
            let inserted = self.atlas.insert_kind(
                *key,
                kind,
                bitmap.width,
                bitmap.height,
                bitmap.left,
                bitmap.top,
            );
            return match inserted {
                Inserted::Existing(entry) => entry,
                // Inalcanzable con los tamaños ya comprobados; si ocurriera,
                // el glifo vacío es la respuesta segura (nunca se sube bitmap).
                _ => self.atlas.empty_entry_for(kind),
            };
        }

        loop {
            match self.atlas.insert_kind(
                *key,
                kind,
                bitmap.width,
                bitmap.height,
                bitmap.left,
                bitmap.top,
            ) {
                Inserted::Created(entry) => {
                    self.upload_glyph_bitmap(&entry, &bitmap);
                    return entry;
                }
                Inserted::Existing(entry) => return entry,
                Inserted::NeedsGrow { grow_to_layers } => {
                    let (layers, resets) = if kind == GlyphKind::Color {
                        (
                            self.atlas.color_layer_count(),
                            self.color_atlas_resets_this_pass,
                        )
                    } else {
                        (self.atlas.layer_count(), self.atlas_resets_this_pass)
                    };
                    match atlas_pressure(layers, grow_to_layers, resets) {
                        AtlasPressure::Grow(_) => {
                            if kind == GlyphKind::Color {
                                self.grow_color_atlas(grow_to_layers);
                            } else {
                                self.grow_atlas(grow_to_layers);
                            }
                        }
                        AtlasPressure::Reset => {
                            self.atlas_reset_pending = true;
                            if kind == GlyphKind::Color {
                                if !self.color_atlas_full_logged {
                                    self.color_atlas_full_logged = true;
                                    eprintln!(
                                        "[gpu] atlas color lleno ({COLOR_MAX_LAYERS} capas): \
                                         reset para re-rasterizar"
                                    );
                                }
                                self.color_atlas_resets_this_pass =
                                    self.color_atlas_resets_this_pass.saturating_add(1);
                                // Reset INDEPENDIENTE: el atlas mono no se toca.
                                self.atlas.clear_color();
                            } else {
                                if !self.atlas_full_logged {
                                    self.atlas_full_logged = true;
                                    eprintln!(
                                        "[gpu] atlas de glifos lleno \
                                         ({ATLAS_MAX_LAYERS} capas): reset para re-rasterizar"
                                    );
                                }
                                self.atlas_resets_this_pass =
                                    self.atlas_resets_this_pass.saturating_add(1);
                                // Política segura: TODOS los glifos se
                                // re-rasterizan on-demand (un frame de
                                // repoblación) en vez de quedar invisibles.
                                self.atlas.clear();
                            }
                        }
                        AtlasPressure::GiveUp => {
                            // Segunda presión en la MISMA pasada (escena
                            // patológica): glifo vacío hasta el próximo frame,
                            // sin thrash de clear/re-fill.
                            return self.atlas.empty_entry_for(kind);
                        }
                    }
                }
            }
        }
    }

    /// Reescribe el uniform de proyección ortho desde el tamaño físico actual
    /// de la superficie.
    ///
    /// Convención: `clip = px · scale + offset` con
    /// `scale = (2/ancho_px, -2/alto_px)` — el signo negativo deja `y = 0`
    /// ARRIBA, igual que los px lógicos de winit — y `offset = (-1, +1)`.
    fn update_projection(&self) {
        let scale_offset = [
            2.0 / self.config.width as f32,
            -2.0 / self.config.height as f32,
            -1.0,
            1.0,
        ];
        let mut bytes = [0u8; 16];
        for (index, value) in scale_offset.iter().enumerate() {
            bytes[index * 4..][..4].copy_from_slice(&value.to_ne_bytes());
        }
        self.queue.write_buffer(&self.projection_buffer, 0, &bytes);
    }

    /// Garantiza capacidad para `needed` instancias de rects; si hay que
    /// crecer, re-crea el buffer mayor e invalida [`Self::uploaded_key`] para
    /// forzar la re-subida completa en este frame.
    ///
    /// La política de crecimiento es [`grown_capacity`] (duplicar, con mínimo
    /// [`MIN_INSTANCE_CAPACITY`]). El único techo es el límite de la device
    /// (`max_buffer_size`, 256 MiB por defecto ≈ 3.35M instancias de 80 bytes):
    /// escenas de UI real están órdenes de magnitud por debajo.
    fn ensure_instance_capacity(&mut self, needed: usize) {
        let Some(new_capacity) = grown_capacity(self.instance_capacity, needed) else {
            return;
        };
        self.instance_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.rect_instances"),
            size: (new_capacity * INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.instance_capacity = new_capacity;
        // El buffer nuevo está vacío: obligar a re-subir aunque la clave coincida.
        self.uploaded_key = None;
    }

    /// Igual que [`Self::ensure_instance_capacity`] para el buffer de SOMBRAS
    /// (64 bytes por instancia).
    fn ensure_shadow_capacity(&mut self, needed: usize) {
        let Some(new_capacity) = grown_capacity(self.shadow_capacity, needed) else {
            return;
        };
        self.shadow_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.shadow_instances"),
            size: (new_capacity * SHADOW_INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.shadow_capacity = new_capacity;
        // El buffer nuevo está vacío: obligar a re-subir aunque la clave coincida.
        self.uploaded_key = None;
    }

    /// Igual que [`Self::ensure_instance_capacity`] para el buffer de glifos
    /// (56 bytes por instancia).
    fn ensure_glyph_capacity(&mut self, needed: usize) {
        let Some(new_capacity) = grown_capacity(self.glyph_capacity, needed) else {
            return;
        };
        self.glyph_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.glyph_instances"),
            size: (new_capacity * GLYPH_INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.glyph_capacity = new_capacity;
        self.uploaded_key = None;
    }

    /// Igual que [`Self::ensure_instance_capacity`] para el buffer de
    /// instancias de TEXTURA (16 bytes por instancia).
    fn ensure_texture_capacity(&mut self, needed: usize) {
        let Some(new_capacity) = grown_capacity(self.texture_capacity, needed) else {
            return;
        };
        self.texture_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.texture_instances"),
            size: (new_capacity * TEXTURE_INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.texture_capacity = new_capacity;
        self.uploaded_key = None;
    }

    /// Igual que [`Self::ensure_instance_capacity`] para el buffer de
    /// instancias de CAPA (32 bytes por instancia).
    fn ensure_layer_capacity(&mut self, needed: usize) {
        let Some(new_capacity) = grown_capacity(self.layer_capacity, needed) else {
            return;
        };
        self.layer_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.layer_instances"),
            size: (new_capacity * LAYER_INSTANCE_SIZE_BYTES) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.layer_capacity = new_capacity;
    }

    /// Crea una textura offscreen nueva con el formato actual de la superficie
    /// y sus bind groups de proyección/texto. Solo se llama al alquilar una
    /// capa de un tamaño que el pool no tiene libre.
    fn create_layer_target(&self, width: u32, height: u32) -> LayerTarget {
        let texture = self.device.create_texture(&TextureDescriptor {
            label: Some("engine.layer_target"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: self.config.format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        let projection_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.layer_projection_uniform"),
            size: UNIFORM_SIZE_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let clip_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.layer_clip_storage"),
            size: CLIP_DATA_SIZE_BYTES as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blur_uniform_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.layer_blur_uniform"),
            size: BLUR_UNIFORM_SIZE_BYTES as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let drop_shadow_uniform_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.layer_drop_shadow_uniform"),
            size: DROP_SHADOW_UNIFORM_SIZE_BYTES as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let color_matrix_uniform_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.layer_color_matrix_uniform"),
            size: COLOR_MATRIX_UNIFORM_SIZE_BYTES as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let drop_shadow_compose_uniform_buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("engine.layer_drop_shadow_compose_uniform"),
            size: DROP_SHADOW_COMPOSE_UNIFORM_SIZE_BYTES as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let rect_bind_group = self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("engine.layer_rect_bind_group"),
            layout: &self.rect_bind_group_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: projection_buffer.as_entire_binding(),
            }],
        });
        let text_bind_group = Self::create_text_bind_group(
            &self.device,
            &self.text_bind_group_layout,
            &projection_buffer,
            &self.atlas_view,
            &self.atlas_sampler,
            &self.color_atlas_view,
        );
        LayerTarget {
            _texture: texture,
            view,
            width,
            height,
            used_width: width,
            used_height: height,
            origin_px: [0.0; 2],
            projection_buffer,
            clip_buffer,
            blur_uniform_buffer,
            drop_shadow_uniform_buffer,
            color_matrix_uniform_buffer,
            drop_shadow_compose_uniform_buffer,
            rect_bind_group,
            text_bind_group,
            last_used_frame: 0,
        }
    }

    /// Alquila una textura del pool para los `bounds` LÓGICOS de una capa y
    /// deja su proyección configurada (el origen físico se resta dentro del
    /// uniform, así las instancias globales se reutilizan sin re-empaquetar).
    /// Devuelve `None` si los bounds se recortan a 0×0.
    ///
    /// `clamp_to_surface` recorta los bounds al framebuffer para capas que se
    /// componen directamente sobre la superficie SIN transform; las capas
    /// anidadas y las de transformación viven en el espacio local de su padre
    /// y no se recortan (solo se limitan a `max_texture_dimension_2d`).
    fn acquire_layer(
        &mut self,
        bounds: [f32; 4],
        surface: [u32; 2],
        clamp_to_surface: bool,
    ) -> Option<usize> {
        let scale = if self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        };
        let max_dimension = self.device.limits().max_texture_dimension_2d;
        let [left, top, region_width, region_height] = layer_region(
            bounds,
            scale as f32,
            clamp_to_surface,
            surface,
            max_dimension,
        )?;
        let x0 = left as f32;
        let y0 = top as f32;
        let width = region_width as u32;
        let height = region_height as u32;
        let frame = self.layer_frame;
        // Reutiliza la textura MÁS PEQUEÑA que alcance (best fit), entre las
        // no usadas aún en este frame. Gracias al redondeo, una capa algo
        // mayor sirve para un tamaño menor sin reasignar.
        let index = self
            .layer_pool
            .iter()
            .enumerate()
            .filter(|(_, target)| {
                target.last_used_frame != frame && target.width >= width && target.height >= height
            })
            .min_by_key(|(_, target)| {
                (
                    u64::from(target.width) * u64::from(target.height),
                    target.last_used_frame,
                )
            })
            .map(|(index, _)| index);
        let index = match index {
            Some(index) => index,
            None => {
                let target =
                    self.create_layer_target(rounded_layer_dim(width), rounded_layer_dim(height));
                self.layer_pool.push(target);
                self.layer_pool.len() - 1
            }
        };
        let target = &mut self.layer_pool[index];
        // La proyección usa el tamaño ASIGNADO: el contenido ocupa la
        // sub-región superior izquierda usada y el resto de la textura queda
        // fuera del muestreo (las UV de composición se escalan).
        let alloc_width = target.width.max(1) as f32;
        let alloc_height = target.height.max(1) as f32;
        let sx = 2.0 / alloc_width;
        let sy = -2.0 / alloc_height;
        let scale_offset = [sx, sy, -1.0 - x0 * sx, 1.0 - y0 * sy];
        let mut bytes = [0u8; 16];
        let (slots, _) = bytes.as_chunks_mut::<4>();
        for (slot, value) in slots.iter_mut().zip(scale_offset) {
            *slot = value.to_ne_bytes();
        }
        target.used_width = width;
        target.used_height = height;
        target.origin_px = [x0, y0];
        target.last_used_frame = frame;
        self.queue
            .write_buffer(&target.projection_buffer, 0, &bytes);
        Some(index)
    }

    /// Alquila una textura temporal EXACTA para una pasada de blur. Reutiliza
    /// una libre del pool del mismo tamaño; si no existe, la crea. Fija
    /// `used_*` al tamaño pedido: la pasada escribe la textura completa, no la
    /// sub-región que hubiera usado antes. Las texturas de blur se podan con el
    /// mismo TTL/LRU del pool.
    fn acquire_blur_temp(&mut self, width: u32, height: u32) -> usize {
        let width = width.max(1);
        let height = height.max(1);
        let frame = self.layer_frame;
        if let Some(index) = self.layer_pool.iter().position(|target| {
            target.last_used_frame != frame && target.width == width && target.height == height
        }) {
            let target = &mut self.layer_pool[index];
            target.last_used_frame = frame;
            target.used_width = width;
            target.used_height = height;
            target.origin_px = [0.0; 2];
            return index;
        }
        let mut target = self.create_layer_target(width, height);
        target.last_used_frame = frame;
        target.used_width = width;
        target.used_height = height;
        self.layer_pool.push(target);
        self.layer_pool.len() - 1
    }

    /// Invalida TODOS los bind groups que referencian texturas de capa. Se
    /// llama al desalojar capas (los índices cambian), al recrear la pool por
    /// formato y al recrear/eliminar una textura GPU.
    fn invalidate_layer_bind_groups(&mut self) {
        self.layer_texture_bind_groups.clear();
        self.layer_composite_bind_groups.clear();
        self.blur_bind_groups.clear();
        self.drop_shadow_bind_groups.clear();
        self.color_matrix_bind_groups.clear();
        self.drop_shadow_compose_bind_groups.clear();
    }

    /// Crea (si faltan) los bind groups de textura de una capa ANTES de
    /// abrir su render pass. Dentro del pass solo se consulta el cache: el
    /// `RenderPass` retiene la vista de la capa y no permite mutar `self`.
    fn prewarm_layer_texture_bind_groups(
        &mut self,
        layer_index: usize,
        range: std::ops::Range<usize>,
        context: &DrawContext<'_>,
    ) {
        for span in &context.spans[range] {
            let SceneSpan::Texture { start, len, .. } = *span else {
                continue;
            };
            for index in start..start + len {
                let Some(scene_texture) = context.textures.get(index as usize) else {
                    continue;
                };
                let id = scene_texture.texture;
                let key = (layer_index, id);
                if self.layer_texture_bind_groups.contains_key(&key) {
                    continue;
                }
                let Some(gpu_texture) = self.gpu_textures.get(&id) else {
                    continue;
                };
                let bind_group = {
                    let layer = &self.layer_pool[layer_index];
                    Self::create_texture_bind_group(
                        &self.device,
                        &self.texture_bind_group_layout,
                        &layer.projection_buffer,
                        &gpu_texture.view,
                        &self.texture_sampler,
                    )
                };
                self.layer_texture_bind_groups.insert(key, bind_group);
            }
        }
    }

    /// Poda las capas que no se alquilaron durante [`LAYER_POOL_TTL_FRAMES`] y,
    /// si el pool supera [`LAYER_POOL_MAX_BYTES`], desaloja las menos usadas
    /// recientemente (LRU) hasta volver al tope.
    fn evict_layer_pool(&mut self) {
        let frame = self.layer_frame;
        let before = self.layer_pool.len();
        self.layer_pool
            .retain(|target| frame.saturating_sub(target.last_used_frame) <= LAYER_POOL_TTL_FRAMES);
        let entries: Vec<(u64, u64)> = self
            .layer_pool
            .iter()
            .map(|target| (target.bytes(), target.last_used_frame))
            .collect();
        let victims = lru_eviction_indices(&entries, LAYER_POOL_MAX_BYTES);
        // De mayor a menor índice para que los `remove` no desplacen los que
        // quedan por borrar.
        for &index in victims.iter().rev() {
            self.layer_pool.remove(index);
        }
        if self.layer_pool.len() != before {
            self.invalidate_layer_bind_groups();
        }
    }

    /// Sube UNA vez las instancias de capa acumuladas del frame (los draw calls
    /// ya codificados las indexan por orden de inserción).
    fn upload_layer_instances(&mut self, instances: &[LayerInstance]) {
        if instances.is_empty() {
            return;
        }
        self.ensure_layer_capacity(instances.len());
        self.layer_bytes.clear();
        self.layer_bytes
            .reserve(instances.len() * LAYER_INSTANCE_SIZE_BYTES);
        for instance in instances {
            self.layer_bytes.extend_from_slice(&instance.to_bytes());
        }
        self.queue
            .write_buffer(&self.layer_buffer, 0, &self.layer_bytes);
    }

    /// Sincroniza las texturas GPU con el [`TextureStore`]: sube SOLO las que
    /// cambiaron de generación (upload perezoso) y destruye las que el store ya
    /// no tiene.
    ///
    /// Se llama en CADA frame y NO la cortocircuita [`Self::uploaded_key`]:
    /// `TextureStore::upload` no toca la revisión de la escena, así que una
    /// generación nueva puede llegar con la escena idéntica (un frame de video
    /// nuevo sobre el mismo rect). El coste es un `HashMap::get` por
    /// [`SceneTexture`]: pocas por frame. NO se clona el [`CpuTexture`]: el
    /// chequeo `up_to_date` va antes del (posible) upload y este usa la
    /// referencia del store.
    ///
    /// Reglas de degradación (documentadas en la cabecera):
    /// * `generation(id) == 0` (id nunca emitido o eliminado) → no se sube; el
    ///   draw de ese tramo se SALTA (no hay quad blanco de reemplazo).
    /// * Dimensiones 0 o `rgba` inconsistente con `width × height × 4` → se
    ///   salta la subida (sin pánico: el store ya valida al subir, esto es un
    ///   cinturón de seguridad).
    fn sync_textures(&mut self, scene: &Scene, textures: &TextureStore) {
        // Evict: `TextureStore::remove` libera la GPU en el siguiente frame.
        // Los handles son monotónicos (nunca se reutilizan), así que un id
        // ausente del store jamás vuelve a tener contenido.
        let mut textures_changed = false;
        self.gpu_textures.retain(|id, entry| {
            if textures.generation(*id) == 0 {
                entry.texture.destroy();
                textures_changed = true;
                false
            } else {
                true
            }
        });

        for scene_texture in scene.textures() {
            let id = scene_texture.texture;
            let generation = textures.generation(id);
            if generation == 0 {
                continue; // inexistente: el draw se salta.
            }
            // Préstamo, NO clon: `CpuTexture` puede pesar megabytes y el clon
            // solo tendría sentido si hubiera que subir; se comprueba
            // `up_to_date` antes y, si toca subir, se pasa la REFERENCIA del
            // store (que aquí es de solo lectura). Antes se clonaba siempre
            // ANTES del chequeo: hasta 8 MiB por frame y por textura dibujada
            // aunque no hubiera cambiado nada.
            let Some(cpu) = textures.get(id) else {
                continue; // carrera imposible (generation != 0), blindaje.
            };
            if cpu.width == 0 || cpu.height == 0 {
                continue; // degenerada: no hay texels que subir.
            }
            let expected = (cpu.width as usize) * (cpu.height as usize) * 4;
            if cpu.rgba.len() < expected {
                continue; // datos inconsistentes: no subir basura.
            }
            let up_to_date = self.gpu_textures.get(&id).is_some_and(|entry| {
                entry.generation == generation
                    && entry.width == cpu.width
                    && entry.height == cpu.height
            });
            if up_to_date {
                continue;
            }
            self.upload_texture(id, cpu, generation);
            textures_changed = true;
        }
        // Los bind groups de capa referencian la VISTA de la textura: si se
        // recreó o eliminó, quedarían apuntando a la vieja (fuga + contenido
        // obsoleto). Se invalidan juntos; es barato y ocurre solo al subir.
        if textures_changed {
            self.layer_texture_bind_groups.clear();
        }
    }

    /// (Re)crea la textura GPU de `id` si hace falta y sube sus píxeles con
    /// `queue.write_texture`.
    ///
    /// Formato `Rgba8UnormSrgb` (los bytes son sRGB y el GPU los decodifica a
    /// lineal al muestrear) y filas TAL CUAL: `write_texture` no exige el
    /// alignment de 256 bytes por fila de los copies, así que
    /// `bytes_per_row = width · 4` (mismo criterio que el atlas de glifos).
    ///
    /// Si las DIMENSIONES cambiaron hay que re-crear la `wgpu::Texture` (su
    /// tamaño es inmutable) junto con su vista y bind group.
    fn upload_texture(&mut self, id: TextureId, cpu: &CpuTexture, generation: u32) {
        let width = cpu.width.max(1);
        let height = cpu.height.max(1);

        let reuse = self
            .gpu_textures
            .get(&id)
            .is_some_and(|entry| entry.width == width && entry.height == height);
        if !reuse {
            let texture = self.device.create_texture(&TextureDescriptor {
                label: Some("engine.texture"),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&TextureViewDescriptor::default());
            let bind_group = Self::create_texture_bind_group(
                &self.device,
                &self.texture_bind_group_layout,
                &self.projection_buffer,
                &view,
                &self.texture_sampler,
            );
            self.gpu_textures.insert(
                id,
                GpuTexture {
                    texture,
                    view,
                    bind_group,
                    generation,
                    width,
                    height,
                },
            );
        }

        let Some(entry) = self.gpu_textures.get_mut(&id) else {
            return; // inalcanzable: la entrada existe o se acaba de insertar.
        };
        self.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &entry.texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &cpu.rgba,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        // Solo tras el `write_texture` (la queue ordena por invocación): la
        // generación cacheada refleja lo que la GPU tiene.
        entry.generation = generation;
    }

    /// Sincroniza los canvas GPU con el [`CanvasStore`]: re-empaqueta SOLO los
    /// que cambiaron (generación, rect destino o scale factor) y destruye los
    /// que el store ya no tiene.
    ///
    /// Es el espejo de [`Self::sync_textures`] (Fase 12): se llama en CADA
    /// frame y NO la cortocircuita [`Self::uploaded_key`], porque
    /// `CanvasStore::set_lines` no toca la revisión de la escena — un canvas
    /// puede cambiar de contenido con la escena idéntica (dibujo incremental,
    /// animación). El coste es un `HashMap::get` por
    /// [`SceneCanvas`](crate::scene::SceneCanvas).
    ///
    /// Reglas de degradación (documentadas en la cabecera):
    /// * `generation(handle) == 0` (nunca emitido o eliminado) → no se sube; el
    ///   draw de su tramo se SALTA.
    /// * Buffer de `0 × 0` → no hay mapeo buffer→rect: se salta.
    /// * Líneas con valores no finitos o ancho <= 0 las descarta el
    ///   empaquetador; si no queda ninguna, la entrada GPU se destruye y el
    ///   draw no se emite.
    fn sync_canvases(&mut self, scene: &Scene, canvases: &CanvasStore) {
        // Evict: `CanvasStore::remove` libera la GPU en el siguiente frame.
        // Los handles son monotónicos (nunca se reutilizan), así que uno
        // ausente del store jamás vuelve a tener contenido.
        self.gpu_canvases.retain(|handle, entry| {
            if canvases.generation(*handle) == 0 {
                entry.vertex_buffer.destroy();
                false
            } else {
                true
            }
        });

        for scene_canvas in scene.canvases() {
            let handle = scene_canvas.canvas;
            let generation = canvases.generation(handle);
            if generation == 0 {
                continue; // inexistente: el draw se salta.
            }
            let Some(canvas_buffer) = canvases.buffer(handle) else {
                continue; // carrera imposible (generation != 0), blindaje.
            };
            let up_to_date = self.gpu_canvases.get(&handle).is_some_and(|entry| {
                entry.generation == generation
                    && entry.rect == scene_canvas.rect
                    && entry.scale_bits == self.scale_factor.to_bits()
            });
            if up_to_date {
                continue;
            }
            // Degenerado (0×0 o no finito): no hay sistema de coordenadas que
            // escalar. Si había geometría de una generación anterior, se
            // destruye para no pintar líneas obsoletas.
            if !canvas_buffer.width.is_finite()
                || !canvas_buffer.height.is_finite()
                || canvas_buffer.width <= 0.0
                || canvas_buffer.height <= 0.0
            {
                if let Some(entry) = self.gpu_canvases.remove(&handle) {
                    entry.vertex_buffer.destroy();
                }
                continue;
            }
            self.upload_canvas(handle, scene_canvas.rect, canvas_buffer, generation);
        }
    }

    /// (Re)empaqueta las líneas de UN canvas y las sube a su vertex buffer.
    ///
    /// El empaquetado escala cada [`CanvasLine`] del espacio del buffer
    /// (`buffer.width × buffer.height`) al rect LÓGICO del
    /// [`SceneCanvas`](crate::scene::SceneCanvas) y de ahí a px físicos (ver
    /// [`LineInstance::new`]). El buffer GPU se reutiliza si la capacidad
    /// alcanza ([`grown_capacity`]); si crece, el viejo se destruye.
    fn upload_canvas(
        &mut self,
        handle: CanvasHandle,
        rect: [f32; 4],
        buffer: &CanvasBuffer,
        generation: u32,
    ) {
        self.canvas_bytes.clear();
        let mut segments = 0usize;
        for line in &buffer.lines {
            let Some(instance) = LineInstance::new(line, buffer, rect, self.scale_factor) else {
                continue; // línea no pintable: se descarta sin pánico.
            };
            self.canvas_bytes.extend_from_slice(&instance.to_bytes());
            segments += 1;
        }

        // Canvas sin segmentos válidos: no hay nada que dibujar y la entrada
        // (con geometría vieja) mentiría → destruirla.
        if segments == 0 {
            if let Some(entry) = self.gpu_canvases.remove(&handle) {
                entry.vertex_buffer.destroy();
            }
            return;
        }

        let (old_capacity, reused_buffer) =
            self.gpu_canvases.get(&handle).map_or((0, None), |entry| {
                (entry.capacity, Some(entry.vertex_buffer.clone()))
            });
        let grown = grown_capacity(old_capacity, segments);
        let capacity = grown.unwrap_or(old_capacity);
        let vertex_buffer = match grown {
            // Buffer nuevo (o primera vez): `grown_capacity(0, n > 0)` nunca
            // devuelve None, así que esta rama cubre el arranque.
            Some(_) => self.device.create_buffer(&BufferDescriptor {
                label: Some("engine.canvas_instances"),
                size: (capacity * LINE_INSTANCE_SIZE_BYTES) as u64,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            None => {
                let Some(buffer) = reused_buffer else {
                    return; // inalcanzable: sin entrada, `grown` habría sido Some.
                };
                buffer
            }
        };

        // `write_buffer` queda ordenado ANTES del submit del frame, así que el
        // draw de este frame ya ve los datos.
        self.queue
            .write_buffer(&vertex_buffer, 0, &self.canvas_bytes);
        let replaced = self.gpu_canvases.insert(
            handle,
            GpuCanvas {
                vertex_buffer,
                generation,
                segment_count: segments,
                capacity,
                rect,
                scale_bits: self.scale_factor.to_bits(),
            },
        );
        // Solo el buffer REEMPLAZADO por crecimiento se destruye: sin
        // crecimiento, `vertex_buffer` es un clon del mismo recurso.
        if grown.is_some()
            && let Some(replaced) = replaced
        {
            replaced.vertex_buffer.destroy();
        }
    }

    /// Empaqueta y sube las instancias (rects, glifos y texturas) si hizo falta.
    ///
    /// La subida se omite cuando ni la escena ni el scale factor cambiaron
    /// desde el último frame presentado (ver [`Self::uploaded_key`]): en una
    /// app event-driven la mayoría de frames son re-pintados del mismo estado
    /// (resize/foco) y no deben tocar los buffers.
    ///
    /// Los glifos nuevos se rasterizan aquí (atlas + `write_texture`), por lo
    /// que este paso necesita el [`TextSystem`] del árbol. Las texturas solo
    /// aportan GEOMETRÍA aquí; su CONTENIDO va por generación en
    /// [`Self::sync_textures`].
    fn upload_instances(&mut self, scene: &Scene, text: &mut TextSystem) {
        let key = (scene.revision(), self.scale_factor.to_bits());
        if self.uploaded_key == Some(key) {
            return;
        }
        // Nueva pasada de empaquetado: el presupuesto de resets de atlas es
        // POR PASADA (ver `atlas_pressure`; evita thrash dentro del frame).
        self.atlas_resets_this_pass = 0;
        self.color_atlas_resets_this_pass = 0;

        // ---- Rects -------------------------------------------------------
        scene.pack_into(self.scale_factor, &mut self.packed);
        self.ensure_instance_capacity(self.packed.len());
        self.instance_bytes.clear();
        for instance in &self.packed {
            self.instance_bytes.extend_from_slice(&instance.to_bytes());
        }
        if !self.instance_bytes.is_empty() {
            // `write_buffer` queda ordenado ANTES de los submits siguientes,
            // así que el draw de este frame ya ve los datos.
            self.queue
                .write_buffer(&self.instance_buffer, 0, &self.instance_bytes);
        }

        // ---- Sombras (F7) ----------------------------------------------
        // Orden de `scene.shadows()`, el que indexan los tramos
        // `SceneSpan::Shadows`. Sin sombras no se escribe nada (buffer vacío).
        scene.pack_shadows_into(self.scale_factor, &mut self.packed_shadows);
        self.ensure_shadow_capacity(self.packed_shadows.len());
        self.shadow_bytes.clear();
        for instance in &self.packed_shadows {
            self.shadow_bytes.extend_from_slice(&instance.to_bytes());
        }
        if !self.shadow_bytes.is_empty() {
            self.queue
                .write_buffer(&self.shadow_buffer, 0, &self.shadow_bytes);
        }

        // ---- Glifos (Fase 3) --------------------------------------------
        // Un reset de atlas a mitad de pasada descarta las entradas ya
        // emitidas y recicla sus texels: `pack_glyph_passes` repite la pasada
        // entera para que NINGUNA instancia conserve layer/UV obsoletos.
        let mut packed_glyphs = std::mem::take(&mut self.packed_glyphs);
        pack_glyph_passes(&mut packed_glyphs, |out| {
            let resets_before = (
                self.atlas_resets_this_pass,
                self.color_atlas_resets_this_pass,
            );
            for span in scene.text_spans() {
                let color = premultiplied_linear_from_srgb(span.color);
                let coords_hash = hash_coords(&span.coords);
                let key = GlyphKey {
                    font_key: span.font.key(),
                    font_index: span.font.index(),
                    glyph_id: 0, // se sobreescribe por glifo abajo
                    ppem: (span.font_size as f64 * self.scale_factor).round().max(1.0) as u32,
                    coords_hash,
                };
                for glyph in &span.glyphs {
                    let mut key = key;
                    key.glyph_id = glyph.id;
                    let entry = self.glyph_entry(&key, span, glyph.id, text);
                    // Posición física del quad: origen lógico del span + posición
                    // del glifo, escalados; luego los offsets de swash (left
                    // hacia la derecha, top hacia ARRIBA desde el baseline).
                    let origin_x = (span.origin[0] + glyph.x) as f64 * self.scale_factor;
                    let origin_y = (span.origin[1] + glyph.y) as f64 * self.scale_factor;
                    let x = (origin_x + f64::from(entry.left)) as f32;
                    let y = (origin_y - f64::from(entry.top)) as f32;
                    let flags = u32::from(entry.kind == GlyphKind::Color);
                    out.push(
                        GlyphInstance::new(
                            [x, y, entry.width as f32, entry.height as f32],
                            entry.uv_rect(),
                            entry.layer,
                            color,
                        )
                        .with_flags(flags),
                    );
                }
            }
            (
                self.atlas_resets_this_pass,
                self.color_atlas_resets_this_pass,
            ) != resets_before
        });
        self.packed_glyphs = packed_glyphs;
        self.ensure_glyph_capacity(self.packed_glyphs.len());
        self.glyph_bytes.clear();
        for instance in &self.packed_glyphs {
            self.glyph_bytes.extend_from_slice(&instance.to_bytes());
        }
        if !self.glyph_bytes.is_empty() {
            self.queue
                .write_buffer(&self.glyph_buffer, 0, &self.glyph_bytes);
        }

        // ---- Texturas (Fase 12) -----------------------------------------
        // Solo la GEOMETRÍA de los quads: el contenido de las texturas se
        // sincroniza por generación en [`Self::sync_textures`], porque
        // `TextureStore::upload` no toca la revisión de la escena. El orden es
        // el de `scene.textures()`, el que indexan los `SceneSpan::Texture`.
        self.packed_textures.clear();
        for scene_texture in scene.textures() {
            self.packed_textures
                .push(TextureInstance::new(scene_texture.rect, self.scale_factor));
        }
        self.ensure_texture_capacity(self.packed_textures.len());
        self.texture_bytes.clear();
        for instance in &self.packed_textures {
            self.texture_bytes.extend_from_slice(&instance.to_bytes());
        }
        if !self.texture_bytes.is_empty() {
            self.queue
                .write_buffer(&self.texture_buffer, 0, &self.texture_bytes);
        }

        // Si esta pasada reseteó el atlas, `pack_glyph_passes` ya re-emitió
        // TODAS las instancias con entradas vivas. Aun así se invalida la
        // clave de subida para que el próximo frame re-empaquete: tras un
        // `GiveUp` (segunda presión) parte de los glifos cayeron al vacío y
        // merecen otro intento. Sin reset, el dedupe habitual.
        self.uploaded_key = if self.atlas_reset_pending {
            self.atlas_reset_pending = false;
            None
        } else {
            Some(key)
        };
    }

    /// `true` si hubo un error de GPU **no capturado** o una pérdida del
    /// device desde que se creó el renderer.
    ///
    /// # Contrato
    ///
    /// * El flag lo latchea el handler instalado en [`Self::new`]
    ///   (`Device::on_uncaptured_error` y `Device::set_device_lost_callback`):
    ///   NUNCA paniquea, solo imprime `[gpu] ...` y marca este flag.
    /// * Es un latch: una vez `true`, sigue siéndolo. Significa que los
    ///   recursos GPU pueden estar en un estado inválido y que la app debe
    ///   **RECREAR el renderer** (instance/adapter/device/surface) antes de
    ///   seguir pintando. La política (cuándo y cómo recrear) vive en
    ///   `app.rs`; el renderer solo expone la señal.
    /// * `DeviceLostReason::Destroyed` (pérdida al soltar el device en el
    ///   apagado normal) NO latchea el flag: no hay nada que recrear.
    #[must_use]
    pub fn device_lost(&self) -> bool {
        device_error_latched(&self.device_error)
    }

    /// Estadísticas acumuladas del atlas de glifos ([`AtlasStats`]): entradas,
    /// capas, `full_drops` (inserciones rechazadas en el techo), `clears` y
    /// `evictions` (entradas descartadas por los resets).
    ///
    /// Las capas/bytes se reportan con las capas RESIDENTES de las texturas GPU
    /// ([`stats_with_resident_layers`]): tras un reset el packer vuelve a
    /// INITIAL pero las texturas no se encogen, y el diagnóstico no debe
    /// subestimar la GPU.
    ///
    /// Diagnóstico y tests: permite observar la política de atlas sin GPU.
    #[must_use]
    pub fn atlas_stats(&self) -> AtlasStats {
        stats_with_resident_layers(
            self.atlas.stats(),
            self.atlas_texture_layers,
            self.color_atlas_layers,
        )
    }

    /// Snapshot de diagnóstico del renderer: atlas, recursos GPU estimados y
    /// contadores del último frame ENVIADO a `Queue::present`.
    ///
    /// # Semántica
    ///
    /// * **Aditivo**: no altera ninguna API existente ni requiere callbacks;
    ///   la app (o el observer de [`crate::run_with_observer`], F02) puede
    ///   consultarlo a pedido.
    /// * `resources` son bytes **SOLICITADOS** a `wgpu` para los buffers de
    ///   instancias, los vertex buffers de canvas, el atlas y las texturas de
    ///   aplicación. NO es VRAM real: excluye allocator/driver, superficie,
    ///   swapchain, pipelines, bind groups, samplers, staging, el uniform de
    ///   proyección y RSS. Los cálculos son `u64` saturados (ver
    ///   [`GpuResourceStats`]).
    /// * `frame` describe el último frame enviado a `Queue::present` (nombre
    ///   histórico `Presented`). Ese punto NO confirma ejecución en GPU ni
    ///   visualización: solo que el frame se codificó y su textura se entregó a
    ///   la queue. Un frame saltado o un error de adquisición no lo modifica;
    ///   antes del primer envío todos sus contadores son cero.
    /// * `resources.atlas_layers` son las capas REALES de la textura GPU del
    ///   atlas, que pueden superar `atlas.layers` tras un reset del packer (la
    ///   textura no se encoge hasta el próximo crecimiento).
    /// * No hay tiempos de GPU en este snapshot.
    #[must_use]
    pub fn render_stats(&self) -> RenderStats {
        RenderStats {
            atlas: self.atlas.stats(),
            resources: self.gpu_resource_stats(),
            frame: self.last_frame,
        }
    }

    /// Estima los recursos GPU vivos a partir de las capacidades/dimensiones
    /// vigentes (ver [`GpuResourceStats`]).
    ///
    /// Los iteradores recorren los canvas y las texturas subidas UNA vez; no
    /// se aloca una lista intermedia. El stride del buffer de canvas es
    /// [`LINE_INSTANCE_SIZE_BYTES`], el MISMO con el que se crea/crece cada
    /// vertex buffer (sin duplicar el valor).
    fn gpu_resource_stats(&self) -> GpuResourceStats {
        GpuResourceStats::estimate(
            self.instance_capacity,
            self.glyph_capacity,
            self.texture_capacity,
            (TEXTURE_INSTANCE_SIZE_BYTES, LINE_INSTANCE_SIZE_BYTES),
            self.gpu_canvases.values().map(|canvas| canvas.capacity),
            self.atlas_texture_layers,
            self.gpu_textures
                .values()
                .map(|texture| (texture.width, texture.height)),
        )
    }

    /// Activa/desactiva la medición CPU de `pack`/`submit` del renderer.
    ///
    /// `app.rs` lo llama justo después de cada [`Self::new`] (arranque y
    /// recovery) con `frame_observer.is_some()`. Desactivado no se toma ningún
    /// `Instant` por frame. Al desactivar se resetean los últimos valores a
    /// cero para no dejar lecturas de una configuración anterior.
    pub(crate) fn set_timings_enabled(&mut self, enabled: bool) {
        self.timings_enabled = enabled;
        if !enabled {
            self.last_pack = Duration::ZERO;
            self.last_submit = Duration::ZERO;
        }
    }

    /// ¿Está activa la medición CPU de `pack`/`submit`? (solo tests/diagnóstico)
    #[must_use]
    pub(crate) fn timings_enabled(&self) -> bool {
        self.timings_enabled
    }

    /// Duraciones CPU del último intento de [`Self::render`]: `(pack, submit)`.
    ///
    /// Ambas son `0` si los timings están desactivados, si el frame se saltó
    /// antes de esas etapas o si [`Self::render`] ni siquiera se llamó. El
    /// acquire (`get_current_texture`) no se incluye en ninguna de las dos.
    #[must_use]
    pub(crate) fn last_timings(&self) -> (Duration, Duration) {
        (self.last_pack, self.last_submit)
    }

    /// Factor de escala actual de la ventana (2.0 en Retina).
    #[must_use]
    pub fn scale_factor(&self) -> f64 {
        self.scale_factor
    }

    /// Tamaño **lógico** actual de la superficie: `(ancho, alto)` en px
    /// lógicos, derivado del tamaño físico y del scale factor.
    ///
    /// Es la viewport que consume el layout del árbol de UI
    /// ([`crate::tree::WidgetTree::compute_layout`]), en la misma unidad que
    /// los estilos flexbox y las posiciones de la [`Scene`](crate::scene).
    ///
    /// Contrato buffer↔viewport (F14a): en wgpu 30.0.1 NO hay intercambio de
    /// dimensiones ni compensación de rotación dentro de wgpu (el swapchain
    /// se crea con `pre_transform = IDENTITY` hard-codeado en el backend
    /// Vulkan; doc del módulo). `config.width/height` son a la vez los px
    /// del framebuffer Y los px visibles de la ventana: la proyección ortho
    /// usa el MISMO par ([`Self::update_projection`]) y la rotación del
    /// display la aplica el compositor. Por eso `(width, height) / scale` es
    /// exactamente el tamaño visible real de la ventana en px lógicos — lo
    /// que el flex necesita para el re-layout — sin ajustes extra aquí.
    #[must_use]
    pub fn logical_size(&self) -> (f32, f32) {
        // El scale factor de winit es siempre > 0, pero se blinda la división
        // (un 0 produciría infinitos que el layout propagaría a la escena).
        let scale = if self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        };
        (
            self.config.width as f32 / scale as f32,
            self.config.height as f32 / scale as f32,
        )
    }

    /// Actualiza el factor de escala (`WindowEvent::ScaleFactorChanged`).
    ///
    /// El próximo render re-empaquetará la escena (el empaquetado lógico→
    /// físico depende de la escala); la proyección no cambia porque depende
    /// solo del tamaño físico. Los glifos re-rasterizan con el ppem nuevo
    /// (claves distintas en el atlas): nitidez correcta en el nuevo monitor.
    pub fn set_scale_factor(&mut self, scale_factor: f64) {
        self.scale_factor = scale_factor;
        self.uploaded_key = None;
    }

    /// Reconfigura la superficie al nuevo tamaño **físico** de la ventana.
    ///
    /// Ignora tamaños degenerados (0 px) para no romper el swapchain al
    /// minimizar. F14a: el tamaño VIVO de la ventana (`window.inner_size()`)
    /// manda sobre el del evento — en Android la rotación del display puede
    /// coalescer/reordenar los `Resized`, y configurar la superficie con un
    /// extent viejo hace que el compositor compense la rotación sobre un
    /// buffer con el aspecto incorrecto (contenido girado en pantalla).
    /// Además re-consulta las capabilities (surface + adapter viven en el
    /// struct) y repara formato/present/alpha si el display ya no soporta lo
    /// configurado ([`refresh_presentation`]). Si NADA cambió no
    /// reconfigura: `configure` espera GPU idle y repetirlo en un evento
    /// redundante es puro costo. Con cambio, reescribe la proyección ortho.
    pub fn resize(&mut self, new_size: PhysicalSize<u32>) {
        // F14a: el extent vivo manda; el del evento es el fallback mientras
        // la ventana siga reportando un tamaño degenerado (transición).
        let live = self.window.inner_size();
        let candidate = if live.width > 0 && live.height > 0 {
            live
        } else {
            new_size
        };
        let extent = adopt_extent(
            self.config.width,
            self.config.height,
            candidate.width,
            candidate.height,
        );
        let mut changed = match extent {
            Some((width, height)) => {
                self.config.width = width;
                self.config.height = height;
                true
            }
            None => false,
        };
        // F14a: re-verificación contra caps FRESCAS — la rotación puede
        // cambiar lo que el display soporta.
        let capabilities = self.surface.get_capabilities(&self.adapter);
        if refresh_presentation(&mut self.config, &capabilities) {
            changed = true;
        }
        if !changed {
            return;
        }
        // Si la reparación tocó el formato, la cache de gamma sigue a la
        // config SIEMPRE (ambos son funciones puras de `config.format`); los
        // pipelines los re-crea `reconfigure` cuando el formato cambió
        // (`pipeline_rebuild_needed`), único punto de reconfiguración.
        self.format_is_srgb = self.config.format.is_srgb();
        self.reconfigure();
        self.update_projection();
    }

    /// Empaqueta y sincroniza los recursos CPU→GPU del frame, midiendo `pack`
    /// si los timings están activos.
    ///
    /// Incluye [`Self::upload_instances`], [`Self::sync_textures`] y
    /// [`Self::sync_canvases`] (con sus `queue.write_buffer`/`write_texture`).
    /// NO incluye el acquire de la textura de superficie, que ocurre antes en
    /// [`Self::render`]: ese tiempo no se atribuye a `pack` ni a `submit`.
    fn upload_frame_resources(
        &mut self,
        scene: &Scene,
        text: &mut TextSystem,
        textures: &TextureStore,
        canvases: &CanvasStore,
    ) {
        let pack_start = timing_start(self.timings_enabled);
        self.upload_instances(scene, text);
        self.sync_textures(scene, textures);
        self.sync_canvases(scene, canvases);
        self.last_pack = timing_elapsed(pack_start);
    }

    /// Renderiza un frame: clear + rects + texto + texturas + líneas de canvas
    /// en el MISMO render pass.
    ///
    /// `clear_color` y los colores de la escena se especifican en componentes
    /// RGBA **sRGB** `0.0..=1.0` (lo que se escribe como hex). Cuando la
    /// superficie usa un formato `*Srgb` se convierten a lineal — el `LoadOp::
    /// Clear` se interpreta lineal y el GPU re-codifica a sRGB al escribir,
    /// sin doble gamma (ver [`crate::color`]); los colores de las instancias
    /// además llegan premultiplicados para el blending (docs del módulo).
    /// Con formato no-sRGB se pasan tal cual, porque el framebuffer almacena
    /// el valor sin curva.
    ///
    /// `text` es el [`TextSystem`] del árbol: los glifos nuevos de este frame
    /// se rasterizan con swash y suben al atlas aquí. Los draw calls son UNO
    /// POR TRAMO de la escena ([`SceneSpan`], alternancia
    /// rect/texto/textura/canvas en orden de z-order exacto; docs del módulo).
    ///
    /// `textures` es el [`TextureStore`] del árbol (SOLO LECTURA): el renderer
    /// compara generaciones y sube a GPU las que cambiaron antes de codificar
    /// el pass (`Self::sync_textures`). Es el último parámetro a propósito:
    /// el call site de `app.rs` ya lo pasa así (`renderer.render(&scene,
    /// clear_color, text_system, textures)`), con el split borrow
    /// `&mut TextSystem` / `&TextureStore` resuelto dentro de `WidgetTree`.
    ///
    /// `canvases` es el [`CanvasStore`](crate::canvas::CanvasStore) del árbol
    /// (SOLO LECTURA, mismo contrato que `textures`): la geometría de cada
    /// canvas se re-empaqueta cuando su generación cambia
    /// (`Self::sync_canvases`). Va al FINAL para que el call site de `app.rs`
    /// solo tenga que añadir un argumento: `renderer.render(&scene,
    /// clear_color, text_system, textures, canvases)`.
    ///
    /// Devuelve [`FrameOutcome::Presented`] cuando llegó a presentar y
    /// [`FrameOutcome::Skipped`] cuando se saltó el frame (timeout, ventana
    /// ocultada, surface desactualizada): en esos casos no es un error, el
    /// event loop volverá a pedir un redraw.
    ///
    /// Si `Renderer::set_timings_enabled` está activo, deja en
    /// `Renderer::last_timings` las duraciones CPU de `pack` (empaquetado,
    /// subidas/sync y escrituras a la queue) y `submit` (encode + submit +
    /// present). El acquire de la superficie NO se atribuye a ninguna: no hay
    /// tiempo total de frame ni lecturas de GPU.
    pub fn render(
        &mut self,
        scene: &Scene,
        clear_color: [f32; 4],
        text: &mut TextSystem,
        textures: &TextureStore,
        canvases: &CanvasStore,
    ) -> Result<FrameOutcome, EngineError> {
        // Cada intento parte de cero: un frame saltado no hereda los timings
        // del anterior. Sin timings activos esto es una asignación barata y no
        // se toma ningún reloj.
        self.last_pack = Duration::ZERO;
        self.last_submit = Duration::ZERO;
        let clear_color = if self.format_is_srgb {
            srgb_to_linear(clear_color)
        } else {
            clear_color
        };

        // ORDEN acquire→upload: la textura de la superficie se pide ANTES de
        // empaquetar/subir nada. En un frame Skipped (timeout, oculta,
        // `Outdated`) el trabajo de CPU/GPU de subida sería puro desperdicio:
        // el dedupe por `uploaded_key` lo re-ejecuta intacto en el próximo
        // frame que SÍ presente (la clave solo se registra tras la subida
        // completa, así que mover la subida no altera su semántica).
        match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(texture) => {
                self.upload_frame_resources(scene, text, textures, canvases);
                // Por REFERENCIA: copiar los spans a un `Vec` alocaba por
                // frame sin necesidad (los draw calls solo leen el slice).
                let spans = scene.spans();
                let scene_textures = scene.textures();
                let scene_canvases = scene.canvases();
                let clip_shapes = scene.clip_shapes();
                let layer_params = scene.layer_params();
                self.draw_and_present(
                    texture,
                    clear_color,
                    FrameScene {
                        spans,
                        textures: scene_textures,
                        canvases: scene_canvases,
                        clip_shapes,
                        layer_params,
                    },
                )
            }
            CurrentSurfaceTexture::Suboptimal(texture) => {
                // Presentamos igualmente; re-configuramos SOLO si la
                // re-sincronización del extent cambió algo (rotación/resize
                // no notificado). Si no cambió nada, `configure` solo
                // bloquearía en GPU idle sin beneficio (F14a).
                self.upload_frame_resources(scene, text, textures, canvases);
                let spans = scene.spans();
                let scene_textures = scene.textures();
                let scene_canvases = scene.canvases();
                let clip_shapes = scene.clip_shapes();
                let layer_params = scene.layer_params();
                let result = self.draw_and_present(
                    texture,
                    clear_color,
                    FrameScene {
                        spans,
                        textures: scene_textures,
                        canvases: scene_canvases,
                        clip_shapes,
                        layer_params,
                    },
                );
                if suboptimal_needs_reconfigure(self.sync_display_extent()) {
                    self.reconfigure();
                }
                result
            }
            // Sin textura disponible ahora mismo: saltar el frame sin fallar.
            // Las subidas NO se hicieron (orden acquire→upload): el próximo
            // frame presentado las ejecutará; el dedupe de `uploaded_key`
            // sigue siendo correcto porque nunca llegó a registrarse.
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                Ok(FrameOutcome::Skipped)
            }
            // La configuración quedó obsoleta (en Android la rotación del
            // display recrea la superficie): re-sincronizar el extent con el
            // tamaño VIVO de la ventana ANTES de reconfigurar — si el evento
            // `Resized` no llegó, este es el único punto donde la superficie
            // renacería con el aspect pre-rotación y el contenido saldría
            // girado (bug de QA) — y esperar el próximo redraw.
            CurrentSurfaceTexture::Outdated => {
                self.sync_display_extent();
                self.reconfigure();
                Ok(FrameOutcome::Skipped)
            }
            // Errores no recuperables sin recrear la superficie.
            CurrentSurfaceTexture::Lost => Err(EngineError::SurfaceLost),
            CurrentSurfaceTexture::Validation => Err(EngineError::SurfaceValidation),
        }
    }

    /// Codifica clear + draw calls por tramo, envía los comandos y entrega la
    /// textura de superficie a `Queue::present`.
    ///
    /// `clear_color` ya viene en el espacio que espera el framebuffer
    /// (lineal si el formato es `*Srgb`); la conversión se hace en [`Self::render`].
    ///
    /// Cada tramo ([`SceneSpan`]) aplica SU clip como scissor en px FÍSICOS
    /// ([`span_scissor`], ya clamped al framebuffer; clip vacío → el draw se
    /// salta). El scissor solo se re-escribe cuando CAMBIA entre tramos, y
    /// los tramos sin clip vuelven al scissor completo del framebuffer.
    ///
    /// `scene_textures` es la lista de la escena en su orden de emisión: los
    /// tramos de textura la indexan (`SceneSpan::Texture`), así que el z-order
    /// de las texturas es el mismo que el de rects y glifos.
    ///
    /// `scene_canvases` es el mismo contrato para los tramos de canvas
    /// (`SceneSpan::Canvas`): el índice del tramo selecciona el
    /// [`SceneCanvas`](crate::scene::SceneCanvas) y de ahí su
    /// [`CanvasHandle`](crate::canvas::CanvasHandle), cuya geometría vive en
    /// `Self::gpu_canvases`.
    ///
    /// Los [`FrameCounts`] locales se incrementan en el MISMO punto de cada
    /// `draw` (o de cada skip); al final se publican en
    /// [`Self::last_frame`] SOLO al llegar a `Queue::present`. Así
    /// [`Self::render_stats`] nunca describe un frame que ni siquiera se envió
    /// a presentar (no implica que ya sea visible).
    fn draw_and_present(
        &mut self,
        texture: SurfaceTexture,
        clear_color: [f32; 4],
        scene: FrameScene<'_>,
    ) -> Result<FrameOutcome, EngineError> {
        let FrameScene {
            spans,
            textures: scene_textures,
            canvases: scene_canvases,
            clip_shapes,
            layer_params,
        } = scene;
        // `submit`: encode + queue.submit + queue.present, todo CPU. No espera
        // al GPU ni lee resultados; el acquire ya ocurrió en `render`.
        let submit_start = timing_start(self.timings_enabled);
        let mut counts = FrameCounts::default();
        // Pool de capas: un frame nuevo puede reutilizar texturas de frames
        // anteriores y las que lleven demasiado tiempo sin uso se liberan.
        self.layer_frame = self.layer_frame.wrapping_add(1);
        self.evict_layer_pool();
        let layer_count = spans
            .iter()
            .filter(|span| matches!(span, SceneSpan::LayerBegin { .. }))
            .count();
        // Cada capa compone UNA instancia final: los pasos intermedios
        // (matriz/blur/drop-shadow) escriben en texturas del pool, no en la
        // superficie padre.
        // Capacidad ANTES de codificar: los draw calls referencian índices del
        // buffer, así que no puede re-alocarse a mitad de la codificación.
        self.ensure_layer_capacity(layer_count.max(1));
        let mut scratch = FrameScratch::default();
        scratch.layer_instances.reserve(layer_count);
        {
            let view = texture
                .texture
                .create_view(&TextureViewDescriptor::default());
            let mut encoder = self
                .device
                .create_command_encoder(&CommandEncoderDescriptor { label: None });
            let context = DrawContext {
                spans,
                textures: scene_textures,
                canvases: scene_canvases,
                clip_shapes,
                layer_params,
                surface: [self.config.width, self.config.height],
                surface_view: &view,
            };
            self.encode_pass(
                &mut encoder,
                DrawTarget::Surface,
                LoadOp::Clear(wgpu::Color {
                    r: f64::from(clear_color[0]),
                    g: f64::from(clear_color[1]),
                    b: f64::from(clear_color[2]),
                    a: f64::from(clear_color[3]),
                }),
                0..spans.len(),
                &context,
                &mut counts,
                &mut scratch,
            );
            self.upload_layer_instances(&scratch.layer_instances);
            self.queue.submit(Some(encoder.finish()));
        }

        // wgpu 30: el present lo hace la queue, no la textura. `present`
        // ENCOLA la presentación: no espera a la GPU ni al compositor.
        self.queue.present(texture);
        self.last_submit = timing_elapsed(submit_start);
        // SOLO un frame enviado a `Queue::present` publica sus contadores (el
        // `Presented` histórico). Los caminos de `render` que saltan el frame
        // (timeout/ocluido/outdated) o devuelven error de adquisición nunca
        // llegan aquí: el snapshot conserva el último envío, no una
        // confirmación visual.
        self.last_frame = counts;
        Ok(FrameOutcome::Presented)
    }

    /// Recorre `range` codificando render passes por target y gestionando las
    /// capas de opacidad: al encontrar un [`SceneSpan::LayerBegin`] dibuja su
    /// subárbol en una textura offscreen (recursión) y luego compone esa
    /// textura sobre el target padre con `alpha = opacity`.
    ///
    /// Sin capas, `range` entero se dibuja en UN solo pass (mismo
    /// comportamiento y contadores que antes). Cada capa añade un pass para su
    /// contenido y otro para la composición; los passes del target padre
    /// retoman con `LoadOp::Load` para conservar lo ya pintado.
    #[allow(clippy::too_many_arguments)]
    fn encode_pass(
        &mut self,
        encoder: &mut CommandEncoder,
        target: DrawTarget,
        load: LoadOp<wgpu::Color>,
        range: std::ops::Range<usize>,
        context: &DrawContext<'_>,
        counts: &mut FrameCounts,
        scratch: &mut FrameScratch,
    ) {
        let mut cursor = range.start;
        let mut current_load = load;
        while cursor < range.end {
            let next = next_layer_begin(context.spans, cursor, range.end);
            let segment_end = next.unwrap_or(range.end);
            self.encode_segment(
                encoder,
                target,
                current_load,
                cursor..segment_end,
                context,
                counts,
            );
            current_load = LoadOp::Load;
            let Some(begin) = next else {
                break;
            };
            let inner_end = matching_layer_end(context.spans, begin, range.end);
            let (bounds, clip, params) = match &context.spans[begin] {
                SceneSpan::LayerBegin {
                    bounds,
                    clip,
                    params,
                } => (*bounds, *clip, *params),
                _ => break,
            };
            let Some(layer) = context.layer_params.get(params as usize) else {
                break;
            };
            let opacity = layer.opacity;
            let transform = layer.transform;
            let homography = layer.homography;
            let filter_steps = &layer.filter_steps;
            let clip_shape = layer
                .clip_shape
                .and_then(|index| context.clip_shapes.get(index as usize));
            counts.count_span();
            // En la superficie una capa SIN transform ni homografía tiene los
            // bounds en coordenadas de escena y se recorta al framebuffer. Una
            // capa con transform u homografía los tiene en su espacio LOCAL:
            // recortarla contra la superficie perdería las esquinas que la
            // matriz lleva a pantalla (solo se limita a max_texture_dimension).
            // Dentro de otra capa tampoco se recorta contra la superficie.
            let clamp_to_surface = matches!(target, DrawTarget::Surface)
                && transform.is_none()
                && homography.is_none();
            if let Some(content) = self.acquire_layer(bounds, context.surface, clamp_to_surface) {
                self.encode_pass(
                    encoder,
                    DrawTarget::Layer(content),
                    LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }),
                    (begin + 1)..inner_end,
                    context,
                    counts,
                    scratch,
                );
                // Camino rápido: si la lista es SOLO funciones de color
                // consecutivas (un único paso de matriz), se aplica en la
                // composición final, sin passes intermedios.
                let fast_color_matrix = match filter_steps.as_slice() {
                    [FilterStep::Color(matrix)] => Some(*matrix),
                    _ => None,
                };
                let mut current = content;
                if fast_color_matrix.is_none() {
                    // Cadena EN ORDEN sobre la textura de la capa: cada paso
                    // escribe en un temporal nuevo (ping-pong del pool) y el
                    // resultado alimenta al siguiente. El offset del
                    // `drop-shadow` es lógico: se convierte a px físicos con
                    // el DPI de la capa.
                    let dpi = if self.scale_factor > 0.0 {
                        self.scale_factor as f32
                    } else {
                        1.0
                    };
                    let layer_origin = self.layer_pool[content].origin_px;
                    for step in filter_steps {
                        match *step {
                            FilterStep::Color(matrix) => {
                                current =
                                    self.encode_color_matrix(encoder, current, matrix, counts);
                            }
                            FilterStep::Blur(sigma) => {
                                self.encode_blur(encoder, current, sigma, counts);
                            }
                            FilterStep::DropShadow(shadow) => {
                                let shadow_layer = self.encode_drop_shadow(
                                    encoder, current, shadow, clip_shape, counts,
                                );
                                let offset_px = [shadow.offset[0] * dpi, shadow.offset[1] * dpi];
                                current = self.encode_drop_shadow_compose(
                                    encoder,
                                    current,
                                    shadow_layer,
                                    offset_px,
                                    counts,
                                );
                            }
                        }
                        // Los temporales nacen en (0,0): conservan el origen
                        // físico de la capa para que la máscara de un
                        // `drop-shadow` posterior evalúe `clip-path` en el
                        // mismo espacio y la composición final quede alineada.
                        self.layer_pool[current].origin_px = layer_origin;
                    }
                }
                // Los temporales nacen en el origen (0,0): la composición
                // final necesita el origen físico de la capa.
                if current != content {
                    self.layer_pool[current].origin_px = self.layer_pool[content].origin_px;
                }
                self.composite_layer(
                    encoder,
                    CompositeJob {
                        parent: target,
                        layer: current,
                        opacity,
                        transform,
                        homography,
                        clip,
                        color_matrix: fast_color_matrix,
                        clip_shape,
                    },
                    context,
                    counts,
                    scratch,
                );
            }
            cursor = (inner_end + 1).min(range.end);
        }
    }

    /// Dibuja un tramo CONTIGUO de spans sin marcadores de capa en un único
    /// render pass del `target` (superficie o textura offscreen).
    ///
    /// El scissor se calcula en coordenadas del target: en la superficie se
    /// reutiliza [`span_scissor`]; en una capa se resta el origen físico con
    /// [`layer_span_scissor`]. Las instancias son las GLOBALES del frame: la
    /// proyección del target las desplaza, sin re-empaquetar nada.
    #[allow(clippy::too_many_arguments)]
    fn encode_segment(
        &mut self,
        encoder: &mut CommandEncoder,
        target: DrawTarget,
        load: LoadOp<wgpu::Color>,
        range: std::ops::Range<usize>,
        context: &DrawContext<'_>,
        counts: &mut FrameCounts,
    ) {
        // Los bind groups de textura de la capa se crean ANTES del pass (que
        // retiene su vista); luego solo se consultan.
        if let DrawTarget::Layer(layer_index) = target {
            self.prewarm_layer_texture_bind_groups(layer_index, range.clone(), context);
        }
        let (view, framebuffer, origin_px) = match target {
            DrawTarget::Surface => (context.surface_view, context.surface, [0.0; 2]),
            DrawTarget::Layer(index) => {
                let layer = &self.layer_pool[index];
                (&layer.view, [layer.width, layer.height], layer.origin_px)
            }
        };
        let mut active_scissor: Option<SpanScissor> = None;
        let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("engine.frame_or_layer_pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view,
                // wgpu 30: `depth_slice` es explícito; sin depth buffer.
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load,
                    store: StoreOp::Store,
                },
            })],
            ..RenderPassDescriptor::default()
        });

        for span in &context.spans[range] {
            counts.count_span();
            let clip = match *span {
                SceneSpan::Rects { clip, .. }
                | SceneSpan::Shadows { clip, .. }
                | SceneSpan::Text { clip, .. }
                | SceneSpan::Texture { clip, .. }
                | SceneSpan::Canvas { clip, .. } => clip,
                // No deberían llegar aquí (encode_pass los separa), pero un
                // marcador nunca es una primitiva.
                SceneSpan::LayerBegin { .. } | SceneSpan::LayerEnd => continue,
            };
            let scissor = match target {
                DrawTarget::Surface => span_scissor(clip, self.scale_factor, framebuffer),
                DrawTarget::Layer(_) => {
                    layer_span_scissor(clip, self.scale_factor, origin_px, framebuffer)
                }
            };
            if active_scissor != Some(scissor) {
                match scissor {
                    SpanScissor::Full => {
                        render_pass.set_scissor_rect(0, 0, framebuffer[0], framebuffer[1]);
                    }
                    SpanScissor::Rect(x, y, width, height) => {
                        render_pass.set_scissor_rect(x, y, width, height);
                    }
                    // Clip vacío: no dibujar NADA (un scissor 0×0 paniquearía
                    // en la validación de wgpu).
                    SpanScissor::Skip => {}
                }
                active_scissor = Some(scissor);
            }
            if scissor == SpanScissor::Skip {
                counts.skip_span_clip();
                continue;
            }
            let (rect_bind_group, text_bind_group) = match target {
                DrawTarget::Surface => (&self.bind_group, &self.text_bind_group),
                DrawTarget::Layer(index) => {
                    let layer = &self.layer_pool[index];
                    (&layer.rect_bind_group, &layer.text_bind_group)
                }
            };
            match *span {
                SceneSpan::Rects { start, len, .. } => {
                    if len == 0 {
                        counts.skip_span_empty();
                        continue;
                    }
                    render_pass.set_pipeline(&self.rect_pipeline);
                    render_pass.set_bind_group(0, rect_bind_group, &[]);
                    render_pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
                    render_pass.draw(0..6, start..start + len);
                    counts.count_rect_draw(len);
                }
                // F7: sombras (box-shadow) con el pipeline analítico. Mismo
                // bind group de proyección que los rects (también dentro de
                // capas: `rect_bind_group` es el de la capa).
                SceneSpan::Shadows { start, len, .. } => {
                    if len == 0 {
                        counts.skip_span_empty();
                        continue;
                    }
                    render_pass.set_pipeline(&self.shadow_pipeline);
                    render_pass.set_bind_group(0, rect_bind_group, &[]);
                    render_pass.set_vertex_buffer(0, self.shadow_buffer.slice(..));
                    render_pass.draw(0..6, start..start + len);
                    counts.count_rect_draw(len);
                }
                SceneSpan::Text { start, len, .. } => {
                    if len == 0 {
                        counts.skip_span_empty();
                        continue;
                    }
                    render_pass.set_pipeline(&self.text_pipeline);
                    render_pass.set_bind_group(0, text_bind_group, &[]);
                    render_pass.set_vertex_buffer(0, self.glyph_buffer.slice(..));
                    render_pass.draw(0..6, start..start + len);
                    counts.count_glyph_draw(len);
                }
                // Fase 12: un draw call POR TEXTURA del tramo. Dentro de una
                // capa se usa el bind group cacheado por `(capa, textura)`
                // (proyección de la capa + vista), creado en el prewarm.
                SceneSpan::Texture { start, len, .. } => {
                    if len == 0 {
                        counts.skip_span_empty();
                        continue;
                    }
                    for index in start..start + len {
                        let Some(scene_texture) = context.textures.get(index as usize) else {
                            counts.count_texture_skip_absent();
                            continue;
                        };
                        if scene_texture.rect[2] <= 0.0 || scene_texture.rect[3] <= 0.0 {
                            counts.count_texture_skip_degenerate();
                            continue;
                        }
                        if !self.gpu_textures.contains_key(&scene_texture.texture) {
                            counts.count_texture_skip_absent();
                            continue;
                        }
                        render_pass.set_pipeline(&self.texture_pipeline);
                        match target {
                            DrawTarget::Surface => {
                                let gpu_texture = &self.gpu_textures[&scene_texture.texture];
                                render_pass.set_bind_group(0, &gpu_texture.bind_group, &[]);
                            }
                            DrawTarget::Layer(layer_index) => {
                                let key = (layer_index, scene_texture.texture);
                                let Some(bind_group) = self.layer_texture_bind_groups.get(&key)
                                else {
                                    counts.count_texture_skip_absent();
                                    continue;
                                };
                                render_pass.set_bind_group(0, bind_group, &[]);
                            }
                        }
                        render_pass.set_vertex_buffer(0, self.texture_buffer.slice(..));
                        render_pass.draw(0..6, index..index + 1);
                        counts.count_texture_draw();
                    }
                }
                // Fase 13: un draw call POR CANVAS del tramo. El pipeline
                // comparte el bind group de rects (grupo 0 = proyección del
                // target).
                SceneSpan::Canvas { start, len, .. } => {
                    if len == 0 {
                        counts.skip_span_empty();
                        continue;
                    }
                    render_pass.set_pipeline(&self.canvas_pipeline);
                    render_pass.set_bind_group(0, rect_bind_group, &[]);
                    for index in start..start + len {
                        let Some(scene_canvas) = context.canvases.get(index as usize) else {
                            counts.count_canvas_skip_absent();
                            continue;
                        };
                        let Some(gpu_canvas) = self.gpu_canvases.get(&scene_canvas.canvas) else {
                            counts.count_canvas_skip_absent();
                            continue;
                        };
                        if gpu_canvas.segment_count == 0 {
                            counts.count_canvas_skip_empty();
                            continue;
                        }
                        if gpu_canvas.rect != scene_canvas.rect {
                            counts.count_canvas_skip_stale_rect();
                            continue;
                        }
                        render_pass.set_vertex_buffer(0, gpu_canvas.vertex_buffer.slice(..));
                        render_pass.draw(0..6, 0..gpu_canvas.segment_count as u32);
                        counts.count_canvas_draw(gpu_canvas.segment_count);
                    }
                }
                SceneSpan::LayerBegin { .. } | SceneSpan::LayerEnd => {}
            }
        }
    }

    /// Aplica el desenfoque gaussiano separable a la textura de una capa.
    ///
    /// Ping-pong: H sobre un temporal del pool y V de vuelta a la capa (así
    /// el compositor sigue leyendo la capa). Opera sobre la sub-región USADA
    /// (`used_*`), no sobre la textura asignada redondeada: la pasada H
    /// muestrea `used/allocated` de la fuente y la V limita la escritura con
    /// scissor a `used`. Si el sigma físico supera [`BLUR_DOWNSAMPLE_THRESHOLD`]
    /// el temporal mide la mitad (el muestreo lineal del segundo pase lo
    /// reescala). El kernel acota `3σ` a [`MAX_BLUR_RADIUS`] (clampando sigma)
    /// y usa pares de taps lineales.
    fn encode_blur(
        &mut self,
        encoder: &mut CommandEncoder,
        layer: usize,
        sigma_logical: f32,
        counts: &mut FrameCounts,
    ) {
        let scale = if self.scale_factor > 0.0 {
            self.scale_factor as f32
        } else {
            1.0
        };
        let sigma = if sigma_logical.is_finite() {
            (sigma_logical * scale).clamp(0.0, MAX_BLUR_RADIUS / 3.0)
        } else {
            0.0
        };
        if sigma <= 0.0 {
            return;
        }
        let (src_used_w, src_used_h, src_alloc_w, src_alloc_h) = {
            let source = &self.layer_pool[layer];
            (
                source.used_width.max(1),
                source.used_height.max(1),
                source.width.max(1),
                source.height.max(1),
            )
        };
        let downsample = sigma > BLUR_DOWNSAMPLE_THRESHOLD && src_used_w >= 2 && src_used_h >= 2;
        let (temp_width, temp_height) = if downsample {
            ((src_used_w / 2).max(1), (src_used_h / 2).max(1))
        } else {
            (src_used_w, src_used_h)
        };
        let temp = self.acquire_blur_temp(temp_width, temp_height);
        let (temp_used_h, temp_alloc_h) = {
            let target = &self.layer_pool[temp];
            (target.used_height.max(1), target.height.max(1))
        };
        // H: capa → temporal. Muestrea solo la región usada de la fuente; los
        // offsets del kernel van en texeles de la textura ASIGNADA.
        let src_uv_scale = [
            src_used_w as f32 / src_alloc_w as f32,
            src_used_h as f32 / src_alloc_h as f32,
        ];
        let step_h = [1.0 / src_alloc_w as f32, 0.0];
        self.encode_blur_pass(
            encoder,
            layer,
            temp,
            step_h,
            src_uv_scale,
            sigma,
            None,
            counts,
        );
        // V: temporal → capa. El scissor limita la escritura a la región usada;
        // la UV del quad (que cubre toda la textura asignada) se reescala para
        // que esa región muestree el temporal completo.
        let sigma_v = sigma * (temp_used_h as f32 / src_used_h as f32);
        let step_v = [0.0, 1.0 / temp_alloc_h as f32];
        let dest_uv_scale = [
            src_alloc_w as f32 / src_used_w as f32,
            src_alloc_h as f32 / src_used_h as f32,
        ];
        let scissor = [0, 0, src_used_w, src_used_h];
        self.encode_blur_pass(
            encoder,
            temp,
            layer,
            step_v,
            dest_uv_scale,
            sigma_v,
            Some(scissor),
            counts,
        );
    }

    /// Una pasada de blur (dirección dada por `texel_step` y `uv_scale`) de
    /// `source` a `dest`. `scissor` opcional limita la escritura a una región
    /// en px de `dest`. El uniform vive en el DESTINO y el bind group se cachea
    /// por `(destino, fuente)`: no se crean buffers/bind groups por frame.
    #[allow(clippy::too_many_arguments)]
    fn encode_blur_pass(
        &mut self,
        encoder: &mut CommandEncoder,
        source: usize,
        dest: usize,
        texel_step: [f32; 2],
        uv_scale: [f32; 2],
        sigma: f32,
        scissor: Option<[u32; 4]>,
        counts: &mut FrameCounts,
    ) {
        let pairs = gaussian_blur_pairs(sigma);
        let bytes = blur_uniform_bytes(texel_step, sigma, uv_scale, &pairs);
        self.queue
            .write_buffer(&self.layer_pool[dest].blur_uniform_buffer, 0, &bytes);
        let key = (dest, source);
        if !self.blur_bind_groups.contains_key(&key) {
            let bind_group = {
                let dest_target = &self.layer_pool[dest];
                let source_target = &self.layer_pool[source];
                self.device.create_bind_group(&BindGroupDescriptor {
                    label: Some("engine.blur_bind_group"),
                    layout: &self.blur_bind_group_layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: dest_target.blur_uniform_buffer.as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&source_target.view),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.texture_sampler),
                        },
                    ],
                })
            };
            self.blur_bind_groups.insert(key, bind_group);
        }
        let bind_group = &self.blur_bind_groups[&key];
        let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("engine.blur_pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &self.layer_pool[dest].view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }),
                    store: StoreOp::Store,
                },
            })],
            ..RenderPassDescriptor::default()
        });
        if let Some([x, y, width, height]) = scissor
            && width > 0
            && height > 0
        {
            render_pass.set_scissor_rect(x, y, width, height);
        }
        render_pass.set_pipeline(&self.blur_pipeline);
        render_pass.set_bind_group(0, bind_group, &[]);
        render_pass.draw(0..6, 0..1);
        counts.count_texture_draw();
    }

    /// Genera la máscara teñida de un `drop-shadow` y la desenfoca.
    ///
    /// La máscara mide la región USADA de la capa (no la textura asignada) y
    /// se tiñe con `shadow.color` en espacio lineal premultiplicado. La
    /// cobertura de `clip-path` (`clip_shape`) se aplica ANTES del blur, así la
    /// sombra sigue la forma del recorte. Si `shadow.blur > 0` se reutiliza
    /// [`Self::encode_blur`] in-place. Devuelve el índice del temporal, cuyo
    /// `origin_px` el llamador desplaza por `shadow.offset` antes de componerlo.
    /// La composición va DEBAJO del contenido.
    fn encode_drop_shadow(
        &mut self,
        encoder: &mut CommandEncoder,
        layer: usize,
        shadow: SceneDropShadow,
        clip_shape: Option<&ClipShape>,
        counts: &mut FrameCounts,
    ) -> usize {
        let (used_w, used_h, alloc_w, alloc_h) = {
            let source = &self.layer_pool[layer];
            (
                source.used_width.max(1),
                source.used_height.max(1),
                source.width.max(1),
                source.height.max(1),
            )
        };
        let target = self.acquire_blur_temp(used_w, used_h);
        let uv_scale = [
            used_w as f32 / alloc_w as f32,
            used_h as f32 / alloc_h as f32,
        ];
        let color_linear = srgb_to_linear(shadow.color);
        self.encode_drop_shadow_pass(
            encoder,
            layer,
            target,
            uv_scale,
            [used_w as f32, used_h as f32],
            color_linear,
            clip_shape,
            counts,
        );
        if shadow.blur > 0.0 {
            self.encode_blur(encoder, target, shadow.blur, counts);
        }
        target
    }

    /// Una pasada de máscara de `drop-shadow` de `source` a `dest`: escribe
    /// `color.rgb·alpha·coverage`/`color.a·alpha·coverage` premultiplicado,
    /// donde `coverage` es la cobertura de `clip-path` en px locales de la
    /// fuente (1 exacta si no hay forma).
    #[allow(clippy::too_many_arguments)]
    fn encode_drop_shadow_pass(
        &mut self,
        encoder: &mut CommandEncoder,
        source: usize,
        dest: usize,
        uv_scale: [f32; 2],
        local_size: [f32; 2],
        color_linear: [f32; 4],
        clip_shape: Option<&ClipShape>,
        counts: &mut FrameCounts,
    ) {
        // La forma se evalúa en el espacio LOCAL de la FUENTE (antes de
        // desplazar el origen de la sombra), el mismo de `clip_data_bytes`.
        let scale = if self.scale_factor > 0.0 {
            self.scale_factor as f32
        } else {
            1.0
        };
        let source_origin = self.layer_pool[source].origin_px;
        let clip_bytes = clip_data_bytes(clip_shape, scale, source_origin);
        self.queue
            .write_buffer(&self.layer_pool[source].clip_buffer, 0, &clip_bytes);
        let bytes = drop_shadow_uniform_bytes(color_linear, uv_scale, local_size);
        self.queue
            .write_buffer(&self.layer_pool[dest].drop_shadow_uniform_buffer, 0, &bytes);
        let key = (dest, source);
        if !self.drop_shadow_bind_groups.contains_key(&key) {
            let bind_group = {
                let dest_target = &self.layer_pool[dest];
                let source_target = &self.layer_pool[source];
                self.device.create_bind_group(&BindGroupDescriptor {
                    label: Some("engine.drop_shadow_bind_group"),
                    layout: &self.drop_shadow_bind_group_layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: dest_target.drop_shadow_uniform_buffer.as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&source_target.view),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.texture_sampler),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: source_target.clip_buffer.as_entire_binding(),
                        },
                    ],
                })
            };
            self.drop_shadow_bind_groups.insert(key, bind_group);
        }
        let bind_group = &self.drop_shadow_bind_groups[&key];
        let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("engine.drop_shadow_pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &self.layer_pool[dest].view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }),
                    store: StoreOp::Store,
                },
            })],
            ..RenderPassDescriptor::default()
        });
        render_pass.set_pipeline(&self.drop_shadow_pipeline);
        render_pass.set_bind_group(0, bind_group, &[]);
        render_pass.draw(0..6, 0..1);
        counts.count_texture_draw();
    }

    /// Paso de MATRIZ DE COLOR sobre la textura `source`: aplica la matriz 4×5
    /// y devuelve el índice del temporal con el resultado.
    ///
    /// Escribe en un temporal EXACTO del pool (ping-pong de la cadena) con
    /// `BlendState::REPLACE`. El uniform vive en el destino y el bind group se
    /// cachea por `(destino, fuente)`, igual que blur y drop-shadow.
    fn encode_color_matrix(
        &mut self,
        encoder: &mut CommandEncoder,
        source: usize,
        matrix: ColorMatrix,
        counts: &mut FrameCounts,
    ) -> usize {
        let (used_w, used_h, alloc_w, alloc_h) = {
            let src = &self.layer_pool[source];
            (
                src.used_width.max(1),
                src.used_height.max(1),
                src.width.max(1),
                src.height.max(1),
            )
        };
        let dest = self.acquire_blur_temp(used_w, used_h);
        let uv_scale = [
            used_w as f32 / alloc_w as f32,
            used_h as f32 / alloc_h as f32,
        ];
        let bytes = color_matrix_uniform_bytes(matrix, uv_scale);
        self.queue.write_buffer(
            &self.layer_pool[dest].color_matrix_uniform_buffer,
            0,
            &bytes,
        );
        let key = (dest, source);
        if !self.color_matrix_bind_groups.contains_key(&key) {
            let bind_group = {
                let dest_target = &self.layer_pool[dest];
                let source_target = &self.layer_pool[source];
                self.device.create_bind_group(&BindGroupDescriptor {
                    label: Some("engine.color_matrix_bind_group"),
                    layout: &self.color_matrix_bind_group_layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: dest_target.color_matrix_uniform_buffer.as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&source_target.view),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.texture_sampler),
                        },
                    ],
                })
            };
            self.color_matrix_bind_groups.insert(key, bind_group);
        }
        let bind_group = &self.color_matrix_bind_groups[&key];
        let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("engine.color_matrix_pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &self.layer_pool[dest].view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }),
                    store: StoreOp::Store,
                },
            })],
            ..RenderPassDescriptor::default()
        });
        render_pass.set_pipeline(&self.color_matrix_pipeline);
        render_pass.set_bind_group(0, bind_group, &[]);
        render_pass.draw(0..6, 0..1);
        counts.count_texture_draw();
        dest
    }

    /// Compone un paso `drop-shadow`: contenido `over` la sombra desplazada
    /// `offset_px` (px físicos) en un temporal NUEVO. Devuelve su índice.
    ///
    /// La sombra ya viene teñida y desenfocada por [`Self::encode_drop_shadow`].
    /// El resultado conserva el tamaño usado del contenido y su origen se fija
    /// en el llamador antes de la composición final.
    fn encode_drop_shadow_compose(
        &mut self,
        encoder: &mut CommandEncoder,
        content: usize,
        shadow: usize,
        offset_px: [f32; 2],
        counts: &mut FrameCounts,
    ) -> usize {
        let (used_w, used_h, alloc_w, alloc_h) = {
            let src = &self.layer_pool[content];
            (
                src.used_width.max(1),
                src.used_height.max(1),
                src.width.max(1),
                src.height.max(1),
            )
        };
        let (shadow_w, shadow_h, shadow_alloc_w, shadow_alloc_h) = {
            let src = &self.layer_pool[shadow];
            (src.used_width, src.used_height, src.width, src.height)
        };
        let dest = self.acquire_blur_temp(used_w, used_h);
        let content_uv_scale = [
            used_w as f32 / alloc_w as f32,
            used_h as f32 / alloc_h as f32,
        ];
        let shadow_uv_scale = [
            shadow_w as f32 / shadow_alloc_w.max(1) as f32,
            shadow_h as f32 / shadow_alloc_h.max(1) as f32,
        ];
        let offset_uv = [offset_px[0] / used_w as f32, offset_px[1] / used_h as f32];
        let bytes = drop_shadow_compose_uniform_bytes(offset_uv, content_uv_scale, shadow_uv_scale);
        self.queue.write_buffer(
            &self.layer_pool[dest].drop_shadow_compose_uniform_buffer,
            0,
            &bytes,
        );
        let key = (dest, content, shadow);
        if !self.drop_shadow_compose_bind_groups.contains_key(&key) {
            let bind_group = {
                let dest_target = &self.layer_pool[dest];
                let content_target = &self.layer_pool[content];
                let shadow_target = &self.layer_pool[shadow];
                self.device.create_bind_group(&BindGroupDescriptor {
                    label: Some("engine.drop_shadow_compose_bind_group"),
                    layout: &self.drop_shadow_compose_bind_group_layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: dest_target
                                .drop_shadow_compose_uniform_buffer
                                .as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&content_target.view),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.texture_sampler),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&shadow_target.view),
                        },
                    ],
                })
            };
            self.drop_shadow_compose_bind_groups.insert(key, bind_group);
        }
        let bind_group = &self.drop_shadow_compose_bind_groups[&key];
        let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("engine.drop_shadow_compose_pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &self.layer_pool[dest].view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }),
                    store: StoreOp::Store,
                },
            })],
            ..RenderPassDescriptor::default()
        });
        render_pass.set_pipeline(&self.drop_shadow_compose_pipeline);
        render_pass.set_bind_group(0, bind_group, &[]);
        render_pass.draw(0..6, 0..1);
        counts.count_texture_draw();
        dest
    }

    /// Compone una textura de capa sobre el target padre con `alpha = opacity`
    /// (premultiplicado: rgb y alpha por igual, sin volver a premultiplicar).
    fn composite_layer(
        &mut self,
        encoder: &mut CommandEncoder,
        job: CompositeJob<'_>,
        context: &DrawContext<'_>,
        counts: &mut FrameCounts,
        scratch: &mut FrameScratch,
    ) {
        // El quad cubre SOLO la sub-región usada de la capa dentro del padre;
        // las UV se escalan a esa misma sub-región de la textura asignada.
        let (pos_size, uv_scale) = {
            let child = &self.layer_pool[job.layer];
            let alloc_width = child.width.max(1) as f32;
            let alloc_height = child.height.max(1) as f32;
            (
                [
                    child.origin_px[0],
                    child.origin_px[1],
                    child.used_width as f32,
                    child.used_height as f32,
                ],
                [
                    child.used_width as f32 / alloc_width,
                    child.used_height as f32 / alloc_height,
                ],
            )
        };
        // Forma de recorte en px FÍSICOS LOCALES de la textura de la capa: la
        // forma de escena está en px lógicos y se le resta el origen físico
        // (redondeado) de la textura. Sin forma, el storage queda a `kind=0` y
        // el shader multiplica por cobertura 1 (camino histórico).
        let clip_scale = if self.scale_factor > 0.0 {
            self.scale_factor as f32
        } else {
            1.0
        };
        let clip_bytes = clip_data_bytes(
            job.clip_shape,
            clip_scale,
            self.layer_pool[job.layer].origin_px,
        );
        self.queue
            .write_buffer(&self.layer_pool[job.layer].clip_buffer, 0, &clip_bytes);
        // La matriz de escena es lógica (espacio local → padre); el quad y su
        // traslación viven en px físicos, así que solo la traslación se escala
        // por `scale_factor` (las columnas lineales son adimensionales).
        let (transform_col0, transform_col1, translation) = match job.transform {
            Some([a, b, c, d, tx, ty]) => {
                let scale = if self.scale_factor > 0.0 {
                    self.scale_factor as f32
                } else {
                    1.0
                };
                ([a, b], [c, d], [tx * scale, ty * scale])
            }
            None => ([1.0, 0.0], [0.0, 1.0], [0.0, 0.0]),
        };
        let opacity = if job.opacity.is_finite() {
            job.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        // Homografía en px físicos de la textura de la capa: el shader la
        // evalúa sobre las esquinas del quad y emite `w` para que el
        // rasterizador interpole las UV con corrección de perspectiva.
        let homography = job.homography.map(|homography| {
            let scale = if self.scale_factor > 0.0 {
                self.scale_factor as f32
            } else {
                1.0
            };
            layer_instance_homography(homography, self.layer_pool[job.layer].origin_px, scale)
        });
        scratch.layer_instances.push(LayerInstance {
            pos_size,
            opacity,
            uv_scale,
            transform_col0,
            transform_col1,
            translation,
            color_matrix: job.color_matrix,
            homography,
        });
        let instance_index = (scratch.layer_instances.len() - 1) as u32;
        // Scissor del PADRE (axis-aligned en su espacio): una capa rotada no
        // debe escapar del clip que la contiene. En una capa anidada el clip
        // se resta del origen de la textura del padre.
        let scissor = job.clip.map(|clip| match job.parent {
            DrawTarget::Surface => span_scissor(Some(clip), self.scale_factor, context.surface),
            DrawTarget::Layer(index) => {
                let parent = &self.layer_pool[index];
                layer_span_scissor(
                    Some(clip),
                    self.scale_factor,
                    parent.origin_px,
                    [parent.width, parent.height],
                )
            }
        });
        if scissor == Some(SpanScissor::Skip) {
            return;
        }
        // Bind group de composición cacheado por `(target padre, capa)`: sus
        // buffers/vistas son estables mientras las capas no se desalojen.
        let key = (job.parent, job.layer);
        if !self.layer_composite_bind_groups.contains_key(&key) {
            let bind_group = {
                let child = &self.layer_pool[job.layer];
                let parent_projection = match job.parent {
                    DrawTarget::Surface => &self.projection_buffer,
                    DrawTarget::Layer(index) => &self.layer_pool[index].projection_buffer,
                };
                Self::create_layer_bind_group(
                    &self.device,
                    &self.layer_bind_group_layout,
                    parent_projection,
                    &child.view,
                    &self.texture_sampler,
                    &child.clip_buffer,
                )
            };
            self.layer_composite_bind_groups.insert(key, bind_group);
        }
        let parent_view = match job.parent {
            DrawTarget::Surface => context.surface_view,
            DrawTarget::Layer(index) => &self.layer_pool[index].view,
        };
        let bind_group = &self.layer_composite_bind_groups[&key];
        let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("engine.layer_composite_pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: parent_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            ..RenderPassDescriptor::default()
        });
        if let Some(SpanScissor::Rect(x, y, width, height)) = scissor {
            render_pass.set_scissor_rect(x, y, width, height);
        }
        render_pass.set_pipeline(&self.layer_pipeline);
        render_pass.set_bind_group(0, bind_group, &[]);
        render_pass.set_vertex_buffer(0, self.layer_buffer.slice(..));
        render_pass.draw(0..6, instance_index..instance_index + 1);
        counts.count_texture_draw();
    }

    /// Re-sincroniza el extent de la config con el tamaño VIVO de la
    /// ventana (F14a): la rotación del display en Android invalida la
    /// superficie (`Outdated`/`Suboptimal`) y puede NO venir acompañada de
    /// un `Resized` utilizable — reconfigurar con el extent almacenado
    /// (pre-rotación) dejaría el buffer con el aspecto incorrecto y el
    /// contenido se vería girado. Devuelve `true` si el extent cambió (ya
    /// re-escribió la proyección); el caller decide si reconfigura.
    fn sync_display_extent(&mut self) -> bool {
        let live = self.window.inner_size();
        let Some((width, height)) = adopt_extent(
            self.config.width,
            self.config.height,
            live.width,
            live.height,
        ) else {
            return false;
        };
        self.config.width = width;
        self.config.height = height;
        self.update_projection();
        true
    }

    /// Re-crea los cuatro pipelines de render sobre los layouts VIGENTES y
    /// con el formato ACTUAL de la config, actualizando `pipeline_format`.
    ///
    /// POR QUÉ EXISTE: la validación de wgpu exige que el
    /// `ColorTargetState.format` de cada render pipeline coincida con el
    /// formato del attachment del render pass. `refresh_presentation` puede
    /// CAMBIAR `config.format` en runtime (reparación contra caps frescas
    /// tras una rotación del display); si los pipelines siguieran construidos
    /// con el formato viejo, el siguiente `begin_render_pass` fallaría con un
    /// error de validación (panic por uncaptured error). Este método es el
    /// remedio: se invoca desde [`Self::reconfigure`] SOLO cuando
    /// [`pipeline_rebuild_needed`] lo indica (formato distinto), nunca en un
    /// resize inofensivo.
    ///
    /// QUÉ depende del formato (auditoría del módulo): ÚNICAMENTE los
    /// `RenderPipeline` (rects/sombras/texto/texturas/canvas/capas/blur/
    /// drop-shadow) vía `ColorTargetState`.
    /// Los `BindGroupLayout` declaran solo buffer/textura/sampler — nada con
    /// formato — y los `BindGroup` (rects, texto, los de `gpu_textures`)
    /// enlazan buffers, vistas y samplers: tampoco. Por eso se RE-USAN los
    /// layouts vigentes (y con ellos todos los bind groups siguen válidos) y
    /// solo se re-crean los pipelines.
    fn rebuild_format_resources(&mut self) {
        let format = self.config.format;
        self.rect_pipeline = Self::create_rect_pipeline(
            &self.device,
            format,
            &self.rect_bind_group_layout,
            self.rect_shader,
        );
        // F7: las sombras comparten el bind group/layout de rects.
        self.shadow_pipeline =
            Self::create_shadow_pipeline(&self.device, format, &self.rect_bind_group_layout);
        self.text_pipeline =
            Self::create_text_pipeline(&self.device, format, &self.text_bind_group_layout);
        self.texture_pipeline =
            Self::create_texture_pipeline(&self.device, format, &self.texture_bind_group_layout);
        self.canvas_pipeline =
            Self::create_canvas_pipeline(&self.device, format, &self.rect_bind_group_layout);
        self.layer_pipeline =
            Self::create_layer_pipeline(&self.device, format, &self.layer_bind_group_layout);
        self.blur_pipeline =
            Self::create_blur_pipeline(&self.device, format, &self.blur_bind_group_layout);
        self.drop_shadow_pipeline = Self::create_drop_shadow_pipeline(
            &self.device,
            format,
            &self.drop_shadow_bind_group_layout,
        );
        self.color_matrix_pipeline = Self::create_fullscreen_effect_pipeline(
            &self.device,
            format,
            &self.color_matrix_bind_group_layout,
            COLOR_MATRIX_WGSL,
            "engine.color_matrix_shader",
            "engine.color_matrix_pipeline",
        );
        self.drop_shadow_compose_pipeline = Self::create_fullscreen_effect_pipeline(
            &self.device,
            format,
            &self.drop_shadow_compose_bind_group_layout,
            DROP_SHADOW_COMPOSE_WGSL,
            "engine.drop_shadow_compose_shader",
            "engine.drop_shadow_compose_pipeline",
        );
        // Las texturas offscreen del pool se crearon con el formato viejo; con
        // el formato nuevo hay que descartarlas (se re-crean con el actual).
        self.layer_pool.clear();
        self.invalidate_layer_bind_groups();
        self.pipeline_format = format;
    }

    /// Aplica la configuración actual a la superficie.
    ///
    /// Todas las reconfiguraciones (resize, `Suboptimal`, `Outdated`) pasan
    /// por aquí; el caller debe dejar `self.config` VIGENTE primero (resize
    /// la actualiza y re-verifica las caps; el camino `Outdated`/
    /// `Suboptimal` re-sincroniza el extent con
    /// [`Self::sync_display_extent`] antes de llegar aquí). wgpu-hal resetea
    /// el colorspace del `CAMetalLayer` a `nil` en
    /// cada `configure` (`src/metal/surface.rs:326-327`), así que el tag
    /// `kCGColorSpaceExtendedSRGB` se vuelve a aplicar a continuación — ver
    /// [`crate::colorspace`].
    ///
    /// Si el formato de la config cambió respecto al de los pipelines
    /// vigentes ([`pipeline_rebuild_needed`]), ANTES de configurar re-crea
    /// los pipelines ([`Self::rebuild_format_resources`]): la validación de
    /// wgpu exige coincidencia attachment/pipeline y `refresh_presentation`
    /// (resize) puede reparar el formato en runtime. Este es el ÚNICO punto
    /// de reconfiguración del renderer, así que cubre resize, `Suboptimal` y
    /// `Outdated` con una sola comprobación.
    fn reconfigure(&mut self) {
        if pipeline_rebuild_needed(self.pipeline_format, self.config.format) {
            self.rebuild_format_resources();
        }
        self.surface.configure(&self.device, &self.config);
        crate::colorspace::retag_layer_extended_srgb(&self.surface);
    }
}

#[cfg(test)]
mod tests {
    //! Tests PUROS: el empaquetado de líneas de canvas ([`LineInstance::new`])
    //! y la decisión F14a de extents/presentación (`valid_extent`,
    //! `adopt_extent`, `refresh_presentation`) — nada toca `wgpu` con device
    //! real, así que se verifica aquí. También la política pura del atlas
    //! ([`atlas_pressure`]) y el flag de error de device (default/latch).
    //! El resto del pipeline (draw, scissor, upload por generación, reconfigure
    //! contra la GPU) se valida visualmente en `demo5` (no hay GPU-mock, misma
    //! política que la Fase 12). HONESTIDAD: instalar los handlers de device
    //! (`on_uncaptured_error`/`set_device_lost_callback`) y leer
    //! `Renderer::device_lost` sobre un `Renderer` real requieren
    //! `Renderer::new` (GPU): esa integración solo se cubre en QA.

    use super::*;
    // `CompositeAlphaMode` solo se usa en tests (caps/config de presentación
    // F14a); vive aquí para no disparar `unused_imports` en build normal.
    use wgpu::CompositeAlphaMode;

    #[test]
    fn rect_instance_stride_is_80_bytes() {
        // El vertex layout usa `INSTANCE_SIZE_BYTES` como `array_stride`;
        // shape y el stop final caben exacto en los 80 bytes.
        assert_eq!(INSTANCE_SIZE_BYTES, 80);
        let instance = RectInstance {
            pos_size: [0.0; 4],
            color: [0.0; 4],
            border_color: [0.0; 4],
            gradient_color: [0.0; 4],
            shape: [0; 4],
        };
        assert_eq!(instance.to_bytes().len(), INSTANCE_SIZE_BYTES);
        assert_eq!(64 + 4 * 4, INSTANCE_SIZE_BYTES, "stop final en 64..80");
    }

    #[test]
    fn layer_instance_is_192_bytes_and_offsets_match_the_shader() {
        assert_eq!(LAYER_INSTANCE_SIZE_BYTES, 192);
        let instance = LayerInstance {
            pos_size: [10.0, 20.0, 30.0, 40.0],
            opacity: 0.5,
            uv_scale: [0.25, 0.75],
            transform_col0: [0.0, 1.0],
            transform_col1: [-1.0, 0.0],
            translation: [5.0, 6.0],
            color_matrix: None,
            homography: None,
        };
        let bytes = instance.to_bytes();
        assert_eq!(bytes.len(), LAYER_INSTANCE_SIZE_BYTES);
        let read = |offset: usize| {
            let mut chunk = [0u8; 4];
            chunk.copy_from_slice(&bytes[offset..offset + 4]);
            f32::from_ne_bytes(chunk)
        };
        for (index, expected) in instance.pos_size.iter().copied().enumerate() {
            assert_eq!(read(index * 4), expected, "pos_size #{index}");
        }
        assert_eq!(read(16), 0.5);
        assert_eq!(read(20), 0.0, "hueco 20..24 a cero");
        assert_eq!(read(24), 0.25);
        assert_eq!(read(28), 0.75);
        assert_eq!(read(32), 0.0);
        assert_eq!(read(36), 1.0);
        assert_eq!(read(40), -1.0);
        assert_eq!(read(44), 0.0);
        assert_eq!(read(48), 5.0);
        assert_eq!(read(52), 6.0);
        assert_eq!(read(56), 0.0, "padding final");
        assert_eq!(read(60), 0.0, "padding final");
        assert_eq!(read(144), 0.0, "sin matriz: flag a cero");
        assert_eq!(read(184), 0.0, "sin homografía: flag is_3d a cero");
        assert_eq!(read(188), 0.0, "padding final");
    }

    #[test]
    fn layer_instance_serializes_homography_rows_and_is_3d_flag() {
        let homography = [
            1.0, 2.0, 3.0, //
            4.0, 5.0, 6.0, //
            7.0, 8.0, 9.0,
        ];
        let instance = LayerInstance {
            pos_size: [0.0; 4],
            opacity: 1.0,
            uv_scale: [1.0; 2],
            transform_col0: [1.0, 0.0],
            transform_col1: [0.0, 1.0],
            translation: [0.0; 2],
            color_matrix: None,
            homography: Some(homography),
        };
        let bytes = instance.to_bytes();
        let read = |offset: usize| {
            let mut chunk = [0u8; 4];
            chunk.copy_from_slice(&bytes[offset..offset + 4]);
            f32::from_ne_bytes(chunk)
        };
        assert_eq!(read(184), 1.0, "flag is_3d activo");
        for row in 0..3 {
            for col in 0..3 {
                let offset = 148 + row * 12 + col * 4;
                assert_eq!(
                    read(offset),
                    homography[row * 3 + col],
                    "row {row} col {col}"
                );
            }
        }
    }

    #[test]
    fn layer_instance_homography_maps_texture_px_to_scene_px() {
        // H lógica: x' = 2x + 10, y' = 3y + 20, w = 1.
        let homography = [2.0, 0.0, 10.0, 0.0, 3.0, 20.0, 0.0, 0.0, 1.0];
        let physical = layer_instance_homography(homography, [100.0, 50.0], 2.0);
        assert_eq!(physical[0], 2.0);
        assert_eq!(physical[1], 0.0);
        assert_eq!(physical[2], 220.0);
        assert_eq!(physical[3], 0.0);
        assert_eq!(physical[4], 3.0);
        assert_eq!(physical[5], 190.0);
        assert_eq!(physical[6], 0.0);
        assert_eq!(physical[7], 0.0);
        assert_eq!(physical[8], 1.0);

        // w con perspectiva: la fila W se divide por dpi.
        let perspective = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.001, 0.0, 1.0];
        let physical = layer_instance_homography(perspective, [0.0, 0.0], 2.0);
        assert!((physical[6] - 0.0005).abs() < 1.0e-9);
        assert_eq!(physical[8], 1.0);
    }

    #[test]
    fn layer_instance_serializes_color_matrix_by_columns() {
        // Matriz 4×5 por filas: fila i = [ri, gi, bi, ai, oi].
        let mut matrix = [0.0f32; 20];
        for (index, value) in matrix.iter_mut().enumerate() {
            *value = index as f32;
        }
        let instance = LayerInstance {
            pos_size: [0.0; 4],
            opacity: 1.0,
            uv_scale: [1.0; 2],
            transform_col0: [1.0, 0.0],
            transform_col1: [0.0, 1.0],
            translation: [0.0; 2],
            color_matrix: Some(matrix),
            homography: None,
        };
        let bytes = instance.to_bytes();
        let read = |offset: usize| {
            let mut chunk = [0u8; 4];
            chunk.copy_from_slice(&bytes[offset..offset + 4]);
            f32::from_ne_bytes(chunk)
        };
        assert_eq!(read(144), 1.0, "flag de matriz activa");
        // Columnas: col c = [m[0*5+c], m[1*5+c], m[2*5+c], m[3*5+c]].
        for col in 0..5 {
            for row in 0..4 {
                let offset = 64 + (col * 4 + row) * 4;
                assert_eq!(read(offset), matrix[row * 5 + col], "col {col} row {row}");
            }
        }
    }

    #[test]
    fn rounded_layer_dim_aligns_up_and_never_returns_zero() {
        assert_eq!(rounded_layer_dim(0), LAYER_TARGET_ALIGN);
        assert_eq!(rounded_layer_dim(1), LAYER_TARGET_ALIGN);
        assert_eq!(rounded_layer_dim(LAYER_TARGET_ALIGN), LAYER_TARGET_ALIGN);
        assert_eq!(
            rounded_layer_dim(LAYER_TARGET_ALIGN + 1),
            LAYER_TARGET_ALIGN * 2
        );
    }

    #[test]
    fn layer_region_no_clampa_capas_de_transform_y_limita_a_max_texture() {
        // Una capa con transform vive en su espacio local: sus bounds pueden
        // salir del framebuffer y NO deben recortarse (se perderían las
        // esquinas que la matriz lleva a pantalla).
        assert_eq!(
            layer_region([90.0, 10.0, 100.0, 40.0], 1.0, false, [100, 100], 8192),
            Some([90.0, 10.0, 100.0, 40.0])
        );
        // Una capa sin transform sí se recorta al framebuffer.
        assert_eq!(
            layer_region([90.0, 10.0, 100.0, 40.0], 1.0, true, [100, 100], 8192),
            Some([90.0, 10.0, 10.0, 40.0])
        );
        // Redondeo hacia fuera en píxeles físicos.
        assert_eq!(
            layer_region([0.25, 0.25, 10.0, 10.0], 2.0, false, [100, 100], 8192),
            Some([0.0, 0.0, 21.0, 21.0])
        );
        // Exceso de `max_texture_dimension_2d`: la capa no se puede asignar.
        assert_eq!(
            layer_region([0.0, 0.0, 9000.0, 10.0], 1.0, false, [100, 100], 8192),
            None
        );
        // Bounds degenerados o no finitos: no hay región.
        assert_eq!(
            layer_region([0.0, 0.0, 0.0, 10.0], 1.0, false, [100, 100], 8192),
            None
        );
        assert_eq!(
            layer_region([f32::NAN, 0.0, 10.0, 10.0], 1.0, false, [100, 100], 8192),
            None
        );
    }

    #[test]
    fn lru_eviction_indices_evict_oldest_until_under_budget() {
        // 3 entradas de 10 B, tope 20: debe salir la más antigua (frame 1).
        let entries = [(10u64, 1u64), (10, 3), (10, 2)];
        assert_eq!(lru_eviction_indices(&entries, 20), vec![0]);
        // Tope 0: todas, de más antigua a más reciente.
        assert_eq!(lru_eviction_indices(&entries, 0), vec![0, 2, 1]);
        // Bajo el tope no se desaloja nada.
        assert!(lru_eviction_indices(&entries, 100).is_empty());
    }

    #[test]
    fn gaussian_kernel_is_normalized() {
        for sigma in [0.5f32, 1.0, 3.0, 8.0, 20.0] {
            let radius = (3.0 * sigma).ceil() as u32;
            let weights = gaussian_weights(sigma, radius);
            let total = weights[0] + 2.0 * weights[1..].iter().sum::<f32>();
            assert!((total - 1.0).abs() < 1.0e-5, "sigma {sigma}: suma {total}");
        }
    }

    #[test]
    fn blur_pairs_reconstruct_the_normalized_kernel() {
        for sigma in [0.5f32, 1.0, 3.0, 8.0, 20.0] {
            let pairs = gaussian_blur_pairs(sigma);
            assert!(!pairs.is_empty());
            assert!(pairs.len() <= MAX_BLUR_PAIRS, "sigma {sigma}");
            // Cada par se muestrea en ±offset: el peso efectivo es 2·w.
            let total: f32 = pairs.iter().map(|pair| 2.0 * pair[1]).sum();
            assert!((total - 1.0).abs() < 1.0e-5, "sigma {sigma}: pares {total}");
            // La distancia del par crece monotónicamente desde el centro.
            assert_eq!(pairs[0][0], 0.0);
            for window in pairs.windows(2) {
                assert!(window[1][0] > window[0][0]);
            }
        }
    }

    #[test]
    fn blur_uniform_serializes_sigma_uv_scale_pair_count_and_pairs() {
        let pairs = gaussian_blur_pairs(2.0);
        let bytes = blur_uniform_bytes([0.25, 0.0], 2.0, [0.5, 0.75], &pairs);
        assert_eq!(bytes.len(), BLUR_UNIFORM_SIZE_BYTES);
        let read = |offset: usize| {
            let mut chunk = [0u8; 4];
            chunk.copy_from_slice(&bytes[offset..offset + 4]);
            f32::from_ne_bytes(chunk)
        };
        assert_eq!(read(0), 0.25);
        assert_eq!(read(4), 0.0);
        assert_eq!(read(8), 2.0);
        let count = u32::from_ne_bytes(bytes[12..16].try_into().unwrap());
        assert_eq!(count as usize, pairs.len());
        assert_eq!(read(16), 0.5);
        assert_eq!(read(20), 0.75);
        for (index, pair) in pairs.iter().enumerate() {
            let offset = 32 + index * 16;
            assert_eq!(read(offset), pair[0]);
            assert_eq!(read(offset + 4), pair[1]);
        }
    }

    #[test]
    fn drop_shadow_uniform_serializes_color_uv_scale_and_local_size() {
        let bytes = drop_shadow_uniform_bytes([0.1, 0.2, 0.3, 0.4], [0.5, 0.75], [320.0, 240.0]);
        assert_eq!(bytes.len(), DROP_SHADOW_UNIFORM_SIZE_BYTES);
        let read = |offset: usize| {
            let mut chunk = [0u8; 4];
            chunk.copy_from_slice(&bytes[offset..offset + 4]);
            f32::from_ne_bytes(chunk)
        };
        assert_eq!(read(0), 0.1);
        assert_eq!(read(4), 0.2);
        assert_eq!(read(8), 0.3);
        assert_eq!(read(12), 0.4);
        assert_eq!(read(16), 0.5);
        assert_eq!(read(20), 0.75);
        assert_eq!(read(24), 320.0);
        assert_eq!(read(28), 240.0);
    }

    #[test]
    fn clip_data_bytes_encodes_local_shape_for_drop_shadow_mask() {
        // La máscara de `drop-shadow` evalúa la MISMA forma local que el
        // compositor: origen restado y escala por DPI.
        let bytes = clip_data_bytes(
            Some(&ClipShape::Circle {
                center: [110.0, 120.0],
                radius: 20.0,
            }),
            2.0,
            [100.0, 100.0],
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[0..4].try_into().unwrap()),
            CLIP_KIND_CIRCLE
        );
        let read = |offset: usize| {
            let mut chunk = [0u8; 4];
            chunk.copy_from_slice(&bytes[offset..offset + 4]);
            f32::from_ne_bytes(chunk)
        };
        assert_eq!(read(32), 120.0);
        assert_eq!(read(36), 140.0);
        assert_eq!(read(40), 40.0);
        // Sin forma el shader deja cobertura 1 (kind = 0).
        let empty = clip_data_bytes(None, 2.0, [100.0, 100.0]);
        assert_eq!(
            u32::from_ne_bytes(empty[0..4].try_into().unwrap()),
            CLIP_KIND_NONE
        );
    }

    #[test]
    fn blur_wgsl_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(BLUR_WGSL).expect("blur.wgsl parsea");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("blur.wgsl pasa la validación de naga");
    }

    #[test]
    fn layer_wgsl_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(LAYER_WGSL).expect("layer.wgsl parsea");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("layer.wgsl pasa la validación de naga");
    }

    #[test]
    fn drop_shadow_wgsl_parses_and_validates() {
        let module =
            naga::front::wgsl::parse_str(DROP_SHADOW_WGSL).expect("drop_shadow.wgsl parsea");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("drop_shadow.wgsl pasa la validación de naga");
    }

    #[test]
    fn color_matrix_wgsl_parses_and_validates() {
        let module =
            naga::front::wgsl::parse_str(COLOR_MATRIX_WGSL).expect("color_matrix.wgsl parsea");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("color_matrix.wgsl pasa la validación de naga");
    }

    #[test]
    fn drop_shadow_compose_wgsl_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(DROP_SHADOW_COMPOSE_WGSL)
            .expect("drop_shadow_compose.wgsl parsea");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("drop_shadow_compose.wgsl pasa la validación de naga");
    }

    #[test]
    fn shadow_wgsl_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(SHADOW_WGSL).expect("shadow.wgsl parsea");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("shadow.wgsl pasa la validación de naga");
    }

    #[test]
    fn rects_wgsl_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(RECTS_WGSL).expect("rects.wgsl parsea");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("rects.wgsl pasa la validación de naga");
    }

    #[test]
    fn text_wgsl_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(TEXT_WGSL).expect("text.wgsl parsea");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("text.wgsl pasa la validación de naga");
    }

    /// Línea de prueba de `(0, 0)` a `(50, 50)` con grosor y color dados.
    fn line(width: f32) -> CanvasLine {
        CanvasLine {
            x1: 0.0,
            y1: 0.0,
            x2: 50.0,
            y2: 50.0,
            width,
            color: [1.0, 0.5, 0.25, 1.0],
        }
    }

    /// Buffer de canvas con las dimensiones y líneas dadas.
    fn buffer(width: f32, height: f32, lines: Vec<CanvasLine>) -> CanvasBuffer {
        CanvasBuffer {
            width,
            height,
            lines,
        }
    }

    #[test]
    fn mapea_buffer_a_rect_y_luego_a_px_fisicos() {
        // Buffer 100×50 → rect lógico [10, 20, 200, 100] (escala 2 en ambos
        // ejes) → scale factor 2 (Retina).
        let buffer = buffer(100.0, 50.0, Vec::new());
        let instance = LineInstance::new(&line(2.0), &buffer, [10.0, 20.0, 200.0, 100.0], 2.0)
            .expect("línea pintable");

        // x: rect.x + x·(200/100) = 10 + x·2, luego ·2 px físicos.
        assert_eq!(instance.p1, [20.0, 40.0]);
        assert_eq!(instance.p2, [(10.0 + 100.0) * 2.0, (20.0 + 100.0) * 2.0]);
        // Ancho: 2 · escala X (2) = 4 lógicos → 8 px físicos.
        assert_eq!(instance.width, 8.0);
        assert_eq!(instance.color, [1.0, 0.5, 0.25, 1.0]);
    }

    #[test]
    fn buffer_degenerado_no_empaqueta() {
        let buffer = buffer(0.0, 0.0, Vec::new());
        assert!(LineInstance::new(&line(1.0), &buffer, [0.0, 0.0, 10.0, 10.0], 1.0).is_none());
    }

    #[test]
    fn ancho_nulo_o_negativo_no_empaqueta() {
        let buffer = buffer(100.0, 50.0, Vec::new());
        let rect = [0.0, 0.0, 100.0, 50.0];
        assert!(LineInstance::new(&line(0.0), &buffer, rect, 1.0).is_none());
        assert!(LineInstance::new(&line(-1.0), &buffer, rect, 1.0).is_none());
    }

    #[test]
    fn coordenadas_no_finitas_no_empaquetan() {
        let buffer = buffer(100.0, 50.0, Vec::new());
        let rect = [0.0, 0.0, 100.0, 50.0];
        let mut nan_line = line(1.0);
        nan_line.x2 = f32::NAN;
        assert!(LineInstance::new(&nan_line, &buffer, rect, 1.0).is_none());

        let mut inf_color = line(1.0);
        inf_color.color[3] = f32::INFINITY;
        assert!(LineInstance::new(&inf_color, &buffer, rect, 1.0).is_none());
    }

    #[test]
    fn instancia_se_serializa_en_36_bytes_en_el_orden_del_shader() {
        let buffer = buffer(100.0, 50.0, Vec::new());
        let instance = LineInstance::new(&line(1.0), &buffer, [0.0, 0.0, 100.0, 50.0], 1.0)
            .expect("línea pintable");
        let bytes = instance.to_bytes();
        assert_eq!(bytes.len(), LINE_INSTANCE_SIZE_BYTES);
        // Los 5 primeros f32 (p1, p2, ancho) y los 4 del color, en orden.
        let values = [
            instance.p1[0],
            instance.p1[1],
            instance.p2[0],
            instance.p2[1],
            instance.width,
            instance.color[0],
            instance.color[1],
            instance.color[2],
            instance.color[3],
        ];
        for (index, expected) in values.iter().enumerate() {
            let start = index * 4;
            let mut chunk = [0u8; 4];
            chunk.copy_from_slice(&bytes[start..start + 4]);
            assert_eq!(f32::from_ne_bytes(chunk), *expected, "f32 #{index}");
        }
    }

    // ---- F14a: decisión pura de re-configuración por orientación/extent --
    // La rotación del display NO se consulta a wgpu (30.0.1 no expone
    // transform — doc del módulo): la defensa del renderer es pura
    // aritmética de extents y reparación de presentación, verificable sin
    // GPU (misma política que el resto del módulo: el pipeline se valida
    // visualmente en `demo5`).

    /// Caps de prueba: exactamente las listas dadas (orden = preferencia
    /// del driver, como las reporta `Surface::get_capabilities`).
    fn caps_of(
        formats: &[TextureFormat],
        present_modes: &[PresentMode],
        alpha_modes: &[CompositeAlphaMode],
    ) -> SurfaceCapabilities {
        SurfaceCapabilities {
            formats: formats.to_vec(),
            format_capabilities: Vec::new(),
            present_modes: present_modes.to_vec(),
            alpha_modes: alpha_modes.to_vec(),
            usages: TextureUsages::RENDER_ATTACHMENT,
        }
    }

    /// Config de prueba con los campos de presentación dados.
    fn config_of(
        format: TextureFormat,
        present_mode: PresentMode,
        alpha_mode: CompositeAlphaMode,
    ) -> SurfaceConfiguration {
        SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: SurfaceColorSpace::Srgb,
            width: 100,
            height: 100,
            present_mode,
            alpha_mode,
            desired_maximum_frame_latency: 2,
            view_formats: vec![],
        }
    }

    #[test]
    fn valid_extent_filtra_solo_el_cero() {
        assert_eq!(valid_extent(1, 1), Some((1, 1)));
        assert_eq!(valid_extent(0, 100), None);
        assert_eq!(valid_extent(100, 0), None);
        assert_eq!(valid_extent(0, 0), None);
    }

    #[test]
    fn adopta_extent_solo_si_es_valido_y_distinto() {
        // Igual al configurado: nada que hacer (no re-configurar es la
        // señal — `configure` espera GPU idle).
        assert_eq!(adopt_extent(800, 600, 800, 600), None);
        // Rotación (el extent del display swappea): adoptar.
        assert_eq!(adopt_extent(1080, 2400, 2400, 1080), Some((2400, 1080)));
        // Resize normal: adoptar.
        assert_eq!(adopt_extent(800, 600, 1024, 768), Some((1024, 768)));
        // Vivo degenerado (minimizado / transición): NO tocar la config.
        assert_eq!(adopt_extent(800, 600, 0, 0), None);
        assert_eq!(adopt_extent(800, 600, 1080, 0), None);
        assert_eq!(adopt_extent(800, 600, 0, 600), None);
        // Config degenerada + vivo válido: corregir la config.
        assert_eq!(adopt_extent(0, 600, 800, 600), Some((800, 600)));
    }

    #[test]
    fn presentacion_soportada_no_se_repara() {
        let caps = caps_of(
            &[TextureFormat::Bgra8UnormSrgb],
            &[PresentMode::Fifo],
            &[CompositeAlphaMode::Auto],
        );
        let mut config = config_of(
            TextureFormat::Bgra8UnormSrgb,
            PresentMode::Fifo,
            CompositeAlphaMode::Auto,
        );
        assert!(!refresh_presentation(&mut config, &caps));
        // Intacto: el fn no toca ni width/height ni nada ajeno a los tres
        // campos de presentación.
        assert_eq!(config.format, TextureFormat::Bgra8UnormSrgb);
        assert_eq!(config.present_mode, PresentMode::Fifo);
        assert_eq!(config.alpha_mode, CompositeAlphaMode::Auto);
        assert_eq!((config.width, config.height), (100, 100));
    }

    #[test]
    fn presentacion_caida_del_display_se_repara_al_primero_soportado() {
        // Tras una rotación el display ya no soporta lo configurado:
        // repara AL PRIMERO de las caps (el preferido del driver).
        let caps = caps_of(
            &[TextureFormat::Rgba8UnormSrgb, TextureFormat::Bgra8UnormSrgb],
            &[PresentMode::Fifo, PresentMode::Mailbox],
            &[CompositeAlphaMode::Opaque],
        );
        let mut config = config_of(
            TextureFormat::Bgra8Unorm,
            PresentMode::Immediate,
            CompositeAlphaMode::Inherit,
        );
        assert!(refresh_presentation(&mut config, &caps));
        assert_eq!(config.format, TextureFormat::Rgba8UnormSrgb);
        assert_eq!(config.present_mode, PresentMode::Fifo);
        assert_eq!(config.alpha_mode, CompositeAlphaMode::Opaque);
        // Segunda pasada: ya soportado, no fuerza otra re-configuración.
        assert!(!refresh_presentation(&mut config, &caps));
    }

    #[test]
    fn caps_sin_opciones_no_reparan_nada() {
        // Superficie incompatible con el adapter (listas vacías): no hay
        // con qué reparar, la config queda intacta y NO se re-configura.
        let caps = SurfaceCapabilities {
            formats: Vec::new(),
            format_capabilities: Vec::new(),
            present_modes: Vec::new(),
            alpha_modes: Vec::new(),
            usages: TextureUsages::RENDER_ATTACHMENT,
        };
        let mut config = config_of(
            TextureFormat::Bgra8Unorm,
            PresentMode::Immediate,
            CompositeAlphaMode::Inherit,
        );
        assert!(!refresh_presentation(&mut config, &caps));
        assert_eq!(config.format, TextureFormat::Bgra8Unorm);
        assert_eq!(config.present_mode, PresentMode::Immediate);
    }

    // ---- Rebuild de pipelines por cambio de formato -----------------------
    // Decisión PURA (`pipeline_rebuild_needed`): la validación de wgpu exige
    // coincidencia entre el `ColorTargetState.format` de los pipelines y el
    // formato del attachment. Verifiable sin GPU (misma política del módulo).

    #[test]
    fn rebuild_solo_cuando_el_formato_difiere() {
        // Formatos distintos (el caso real: `refresh_presentation` reparó el
        // formato tras una rotación del display): reconstruir.
        assert!(pipeline_rebuild_needed(
            TextureFormat::Bgra8UnormSrgb,
            TextureFormat::Rgba8UnormSrgb,
        ));
        assert!(pipeline_rebuild_needed(
            TextureFormat::Bgra8Unorm,
            TextureFormat::Bgra8UnormSrgb,
        ));
        // Formato idéntico (resize/rotación SIN reparación de formato): NO
        // reconstruir — re-crear los 4 pipelines en cada resize sería puro
        // costo de compilación de shaders.
        assert!(!pipeline_rebuild_needed(
            TextureFormat::Bgra8UnormSrgb,
            TextureFormat::Bgra8UnormSrgb,
        ));
        // Simetría: la comparación no distingue viejo/nuevo.
        assert_eq!(
            pipeline_rebuild_needed(TextureFormat::Rgba16Float, TextureFormat::Bgra8Unorm),
            pipeline_rebuild_needed(TextureFormat::Bgra8Unorm, TextureFormat::Rgba16Float),
        );
    }

    #[test]
    fn suboptimal_solo_reconfigura_si_el_extent_cambio() {
        // `Suboptimal` sin cambio de extent (nada que reparar): NO
        // re-configurar — `configure` espera GPU idle sin beneficio.
        assert!(!suboptimal_needs_reconfigure(false));
        // `Suboptimal` con extent adoptado (rotación/resize no notificado):
        // re-configurar para que el próximo frame salga con el aspecto vivo.
        assert!(suboptimal_needs_reconfigure(true));
    }

    // ---- Política del atlas (pura, sin GPU) ------------------------------
    // El CALLER de `GlyphAtlas::insert` decide qué hacer con `NeedsGrow`:
    // crecer, resetear una vez al tocar el techo o rendirse. Es lógica pura y
    // se verifica aquí; el atlas en sí (clear/stats) se testea en
    // `crate::glyph_atlas`.

    #[test]
    fn presion_de_atlas_crece_bajo_el_techo() {
        assert_eq!(atlas_pressure(1, 2, 0), AtlasPressure::Grow(2));
        assert_eq!(atlas_pressure(4, 8, 0), AtlasPressure::Grow(8));
        // Aunque ya se haya reseteado en la pasada, crecer sigue permitido.
        assert_eq!(atlas_pressure(16, 32, 1), AtlasPressure::Grow(32));
    }

    #[test]
    fn presion_de_atlas_resetea_una_vez_y_luego_se_rinde() {
        // Techo (sugerido == actual): primer choque → vaciar y repoblar.
        assert_eq!(
            atlas_pressure(ATLAS_MAX_LAYERS, ATLAS_MAX_LAYERS, 0),
            AtlasPressure::Reset
        );
        // Segundo choque en la MISMA pasada → glifo vacío (sin thrash).
        assert_eq!(
            atlas_pressure(ATLAS_MAX_LAYERS, ATLAS_MAX_LAYERS, 1),
            AtlasPressure::GiveUp
        );
    }

    // ---- Resets del atlas: re-sincronización y re-emisión (puro, sin GPU) --

    fn test_glyph_key(glyph_id: u32) -> GlyphKey {
        GlyphKey {
            font_key: 77,
            font_index: 0,
            glyph_id,
            ppem: 32,
            coords_hash: 0,
        }
    }

    fn insert_test_color(atlas: &mut GlyphAtlas, glyph_id: u32) -> Inserted {
        atlas.insert_kind(test_glyph_key(glyph_id), GlyphKind::Color, 500, 500, 0, 0)
    }

    /// Variante pequeña: dos caben holgados en una capa (no fuerza crecer).
    fn insert_test_color_small(atlas: &mut GlyphAtlas, glyph_id: u32) -> Inserted {
        atlas.insert_kind(test_glyph_key(glyph_id), GlyphKind::Color, 200, 200, 0, 0)
    }

    #[test]
    fn grow_tras_reset_re_sincroniza_con_las_capas_residentes_y_asigna() {
        let mut atlas = GlyphAtlas::new(1);
        // La textura GPU ya está en el techo (16); el packer también.
        let resident = COLOR_MAX_LAYERS;
        atlas.set_color_layer_count(resident);
        // Reset: el packer vuelve a COLOR_INITIAL_LAYERS pero la textura NO.
        atlas.clear_color();
        assert_eq!(atlas.color_layer_count(), 1, "packer tras el reset");

        // La capa 0 se llena y el siguiente glifo pide crecer a 2 (bucle sin
        // re-sincronizar, porque la textura residente ya tiene 16 capas).
        assert!(matches!(
            insert_test_color(&mut atlas, 1),
            Inserted::Created(_)
        ));
        let grow_to = match insert_test_color(&mut atlas, 2) {
            Inserted::NeedsGrow { grow_to_layers } => grow_to_layers,
            other => panic!("el segundo glifo pide crecer, fue {other:?}"),
        };
        assert_eq!(grow_to, 2);
        assert_eq!(
            grow_or_resync(resident, grow_to),
            Some(resident),
            "no hay que crear textura: re-sincronizar con la residente"
        );
        // Lo que hace `grow_color_atlas` en su no-op.
        atlas.set_color_layer_count(resident);
        // El reintento TERMINA y asigna (sin bucle infinito).
        assert!(matches!(
            insert_test_color(&mut atlas, 2),
            Inserted::Created(_)
        ));
    }

    fn instance_for(entry: &AtlasEntry) -> GlyphInstance {
        GlyphInstance::new(
            [
                entry.x as f32,
                entry.y as f32,
                entry.width as f32,
                entry.height as f32,
            ],
            entry.uv_rect(),
            entry.layer,
            [1.0; 4],
        )
    }

    #[test]
    fn reset_a_mitad_de_pasada_reemite_y_no_deja_uvs_de_antes_del_reset() {
        let mut atlas = GlyphAtlas::new(1);
        let mut out: Vec<GlyphInstance> = Vec::new();
        let mut passes = 0u32;

        pack_glyph_passes(&mut out, |out| {
            passes += 1;
            // Glifo A ya emitido en esta pasada.
            // Tras el reinicio de la 1ª pasada, la 2ª puede encontrar el
            // glifo ya re-insertado (`Existing`): ambos casos son válidos.
            let a = match insert_test_color_small(&mut atlas, 10) {
                Inserted::Created(entry) | Inserted::Existing(entry) => entry,
                other => panic!("A asigna, fue {other:?}"),
            };
            out.push(instance_for(&a));
            // Primera pasada: un reset a mitad descarta A y recicla su texel.
            if passes == 1 {
                atlas.clear_color();
            }
            // Tras el reinicio de la 1ª pasada, la 2ª puede encontrar el
            // glifo ya re-insertado (`Existing`): ambos casos son válidos.
            let b = match insert_test_color_small(&mut atlas, 11) {
                Inserted::Created(entry) | Inserted::Existing(entry) => entry,
                other => panic!("B asigna, fue {other:?}"),
            };
            out.push(instance_for(&b));
            passes == 1 // reset disparado: la pasada debe repetirse
        });

        assert_eq!(passes, 2, "un reset a mitad repite la pasada completa");
        assert_eq!(out.len(), 2, "una instancia por glifo, sin duplicados");
        // Cada instancia final referencia una entrada VIVA del atlas.
        let a_live = atlas
            .peek(&test_glyph_key(10))
            .expect("A viva tras el reinicio");
        let b_live = atlas
            .peek(&test_glyph_key(11))
            .expect("B viva tras el reinicio");
        assert_eq!(out[0].uv_rect, a_live.uv_rect());
        assert_eq!(out[0].layer_meta[0], a_live.layer);
        assert_eq!(out[1].uv_rect, b_live.uv_rect());
        assert_eq!(out[1].layer_meta[0], b_live.layer);
        // Sin reinicio, B reciclaría el rect de A y ambos quads pintarían lo
        // mismo: UVs distintas prueban que A se re-emitió con su entrada nueva.
        assert_ne!(out[0].uv_rect, out[1].uv_rect);
    }

    #[test]
    fn stats_reportan_capas_residentes_tras_clear_color() {
        let mut atlas = GlyphAtlas::new(1);
        let _ = atlas.insert_kind(test_glyph_key(1), GlyphKind::Color, 8, 8, 0, 0);
        atlas.clear_color();
        let logical = atlas.stats();
        assert_eq!(logical.color_layers, 1, "el packer es lógico");
        let resident = stats_with_resident_layers(logical, ATLAS_INITIAL_LAYERS, COLOR_MAX_LAYERS);
        assert_eq!(resident.color_layers, COLOR_MAX_LAYERS);
        let texels = u64::from(ATLAS_SIZE) * u64::from(ATLAS_SIZE);
        assert_eq!(
            resident.color_bytes,
            texels * 4 * u64::from(COLOR_MAX_LAYERS),
            "bytes de la textura residente, no del packer"
        );
    }

    #[test]
    fn bitmap_mayor_que_la_capa_cae_al_vacio_y_cuenta_el_descarte() {
        let mut atlas = GlyphAtlas::new(1);
        let empty = atlas.empty_entry();
        let inserted = atlas.insert_kind(test_glyph_key(1), GlyphKind::Mask, 600, 600, 0, 0);
        assert_eq!(inserted, Inserted::Existing(empty));
        assert_eq!(atlas.stats().oversized_drops, 1);
        assert_eq!(atlas.peek(&test_glyph_key(1)), None, "no se creó entrada");
    }

    #[test]
    fn upload_extent_se_recorta_al_rect_de_la_entrada() {
        // Caso normal: bitmap y entrada coinciden (mask y color).
        assert_eq!(clamped_upload_extent(20, 10, 20, 10, 1), Some((20, 10, 20)));
        assert_eq!(clamped_upload_extent(20, 10, 20, 10, 4), Some((20, 10, 80)));
        // Defensa: bitmap 600×600 contra una entrada de capa completa (510²).
        // El extent nunca supera la entrada, así que no escribe fuera de capa.
        assert_eq!(
            clamped_upload_extent(510, 510, 600, 600, 1),
            Some((510, 510, 510))
        );
        assert_eq!(
            clamped_upload_extent(510, 510, 600, 600, 4),
            Some((510, 510, 2040))
        );
        // Degenerados: no se sube nada.
        assert_eq!(clamped_upload_extent(0, 10, 20, 10, 1), None);
        assert_eq!(clamped_upload_extent(20, 10, 0, 10, 1), None);
        assert_eq!(clamped_upload_extent(20, 0, 20, 10, 1), None);
    }

    // ---- Flag de error de device (puro, sin GPU) -------------------------

    #[test]
    fn flag_de_error_de_device_arranca_limpio_y_latchea() {
        let flag = new_device_error_flag();
        assert!(!device_error_latched(&flag), "sin error al arrancar");
        flag.store(true, Ordering::SeqCst);
        assert!(
            device_error_latched(&flag),
            "el getter observa el latch del handler"
        );
        // Es un latch: no se des-latchea solo.
        assert!(device_error_latched(&flag));
    }
}
