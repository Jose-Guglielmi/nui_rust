//! Escena de primitivas 2D para el pipeline de render.
//!
//! [`Scene`] es la lista de primitivas que el [`Renderer`](crate::Renderer)
//! pinta en un frame, **ordenada por inserción**: el orden del `Vec` ES el
//! orden de dibujo, así que el z-order es implícito (lo último queda arriba).
//! La Fase 2 la llena cada frame el árbol de UI
//! ([`crate::tree::WidgetTree::build_scene`]).
//!
//! # Z-order rect/texto (Fase 3)
//!
//! Desde la Fase 3 la escena intercala rects y glifos preservando el orden de
//! emisión del árbol: [`Scene::push_rect`] y [`Scene::push_text_spans`]
//! registran SPANS ([`SceneSpan`], tramos contiguos del mismo tipo) que
//! apuntan a CUATRO listas (rects, spans de texto, texturas F12 y canvases
//! F13).
//! El renderer los dibuja con
//! un draw call POR SPAN dentro del MISMO render pass (`draw` con rango de
//! instancias): el z-order es el exacto del árbol — un label sobre su card y
//! bajo la card siguiente — a costa de 1 draw call por tramo (en UI real hay
//! pocos tramos: los contenedores agrupan naturalmente).
//!
//! # Clip por tramo (Fase 4: scroll)
//!
//! Cada [`SceneSpan`] lleva un rect de clip opcional ([`ClipRect`], px
//! LÓGICOS; `None` = sin clip): es la ventana del contenedor scrolleable más
//! restrictivo que lo emite (intersección de todos los ancestros
//! scrolleables, ver [`intersect_clips`]). El clip vive en la ESCENA, no en
//! las instancias: las posiciones ya empaquetadas NO cambian; el renderer
//! convierte el clip a px FÍSICOS y lo aplica con `RenderPass::set_scissor_rect`
//! por tramo (ver [`span_scissor`]). Dos tramos contiguos del mismo tipo solo
//! se fusionan si además comparten clip (distinto clip = distinto scissor).
//!
//! # Texturas (F12)
//!
//! [`Scene::push_texture`] añade quads con textura ([`TextureId`], el
//! registro y la subida de píxeles a la GPU viven en el renderer) a la
//! MISMA secuencia de spans: los tramos [`SceneSpan::Texture`] se intercalan
//! con rects y texto con el mismo contrato de clip/scissor ([`span_scissor`])
//! y de fusión, así que el z-order intercalado rect/texto/textura es el
//! exacto de la emisión del árbol. La escena SOLO referencia el handle y el
//! rect destino (UV `0..=1` cubre todo el quad); el empaquetado del quad y
//! la subida de píxeles son del renderer, igual que con los glifos.
//!
//! # Canvases (F13)
//!
//! [`Scene::push_canvas`] añade quads pintados desde un canvas offscreen
//! ([`CanvasHandle`], el buffer y el escalado de sus líneas al rect viven en
//! el renderer) a la MISMA secuencia de spans: los tramos
//! [`SceneSpan::Canvas`] se intercalan con rects, texto y texturas con el
//! mismo contrato de clip/scissor ([`span_scissor`]) y de fusión, así que el
//! z-order intercalado rect/texto/textura/canvas es el exacto de la emisión
//! del árbol. La escena SOLO referencia el handle y el rect destino; la
//! generación del contenido y el escalado son del renderer, igual que con
//! los glifos y las texturas.
//!
//! Convenciones de espacio:
//! * Todo lo que entra en [`Rect`]/[`SceneTextSpan`] está en **píxeles
//!   LÓGICOS**, con origen en la esquina superior izquierda (y crece hacia
//!   abajo), la misma convención de `LogicalPosition`/`LogicalSize` de winit.
//! * La conversión lógico→físico ocurre al **empaquetar** (en el momento del
//!   render, con el `scale_factor` actual del renderer), no al construir la
//!   escena: así un cambio de DPI no invalida la escena, solo el empaquetado.
//!   Para el texto esto incluye la elección del tamaño de raster
//!   (`ppem = round(font_size · scale)`) y la posición de los quads de glifo.
//! * Los colores están en **sRGB** `0.0..=1.0` (lo que sale de un hex con
//!   [`crate::color::srgb_rgba_from_hex`]); la conversión a lineal
//!   premultiplicado es parte del empaquetado (ver [`RectInstance`] y
//!   [`GlyphInstance`]).
//!
//! Los tests de este módulo cubren toda la lógica pura del pipeline
//! (empaquetado, z-order, color, capacidad, clamp del radio); la GPU no se
//! testea aquí.

use crate::canvas::CanvasHandle;
use crate::color::srgb_to_linear;
use crate::text::ResolvedFont;
use crate::texture::TextureId;

/// Capacidad inicial del buffer de instancias en la GPU (256 rects ≈ 12 KiB).
///
/// Evita re-alocar el buffer en apps pequeñas; al superarse, el renderer
/// re-aloca siguiendo [`grown_capacity`].
pub const MIN_INSTANCE_CAPACITY: usize = 256;

/// Tamaño en bytes de una instancia empaquetada: 80.
///
/// Es el `array_stride` del vertex buffer de instancias y el tamaño del
/// serializado que produce [`RectInstance::to_bytes`]: 4 × `vec4<f32>`
/// (pos_size, color, border_color, gradient_color) + 1 × `vec4<u32>` (shape),
/// todos alineados a 16 bytes en WGSL.
pub const INSTANCE_SIZE_BYTES: usize = 80;

/// Tamaño en bytes de una instancia de SOMBRA empaquetada: 64.
///
/// Mismo `array_stride` que los rects: 3 × `vec4<f32>` (`pos_size`, `shape`,
/// `color`) + 1 × `vec4<u32>` (`params`), todos alineados a 16 bytes en WGSL.
pub const SHADOW_INSTANCE_SIZE_BYTES: usize = 64;

/// Sombra CSS (`box-shadow`) de un nodo, en px **lógicos**.
///
/// `offset` es el desplazamiento `[x, y]`, `blur` el radio de desenfoque CSS
/// (sigma gaussiana = `blur / 2`), `spread` la expansión del rect (puede ser
/// negativa) y `color` un RGBA sRGB no premultiplicado. `inset` elige la
/// variante interior.
///
/// Varias sombras se guardan en orden CSS: la PRIMERA de la lista se pinta
/// ARRIBA. La emisión invierte la lista para que la última del `Vec` quede
/// debajo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    /// Desplazamiento `[x, y]` en px lógicos.
    pub offset: [f32; 2],
    /// Radio de desenfoque CSS (>= 0). Sigma = `blur / 2`.
    pub blur: f32,
    /// Expansión del rect (puede ser negativa).
    pub spread: f32,
    /// Color RGBA **sRGB** `0.0..=1.0`.
    pub color: [f32; 4],
    /// `true` = sombra interior (`inset`).
    pub inset: bool,
}

impl BoxShadow {
    /// Construye una sombra exterior.
    #[must_use]
    pub fn new(offset: [f32; 2], blur: f32, spread: f32, color: [f32; 4]) -> Self {
        Self {
            offset,
            blur,
            spread,
            color,
            inset: false,
        }
    }

    /// Marca la sombra como interior.
    #[must_use]
    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }

    /// Sanea longitudes no finitas (→ 0), `blur` negativo (→ 0), `spread`
    /// negativo permitido y componentes de color no finitos (→ 0).
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            offset: self.offset.map(finite_or_zero),
            blur: finite_or_zero(self.blur).max(0.0),
            spread: finite_or_zero(self.spread),
            color: finite_rgba(self.color),
            inset: self.inset,
        }
    }
}

/// Primitiva de sombra ya resuelta para la escena: la caja del nodo (px
/// lógicos), su radio efectivo y el [`BoxShadow`] a pintar.
///
/// La emisión del árbol crea una por sombra y la empuja con
/// [`Scene::push_shadow`]. El empaquetado a GPU (`pack`) aplica spread,
/// offset, blur (sigma) y escala DPI, igual que [`Rect::pack`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneShadow {
    /// Caja del nodo `[x, y, ancho, alto]` en px lógicos.
    pub rect: [f32; 4],
    /// Radio efectivo de la caja, px lógicos.
    pub corner_radius: f32,
    /// Grosores del borde `[left, top, right, bottom]` (solo inset: define
    /// la caja interior que recorta la sombra por debajo del borde).
    pub border_widths: [f32; 4],
    /// Sombra CSS a pintar.
    pub shadow: BoxShadow,
}

impl SceneShadow {
    /// Construye la primitiva desde la caja, su radio, los bordes y la sombra.
    #[must_use]
    pub fn new(
        rect: [f32; 4],
        corner_radius: f32,
        border_widths: [f32; 4],
        shadow: BoxShadow,
    ) -> Self {
        Self {
            rect,
            corner_radius,
            border_widths,
            shadow,
        }
    }

    /// Sigma gaussiana física/lógica (CSS: `blur / 2`).
    #[must_use]
    pub fn sigma(&self) -> f32 {
        self.shadow.blur.max(0.0) / 2.0
    }

    /// Caja interior (padding box) que recorta una sombra inset: el rect del
    /// nodo reducido por sus grosores de borde. Con borde 0 coincide con la
    /// caja del nodo.
    #[must_use]
    pub fn padding_box(&self) -> [f32; 4] {
        let widths = self.border_widths.map(|width| {
            if width.is_finite() {
                width.max(0.0)
            } else {
                0.0
            }
        });
        [
            self.rect[0] + widths[0],
            self.rect[1] + widths[1],
            (self.rect[2] - widths[0] - widths[2]).max(0.0),
            (self.rect[3] - widths[1] - widths[3]).max(0.0),
        ]
    }

    /// Bounds conservadores de la primitiva en px LÓGICOS.
    ///
    /// Exteriores: la caja expandida por `spread`, desplazada por `offset` y
    /// por `3·sigma` en cada lado (la cola gaussiana). Inset: el padding box
    /// (la sombra se recorta dentro de la caja).
    #[must_use]
    pub fn paint_bounds(&self) -> [f32; 4] {
        if self.shadow.inset {
            return self.padding_box();
        }
        let sigma = self.sigma();
        let spread = self.shadow.spread;
        let offset = self.shadow.offset;
        [
            self.rect[0] - spread + offset[0] - 3.0 * sigma,
            self.rect[1] - spread + offset[1] - 3.0 * sigma,
            (self.rect[2] + 2.0 * spread + 6.0 * sigma).max(0.0),
            (self.rect[3] + 2.0 * spread + 6.0 * sigma).max(0.0),
        ]
    }

    /// Empaqueta la sombra a la instancia GPU con `scale_factor` (lógico→
    /// físico), el rect expandido por spread/offset y el radio ajustado
    /// (`radio + spread`, mínimo 0). Para inset, la geometría es la caja
    /// interior y el hueco se reduce por spread/offset.
    #[must_use]
    pub fn pack(&self, scale_factor: f64) -> ShadowInstance {
        let shadow = self.shadow.sanitized();
        let sigma = logical_to_px(shadow.blur.max(0.0) / 2.0, scale_factor).max(0.0);
        let spread = logical_to_px(shadow.spread, scale_factor);
        let offset = [
            logical_to_px(shadow.offset[0], scale_factor),
            logical_to_px(shadow.offset[1], scale_factor),
        ];
        let radius = logical_to_px(self.corner_radius, scale_factor).max(0.0);
        let color = premultiplied_linear_from_srgb(shadow.color);

        let (pos_size, shape, shape_radius, radius_outer) = if shadow.inset {
            let padding = self.padding_box();
            let [x, y, width, height] = [
                logical_to_px(padding[0], scale_factor),
                logical_to_px(padding[1], scale_factor),
                logical_to_px(padding[2], scale_factor).max(0.0),
                logical_to_px(padding[3], scale_factor).max(0.0),
            ];
            let max_border = self
                .border_widths
                .iter()
                .map(|width| logical_to_px(*width, scale_factor).max(0.0))
                .fold(0.0_f32, f32::max);
            let radius_outer = (radius - max_border).max(0.0);
            let half = [width * 0.5, height * 0.5];
            let center = [x + half[0], y + half[1]];
            let hole_half = [(half[0] - spread).max(0.0), (half[1] - spread).max(0.0)];
            let hole_radius = (radius_outer - spread).max(0.0);
            (
                [x, y, width, height],
                [
                    center[0] + offset[0],
                    center[1] + offset[1],
                    hole_half[0],
                    hole_half[1],
                ],
                hole_radius,
                radius_outer,
            )
        } else {
            let [x, y, width, height] = [
                logical_to_px(self.rect[0], scale_factor),
                logical_to_px(self.rect[1], scale_factor),
                logical_to_px(self.rect[2], scale_factor).max(0.0),
                logical_to_px(self.rect[3], scale_factor).max(0.0),
            ];
            let half = [width * 0.5 + spread, height * 0.5 + spread];
            let center = [x + width * 0.5 + offset[0], y + height * 0.5 + offset[1]];
            let bounds = self.paint_bounds();
            (
                [
                    logical_to_px(bounds[0], scale_factor),
                    logical_to_px(bounds[1], scale_factor),
                    logical_to_px(bounds[2], scale_factor).max(0.0),
                    logical_to_px(bounds[3], scale_factor).max(0.0),
                ],
                [center[0], center[1], half[0].max(0.0), half[1].max(0.0)],
                (radius + spread).max(0.0),
                0.0,
            )
        };
        let max_radius = shape[2].min(shape[3]).max(0.0);
        let shape_radius = shape_radius.max(0.0).min(max_radius);
        let radius_outer = radius_outer.max(0.0).min(max_radius);
        ShadowInstance {
            pos_size,
            shape,
            color,
            params: [
                shape_radius.to_bits(),
                sigma.to_bits(),
                u32::from(shadow.inset),
                radius_outer.to_bits(),
            ],
        }
    }
}

/// Instancia GPU de una sombra de rect redondeado.
///
/// # Layout exacto (64 bytes, native-endian)
///
/// | offset | campo | significado |
/// |--------|-------|-------------|
/// | 0  | `pos_size[0..4]` | quad `[x, y, ancho, alto]` en px físicos |
/// | 16 | `shape[0..4]` | centro `(cx, cy)` y mitad `(hw, hh)` de la forma |
/// | 32 | `color[0..4]` | RGBA lineal premultiplicado |
/// | 48 | `params[0]` | bits f32 del radio de la forma |
/// | 52 | `params[1]` | bits f32 de sigma (px físicos) |
/// | 56 | `params[2]` | bit0 = inset |
/// | 60 | `params[3]` | bits f32 del radio del recorte inset |
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowInstance {
    /// Quad `[x, y, ancho, alto]` en píxeles físicos.
    pub pos_size: [f32; 4],
    /// Centro `(cx, cy)` y mitad `(hw, hh)` de la forma, px físicos.
    pub shape: [f32; 4],
    /// Color RGBA lineal premultiplicado (alpha intacto en `[3]`).
    pub color: [f32; 4],
    /// `[radio bits, sigma bits, flags, radio del clip bits]`.
    pub params: [u32; 4],
}

impl ShadowInstance {
    /// Radio de la forma en px físicos.
    #[must_use]
    pub fn radius_px(&self) -> f32 {
        f32::from_bits(self.params[0])
    }

    /// Sigma gaussiana en px físicos.
    #[must_use]
    pub fn sigma_px(&self) -> f32 {
        f32::from_bits(self.params[1])
    }

    /// ¿La instancia es una sombra interior?
    #[must_use]
    pub fn is_inset(&self) -> bool {
        self.params[2] & 1 != 0
    }

    /// Serializa la instancia en sus [`SHADOW_INSTANCE_SIZE_BYTES`] bytes.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; SHADOW_INSTANCE_SIZE_BYTES] {
        let mut bytes = [0u8; SHADOW_INSTANCE_SIZE_BYTES];
        let floats = [
            self.pos_size[0],
            self.pos_size[1],
            self.pos_size[2],
            self.pos_size[3],
            self.shape[0],
            self.shape[1],
            self.shape[2],
            self.shape[3],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
        ];
        for (index, value) in floats.iter().enumerate() {
            bytes[index * 4..][..4].copy_from_slice(&value.to_ne_bytes());
        }
        for (index, value) in self.params.iter().enumerate() {
            let offset = 48 + index * 4;
            bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        bytes
    }
}

/// Rectángulo redondeado de color sólido y borde opcional, en píxeles
/// **lógicos**.
///
/// `position` es la esquina superior izquierda, `size` el tamaño completo
/// (no la mitad), `corner_radius` el radio de las 4 esquinas y `color` un
/// RGBA sRGB `0.0..=1.0`. El borde se pinta EXACTAMENTE con los grosores
/// resueltos por lado (`border_widths`, orden `[left, top, right, bottom]`) y
/// `border_color` sRGB no premultiplicado. Ver las convenciones del módulo en
/// [`crate::scene`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Esquina superior izquierda, píxeles lógicos `[x, y]` (y=0 arriba).
    pub position: [f32; 2],
    /// Tamaño completo, píxeles lógicos `[ancho, alto]`.
    pub size: [f32; 2],
    /// Radio de las 4 esquinas, píxeles lógicos. Valores mayores que la mitad
    /// del lado menor se clampean al empaquetar (el resultado es un círculo);
    /// valores negativos o NaN se aplastan a 0 (rect cuadrado).
    pub corner_radius: f32,
    /// Color RGBA **sRGB** `0.0..=1.0`; alpha < 1.0 habilita blending.
    pub color: [f32; 4],
    /// Grosores de borde `[left, top, right, bottom]` en px LÓGICOS (se
    /// escalan UNA vez al empaquetar). Se sanean como longitudes (no
    /// finitos/negativos → 0).
    pub border_widths: [f32; 4],
    /// Color RGBA **sRGB** no premultiplicado del borde; alpha 0 = borde
    /// invisible (aunque ocupe layout).
    pub border_color: [f32; 4],
    /// Stop final sRGB de un gradiente lineal; `None` conserva el relleno
    /// sólido. Se interpola en GPU en RGBA lineal premultiplicado.
    pub gradient_to: Option<[f32; 4]>,
    /// Dirección del gradiente: vertical (`true`) u horizontal (`false`).
    pub gradient_vertical: bool,
}

impl Rect {
    /// Construye un rect sin borde (grosor 0 y color transparente), azúcar
    /// para la demo y los tests.
    #[must_use]
    pub fn new(position: [f32; 2], size: [f32; 2], corner_radius: f32, color: [f32; 4]) -> Self {
        Self {
            position,
            size,
            corner_radius,
            color,
            border_widths: [0.0; 4],
            border_color: [0.0; 4],
            gradient_to: None,
            gradient_vertical: true,
        }
    }

    /// Añade borde al rect: grosores `[left, top, right, bottom]` en px
    /// lógicos y color sRGB no premultiplicado.
    #[must_use]
    pub fn with_border(mut self, border_widths: [f32; 4], border_color: [f32; 4]) -> Self {
        self.border_widths = border_widths;
        self.border_color = border_color;
        self
    }

    /// Añade un gradiente continuo desde `self.color` hasta `to`.
    #[must_use]
    pub fn with_linear_gradient(mut self, to: [f32; 4], vertical: bool) -> Self {
        self.gradient_to = Some(to);
        self.gradient_vertical = vertical;
        self
    }

    /// Empaqueta este rect en la instancia que consume el vertex buffer:
    /// lógico→físico con `scale_factor`, clamp del radio, grosores de borde
    /// escalados UNA vez y colores sRGB → lineal premultiplicado. Ningún
    /// `NaN`/`∞` llega al buffer. Ver [`RectInstance`] para el layout exacto.
    #[must_use]
    pub fn pack(&self, scale_factor: f64) -> RectInstance {
        // Posiciones no finitas (p. ej. layout corrupto) se aplastan a 0:
        // cualquier NaN/∞ en el vertex buffer daría geometría indefinida.
        let x = finite_or_zero(logical_to_px(self.position[0], scale_factor));
        let y = finite_or_zero(logical_to_px(self.position[1], scale_factor));
        // Tamaños negativos/no finitos no tienen sentido geométrico: se
        // aplastan a 0 (un rect degenerado no pinta nada tras el AA del SDF).
        let width = finite_or_zero(logical_to_px(self.size[0], scale_factor)).max(0.0);
        let height = finite_or_zero(logical_to_px(self.size[1], scale_factor)).max(0.0);

        // Clamp del radio EN PÍXELES FÍSICOS, tras escalar: si se clampeara en
        // lógico, un scale factor < 1 dejaría el radio sin corregir y el SDF
        // se invertiría. El clamp es simétrico (radio negativo → 0) y también
        // sanea no-finitos: `f32::clamp` PROPAGARÍA NaN hasta el vertex buffer,
        // mientras que `max`/`min` de Rust devuelven el otro operando si hay
        // NaN por medio (NaN → 0.0, rect cuadrado). `width`/`height` ya son
        // finitos (`.max(0.0)` arriba), así que `max_radius` nunca es NaN.
        let max_radius = 0.5 * width.min(height);
        let radius = logical_to_px(self.corner_radius, scale_factor)
            .max(0.0)
            .min(max_radius);

        // Grosores: lógico × scale_factor UNA sola vez y saneados. Se
        // empaquetan como f16 (ver `pack2x16`), así que se claman a su máximo
        // representable para que un valor enorme no se convierta en ∞ f16.
        let border_widths = self.border_widths.map(|width| {
            let px = logical_to_px(width, scale_factor);
            // `clamp` propaga NaN, así que el saneado de no finitos va ANTES
            // (mismo resultado que el `max`/`min` previo, sin el lint
            // `manual_clamp`).
            if px.is_finite() {
                px.clamp(0.0, F16_MAX)
            } else {
                0.0
            }
        });
        let border_color = premultiplied_linear_from_srgb(finite_rgba(self.border_color));
        let has_border = border_widths.iter().any(|width| *width > 0.0) && border_color[3] > 0.0;
        let has_gradient = self.gradient_to.is_some();
        let gradient_color =
            premultiplied_linear_from_srgb(finite_rgba(self.gradient_to.unwrap_or(self.color)));

        RectInstance {
            pos_size: [x, y, width, height],
            color: premultiplied_linear_from_srgb(finite_rgba(self.color)),
            border_color,
            gradient_color,
            shape: [
                radius.to_bits(),
                pack2x16(border_widths[0], border_widths[1]),
                pack2x16(border_widths[2], border_widths[3]),
                u32::from(has_border)
                    | (u32::from(has_gradient) << 1)
                    | (u32::from(has_gradient && self.gradient_vertical) << 2),
            ],
        }
    }
}

/// Mayor valor finito representable en `f16` (65504).
const F16_MAX: f32 = 65504.0;

/// `v` si es finito; `0.0` en caso contrario.
#[must_use]
fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Componentes no finitos de un RGBA → 0 (deja intactos los finitos).
#[must_use]
fn finite_rgba(color: [f32; 4]) -> [f32; 4] {
    color.map(finite_or_zero)
}

/// Empaqueta dos valores en 2 × f16 dentro de un `u32`, con el primer valor en
/// los 16 bits BAJOS (el layout que espera `unpack2x16float` de WGSL).
#[must_use]
pub fn pack2x16(low: f32, high: f32) -> u32 {
    let to_half = |value: f32| -> u32 {
        // Saneado de no finitos primero: `clamp` propagaría NaN (ver `pack`).
        let value = if value.is_finite() {
            value.clamp(0.0, F16_MAX)
        } else {
            0.0
        };
        u32::from(half::f16::from_f32(value).to_bits())
    };
    to_half(low) | (to_half(high) << 16)
}

/// Desempaqueta 2 × f16 de un `u32` (primer valor en los 16 bits bajos).
#[must_use]
pub fn unpack2x16(packed: u32) -> [f32; 2] {
    [
        half::f16::from_bits((packed & 0xFFFF) as u16).to_f32(),
        half::f16::from_bits((packed >> 16) as u16).to_f32(),
    ]
}

/// Color sRGB `[r, g, b, a]` → RGBA **lineal premultiplicado**.
///
/// La GPU opera en lineal (el framebuffer de la superficie es `*Srgb`, ver
/// [`crate::renderer`]) y el blending está configurado para alpha
/// **premultiplicada** (`src: One`, `dst: OneMinusSrcAlpha`), que es
/// asociativa, no tiene halo oscuro en bordes semi-transparentes y permite
/// desvanecer el rect multiplicando rgb y alpha por la misma cobertura.
///
/// Propiedades (testeadas abajo): alpha 0 → rgb 0; alpha 1 → rgb igual al
/// lineal sin tocar; alpha 0.5 → rgb = lineal × 0.5. La alpha se clampa a
/// `0.0..=1.0` para que un valor fuera de rango no invierta el blending.
#[must_use]
pub fn premultiplied_linear_from_srgb(srgb: [f32; 4]) -> [f32; 4] {
    let linear = srgb_to_linear(srgb);
    let alpha = linear[3].clamp(0.0, 1.0);
    [
        linear[0] * alpha,
        linear[1] * alpha,
        linear[2] * alpha,
        alpha,
    ]
}

/// Un píxel lógico → píxel físico con el `scale_factor` de la ventana.
///
/// Se multiplica en `f64` (la precisión del scale factor de winit) y se
/// reduce a `f32` una sola vez. NO se redondea a píxel entero a propósito:
/// el anti-aliasing del SDF cubre píxeles fraccionales, y redondear
/// posición+tamaño por separado acumularía huecos/solapes en escalas no
/// enteras (1.5x, 1.25x).
#[must_use]
pub fn logical_to_px(logical: f32, scale_factor: f64) -> f32 {
    (f64::from(logical) * scale_factor) as f32
}

/// Nueva capacidad del buffer de instancias cuando la escena no cabe.
///
/// Devuelve [`None`] si `needed <= current` (no hay que re-alocar) y en caso
/// contrario la nueva capacidad: `max(needed, max(current·2, MIN))` — duplica
/// para amortizar crecimientos sucesivos pero nunca baja de
/// [`MIN_INSTANCE_CAPACITY`] ni se queda corta frente a `needed`.
/// Lógica pura para poder testearla sin GPU.
#[must_use]
pub fn grown_capacity(current: usize, needed: usize) -> Option<usize> {
    if needed <= current {
        return None;
    }
    Some(needed.max(current * 2).max(MIN_INSTANCE_CAPACITY))
}

/// Una instancia del vertex buffer: el rect ya convertido a píxeles físicos,
/// sus colores en lineal premultiplicado y la geometría del borde empaquetada.
///
/// # Layout exacto (80 bytes, native-endian)
///
/// La serialización espeja el `RectInstance` del WGSL
/// (`shaders/rects.wgsl`); se produce con [`Self::to_bytes`] sin `unsafe` ni
/// bytemuck. Son tres `vec4<f32>`, un `vec4<u32>` y el stop final
/// `vec4<f32>`, alineados a 16 bytes en WGSL:
///
/// | offset | campo | significado |
/// |--------|-------|-------------|
/// | 0  | `pos_size[0]` | x de la esquina sup-izq, px físicos |
/// | 4  | `pos_size[1]` | y de la esquina sup-izq, px físicos (y=0 arriba) |
/// | 8  | `pos_size[2]` | ancho, px físicos |
/// | 12 | `pos_size[3]` | alto, px físicos |
/// | 16 | `color[0]` | r lineal premultiplicado |
/// | 20 | `color[1]` | g lineal premultiplicado |
/// | 24 | `color[2]` | b lineal premultiplicado |
/// | 28 | `color[3]` | **alpha original** (0..=1, sin premultiplicar) |
/// | 32 | `border_color[0..3]` | borde rgb lineal premultiplicado |
/// | 44 | `border_color[3]` | **alpha original** del borde |
/// | 48 | `shape[0]` | bits de `f32`: corner_radius px físicos, ya clampeado |
/// | 52 | `shape[1]` | `pack2x16(left, top)` (f16, x en bits bajos) |
/// | 56 | `shape[2]` | `pack2x16(right, bottom)` |
/// | 60 | `shape[3]` | flags: bit0 = borde; bit1 = gradiente; bit2 = vertical |
/// | 64 | `gradient_color[0..3]` | stop final lineal premultiplicado |
///
/// El alpha viaja SIN premultiplicar a propósito: el blending
/// `src: One / dst: OneMinusSrcAlpha` usa el canal alpha de salida tal cual
/// (`rgb` sí lleva el alpha ya multiplicado, de ahí "premultiplicado").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectInstance {
    /// `[x, y, ancho, alto]` en píxeles físicos.
    pub pos_size: [f32; 4],
    /// Color de relleno RGBA lineal premultiplicado (alpha intacto en `[3]`).
    pub color: [f32; 4],
    /// Color de borde RGBA lineal premultiplicado (alpha intacto en `[3]`).
    pub border_color: [f32; 4],
    /// Stop final RGBA lineal premultiplicado (alpha intacto en `[3]`).
    pub gradient_color: [f32; 4],
    /// `[radius bits, pack2x16(l,t), pack2x16(r,b), flags]`.
    pub shape: [u32; 4],
}

impl RectInstance {
    /// Radio en px físicos ya clampeado (bits de `f32` en `shape[0]`).
    #[must_use]
    pub fn radius_px(&self) -> f32 {
        f32::from_bits(self.shape[0])
    }

    /// Grosores de borde en px físicos `[left, top, right, bottom]` (f16).
    #[must_use]
    pub fn border_widths_px(&self) -> [f32; 4] {
        let left_top = unpack2x16(self.shape[1]);
        let right_bottom = unpack2x16(self.shape[2]);
        [left_top[0], left_top[1], right_bottom[0], right_bottom[1]]
    }

    /// `true` si `flags bit0` marca un borde visible.
    #[must_use]
    pub fn has_border(&self) -> bool {
        self.shape[3] & 1 != 0
    }

    /// `true` si el relleno interpola hacia [`Self::gradient_color`].
    #[must_use]
    pub fn has_linear_gradient(&self) -> bool {
        self.shape[3] & 2 != 0
    }

    /// `true` si el gradiente va de arriba hacia abajo.
    #[must_use]
    pub fn gradient_is_vertical(&self) -> bool {
        self.shape[3] & 4 != 0
    }

    /// Serializa la instancia en los [`INSTANCE_SIZE_BYTES`] bytes que espera
    /// `queue.write_buffer`, en native-endian (el mismo que asume wgpu al
    /// copiar a un buffer). Sin `unsafe`: `to_ne_bytes` por palabra.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; INSTANCE_SIZE_BYTES] {
        let mut bytes = [0u8; INSTANCE_SIZE_BYTES];
        let floats = [
            self.pos_size[0],
            self.pos_size[1],
            self.pos_size[2],
            self.pos_size[3],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
            self.border_color[0],
            self.border_color[1],
            self.border_color[2],
            self.border_color[3],
        ];
        for (index, value) in floats.iter().enumerate() {
            bytes[index * 4..][..4].copy_from_slice(&value.to_ne_bytes());
        }
        for (index, value) in self.shape.iter().enumerate() {
            let offset = 48 + index * 4;
            bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        for (index, value) in self.gradient_color.iter().enumerate() {
            let offset = 64 + index * 4;
            bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        bytes
    }
}

/// Tamaño en bytes de una instancia de TEXTO empaquetada: 14 × `f32`
/// equivalentes = 56 bytes (3 × `vec4` + 1 × `vec2<u32>`).
pub const GLYPH_INSTANCE_SIZE_BYTES: usize = 56;

/// Una instancia del vertex buffer de TEXTO: el quad de un glifo con sus UVs
/// del atlas, la capa del `Texture2DArray` y su tinte.
///
/// # Layout exacto (56 bytes, native-endian)
///
/// El struct espeja el `TextInstance` del WGSL (`shaders/text.wgsl`) campo a
/// campo; se serializa con [`Self::to_bytes`]. Las posiciones/tamaños están
/// en píxeles FÍSICOS; las UVs son normalizadas `0..=1` del CONTENIDO del
/// glifo en su capa del atlas; el color va lineal premultiplicado (misma
/// conversión que los rects) y la capa viaja como `u32` que el shader marca
/// `@interpolate(flat)` (un entero interpolado linealmente podría
/// redondearse mal entre etapas):
///
/// | offset | campo | significado |
/// |--------|-------|-------------|
/// | 0  | `pos_size[0]` | x de la esquina sup-izq del quad, px físicos |
/// | 4  | `pos_size[1]` | y de la esquina sup-izq del quad, px físicos |
/// | 8  | `pos_size[2]` | ancho del quad (px del bitmap del atlas) |
/// | 12 | `pos_size[3]` | alto del quad (px del bitmap del atlas) |
/// | 16 | `uv_rect[0]`  | u0 (normalizado, contenido del glifo) |
/// | 20 | `uv_rect[1]`  | v0 |
/// | 24 | `uv_rect[2]`  | du (ancho normalizado) |
/// | 28 | `uv_rect[3]`  | dv (alto normalizado) |
/// | 32 | `layer_meta[0]` | capa del atlas (`u32`, plano en el shader) |
/// | 36 | `layer_meta[1]` | FLAGS (`u32`, plano): bit0 = glifo de color |
/// | 40 | `color[0..4]` | RGBA lineal premultiplicado (tinte) |
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphInstance {
    /// `[x, y, ancho, alto]` del quad, px físicos.
    pub pos_size: [f32; 4],
    /// `[u0, v0, du, dv]` normalizado al contenido del glifo en el atlas.
    pub uv_rect: [f32; 4],
    /// `[capa, flags]`; ambos enteros planos. `flags` bit0 = 1 si el glifo
    /// vive en el atlas de color (el shader elige la textura por ese bit).
    pub layer_meta: [u32; 2],
    /// Tinte RGBA lineal premultiplicado (glifo blanco del atlas × color).
    pub color: [f32; 4],
}

impl GlyphInstance {
    /// Construye una instancia desde sus partes (azúcar para el renderer y
    /// los tests de regresión del layout binario).
    #[must_use]
    pub fn new(pos_size: [f32; 4], uv_rect: [f32; 4], layer: u32, color: [f32; 4]) -> Self {
        Self::new_with_flags(pos_size, uv_rect, layer, 0, color)
    }

    /// Construye una instancia con `flags` explícitos (bit0 = glifo de color).
    #[must_use]
    pub fn new_with_flags(
        pos_size: [f32; 4],
        uv_rect: [f32; 4],
        layer: u32,
        flags: u32,
        color: [f32; 4],
    ) -> Self {
        Self {
            pos_size,
            uv_rect,
            layer_meta: [layer, flags],
            color,
        }
    }

    /// Ajusta los flags de [`Self::layer_meta`][1] (bit0 = color).
    #[must_use]
    pub fn with_flags(mut self, flags: u32) -> Self {
        self.layer_meta[1] = flags;
        self
    }

    /// Los 14 valores (`f32`/`u32`) en el orden exacto en que viajan por el
    /// vertex buffer, como tupla de slices (pos_size, uv_rect, layer, color).
    /// Es el contrato que reproduce [`Self::to_bytes`].
    #[must_use]
    pub fn to_parts(&self) -> (&[f32; 4], &[f32; 4], &[u32; 2], &[f32; 4]) {
        (&self.pos_size, &self.uv_rect, &self.layer_meta, &self.color)
    }

    /// Empaqueta en bytes para `queue.write_buffer` (los 2 × `u32` del offset
    /// 32 viajan como bits crudos; el shader los declara `u32`).
    #[must_use]
    pub fn to_bytes(&self) -> [u8; GLYPH_INSTANCE_SIZE_BYTES] {
        let mut bytes = [0u8; GLYPH_INSTANCE_SIZE_BYTES];
        let mut write_word = |offset: usize, word: [u8; 4]| {
            bytes[offset..offset + 4].copy_from_slice(&word);
        };
        let floats = [
            self.pos_size[0],
            self.pos_size[1],
            self.pos_size[2],
            self.pos_size[3],
            self.uv_rect[0],
            self.uv_rect[1],
            self.uv_rect[2],
            self.uv_rect[3],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
        ];
        for (index, value) in floats.iter().enumerate() {
            // Offset de palabra: 0..8 van seguidos; el color salta la pareja
            // de u32 (palabras 8 y 9) y ocupa 10..14.
            let word = if index < 8 { index } else { index + 2 };
            write_word(word * 4, value.to_ne_bytes());
        }
        write_word(8 * 4, self.layer_meta[0].to_ne_bytes());
        write_word(9 * 4, self.layer_meta[1].to_ne_bytes());
        bytes
    }
}

/// Un glifo ya posicionado dentro de un span de texto de escena, en px
/// LÓGICOS relativos a [`SceneTextSpan::origin`]. Produce el shaping de
/// parley ([`crate::text::TextLayout::scene_spans`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneGlyph {
    /// Id de glifo (16-bit en OpenType).
    pub id: u32,
    /// X del origen del glifo (px lógicos, relativo al origen del span).
    pub x: f32,
    /// Y del BASELINE del glifo (px lógicos, relativo al origen del span).
    pub y: f32,
}

/// Un run de texto de la escena: los glifos de UNA fuente, un color y un
/// origen (esquina superior izquierda del bloque de texto, ya con el padding
/// del widget aplicado por el árbol).
#[derive(Debug, Clone, PartialEq)]
pub struct SceneTextSpan {
    /// Origen del bloque de texto (px lógicos; posiciones de glifo relativas).
    pub origin: [f32; 2],
    /// Color RGBA **sRGB** `0.0..=1.0` del texto (tinte del glifo).
    pub color: [f32; 4],
    /// Fuente con la que se shapeó ESTE run (la misma que rasteriza swash).
    pub font: ResolvedFont,
    /// Tamaño de fuente del run (px lógicos).
    pub font_size: f32,
    /// Coordenadas normalizadas de fuente variable (f2.14 en i16; vacío para
    /// fuentes estáticas). Parte de la clave de raster.
    pub coords: Vec<i16>,
    /// Glifos del run, en orden (posiciones relativas a `origin`).
    pub glyphs: Vec<SceneGlyph>,
}

/// Textura dibujada en un rect (UV cubre todo el quad). La generación/subida
/// a GPU vive en el renderer; la escena solo referencia el handle.
///
/// Igual que los rects y los runs de texto, vive en su propia lista de la
/// escena ([`Scene::textures`]) y es referenciada POR ÍNDICE desde los tramos
/// [`SceneSpan::Texture`]: el orden de dibujo real lo da la sucesión de
/// spans, no esta lista. El clip va tanto aquí como en el span a propósito:
/// el span lo necesita para fusionar tramos y para el scissor
/// ([`span_scissor`]); el campo de aquí es la copia de solo lectura que el
/// renderer consume junto al handle. Es `Option<ClipRect>` por paridad con
/// rects y texto (`None` = sin clip = framebuffer completo) y un clip de
/// tamaño 0 se conserva tal cual (el renderer lo degrada a "skip draw",
/// idéntico tratamiento que los rects).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneTexture {
    /// Rect destino `[x, y, ancho, alto]` en px LÓGICOS: las UV `0..=1` de la
    /// textura cubren exactamente este quad (sin crop ni repetición).
    pub rect: [f32; 4],
    /// Handle opaco de la textura en el almacén del renderer (su
    /// `TextureStore`); la escena jamás toca píxeles.
    pub texture: TextureId,
    /// Clip del tramo que lo emite, px LÓGICOS (`None` = sin clip). Misma
    /// semántica que el clip de [`SceneSpan::Texture`], que es el que el
    /// renderer convierte en scissor ([`span_scissor`]).
    pub clip: Option<ClipRect>,
}

/// Canvas pintado en un rect (el renderer escala las líneas del buffer al
/// rect). La generación del contenido vive en el renderer; la escena solo
/// referencia el handle.
///
/// Igual que los rects, los runs de texto y las texturas, vive en su propia
/// lista de la escena ([`Scene::canvases`]) y es referenciado POR ÍNDICE
/// desde los tramos [`SceneSpan::Canvas`]: el orden de dibujo real lo da la
/// sucesión de spans, no esta lista. El clip va tanto aquí como en el span a
/// propósito: el span lo necesita para fusionar tramos y para el scissor
/// ([`span_scissor`]); el campo de aquí es la copia de solo lectura que el
/// renderer consume junto al handle. Es `Option<ClipRect>` por paridad con
/// rects, texto y texturas (`None` = sin clip = framebuffer completo) y un
/// clip de tamaño 0 se conserva tal cual (el renderer lo degrada a "skip
/// draw", idéntico tratamiento que los rects).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneCanvas {
    /// Rect destino `[x, y, ancho, alto]` en px LÓGICOS: el renderer escala
    /// las líneas del buffer del canvas para cubrir exactamente este quad.
    pub rect: [f32; 4],
    /// Handle opaco del canvas en el almacén del renderer; la escena jamás
    /// toca píxeles.
    pub canvas: CanvasHandle,
    /// Clip del tramo que lo emite, px LÓGICOS (`None` = sin clip). Misma
    /// semántica que el clip de [`SceneSpan::Canvas`], que es el que el
    /// renderer convierte en scissor ([`span_scissor`]).
    pub clip: Option<ClipRect>,
}

/// Lista de primitivas a pintar en un frame, con z-order implícito por orden
/// de inserción y SPANS que intercalan rects, texto, texturas y canvases
/// (ver la doc del módulo).
///
/// El renderer no copia la escena: la recorre y empaqueta al final de cada
/// render, así que la app puede mutarla libremente entre frames y llamar
/// [`Self::clear`] + re-push en vez de re-crearla (el `revision` interno
/// le dice al renderer si hubo cambios).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Scene {
    rects: Vec<Rect>,
    /// Sombras (`box-shadow`) en orden de emisión (referenciadas por los
    /// spans [`SceneSpan::Shadows`]).
    shadows: Vec<SceneShadow>,
    /// Runs de texto, en orden de emisión (referenciados por los spans).
    text: Vec<SceneTextSpan>,
    /// Total de glifos acumulados en [`Self::text`]: suma de `glyphs.len()`
    /// de todos los runs ya insertados. Es el contador incremental que
    /// [`Self::push_clipped_text_spans`] consume como `start` del tramo
    /// nuevo (O(1) por push): antes ese `start` se recalculaba sumando los
    /// glifos de TODOS los spans previos en cada push — O(n) por push ⇒
    /// O(n²) por escena con muchos runs de texto. Lo mantienen los mismos
    /// métodos que añaden texto (push) o lo vacían ([`Self::clear`]).
    text_glyph_count: u32,
    /// Texturas, en orden de emisión (referenciadas por los spans).
    textures: Vec<SceneTexture>,
    /// Canvases (F13), en orden de emisión (referenciados por los spans).
    canvases: Vec<SceneCanvas>,
    /// Formas de `clip-path` resueltas (F7-U3). Los `LayerBegin` llevan un
    /// índice a esta lista; así la forma (que puede contener un polígono) NO
    /// engorda `SceneSpan` ni rompe su `Copy`.
    clip_shapes: Vec<ClipShape>,
    /// Parámetros de composición de las capas (F7 tanda 1). Los
    /// [`SceneSpan::LayerBegin`] solo guardan un índice a esta lista para
    /// mantener el span `Copy` y compacto.
    layer_params: Vec<LayerParams>,
    /// Tramos contiguos del mismo tipo en ORDEN DE DIBUJO: es el z-order
    /// exacto de la emisión del árbol. Un span de rects apunta a `rects`,
    /// uno de texto a `text`, uno de texturas a `textures` y uno de
    /// canvases a `canvases`.
    spans: Vec<SceneSpan>,
    /// Fuerza que la próxima primitiva abra un span NUEVO en vez de fusionarse
    /// con el anterior. Lo usa [`Self::begin_layer`]: la capa se abre antes de
    /// emitir y sus marcadores se insertan al final, así que sin esta barrera
    /// la primera primitiva interna podría fusionarse con una externa y quedar
    /// fuera del rango de la capa.
    span_barrier: bool,
    /// Sube en cada mutación; el renderer lo usa para no re-subir a la GPU
    /// una escena que no cambió (junto con el scale factor, del que depende
    /// el empaquetado).
    revision: u64,
}

/// Rectángulo de recorte (clip) en px **LÓGICOS** `[x, y, ancho, alto]`.
///
/// Es la unidad con la que los [`SceneSpan`] llevan su clip opcional
/// (`Option<ClipRect>`; `None` = sin clip) y con la que el árbol emite los
/// hijos de un contenedor scrolleable (el content box del contenedor,
/// intersectado con el clip de sus ancestros, ver [`intersect_clips`]).
/// La conversión a px físicos y el `set_scissor_rect` ocurren en el renderer
/// vía [`span_scissor`].
pub type ClipRect = [f32; 4];

/// Forma de recorte CSS `clip-path` en coordenadas de la caja de BORDE del
/// nodo (px lógicos). Los centros son relativos a la esquina superior
/// izquierda de esa caja.
///
/// Un nodo con `clip-path` abre SIEMPRE una capa de composición: la cobertura
/// de la forma se multiplica al componer la capa y el hit-test descarta el
/// nodo (y su subárbol) fuera de la forma, como CSS.
///
/// `Inset` sigue el orden CSS de sus cuatro lados: `[top, right, bottom,
/// left]`. `radius` redondea las esquinas (se recorta a la mitad de la caja).
/// `Polygon` usa el criterio par-impar; se limita a
/// [`ClipPath::MAX_POLYGON_VERTICES`] vértices (el setter trunca el resto) y el
/// shader de composición recibe como máximo esa misma cantidad.
#[derive(Debug, Clone, PartialEq)]
pub enum ClipPath {
    /// Recorte interior con esquinas redondeadas (`inset()` CSS).
    Inset {
        /// Distancias `[top, right, bottom, left]` en px lógicos.
        insets: [f32; 4],
        /// Radio de las esquinas en px lógicos.
        radius: f32,
    },
    /// Círculo (`circle()` CSS).
    Circle {
        /// Radio en px lógicos.
        radius: f32,
        /// Centro relativo a la esquina superior izquierda del borde.
        center: [f32; 2],
    },
    /// Elipse (`ellipse()` CSS).
    Ellipse {
        /// Radios `[x, y]` en px lógicos.
        radii: [f32; 2],
        /// Centro relativo a la esquina superior izquierda del borde.
        center: [f32; 2],
    },
    /// Polígono en px lógicos, relativo a la esquina superior izquierda del
    /// borde. Máximo [`ClipPath::MAX_POLYGON_VERTICES`] vértices.
    Polygon(Vec<[f32; 2]>),
}

impl ClipPath {
    /// Tope de vértices de [`ClipPath::Polygon`] que el renderer puede pasar
    /// al shader por capa.
    pub const MAX_POLYGON_VERTICES: usize = 32;

    /// ¿El punto (coordenadas LOCALES de la caja de borde) cae dentro de la
    /// forma? `size` es el tamaño de la caja de borde en px lógicos.
    #[must_use]
    pub fn contains(&self, point: [f32; 2], size: [f32; 2]) -> bool {
        match self {
            Self::Inset { insets, radius } => {
                let [top, right, bottom, left] = *insets;
                let (x0, y0) = (left, top);
                let (x1, y1) = (size[0] - right, size[1] - bottom);
                if !(x1 > x0 && y1 > y0) {
                    return false;
                }
                let half = [(x1 - x0) * 0.5, (y1 - y0) * 0.5];
                let radius = radius.clamp(0.0, half[0].min(half[1]));
                let center = [(x0 + x1) * 0.5, (y0 + y1) * 0.5];
                let q = [
                    (point[0] - center[0]).abs() - half[0] + radius,
                    (point[1] - center[1]).abs() - half[1] + radius,
                ];
                let outside = q[0].max(0.0).hypot(q[1].max(0.0));
                outside + q[0].max(q[1]).min(0.0) - radius <= 0.0
            }
            Self::Circle { radius, center } => {
                let radius = radius.max(0.0);
                let dx = point[0] - center[0];
                let dy = point[1] - center[1];
                dx * dx + dy * dy <= radius * radius
            }
            Self::Ellipse { radii, center } => {
                let [rx, ry] = *radii;
                if rx <= 0.0 || ry <= 0.0 {
                    return false;
                }
                let dx = (point[0] - center[0]) / rx;
                let dy = (point[1] - center[1]) / ry;
                dx * dx + dy * dy <= 1.0
            }
            Self::Polygon(points) => polygon_contains(points, point),
        }
    }
}

/// Regla par-impar compartida por el hit-test y el shader de composición.
fn polygon_contains(points: &[[f32; 2]], point: [f32; 2]) -> bool {
    if points.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut previous = points[points.len() - 1];
    for &current in points {
        if (current[1] > point[1]) != (previous[1] > point[1]) {
            let x = previous[0]
                + (point[1] - previous[1]) * (current[0] - previous[0])
                    / (current[1] - previous[1]);
            if point[0] < x {
                inside = !inside;
            }
        }
        previous = current;
    }
    inside
}

/// Forma de recorte YA RESUELTA en el espacio de emisión de la capa (las
/// mismas coordenadas que [`SceneSpan::LayerBegin::bounds`]).
///
/// El árbol convierte un [`ClipPath`] (relativo a la caja del nodo) a esta
/// forma absoluta antes de cerrar la capa. El renderer la transforma a px
/// físicos locales de la textura offscreen.
#[derive(Debug, Clone, PartialEq)]
pub enum ClipShape {
    /// Rectángulo `[left, top, right, bottom]` con esquinas redondeadas.
    Inset {
        /// Lados en px lógicos: `[left, top, right, bottom]`.
        rect: [f32; 4],
        /// Radio de las esquinas en px lógicos.
        radius: f32,
    },
    /// Círculo.
    Circle {
        /// Centro absoluto en px lógicos.
        center: [f32; 2],
        /// Radio en px lógicos.
        radius: f32,
    },
    /// Elipse.
    Ellipse {
        /// Centro absoluto en px lógicos.
        center: [f32; 2],
        /// Radios `[x, y]` en px lógicos.
        radii: [f32; 2],
    },
    /// Polígono absoluto (máximo [`ClipPath::MAX_POLYGON_VERTICES`] vértices).
    Polygon(Vec<[f32; 2]>),
}

impl ClipShape {
    /// Caja envolvente `[x, y, ancho, alto]`, o `None` si la forma no cubre
    /// área (clip vacío ⇒ no se pinta nada).
    #[must_use]
    pub fn bounds(&self) -> Option<[f32; 4]> {
        let (min, max) = match self {
            Self::Inset { rect, .. } => ([rect[0], rect[1]], [rect[2], rect[3]]),
            Self::Circle { center, radius } => {
                let radius = radius.max(0.0);
                (
                    [center[0] - radius, center[1] - radius],
                    [center[0] + radius, center[1] + radius],
                )
            }
            Self::Ellipse { center, radii } => {
                let [rx, ry] = [radii[0].max(0.0), radii[1].max(0.0)];
                (
                    [center[0] - rx, center[1] - ry],
                    [center[0] + rx, center[1] + ry],
                )
            }
            Self::Polygon(points) => {
                if points.len() < 3 {
                    return None;
                }
                let mut min = [f32::INFINITY; 2];
                let mut max = [f32::NEG_INFINITY; 2];
                for &point in points.iter() {
                    min[0] = min[0].min(point[0]);
                    min[1] = min[1].min(point[1]);
                    max[0] = max[0].max(point[0]);
                    max[1] = max[1].max(point[1]);
                }
                (min, max)
            }
        };
        let size = [max[0] - min[0], max[1] - min[1]];
        if size[0] > 0.0 && size[1] > 0.0 && size.iter().all(|value| value.is_finite()) {
            Some([min[0], min[1], size[0], size[1]])
        } else {
            None
        }
    }
}

/// Función de filtro CSS (`filter`) del nodo, aplicada a su subárbol.
///
/// La lista se ejecuta EN ORDEN. Las funciones de COLOR (todas menos
/// [`FilterFn::Blur`] y [`FilterFn::DropShadow`]) CONSECUTIVAS se combinan en
/// una única matriz 4×5 (ver [`color_matrix_for`]); cada grupo de color,
/// [`FilterFn::Blur`] y [`FilterFn::DropShadow`] es un paso independiente que
/// el renderer aplica sobre la textura de la capa. [`FilterFn::DropShadow`] se
/// resuelve como máscara de alpha teñida, desenfocada y compuesta DEBAJO del
/// contenido del paso.
///
/// El plan resuelto vive en [`LayerParams::filter_steps`]
/// ([`FilterStep`]) y lo construye [`filter_steps_for`].
///
/// Se ajusta con [`WidgetTree::set_filters`](crate::tree::WidgetTree::set_filters).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FilterFn {
    /// `blur(radius)`: desenfoque gaussiano con sigma = `radius` en px
    /// lógicos (la capa expande sus bounds `3·sigma` por lado).
    Blur(f32),
    /// `brightness(amount)`: escala lineal de los canales RGB.
    Brightness(f32),
    /// `contrast(amount)`: escala lineal alrededor del gris medio (0.5).
    Contrast(f32),
    /// `grayscale(amount)`: mezcla con la luminancia perceptual.
    Grayscale(f32),
    /// `saturate(amount)`: escalado de saturación.
    Saturate(f32),
    /// `hue-rotate(degrees)`: rotación de matiz en grados.
    HueRotate(f32),
    /// `invert(amount)`: inversión lineal de los canales RGB.
    Invert(f32),
    /// `sepia(amount)`: tinte sepia.
    Sepia(f32),
    /// `opacity(amount)`: multiplica el alpha (des-premultiplicado).
    Opacity(f32),
    /// `drop-shadow(offset blur color)`: sombra proyectada. El alpha de la
    /// capa se desenfoca con sigma = `blur`, se tiñe con `color` y se compone
    /// desplazado `offset` DEBAJO del contenido.
    DropShadow {
        /// Desplazamiento `[x, y]` en px lógicos.
        offset: [f32; 2],
        /// Radio de desenfoque en px lógicos.
        blur: f32,
        /// Color RGBA **sRGB** no premultiplicado.
        color: [f32; 4],
    },
}

/// Parámetros de un `drop-shadow()` ya saneados para la escena/renderer.
///
/// El renderer deriva la máscara de alpha del contenido del paso, la tiñe con
/// `color`, la desenfoca con sigma = `blur` y la compone desplazada `offset`
/// DEBAJO del contenido. Cada `drop-shadow` de la lista es un paso propio
/// ([`FilterStep::DropShadow`]); los `bounds` de la capa acumulan el soporte
/// de todos los pasos.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneDropShadow {
    /// Desplazamiento `[x, y]` en px lógicos.
    pub offset: [f32; 2],
    /// Sigma del desenfoque en px lógicos (`0` = sombra nítida).
    pub blur: f32,
    /// Color RGBA sRGB no premultiplicado, saneado a `0..=1`.
    pub color: [f32; 4],
}

/// Paso resuelto del pipeline de filtros de una capa, en su orden CSS.
///
/// Es el plan que [`LayerParams::filter_steps`] entrega al renderer: los pasos
/// se aplican de izquierda a derecha sobre la textura de la capa. Las funciones
/// de color consecutivas ya vienen fusionadas en un único [`FilterStep::Color`]
/// y los `Blur` consecutivos en un único [`FilterStep::Blur`] con sigma
/// combinado en cuadratura.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FilterStep {
    /// Grupo de funciones de color consecutivas, fusionadas en UNA matriz 4×5
    /// por filas (mismo contrato que [`color_matrix_for`]).
    Color([f32; 20]),
    /// Desenfoque gaussiano con sigma en px LÓGICOS del espacio de la capa.
    Blur(f32),
    /// Sombra proyectada DEBAJO del contenido del paso.
    DropShadow(SceneDropShadow),
}

/// Sanea un `DropShadow` de la lista de filtros.
fn sanitize_drop_shadow(offset: [f32; 2], blur: f32, color: [f32; 4]) -> SceneDropShadow {
    SceneDropShadow {
        offset: [finite_amount(offset[0]), finite_amount(offset[1])],
        blur: finite_amount(blur).max(0.0),
        color: [
            sanitize_filter_channel(color[0]),
            sanitize_filter_channel(color[1]),
            sanitize_filter_channel(color[2]),
            sanitize_filter_channel(color[3]),
        ],
    }
}

/// Resuelve la lista de filtros en pasos ORDENADOS para el renderer.
///
/// Agrupa las funciones de color CONSECUTIVAS en una sola matriz
/// ([`color_matrix_for`]) y los `Blur` CONSECUTIVOS en un solo sigma en
/// cuadratura ([`blur_sigma_for`]). Cada `DropShadow` es un paso propio, en su
/// posición de la lista. Color y blur no consecutivos NO se fusionan: el orden
/// altera el resultado visible (p. ej. `blur` antes o después de `grayscale`
/// difiere en los bordes).
pub(crate) fn filter_steps_for(filters: &[FilterFn]) -> Vec<FilterStep> {
    let mut steps = Vec::new();
    let mut index = 0;
    while index < filters.len() {
        match filters[index] {
            FilterFn::Blur(_) => {
                let start = index;
                while index < filters.len() && matches!(filters[index], FilterFn::Blur(_)) {
                    index += 1;
                }
                if let Some(sigma) = blur_sigma_for(&filters[start..index]) {
                    steps.push(FilterStep::Blur(sigma));
                }
            }
            FilterFn::DropShadow {
                offset,
                blur,
                color,
            } => {
                steps.push(FilterStep::DropShadow(sanitize_drop_shadow(
                    offset, blur, color,
                )));
                index += 1;
            }
            _ => {
                let start = index;
                while index < filters.len()
                    && !matches!(
                        filters[index],
                        FilterFn::Blur(_) | FilterFn::DropShadow { .. }
                    )
                {
                    index += 1;
                }
                if let Some(matrix) = color_matrix_for(&filters[start..index]) {
                    steps.push(FilterStep::Color(matrix));
                }
            }
        }
    }
    steps
}

/// Sanea un canal de color de filtro: no finito → `0`, finito → `0..=1`.
fn sanitize_filter_channel(channel: f32) -> f32 {
    if channel.is_finite() {
        channel.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Matriz de color 4×5 en orden de filas (`[r, g, b, a, offset]` por fila).
///
/// La composición CSS aplica las funciones de izquierda a derecha:
/// `M = M_n · … · M_1` sobre un vector columna `[r, g, b, a, 1]`.
pub(crate) type ColorMatrix = [f32; 20];

/// Compone la lista de filtros en UNA matriz 4×5 en orden CSS.
///
/// Devuelve `None` si no hay ninguna función de color (lista vacía o solo
/// `Blur`/`DropShadow`): el compositor conserva entonces el camino histórico
/// bit a bit.
pub(crate) fn color_matrix_for(filters: &[FilterFn]) -> Option<ColorMatrix> {
    let mut matrix: Option<ColorMatrix> = None;
    for filter in filters {
        if let Some(next) = filter.color_matrix() {
            matrix = Some(match matrix {
                // `next` se aplica DESPUÉS de `current`: next · current.
                Some(current) => multiply_color_matrices(next, current),
                None => next,
            });
        }
    }
    matrix
}

/// Sigma total del desenfoque en px LÓGICOS del espacio de emisión de la capa.
///
/// CSS `blur(<length>)` usa esa longitud como desviación estándar. Varios
/// `Blur` se combinan en cuadratura (`sqrt(Σ r²)`), como exige la convolución
/// de dos gaussianas independientes. `None` = la lista no tiene ningún `Blur`.
pub(crate) fn blur_sigma_for(filters: &[FilterFn]) -> Option<f32> {
    let mut sum_squares = 0.0f32;
    let mut present = false;
    for filter in filters {
        if let FilterFn::Blur(radius) = filter {
            present = true;
            let radius = finite_amount(*radius).max(0.0);
            sum_squares += radius * radius;
        }
    }
    if present {
        Some(sum_squares.sqrt())
    } else {
        None
    }
}

impl FilterFn {
    /// Matriz 4×5 de la función, o `None` si no es una función de color.
    fn color_matrix(self) -> Option<ColorMatrix> {
        let matrix = match self {
            Self::Blur(_) | Self::DropShadow { .. } => return None,
            Self::Brightness(amount) => {
                let a = finite_amount(amount);
                [
                    a, 0.0, 0.0, 0.0, 0.0, //
                    0.0, a, 0.0, 0.0, 0.0, //
                    0.0, 0.0, a, 0.0, 0.0, //
                    0.0, 0.0, 0.0, 1.0, 0.0,
                ]
            }
            Self::Contrast(amount) => {
                let a = finite_amount(amount);
                let offset = 0.5 - 0.5 * a;
                [
                    a, 0.0, 0.0, 0.0, offset, //
                    0.0, a, 0.0, 0.0, offset, //
                    0.0, 0.0, a, 0.0, offset, //
                    0.0, 0.0, 0.0, 1.0, 0.0,
                ]
            }
            Self::Grayscale(amount) => {
                let amount = finite_amount(amount);
                let rest = 1.0 - amount;
                [
                    0.2126 + 0.7874 * rest,
                    0.7152 - 0.7152 * rest,
                    0.0722 - 0.0722 * rest,
                    0.0,
                    0.0,
                    0.2126 - 0.2126 * rest,
                    0.7152 + 0.2848 * rest,
                    0.0722 - 0.0722 * rest,
                    0.0,
                    0.0,
                    0.2126 - 0.2126 * rest,
                    0.7152 - 0.7152 * rest,
                    0.0722 + 0.9278 * rest,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ]
            }
            Self::Saturate(amount) => {
                let s = finite_amount(amount);
                // feColorMatrix type="saturate" (Filter Effects).
                [
                    0.213 + 0.787 * s,
                    0.715 - 0.715 * s,
                    0.072 - 0.072 * s,
                    0.0,
                    0.0,
                    0.213 - 0.213 * s,
                    0.715 + 0.285 * s,
                    0.072 - 0.072 * s,
                    0.0,
                    0.0,
                    0.213 - 0.213 * s,
                    0.715 - 0.715 * s,
                    0.072 + 0.928 * s,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ]
            }
            Self::HueRotate(degrees) => {
                let angle = finite_amount(degrees).to_radians();
                let cos = angle.cos();
                let sin = angle.sin();
                // feColorMatrix type="hueRotate" (Filter Effects).
                [
                    0.213 + cos * 0.787 - sin * 0.213,
                    0.715 - cos * 0.715 - sin * 0.715,
                    0.072 - cos * 0.072 + sin * 0.928,
                    0.0,
                    0.0,
                    0.213 - cos * 0.213 + sin * 0.143,
                    0.715 + cos * 0.285 + sin * 0.140,
                    0.072 - cos * 0.072 - sin * 0.283,
                    0.0,
                    0.0,
                    0.213 - cos * 0.213 - sin * 0.787,
                    0.715 - cos * 0.715 + sin * 0.715,
                    0.072 + cos * 0.928 + sin * 0.072,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ]
            }
            Self::Invert(amount) => {
                let a = finite_amount(amount);
                let slope = 1.0 - 2.0 * a;
                [
                    slope, 0.0, 0.0, 0.0, a, //
                    0.0, slope, 0.0, 0.0, a, //
                    0.0, 0.0, slope, 0.0, a, //
                    0.0, 0.0, 0.0, 1.0, 0.0,
                ]
            }
            Self::Sepia(amount) => {
                let amount = finite_amount(amount);
                let rest = 1.0 - amount;
                [
                    0.393 + 0.607 * rest,
                    0.769 - 0.769 * rest,
                    0.189 - 0.189 * rest,
                    0.0,
                    0.0,
                    0.349 - 0.349 * rest,
                    0.686 + 0.314 * rest,
                    0.168 - 0.168 * rest,
                    0.0,
                    0.0,
                    0.272 - 0.272 * rest,
                    0.534 - 0.534 * rest,
                    0.131 + 0.869 * rest,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ]
            }
            Self::Opacity(amount) => {
                let a = finite_amount(amount);
                [
                    1.0, 0.0, 0.0, 0.0, 0.0, //
                    0.0, 1.0, 0.0, 0.0, 0.0, //
                    0.0, 0.0, 1.0, 0.0, 0.0, //
                    0.0, 0.0, 0.0, a, 0.0,
                ]
            }
        };
        Some(matrix)
    }
}

/// Sanea un `amount` de filtro: los no finitos se tratan como `0`.
fn finite_amount(amount: f32) -> f32 {
    if amount.is_finite() { amount } else { 0.0 }
}

/// Producto de matrices de color 4×5: `left · right` (aplica `right` primero).
fn multiply_color_matrices(left: ColorMatrix, right: ColorMatrix) -> ColorMatrix {
    let mut out = [0.0; 20];
    for (row, out_row) in out.chunks_mut(5).enumerate() {
        for (col, out_cell) in out_row.iter_mut().enumerate() {
            // Afín: `l·r` con la columna 4 como traslación.
            let mut value = if col == 4 { left[row * 5 + 4] } else { 0.0 };
            for k in 0..4 {
                let right_value = if col == 4 {
                    right[k * 5 + 4]
                } else {
                    right[k * 5 + col]
                };
                value += left[row * 5 + k] * right_value;
            }
            *out_cell = value;
        }
    }
    out
}

/// Parámetros de composición de una CAPA de grupo.
///
/// Viven en una tabla lateral de [`Scene`] (`layer_params`) para que
/// [`SceneSpan::LayerBegin`] solo guarde `bounds`, `clip` y el índice a esta
/// lista: así el span sigue siendo `Copy` y NO crece con la lista de pasos de
/// filtro. Se obtienen con [`Scene::layer_params`].
#[derive(Debug, Clone, PartialEq)]
pub struct LayerParams {
    /// Opacidad de la capa, recortada a `0.0..=1.0`.
    pub opacity: f32,
    /// Matriz afín `[a, b, c, d, tx, ty]` local→padre (`None` = opacidad pura).
    pub transform: Option<[f32; 6]>,
    /// Homografía 3×3 row-major `[h00..h22]` que proyecta el plano del nodo
    /// (`z = 0`) a la escena, con división por `w`. Presente solo en capas 3D
    /// (entonces [`Self::transform`] es `None`). El renderer aún no la consume:
    /// esta fase solo resuelve la emisión y los tests.
    pub homography: Option<[f32; 9]>,
    /// Profundidad del centro del plano en espacio de vista, ANTES de
    /// proyectar (componente `z` de la matriz 3D acumulada). Solo la usa
    /// [`Scene::sort_layer_group`] para ordenar las capas hermanas de un
    /// contexto `preserve-3d` (más lejano = valor menor primero); las capas
    /// fuera de un contexto llevan `0.0` y conservan su orden de pintado.
    pub depth: f32,
    /// Pasos de filtro en ORDEN CSS, ya resueltos y agrupados. Vacío = sin
    /// filtros (la capa existe por opacidad, transform o `clip-path`).
    pub filter_steps: Vec<FilterStep>,
    /// Índice en [`Scene::clip_shapes`] de la forma de `clip-path`.
    pub clip_shape: Option<u32>,
}

/// Parámetros de cierre de una capa 3D. A diferencia de [`Scene::end_layer`],
/// la textura de la capa se dimensiona con los bounds LOCALES del contenido
/// emitido (los calcula [`Scene::end_layer_3d`] a partir de los spans); el AABB
/// proyectado solo se usa en el árbol para podar capas sin área visible.
#[derive(Debug, Clone)]
pub(crate) struct Layer3d {
    /// Opacidad de la capa (se recorta a `0.0..=1.0`).
    pub(crate) opacity: f32,
    /// Homografía 3×3 row-major del plano local a la escena.
    pub(crate) homography: [f32; 9],
    /// Clip del target PADRE (coordenadas de escena).
    pub(crate) clip: Option<ClipRect>,
    /// Filtros CSS del nodo (mismo plan ordenado que una capa 2D).
    pub(crate) filters: Vec<FilterFn>,
    /// Forma de `clip-path` ya resuelta.
    pub(crate) clip_shape: Option<ClipShape>,
    /// Profundidad del centro del plano en espacio de vista (antes de
    /// proyectar). Ver [`LayerParams::depth`].
    pub(crate) depth: f32,
}

/// Tramo contiguo de primitivas del mismo tipo dentro del orden de dibujo.
///
/// Los rangos son índices GLOBALES en la lista correspondiente: el renderer
/// hace `draw(0..6, start..start+len)` sobre el buffer de instancias de ese
/// tipo, y la sucesión de spans ES el z-order.
///
/// Es `PartialEq` pero NO `Eq` (el clip es `Option<[f32; 4]>` y `f32` no es
/// `Eq`): nadie lo usa como clave de hash/set, así que la igualdad exacta de
/// bits de `PartialEq` basta para fusionar tramos y comparar en tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SceneSpan {
    /// Tramo de rects: índices `start..start+len` de [`Scene::rects`].
    Rects {
        /// Primer rect del tramo.
        start: u32,
        /// Cantidad de rects del tramo.
        len: u32,
        /// Clip del tramo en px LÓGICOS (`None` = sin clip): la ventana del
        /// contenedor scrolleable más restrictivo que lo emitió (Fase 4).
        /// El renderer lo convierte en scissor por tramo ([`span_scissor`]).
        clip: Option<ClipRect>,
    },
    /// Tramo de sombras (`box-shadow`): índices `start..start+len` de
    /// [`Scene::shadows`]. Mismo contrato de clip/scissor y fusión que
    /// [`SceneSpan::Rects`]; el renderer lo dibuja con el pipeline analítico
    /// de sombras.
    Shadows {
        /// Primera sombra del tramo.
        start: u32,
        /// Cantidad de sombras del tramo.
        len: u32,
        /// Clip del tramo, idéntica semántica que [`SceneSpan::Rects::clip`].
        clip: Option<ClipRect>,
    },
    /// Tramo de texto: los GLIFOS de los spans `text[start..start+len]` —
    /// aplanados, en orden — ocupan EXACTAMENTE las instancias
    /// `start..start+len` del buffer de glifos del renderer (un span puede
    /// contener muchos glifos; el rango es de instancias, no de spans).
    Text {
        /// Primera instancia de glifo del tramo.
        start: u32,
        /// Cantidad de instancias de glifo del tramo.
        len: u32,
        /// Clip del tramo, idéntica semántica que [`SceneSpan::Rects::clip`].
        clip: Option<ClipRect>,
    },
    /// Tramo de texturas: índices `start..start+len` de [`Scene::textures`].
    /// Mismo contrato que [`SceneSpan::Rects`]: el renderer hace un draw call
    /// por tramo con su pipeline de texturas, el clip se convierte en
    /// scissor con [`span_scissor`] (clip vacío → skip) y dos tramos
    /// contiguos solo se fusionan si comparten clip.
    Texture {
        /// Primera textura del tramo.
        start: u32,
        /// Cantidad de texturas del tramo.
        len: u32,
        /// Clip del tramo, idéntica semántica que [`SceneSpan::Rects::clip`].
        clip: Option<ClipRect>,
    },
    /// Tramo de canvases: índices `start..start+len` de [`Scene::canvases`].
    /// Mismo contrato que [`SceneSpan::Texture`]: el renderer hace un draw
    /// call por tramo con su pipeline de canvases, el clip se convierte en
    /// scissor con [`span_scissor`] (clip vacío → skip) y dos tramos
    /// contiguos solo se fusionan si comparten clip.
    Canvas {
        /// Primer canvas del tramo.
        start: u32,
        /// Cantidad de canvases del tramo.
        len: u32,
        /// Clip del tramo, idéntica semántica que [`SceneSpan::Rects::clip`].
        clip: Option<ClipRect>,
    },
    /// Inicio de una CAPA de grupo (opacidad < 1, transformación residual o
    /// filtros CSS; fase 3a-U2 / F7-U2). Los spans entre este marcador y su
    /// [`SceneSpan::LayerEnd`] correspondiente se componen primero en una
    /// textura offscreen y la textura se mezcla con `alpha = opacity`; así los
    /// hijos solapados NO se oscurecen dos veces. Un `opacity` de `0` no llega
    /// a la escena: el árbol poda el subárbol (pero el hit-test sigue
    /// funcionando).
    LayerBegin {
        /// Caja visual `[x, y, ancho, alto]` en px LÓGICOS, en el espacio de
        /// emisión de la capa: unión de las primitivas internas intersectada
        /// con el clip vigente. Es la zona que el renderer asigna a la textura
        /// offscreen. Si `transform` es `Some`, sus esquinas se transforman
        /// para obtener el AABB de pantalla en la composición.
        bounds: [f32; 4],
        /// Clip del target PADRE que debe aplicarse al componer la capa
        /// (axis-aligned en su espacio, px lógicos). `None` = sin recorte.
        clip: Option<ClipRect>,
        /// Índice en [`Scene::layer_params`] con la opacidad, la matriz de
        /// transformación, el plan ordenado de filtros y la forma de
        /// `clip-path`. Mantiene este span `Copy` y compacto.
        params: u32,
    },
    /// Fin de la capa abierta por el último [`SceneSpan::LayerBegin`] (el
    /// anidamiento se cierra en orden LIFO).
    LayerEnd,
}

/// Instantánea de los contadores de una [`Scene`] al abrir una capa de
/// opacidad. El árbol la obtiene con [`Scene::begin_layer`] y la entrega a
/// [`Scene::end_layer`] cuando termina de emitir el subárbol; solo uso interno
/// del motor.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayerCapture {
    spans: usize,
    text: usize,
    /// Valor de [`Scene::span_barrier`] ANTES de abrir esta capa. Se restaura
    /// en [`Scene::end_layer`] para que una capa interna (aunque no emita
    /// primitivas) no desarme la barrera de la capa externa: la siguiente
    /// primitiva del padre debe seguir abriendo un span propio.
    barrier: bool,
}

impl Scene {
    /// Escena vacía.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra el inicio lógico de una capa de opacidad. No emite nada
    /// todavía: el árbol emite el subárbol y luego llama a
    /// [`Self::end_layer`], que calcula los bounds e inserta
    /// [`SceneSpan::LayerBegin`]/[`SceneSpan::LayerEnd`] alrededor.
    pub(crate) fn begin_layer(&mut self) -> LayerCapture {
        let barrier = self.span_barrier;
        self.span_barrier = true;
        LayerCapture {
            spans: self.spans.len(),
            text: self.text.len(),
            barrier,
        }
    }

    /// Cierra una capa abierta con [`Self::begin_layer`]. Calcula los bounds
    /// como la unión de las primitivas emitidas desde entonces, cada una
    /// recortada por el clip EFECTIVO de su span (el mismo que usa el renderer
    /// para el scissor). Así un descendiente con `scroll_clip_escape` conserva
    /// la caja real de su paint, aunque sea mayor que el clip heredado del
    /// nodo. Inserta el marcador de inicio en su posición original y añade el
    /// de fin; restaura además la barrera de span del padre (pila).
    ///
    /// `transform` es la matriz afín de la capa (`None` para opacidad pura),
    /// `clip` el recorte del target padre que se aplicará al componer y
    /// `filters` los filtros CSS del nodo (el plan ordenado de pasos se guarda
    /// en [`LayerParams::filter_steps`]; los bounds acumulan el soporte de
    /// cada paso: `3·sigma` por blur y `offset ± 3·blur` por sombra).
    ///
    /// `clip_shape` es la forma de `clip-path` ya resuelta en el espacio de
    /// emisión (`None` = sin recorte). Sus bounds se intersectan con los de la
    /// capa; la forma se guarda en [`Scene::clip_shapes`] y el índice en
    /// [`LayerParams::clip_shape`].
    ///
    /// Devuelve `false` y no emite marcadores si no hubo primitivas visibles,
    /// si los bounds son degenerados o si no hay transform, ni pasos de
    /// filtro, ni `clip_shape` y `opacity` terminó siendo `>= 1`.
    pub(crate) fn end_layer(
        &mut self,
        capture: LayerCapture,
        opacity: f32,
        transform: Option<[f32; 6]>,
        clip: Option<ClipRect>,
        filters: &[FilterFn],
        clip_shape: Option<ClipShape>,
    ) -> bool {
        self.span_barrier = capture.barrier;
        let Some(mut bounds) = self.capture_bounds(capture) else {
            return false;
        };
        if !bounds[2].is_finite() || !bounds[3].is_finite() || bounds[2] <= 0.0 || bounds[3] <= 0.0
        {
            return false;
        }
        let filter_steps = filter_steps_for(filters);
        // Soporte acumulado de los pasos, relativo a la caja del contenido. El
        // blur expande 3σ por lado; el drop-shadow desplaza el soporte actual
        // por `offset` y lo expande 3·blur, y se une con el contenido. Los
        // pasos se encadenan, así que los soportes se SUMAN en orden (no se
        // toma el mayor: un blur posterior a una sombra la vuelve a expandir).
        let mut support_left = 0.0f32;
        let mut support_top = 0.0f32;
        let mut support_right = bounds[2];
        let mut support_bottom = bounds[3];
        for step in &filter_steps {
            match *step {
                FilterStep::Color(_) => {}
                FilterStep::Blur(sigma) => {
                    let radius = 3.0 * sigma;
                    support_left -= radius;
                    support_top -= radius;
                    support_right += radius;
                    support_bottom += radius;
                }
                FilterStep::DropShadow(shadow) => {
                    let radius = 3.0 * shadow.blur;
                    support_left = support_left.min(support_left + shadow.offset[0] - radius);
                    support_right = support_right.max(support_right + shadow.offset[0] + radius);
                    support_top = support_top.min(support_top + shadow.offset[1] - radius);
                    support_bottom = support_bottom.max(support_bottom + shadow.offset[1] + radius);
                }
            }
        }
        // La expansión ocurre DESPUÉS del clip: recortarla antes perdería el
        // halo del borde y la sombra exterior. Sin pasos espaciales los
        // valores quedan idénticos (`support_*` arranca en la caja original).
        bounds = [
            bounds[0] + support_left,
            bounds[1] + support_top,
            support_right - support_left,
            support_bottom - support_top,
        ];
        if !bounds.iter().all(|value| value.is_finite()) {
            return false;
        }
        // La textura de la capa solo necesita el área de la forma: el shader
        // devuelve cobertura 0 fuera de ella. Una forma sin área (o que no
        // intersecta el paint) no deja nada visible.
        if let Some(shape) = clip_shape.as_ref() {
            let Some(shape_bounds) = shape.bounds() else {
                return false;
            };
            let Some(clipped) = clip_bounds(bounds, Some(shape_bounds)) else {
                return false;
            };
            bounds = clipped;
        }
        let opacity = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if opacity >= 1.0 && transform.is_none() && filter_steps.is_empty() && clip_shape.is_none()
        {
            return false;
        }
        // La forma vive en la lista lateral de la escena: el span solo guarda
        // el índice (mantiene `SceneSpan: Copy` y su tamaño histórico).
        let clip_shape = clip_shape.map(|shape| {
            let index = self.clip_shapes.len() as u32;
            self.clip_shapes.push(shape);
            index
        });
        // Los parámetros de composición también van a una tabla lateral: así
        // `LayerBegin` no lleva la lista de pasos de filtro.
        let params = self.layer_params.len() as u32;
        self.layer_params.push(LayerParams {
            opacity,
            transform,
            homography: None,
            depth: 0.0,
            filter_steps,
            clip_shape,
        });
        self.spans.insert(
            capture.spans,
            SceneSpan::LayerBegin {
                bounds,
                clip,
                params,
            },
        );
        self.spans.push(SceneSpan::LayerEnd);
        self.revision += 1;
        true
    }

    /// Bounds LOCALES del contenido emitido entre `capture` y el estado actual
    /// de la escena. Recorre los spans igual que [`Self::end_layer`]: una capa
    /// INTERNA se sustituye por sus bounds ya compuestos —afín 2D o
    /// **homografía** 3D— y recortados por su clip, y se salta su contenido
    /// (sus primitivas viven en el espacio local del hijo). Los runs de texto
    /// de ESTE nivel se recortan con el clip del span que contiene su primer
    /// glifo. Devuelve `None` si no hubo contenido visible.
    fn capture_bounds(&self, capture: LayerCapture) -> Option<[f32; 4]> {
        let mut bounds: Option<[f32; 4]> = None;
        // Tramos de texto de ESTE nivel (fuera de las capas internas); los de
        // una capa interna ya están contabilizados por los bounds de esa capa.
        let mut top_text_spans: Vec<(u32, u32, Option<ClipRect>)> = Vec::new();

        let mut index = capture.spans;
        while index < self.spans.len() {
            match self.spans[index] {
                SceneSpan::LayerBegin {
                    bounds: inner_bounds,
                    clip,
                    params,
                } => {
                    let end = layer_end_index(&self.spans, index, self.spans.len());
                    let params = &self.layer_params[params as usize];
                    let inner_bounds =
                        transform_layer_bounds(inner_bounds, params.transform, params.homography);
                    if let Some(inner_bounds) = clip_bounds(inner_bounds, clip) {
                        bounds = union_bounds(bounds, inner_bounds);
                    }
                    index = end + 1;
                    continue;
                }
                SceneSpan::Rects { start, len, clip } => {
                    let mut span_bounds = None;
                    for rect in &self.rects[start as usize..(start + len) as usize] {
                        span_bounds = union_bounds(
                            span_bounds,
                            [
                                rect.position[0],
                                rect.position[1],
                                rect.size[0],
                                rect.size[1],
                            ],
                        );
                    }
                    if let Some(span_bounds) = span_bounds
                        && let Some(span_bounds) = clip_bounds(span_bounds, clip)
                    {
                        bounds = union_bounds(bounds, span_bounds);
                    }
                }
                SceneSpan::Shadows { start, len, clip } => {
                    let mut span_bounds = None;
                    for shadow in &self.shadows[start as usize..(start + len) as usize] {
                        span_bounds = union_bounds(span_bounds, shadow.paint_bounds());
                    }
                    if let Some(span_bounds) = span_bounds
                        && let Some(span_bounds) = clip_bounds(span_bounds, clip)
                    {
                        bounds = union_bounds(bounds, span_bounds);
                    }
                }
                SceneSpan::Texture { start, len, clip } => {
                    let mut span_bounds = None;
                    for texture in &self.textures[start as usize..(start + len) as usize] {
                        span_bounds = union_bounds(span_bounds, texture.rect);
                    }
                    if let Some(span_bounds) = span_bounds
                        && let Some(span_bounds) = clip_bounds(span_bounds, clip)
                    {
                        bounds = union_bounds(bounds, span_bounds);
                    }
                }
                SceneSpan::Canvas { start, len, clip } => {
                    let mut span_bounds = None;
                    for canvas in &self.canvases[start as usize..(start + len) as usize] {
                        span_bounds = union_bounds(span_bounds, canvas.rect);
                    }
                    if let Some(span_bounds) = span_bounds
                        && let Some(span_bounds) = clip_bounds(span_bounds, clip)
                    {
                        bounds = union_bounds(bounds, span_bounds);
                    }
                }
                SceneSpan::Text { start, len, clip } => {
                    top_text_spans.push((start, start + len, clip));
                }
                SceneSpan::LayerEnd => {}
            }
            index += 1;
        }

        // Runs de texto capturados: cada uno se recorta con el clip del span
        // de texto que contiene su primer glifo. Los runs están en orden y un
        // run nunca cruza dos spans (cada push aporta runs completos). Un run
        // que no cae en ningún span de este nivel pertenece a una capa interna
        // y NO se suma aquí (ya está en los bounds de esa capa).
        let text_start = self.spans[capture.spans..]
            .iter()
            .find_map(|span| match *span {
                SceneSpan::Text { start, .. } => Some(start),
                _ => None,
            });
        let mut text_spans = top_text_spans.iter().copied();
        let mut current_text_span = text_spans.next();
        let mut glyph_cursor = text_start;
        for run in &self.text[capture.text..] {
            let run_start = glyph_cursor.unwrap_or(0);
            while current_text_span.is_some_and(|(_, end, _)| run_start >= end) {
                current_text_span = text_spans.next();
            }
            let matched = match current_text_span {
                Some((start, end, clip)) if run_start >= start && run_start < end => Some(clip),
                _ => None,
            };
            if let Some(clip) = matched
                && let Some(run_bounds) = text_run_bounds(run)
                && let Some(run_bounds) = clip_bounds(run_bounds, clip)
            {
                bounds = union_bounds(bounds, run_bounds);
            }
            glyph_cursor = Some(run_start + run.glyphs.len() as u32);
        }

        bounds
    }

    /// Cierra una CAPA 3D abierta con [`Self::begin_layer`]. La textura de la
    /// capa cubre los bounds LOCALES del contenido emitido (la misma unión de
    /// spans que [`Self::end_layer`]), NO el AABB proyectado ni el clip de
    /// escena del padre: la homografía se aplica al componer y el clip solo
    /// actúa como scissor del padre. Los filtros se resuelven igual que en una
    /// capa 2D y su soporte espacial se expande alrededor de esos bounds
    /// locales; `clip-path` también vive en el espacio local de emisión.
    ///
    /// Devuelve `false` sin emitir los marcadores si la captura no contiene
    /// primitivas visibles o si los valores no son finitos.
    pub(crate) fn end_layer_3d(&mut self, capture: LayerCapture, layer: Layer3d) -> bool {
        self.span_barrier = capture.barrier;
        let Some(mut bounds) = self.capture_bounds(capture) else {
            return false;
        };
        if !bounds.iter().all(|value| value.is_finite()) {
            return false;
        }
        let filter_steps = filter_steps_for(&layer.filters);
        let mut support_left = 0.0f32;
        let mut support_top = 0.0f32;
        let mut support_right = bounds[2];
        let mut support_bottom = bounds[3];
        for step in &filter_steps {
            match *step {
                FilterStep::Color(_) => {}
                FilterStep::Blur(sigma) => {
                    let radius = 3.0 * sigma;
                    support_left -= radius;
                    support_top -= radius;
                    support_right += radius;
                    support_bottom += radius;
                }
                FilterStep::DropShadow(shadow) => {
                    let radius = 3.0 * shadow.blur;
                    support_left = support_left.min(support_left + shadow.offset[0] - radius);
                    support_right = support_right.max(support_right + shadow.offset[0] + radius);
                    support_top = support_top.min(support_top + shadow.offset[1] - radius);
                    support_bottom = support_bottom.max(support_bottom + shadow.offset[1] + radius);
                }
            }
        }
        bounds = [
            bounds[0] + support_left,
            bounds[1] + support_top,
            support_right - support_left,
            support_bottom - support_top,
        ];
        if !bounds.iter().all(|value| value.is_finite()) {
            return false;
        }
        let mut clip_shape = layer.clip_shape;
        if let Some(shape) = clip_shape.as_ref() {
            let Some(shape_bounds) = shape.bounds() else {
                return false;
            };
            let Some(clipped) = clip_bounds(bounds, Some(shape_bounds)) else {
                return false;
            };
            bounds = clipped;
        }
        let opacity = if layer.opacity.is_finite() {
            layer.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let clip_shape = clip_shape.take().map(|shape| {
            let index = self.clip_shapes.len() as u32;
            self.clip_shapes.push(shape);
            index
        });
        let params = self.layer_params.len() as u32;
        self.layer_params.push(LayerParams {
            opacity,
            transform: None,
            homography: Some(layer.homography),
            depth: if layer.depth.is_finite() {
                layer.depth
            } else {
                0.0
            },
            filter_steps,
            clip_shape,
        });
        self.spans.insert(
            capture.spans,
            SceneSpan::LayerBegin {
                bounds,
                clip: layer.clip,
                params,
            },
        );
        self.spans.push(SceneSpan::LayerEnd);
        self.revision += 1;
        true
    }

    /// Reordena los bloques de PRIMER nivel de capas dentro de
    /// `start_span..end_span` por [`LayerParams::depth`] ascendente (el plano
    /// más lejano primero), con desempate ESTABLE por el orden de pintado
    /// original.
    ///
    /// Solo permuta bloques `LayerBegin..=LayerEnd` de primer nivel: los
    /// índices a las tablas de primitivas y los parámetros de capa NO cambian,
    /// y las capas anidadas viajan dentro de su bloque. Los spans que no son
    /// una capa se tratan como bloques de profundidad `0`. Devuelve `true` si
    /// el orden cambió (y sube la revisión).
    pub(crate) fn sort_layer_group(&mut self, start_span: usize, end_span: usize) -> bool {
        let end = end_span.min(self.spans.len());
        if start_span >= end {
            return false;
        }
        let mut blocks: Vec<(usize, usize, f32)> = Vec::new();
        let mut index = start_span;
        while index < end {
            let (block_end, depth) = match self.spans[index] {
                SceneSpan::LayerBegin { params, .. } => {
                    let depth = self
                        .layer_params
                        .get(params as usize)
                        .map_or(0.0, |params| params.depth);
                    (layer_end_index(&self.spans, index, end) + 1, depth)
                }
                _ => (index + 1, 0.0),
            };
            let block_end = block_end.min(end);
            if block_end <= index {
                break;
            }
            blocks.push((index, block_end, depth));
            index = block_end;
        }
        let original: Vec<usize> = blocks.iter().map(|block| block.0).collect();
        blocks.sort_by(|a, b| a.2.total_cmp(&b.2));
        if blocks
            .iter()
            .map(|block| block.0)
            .eq(original.iter().copied())
        {
            return false;
        }
        let mut reordered = Vec::with_capacity(end - start_span);
        for (block_start, block_end, _) in blocks {
            reordered.extend_from_slice(&self.spans[block_start..block_end]);
        }
        self.spans.splice(start_span..end, reordered);
        self.revision += 1;
        true
    }

    /// Copia a ESTA escena todos los spans de `fragment`, re-basando cada
    /// índice/rango a las tablas locales (`rects`, `shadows`, `text`,
    /// `textures`, `canvases`, `clip_shapes` y `layer_params`, incluido el
    /// `clip_shape` de cada [`LayerParams`] anidada), dentro de UNA capa
    /// externa con `opacity`, `transform` (fragmento → escena) y `clip` (del
    /// target padre, en coordenadas de escena).
    ///
    /// El fragmento se trata como una unidad: la capa se abre con
    /// [`Self::begin_layer`] y se cierra con [`Self::end_layer`], así que los
    /// bounds, el balance de marcadores y la restauración de `span_barrier`
    /// los resuelve el MISMO código que la emisión del árbol. Si `end_layer`
    /// decidiera que la capa es identidad (opacidad 1, sin matriz, filtros ni
    /// `clip-path`), el contenido copiado queda como tramos sueltos, con el
    /// mismo z-order y sin marcadores desbalanceados. Con `clip` pedido se
    /// fuerza una matriz identidad real: si no, `end_layer` omitiría la capa
    /// y el recorte se perdería.
    ///
    /// Devuelve `false` SIN tocar la escena si el fragmento no tiene spans.
    /// No copia `revision` ni la barrera del fragmento: cada escena conserva
    /// su propio contador monotónico.
    pub(crate) fn append_fragment(
        &mut self,
        fragment: &Scene,
        opacity: f32,
        transform: Option<[f32; 6]>,
        clip: Option<ClipRect>,
    ) -> bool {
        if fragment.spans.is_empty() {
            return false;
        }
        let capture = self.begin_layer();
        // Bases de cada tabla destino ANTES de anexar el fragmento.
        let rect_base = self.rects.len() as u32;
        let shadow_base = self.shadows.len() as u32;
        let text_base = self.text_glyph_count;
        let texture_base = self.textures.len() as u32;
        let canvas_base = self.canvases.len() as u32;
        let clip_shape_base = self.clip_shapes.len() as u32;
        let params_base = self.layer_params.len() as u32;

        self.rects.extend_from_slice(&fragment.rects);
        self.shadows.extend_from_slice(&fragment.shadows);
        // El rango de instancias de glifo del fragmento se re-basa al contador
        // incremental de esta escena, que avanza con los glifos copiados.
        let fragment_glyphs: u32 = fragment
            .text
            .iter()
            .map(|run| run.glyphs.len() as u32)
            .sum();
        self.text.extend(fragment.text.iter().cloned());
        self.text_glyph_count += fragment_glyphs;
        self.textures.extend_from_slice(&fragment.textures);
        self.canvases.extend_from_slice(&fragment.canvases);
        self.clip_shapes
            .extend(fragment.clip_shapes.iter().cloned());
        self.layer_params
            .extend(fragment.layer_params.iter().map(|params| {
                let mut params = params.clone();
                params.clip_shape = params.clip_shape.map(|index| index + clip_shape_base);
                params
            }));

        for span in &fragment.spans {
            let remapped = match *span {
                SceneSpan::Rects { start, len, clip } => SceneSpan::Rects {
                    start: start + rect_base,
                    len,
                    clip,
                },
                SceneSpan::Shadows { start, len, clip } => SceneSpan::Shadows {
                    start: start + shadow_base,
                    len,
                    clip,
                },
                SceneSpan::Text { start, len, clip } => SceneSpan::Text {
                    start: start + text_base,
                    len,
                    clip,
                },
                SceneSpan::Texture { start, len, clip } => SceneSpan::Texture {
                    start: start + texture_base,
                    len,
                    clip,
                },
                SceneSpan::Canvas { start, len, clip } => SceneSpan::Canvas {
                    start: start + canvas_base,
                    len,
                    clip,
                },
                SceneSpan::LayerBegin {
                    bounds,
                    clip,
                    params,
                } => SceneSpan::LayerBegin {
                    bounds,
                    clip,
                    params: params + params_base,
                },
                SceneSpan::LayerEnd => SceneSpan::LayerEnd,
            };
            // `extend_span` respeta la barrera de `begin_layer` (la primera
            // primitiva no se fusiona con la última de fuera) y mantiene las
            // invariantes de fusión por contigüidad + clip idéntico.
            self.extend_span(remapped);
        }
        // Con un clip pedido y sin otra razón para componer, una matriz
        // identidad explícita evita que `end_layer` elida la capa (y el clip).
        let transform = transform.or_else(|| {
            (clip.is_some() && (opacity >= 1.0 || opacity.is_nan()))
                .then_some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
        });
        self.end_layer(capture, opacity, transform, clip, &[], None);
        // `end_layer` solo sube la revisión si emite marcadores; las tablas y
        // los spans ya cambiaron, así que la escena siempre debe invalidar la
        // copia del renderer.
        self.revision += 1;
        true
    }

    /// Añade un rect al final: se pintará encima de todos los anteriores
    /// (z-order implícito). Fusiona con el tramo anterior si también era de
    /// rects y comparte clip (`None` aquí: ver [`Self::push_clipped_rect`]
    /// para tramos con clip de scroll).
    pub fn push_rect(&mut self, rect: Rect) {
        self.push_clipped_rect(rect, None);
    }

    /// Igual que [`Self::push_rect`] pero el tramo resultante lleva el clip
    /// dado ([`ClipRect`] en px LÓGICOS, `None` = sin clip). El renderer
    /// aplica el clip con `set_scissor_rect` por tramo. Solo fusiona con el
    /// tramo anterior si es de rects Y tiene el MISMO clip.
    pub fn push_clipped_rect(&mut self, rect: Rect, clip: Option<ClipRect>) {
        let index = self.rects.len() as u32;
        self.rects.push(rect);
        self.extend_span(SceneSpan::Rects {
            start: index,
            len: 1,
            clip,
        });
        self.revision += 1;
    }

    /// Añade una sombra (`box-shadow`) al final del orden de dibujo.
    ///
    /// Fusiona con el tramo anterior solo si también es de sombras y comparte
    /// clip; el clip del ancestro recorta el dibujo con scissor, mientras que
    /// la caja propia NO recorta las sombras exteriores (semántica CSS).
    pub fn push_shadow(&mut self, shadow: SceneShadow) {
        self.push_clipped_shadow(shadow, None);
    }

    /// Igual que [`Self::push_shadow`] pero el tramo lleva el clip dado.
    pub fn push_clipped_shadow(&mut self, shadow: SceneShadow, clip: Option<ClipRect>) {
        let index = self.shadows.len() as u32;
        self.shadows.push(shadow);
        self.extend_span(SceneSpan::Shadows {
            start: index,
            len: 1,
            clip,
        });
        self.revision += 1;
    }

    /// Añade los runs de texto de UN widget de texto al final del orden de
    /// dibujo (encima de todo lo anterior). Fusiona con el tramo anterior si
    /// también era de texto y comparte clip.
    ///
    /// El tramo registra el RANGO DE INSTANCIAS de glifo (glifos de todos los
    /// runs aplanados), que es lo que el renderer usa para su
    /// `draw(start..start+len)` — ver [`SceneSpan::Text`].
    ///
    /// La emisión del árbol pasa UN span de texto POR RUN de parley; un
    /// widget con una sola fuente produce exactamente uno.
    pub fn push_text_spans(&mut self, spans: Vec<SceneTextSpan>) {
        self.push_clipped_text_spans(spans, None);
    }

    /// Igual que [`Self::push_text_spans`] pero el tramo resultante lleva el
    /// clip dado (ver [`Self::push_clipped_rect`]).
    pub fn push_clipped_text_spans(&mut self, spans: Vec<SceneTextSpan>, clip: Option<ClipRect>) {
        // Instancias de glifo del tramo: los glifos de todos los runs, en
        // orden. Sin glifos no hay tramo (ni draw call) que añadir.
        let glyphs: u32 = spans.iter().map(|span| span.glyphs.len() as u32).sum();
        if glyphs == 0 {
            return;
        }
        // Primer glifo global del tramo nuevo: el CONTADOR INCREMENTAL de
        // glifos ya en la escena (O(1)). Es exactamente la suma de
        // `glyphs.len()` de los spans previos (se mantienen sincronizados:
        // `clear` resetea el contador junto con la lista, ver el campo
        // `text_glyph_count`), sin re-sumar la lista entera por push.
        let start = self.text_glyph_count;
        self.text.extend(spans);
        self.text_glyph_count += glyphs;
        self.extend_span(SceneSpan::Text {
            start,
            len: glyphs,
            clip,
        });
        self.revision += 1;
    }

    /// Añade una textura al final del orden de dibujo (encima de todo lo
    /// anterior), intercalada en la MISMA secuencia de spans que rects y
    /// texto (ver [`SceneSpan::Texture`]). Tratamiento de clip idéntico al
    /// de [`Self::push_clipped_rect`]: `None` = sin clip; un clip de tamaño
    /// 0 se CONSERVA (el "skip draw" lo decide el renderer vía
    /// [`span_scissor`], nunca la escena). Fusiona con el tramo anterior si
    /// también era de texturas y comparte clip.
    pub fn push_texture(&mut self, rect: [f32; 4], texture: TextureId, clip: Option<ClipRect>) {
        let index = self.textures.len() as u32;
        self.textures.push(SceneTexture {
            rect,
            texture,
            clip,
        });
        self.extend_span(SceneSpan::Texture {
            start: index,
            len: 1,
            clip,
        });
        self.revision += 1;
    }

    /// Añade un canvas al final del orden de dibujo (encima de todo lo
    /// anterior), intercalado en la MISMA secuencia de spans que rects,
    /// texto y texturas (ver [`SceneSpan::Canvas`]). Tratamiento de clip
    /// idéntico al de [`Self::push_clipped_rect`]: `None` = sin clip; un
    /// clip de tamaño 0 se CONSERVA (el "skip draw" lo decide el renderer
    /// vía [`span_scissor`], nunca la escena). Fusiona con el tramo anterior
    /// si también era de canvases y comparte clip.
    pub fn push_canvas(&mut self, rect: [f32; 4], canvas: CanvasHandle, clip: Option<ClipRect>) {
        let index = self.canvases.len() as u32;
        self.canvases.push(SceneCanvas { rect, canvas, clip });
        self.extend_span(SceneSpan::Canvas {
            start: index,
            len: 1,
            clip,
        });
        self.revision += 1;
    }

    /// Añade `span` al final fusionándolo con el último tramo si es del mismo
    /// tipo, contiguo (misma lista, empieza donde acaba el anterior) y con el
    /// MISMO clip (un clip distinto exige un scissor distinto: nunca se
    /// fusionan).
    fn extend_span(&mut self, span: SceneSpan) {
        // Barrera de capa: la primera primitiva tras abrir una capa no puede
        // fusionarse con la última de fuera (sus marcadores aún no existen).
        if self.span_barrier {
            self.span_barrier = false;
            self.spans.push(span);
            return;
        }
        match (self.spans.last_mut(), span) {
            (
                Some(SceneSpan::Rects { start, len, clip }),
                SceneSpan::Rects {
                    start: new_start,
                    len: new_len,
                    clip: new_clip,
                },
            ) if *start + *len == new_start && *clip == new_clip => {
                *len += new_len;
            }
            (
                Some(SceneSpan::Shadows { start, len, clip }),
                SceneSpan::Shadows {
                    start: new_start,
                    len: new_len,
                    clip: new_clip,
                },
            ) if *start + *len == new_start && *clip == new_clip => {
                *len += new_len;
            }
            (
                Some(SceneSpan::Text { start, len, clip }),
                SceneSpan::Text {
                    start: new_start,
                    len: new_len,
                    clip: new_clip,
                },
            ) if *start + *len == new_start && *clip == new_clip => {
                *len += new_len;
            }
            (
                Some(SceneSpan::Texture { start, len, clip }),
                SceneSpan::Texture {
                    start: new_start,
                    len: new_len,
                    clip: new_clip,
                },
            ) if *start + *len == new_start && *clip == new_clip => {
                *len += new_len;
            }
            (
                Some(SceneSpan::Canvas { start, len, clip }),
                SceneSpan::Canvas {
                    start: new_start,
                    len: new_len,
                    clip: new_clip,
                },
            ) if *start + *len == new_start && *clip == new_clip => {
                *len += new_len;
            }
            _ => self.spans.push(span),
        }
    }

    /// Vacía la escena conservando la capacidad de los `Vec` (útil para
    /// reconstruir la escena cada frame sin re-alocar).
    pub fn clear(&mut self) {
        self.rects.clear();
        self.shadows.clear();
        self.text.clear();
        // El contador incremental de glifos se resetea JUNTO con la lista
        // que cuenta: un desincronismo dejaría `start` de spans posteriores
        // apuntando más allá de los glifos realmente emitidos.
        self.text_glyph_count = 0;
        self.textures.clear();
        self.canvases.clear();
        self.clip_shapes.clear();
        self.layer_params.clear();
        self.spans.clear();
        self.span_barrier = false;
        self.revision += 1;
    }

    /// Los rects en orden de emisión (primero = fondo, último = tope).
    ///
    /// OJO: el orden de DIBUJO real es el de [`Self::spans`], que puede
    /// intercalar texto entre rects.
    #[must_use]
    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    /// Las sombras en orden de emisión (referenciadas por los tramos
    /// [`SceneSpan::Shadows`]).
    ///
    /// OJO: el orden de DIBUJO real es el de [`Self::spans`]. La primera
    /// sombra de la lista CSS se empuja al final para quedar arriba.
    #[must_use]
    pub fn shadows(&self) -> &[SceneShadow] {
        &self.shadows
    }

    /// Los runs de texto en orden de emisión.
    #[must_use]
    pub fn text_spans(&self) -> &[SceneTextSpan] {
        &self.text
    }

    /// Las texturas en orden de emisión (referenciadas por los tramos
    /// [`SceneSpan::Texture`]).
    ///
    /// OJO: igual que [`Self::rects`], el orden de DIBUJO real es el de
    /// [`Self::spans`], que puede intercalar rects y texto entre texturas.
    #[must_use]
    pub fn textures(&self) -> &[SceneTexture] {
        &self.textures
    }

    /// Los canvases en orden de emisión (referenciados por los tramos
    /// [`SceneSpan::Canvas`]).
    ///
    /// OJO: igual que [`Self::rects`], el orden de DIBUJO real es el de
    /// [`Self::spans`], que puede intercalar rects, texto y texturas entre
    /// canvases.
    #[must_use]
    pub fn canvases(&self) -> &[SceneCanvas] {
        &self.canvases
    }

    /// Formas de `clip-path` resueltas, referenciadas por índice desde los
    /// tramos [`SceneSpan::LayerBegin`].
    #[must_use]
    pub fn clip_shapes(&self) -> &[ClipShape] {
        &self.clip_shapes
    }

    /// Parámetros de composición de las capas, referenciados por índice desde
    /// los tramos [`SceneSpan::LayerBegin`].
    #[must_use]
    pub fn layer_params(&self) -> &[LayerParams] {
        &self.layer_params
    }

    /// Los tramos de dibujo en orden de z-order EXACTO (ver la doc del
    /// módulo). El renderer hace un draw call por tramo.
    #[must_use]
    pub fn spans(&self) -> &[SceneSpan] {
        &self.spans
    }

    /// Cantidad de rects en la escena (los spans de texto no cuentan; ver
    /// [`Self::text_spans`]).
    #[must_use]
    pub fn len(&self) -> usize {
        self.rects.len()
    }

    /// ¿Escena sin primitivas de ningún tipo? (se pinta solo el clear color).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
            && self.shadows.is_empty()
            && self.text.is_empty()
            && self.textures.is_empty()
            && self.canvases.is_empty()
    }

    /// Revisión de la escena: sube en cada [`Self::push_rect`],
    /// [`Self::push_text_spans`], [`Self::push_texture`],
    /// [`Self::push_canvas`] y [`Self::clear`].
    ///
    /// El renderer lo combina con el scale factor para decidir si tiene que
    /// re-empaquetar y re-subir las instancias a la GPU.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Empaqueta los RECTS de la escena con `scale_factor` en `out` (que se
    /// vacía antes): el orden de `out` es el índice global de `rects`, el que
    /// referencian los spans [`SceneSpan::Rects`].
    ///
    /// Los rects degenerados (tamaño ≤ 0 tras escalar) NO se saltan: quedan
    /// como instancias de tamaño 0 cuyo SDF no pinta nada, de modo que el
    /// conteo de instancias siempre coincide con `rects().len()`.
    ///
    /// Escribe sobre un `Vec` del renderer para no alocar por frame.
    pub fn pack_into(&self, scale_factor: f64, out: &mut Vec<RectInstance>) {
        out.clear();
        out.reserve(self.rects.len());
        out.extend(self.rects.iter().map(|rect| rect.pack(scale_factor)));
    }

    /// Empaqueta las SOMBRAS de la escena con `scale_factor` en `out` (que se
    /// vacía antes). El orden coincide con `shadows()`, el que referencian los
    /// spans [`SceneSpan::Shadows`].
    pub fn pack_shadows_into(&self, scale_factor: f64, out: &mut Vec<ShadowInstance>) {
        out.clear();
        out.reserve(self.shadows.len());
        out.extend(self.shadows.iter().map(|shadow| shadow.pack(scale_factor)));
    }
}

/// ¿`point` está dentro de `rect` `[x, y, ancho, alto]`?
///
/// La caja es **half-open**: el borde derecho/inferior es EXCLUYENTE
/// (`x < x + w`), la convención estándar de hit-testing — un punto exactamente
/// en la frontera entre dos widgets pegados le pertenece al de la derecha/abajo
/// y jamás a los dos. Robusto a NaN (las comparaciones con NaN son `false`).
#[must_use]
pub fn rect_contains(rect: [f32; 4], point: [f32; 2]) -> bool {
    point[0] >= rect[0]
        && point[0] < rect[0] + rect[2]
        && point[1] >= rect[1]
        && point[1] < rect[1] + rect[3]
}

/// ¿El punto pasa el clip? `None` = sin clip (siempre pasa).
///
/// Es el predicado que usa el hit-testing del input para respetar la ventana
/// de los contenedores scrolleables: un punto fuera del viewport de un scroll
/// jamás pega a un hijo desbordado (ver [`intersect_clips`]).
#[must_use]
pub fn clip_contains_point(clip: Option<ClipRect>, point: [f32; 2]) -> bool {
    clip.is_none_or(|rect| rect_contains(rect, point))
}

/// Intersección de dos clips (`None` = sin clip = rectángulo infinito).
///
/// * Cualquiera `None` → el otro (sin clip no restringe).
/// * Ambos `Some` → la intersección geométrica; si no se solapan, el
///   resultado es un rect VACÍO (ancho o alto 0, anclado en la esquina del
///   encuentro) que el renderer convierte en "skip draw" vía [`span_scissor`].
/// * Robusto a NaN: el ancho/alto resultante queda FINITO y ≥ 0 (`max`/`min`
///   descartan el operando NaN y la resta se sanea a 0). Una posición NaN
///   solo puede heredarse si AMBOS clips la traen; los consumidores la
///   tratan como "nunca dentro" ([`clip_contains_point`]) o "Skip"
///   ([`span_scissor`]).
#[must_use]
pub fn intersect_clips(a: Option<ClipRect>, b: Option<ClipRect>) -> Option<ClipRect> {
    match (a, b) {
        (None, clip) => clip,
        (clip, None) => clip,
        (Some([ax, ay, aw, ah]), Some([bx, by, bw, bh])) => {
            let left = ax.max(bx);
            let top = ay.max(by);
            let right = (ax + aw).min(bx + bw);
            let bottom = (ay + ah).min(by + bh);
            Some([left, top, (right - left).max(0.0), (bottom - top).max(0.0)])
        }
    }
}

/// Une `rect` (px lógicos) con los bounds acumulados. Ignora rectángulos no
/// finitos y normaliza tamaños negativos a cero; `None` es el acumulador
/// vacío. Solo lo usa el cálculo de bounds de las capas de opacidad.
fn union_bounds(acc: Option<[f32; 4]>, rect: [f32; 4]) -> Option<[f32; 4]> {
    if !rect.iter().all(|value| value.is_finite()) {
        return acc;
    }
    let rect = [rect[0], rect[1], rect[2].max(0.0), rect[3].max(0.0)];
    match acc {
        None => Some(rect),
        Some(acc) => {
            let left = acc[0].min(rect[0]);
            let top = acc[1].min(rect[1]);
            let right = (acc[0] + acc[2]).max(rect[0] + rect[2]);
            let bottom = (acc[1] + acc[3]).max(rect[1] + rect[3]);
            Some([left, top, right - left, bottom - top])
        }
    }
}

/// AABB de los `bounds` en el espacio LOCAL de una capa, compuestos al espacio
/// del padre: una capa 3D lleva `homography` (row-major) y una 2D su matriz
/// afín `[a, b, c, d, tx, ty]`. Sin transformación devuelve los bounds tal
/// cual. Lo usa [`Scene::capture_bounds`] para incorporar una capa interna al
/// padre en el espacio de ESTE (no en el local del hijo).
fn transform_layer_bounds(
    bounds: [f32; 4],
    transform: Option<[f32; 6]>,
    homography: Option<[f32; 9]>,
) -> [f32; 4] {
    if let Some(homography) = homography {
        return project_homography_bounds(bounds, homography);
    }
    let Some([a, b, c, d, tx, ty]) = transform else {
        return bounds;
    };
    let [x, y, width, height] = bounds;
    let corners = [
        [x, y],
        [x + width, y],
        [x, y + height],
        [x + width, y + height],
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for [px, py] in corners {
        let transformed_x = a * px + c * py + tx;
        let transformed_y = b * px + d * py + ty;
        min_x = min_x.min(transformed_x);
        min_y = min_y.min(transformed_y);
        max_x = max_x.max(transformed_x);
        max_y = max_y.max(transformed_y);
    }
    [min_x, min_y, max_x - min_x, max_y - min_y]
}

/// AABB de las cuatro esquinas de `bounds` proyectadas por una homografía
/// row-major `[h00..h22]`, con división por `w`.
///
/// Si alguna esquina cae en/tras el plano de la cámara (`w <= 0`) o no es
/// finita, la proyección no está acotada: se devuelve una caja CONSERVADORA
/// que une los bounds locales con las esquinas que sí se proyectaron. Así el
/// padre nunca descarta el contenido de una capa 3D con perspectiva extrema
/// (el árbol ya poda los casos sin ninguna esquina visible).
fn project_homography_bounds(bounds: [f32; 4], homography: [f32; 9]) -> [f32; 4] {
    let [h00, h01, h02, h10, h11, h12, h20, h21, h22] = homography;
    let [x, y, width, height] = bounds;
    let corners = [
        [x, y],
        [x + width, y],
        [x, y + height],
        [x + width, y + height],
    ];
    let mut projected: Option<[f32; 4]> = None;
    let mut all_valid = true;
    for [px, py] in corners {
        let w = h20 * px + h21 * py + h22;
        if !w.is_finite() || w <= 0.0 {
            all_valid = false;
            continue;
        }
        let projected_x = (h00 * px + h01 * py + h02) / w;
        let projected_y = (h10 * px + h11 * py + h12) / w;
        if !projected_x.is_finite() || !projected_y.is_finite() {
            all_valid = false;
            continue;
        }
        projected = union_bounds(projected, [projected_x, projected_y, 0.0, 0.0]);
    }
    match (all_valid, projected) {
        (true, Some(projected)) => projected,
        // Conservador: conserva también la caja local cuando la proyección no
        // es un cuadrilátero acotado.
        _ => union_bounds(Some(bounds), projected.unwrap_or(bounds)).unwrap_or(bounds),
    }
}

/// Índice del [`SceneSpan::LayerEnd`] que cierra la capa abierta en `begin`
/// (anidamiento LIFO). Si la escena viniera inconsistente, devuelve `end`
/// (exclusivo), de modo que el llamador termina el recorrido sin cortar.
fn layer_end_index(spans: &[SceneSpan], begin: usize, end: usize) -> usize {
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

/// Recorta `bounds` por el clip EFECTIVO de su span. Un clip vacío o una
/// intersección sin área devuelven `None`: esa primitiva no aporta a la capa
/// (el renderer tampoco la dibujaría).
fn clip_bounds(bounds: [f32; 4], clip: Option<ClipRect>) -> Option<[f32; 4]> {
    let bounds = intersect_clips(Some(bounds), clip)?;
    (bounds[2] > 0.0 && bounds[3] > 0.0 && bounds[2].is_finite() && bounds[3].is_finite())
        .then_some(bounds)
}

/// Bounds conservadores de un run de texto: cubre descendentes, itálica y
/// emoji. Sin métricas de ascent/descent por run, se usa
/// `top = baseline - 1.2·font_size`, `bottom = baseline + 0.4·font_size` y un
/// margen horizontal de `0.25·font_size` a cada lado del avance. Los glifos de
/// ancho cero (marcas combinadas o posiciones duplicadas) se ignoran.
fn text_run_bounds(run: &SceneTextSpan) -> Option<[f32; 4]> {
    let font_size = if run.font_size.is_finite() {
        run.font_size.max(0.0)
    } else {
        0.0
    };
    if font_size <= 0.0 {
        return None;
    }
    let mut bounds = None;
    for (index, glyph) in run.glyphs.iter().enumerate() {
        if !glyph.x.is_finite() || !glyph.y.is_finite() {
            continue;
        }
        let advance = match run.glyphs.get(index + 1) {
            Some(next) if next.x.is_finite() => next.x - glyph.x,
            // Último glifo: sin su avance real, un `font_size` es conservador.
            _ => font_size,
        };
        if advance <= 0.0 {
            continue;
        }
        bounds = union_bounds(
            bounds,
            [
                run.origin[0] + glyph.x - font_size * 0.25,
                run.origin[1] + glyph.y - font_size * 1.2,
                advance + font_size * 0.5,
                font_size * 1.6,
            ],
        );
    }
    bounds
}

/// Scissor efectivo de un tramo: lo que el renderer aplica por span antes de
/// su draw call (o "no dibujar nada").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanScissor {
    /// Tramo sin clip (`clip: None`): scissor = framebuffer completo.
    /// Equivale a no tocar el scissor del render pass.
    Full,
    /// El clip quedó vacío tras clamps/conversiones: saltar el draw por
    /// completo (un scissor de tamaño 0 entraría en pánico en la validación
    /// de wgpu).
    Skip,
    /// Rect de scissor en px **FÍSICOS** `(x, y, ancho, alto)`, ya clampeado
    /// al framebuffer y con tamaño ≥ 1×1 (contrato de `set_scissor_rect`).
    Rect(u32, u32, u32, u32),
}

/// Convierte el clip LÓGICO de un tramo en el scissor FÍSICO que consume
/// `RenderPass::set_scissor_rect`.
///
/// * `scale_factor` ≤ 0 se trata como 1.0 (blindaje, igual que
///   [`crate::renderer::Renderer::logical_size`]).
/// * Los bordes se convierten con `floor` (esquina sup-izq) y `ceil`
///   (esquina inf-der): el scissor es CONSERVADOR — nunca corta un píxel
///   visible — y exacto con layouts de px enteros (el caso común).
/// * El rect se clampa al framebuffer; vacío (ancho o alto 0) →
///   [`SpanScissor::Skip`]. Sanea NaN/infinito: nunca produce un rect inválido
///   (wgpu paniquearía).
#[must_use]
pub fn span_scissor(
    clip: Option<ClipRect>,
    scale_factor: f64,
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

    // Bordes físicos. `f32::max/min` descartan NaN, así que un clip NaN
    // degenera en vacío (Skip) en vez de un `as u32` indefinido.
    let left = (f64::from(x) * scale).floor().max(0.0).min(fb_w);
    let top = (f64::from(y) * scale).floor().max(0.0).min(fb_h);
    let right = (f64::from(x + width) * scale).ceil().max(0.0).min(fb_w);
    let bottom = (f64::from(y + height) * scale).ceil().max(0.0).min(fb_h);

    let x0 = left as u32;
    let y0 = top as u32;
    let x1 = (right as u32).max(x0);
    let y1 = (bottom as u32).max(y0);
    if x1 == x0 || y1 == y0 {
        return SpanScissor::Skip;
    }
    SpanScissor::Rect(x0, y0, x1 - x0, y1 - y0)
}

/// Referencia CPU de la composición de color de `fs_main` en
/// `shaders/rects.wgsl`.
///
/// **Debe mantenerse SINCRONIZADA con `rects.wgsl`**: replica exactamente la
/// fórmula del fragment shader — `b = 1 − cov_inner`,
/// `inside = border·b + fill·(1 − border.a·b)`, `bordered = inside·cov_outer`,
/// y sin borde `fill·cov_outer`. Los colores son **premultiplicados** (rgb ya
/// escalado por su alpha; el canal `[3]` es el alpha original). Solo existe
/// como oráculo de tests, de ahí que no se use en el pipeline real.
///
/// `has_border == false` ignora `border` y `cov_inner` y devuelve
/// `fill * cov_outer` exacto.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn composite_rect_reference(
    fill: [f32; 4],
    border: [f32; 4],
    cov_outer: f32,
    cov_inner: f32,
    has_border: bool,
) -> [f32; 4] {
    let base = [
        fill[0] * cov_outer,
        fill[1] * cov_outer,
        fill[2] * cov_outer,
        fill[3] * cov_outer,
    ];
    if !has_border {
        return base;
    }
    // Mismo orden de operaciones que el WGSL: primero border·b, después
    // fill·(1 − border.a·b), y la cobertura exterior una sola vez al final.
    let b = 1.0 - cov_inner;
    let inside = [
        border[0] * b + fill[0] * (1.0 - border[3] * b),
        border[1] * b + fill[1] * (1.0 - border[3] * b),
        border[2] * b + fill[2] * (1.0 - border[3] * b),
        border[3] * b + fill[3] * (1.0 - border[3] * b),
    ];
    [
        inside[0] * cov_outer,
        inside[1] * cov_outer,
        inside[2] * cov_outer,
        inside[3] * cov_outer,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Comparación exacta de f32 con mensaje de contexto.
    fn assert_f32_eq(actual: f32, expected: f32, ctx: &str) {
        assert_eq!(actual, expected, "{ctx}");
    }

    fn assert_slice_f32_eq(actual: &[f32], expected: &[f32], ctx: &str) {
        assert_eq!(actual.len(), expected.len(), "{ctx}: longitudes");
        for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
            assert_f32_eq(*a, *e, &format!("{ctx}[{i}]"));
        }
    }

    #[test]
    fn packing_matches_scale_factor_1_and_2() {
        let rect = Rect::new([10.5, 20.25], [30.5, 40.75], 6.0, [1.0, 1.0, 1.0, 1.0]);

        // Escala 1: identidad exacta (px lógicos == px físicos).
        let packed = rect.pack(1.0);
        assert_slice_f32_eq(
            &packed.pos_size,
            &[10.5, 20.25, 30.5, 40.75],
            "pos_size @ escala 1",
        );
        assert_f32_eq(packed.radius_px(), 6.0, "radio @ escala 1");

        // Escala 2 (Retina): todo se dobla exactamente en f32.
        let packed = rect.pack(2.0);
        assert_slice_f32_eq(
            &packed.pos_size,
            &[21.0, 40.5, 61.0, 81.5],
            "pos_size @ escala 2",
        );
        assert_f32_eq(packed.radius_px(), 12.0, "radio @ escala 2");

        // Escala 1.5: valores fraccionales se conservan sin redondear a px
        // (decisión documentada: el AA del SDF cubre píxeles fraccionales).
        let packed = rect.pack(1.5);
        assert_f32_eq(packed.pos_size[0], 15.75, "x @ escala 1.5");
        assert_f32_eq(packed.pos_size[3], 61.125, "alto @ escala 1.5");
    }

    #[test]
    fn packed_color_keeps_alpha_and_pre_multiplies_rgb() {
        // REGRESIÓN del layout: el alpha ORIGINAL debe viajar en color[3]
        // (el blending One/OneMinusSrcAlpha lo necesita como canal de salida)
        // y el rgb debe ir premultiplicado; el radio va aparte en shape[0].
        let rect = Rect::new([0.0, 0.0], [100.0, 50.0], 8.0, [0.5, 0.5, 0.5, 0.25]);
        let packed = rect.pack(1.0);

        let linear = srgb_to_linear([0.5, 0.5, 0.5, 0.25]);
        assert_slice_f32_eq(
            &packed.color,
            &[linear[0] * 0.25, linear[1] * 0.25, linear[2] * 0.25, 0.25],
            "rgb premultiplicado + alpha intacto",
        );
        assert_f32_eq(
            packed.radius_px(),
            8.0,
            "radio en shape, no mezclado con el color",
        );
    }

    #[test]
    fn instances_preserve_insertion_order_z_order() {
        // Tres rects solapados: el orden de las instancias DEBE ser el de
        // inserción, porque el pipeline pinta instancias en orden (el último
        // rect queda arriba).
        let mut scene = Scene::new();
        scene.push_rect(Rect::new(
            [0.0, 0.0],
            [100.0, 100.0],
            0.0,
            [1.0, 0.0, 0.0, 1.0],
        ));
        scene.push_rect(Rect::new(
            [50.0, 0.0],
            [100.0, 100.0],
            0.0,
            [0.0, 1.0, 0.0, 1.0],
        ));
        scene.push_rect(Rect::new(
            [25.0, 50.0],
            [100.0, 100.0],
            0.0,
            [0.0, 0.0, 1.0, 1.0],
        ));

        let mut packed = Vec::new();
        scene.pack_into(1.0, &mut packed);

        assert_eq!(packed.len(), 3, "una instancia por rect");
        let xs: Vec<f32> = packed.iter().map(|inst| inst.pos_size[0]).collect();
        assert_slice_f32_eq(&xs, &[0.0, 50.0, 25.0], "orden de x == orden de push");
        let reds: Vec<f32> = packed.iter().map(|inst| inst.color[0]).collect();
        assert_slice_f32_eq(&reds, &[1.0, 0.0, 0.0], "rojo primero, azul al final");
    }

    #[test]
    fn premultiplied_linear_color_scales_with_alpha() {
        let rgb = [0.25, 0.5, 0.75];

        // Alpha 0 → rgb 0 (no hay color sin alpha).
        let zero = premultiplied_linear_from_srgb([rgb[0], rgb[1], rgb[2], 0.0]);
        assert_slice_f32_eq(&zero, &[0.0, 0.0, 0.0, 0.0], "alpha 0");

        // Alpha 1 → rgb = lineal, sin cambio por premultiplicar.
        let opaque = premultiplied_linear_from_srgb([rgb[0], rgb[1], rgb[2], 1.0]);
        let expected = srgb_to_linear([rgb[0], rgb[1], rgb[2], 1.0]);
        assert_slice_f32_eq(&opaque, &expected, "alpha 1");

        // Alpha 0.5 → rgb = lineal × 0.5 (multiplicar por 0.5 es exacto f32).
        let half = premultiplied_linear_from_srgb([rgb[0], rgb[1], rgb[2], 0.5]);
        let linear = srgb_to_linear([rgb[0], rgb[1], rgb[2], 0.5]);
        assert_slice_f32_eq(
            &half,
            &[linear[0] * 0.5, linear[1] * 0.5, linear[2] * 0.5, 0.5],
            "alpha 0.5",
        );

        // Alpha fuera de rango se clampa (no invierte el blending).
        let over = premultiplied_linear_from_srgb([rgb[0], rgb[1], rgb[2], 2.0]);
        assert_f32_eq(over[3], 1.0, "alpha 2.0 clamped a 1.0");
    }

    #[test]
    fn capacity_grows_and_reports_noop() {
        // Sin capacidad previa: arranca en el mínimo.
        assert_eq!(grown_capacity(0, 1), Some(MIN_INSTANCE_CAPACITY));
        // La capacidad inicial (256) cubre hasta 256 instancias sin re-alocar.
        assert_eq!(
            grown_capacity(MIN_INSTANCE_CAPACITY, MIN_INSTANCE_CAPACITY),
            None
        );
        assert_eq!(
            grown_capacity(MIN_INSTANCE_CAPACITY, MIN_INSTANCE_CAPACITY - 1),
            None
        );
        // Un rect más: duplica.
        assert_eq!(
            grown_capacity(MIN_INSTANCE_CAPACITY, MIN_INSTANCE_CAPACITY + 1),
            Some(MIN_INSTANCE_CAPACITY * 2)
        );
        // needed manda sobre el duplicado si es mayor.
        assert_eq!(grown_capacity(512, 1000), Some(1024));
        assert_eq!(grown_capacity(1024, 5000), Some(5000));
        // Y el crecimiento respeta el mínimo cuando current era 0.
        assert_eq!(grown_capacity(4, 8), Some(MIN_INSTANCE_CAPACITY));
    }

    #[test]
    fn scene_growth_repacks_into_larger_capacity() {
        // La escena crece por encima de la capacidad inicial: pack_into
        // entrega TODAS las instancias (la decisión de re-alocar la toma
        // grown_capacity, que ya está testeada; aquí se prueba el flujo
        // completo sin GPU).
        let mut scene = Scene::new();
        for i in 0..MIN_INSTANCE_CAPACITY + 50 {
            scene.push_rect(Rect::new([i as f32, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        }
        let mut packed = Vec::new();
        scene.pack_into(1.0, &mut packed);
        assert_eq!(packed.len(), MIN_INSTANCE_CAPACITY + 50);

        assert_eq!(
            grown_capacity(MIN_INSTANCE_CAPACITY, packed.len()),
            Some(512)
        );
    }

    #[test]
    fn corner_radius_is_clamped_to_half_min_side() {
        // Radio > mitad del lado menor: se clampea a la mitad (círculo), en
        // px FÍSICOS y tras escalar.
        let rect = Rect::new([0.0, 0.0], [100.0, 50.0], 999.0, [1.0; 4]);
        assert_f32_eq(rect.pack(1.0).radius_px(), 25.0, "clamp @ escala 1");
        assert_f32_eq(
            rect.pack(2.0).radius_px(),
            50.0,
            "clamp @ escala 2 (px físicos)",
        );
        // El clamp de la escala 2 no es el de la escala 1 re-escalado por
        // error: 999 lógico daría 1998 px, clampeado a 50 = mitad de 100 px.
        let rect_small_scale = Rect::new([0.0, 0.0], [100.0, 50.0], 30.0, [1.0; 4]);
        assert_f32_eq(rect_small_scale.pack(1.0).radius_px(), 25.0, "30 > 25 → 25");
        // A escala 0.5 el rect mide 50×25 px físicos → mitad del lado menor
        // = 12.5 px: el clamp se aplica SIEMPRE en px físicos.
        assert_f32_eq(
            rect_small_scale.pack(0.5).radius_px(),
            12.5,
            "30 lógico → 15 px → clamp a 12.5 px",
        );

        // Radio negativo: clamp a 0 (rect cuadrado), nunca un SDF invertido.
        let negative = Rect::new([0.0, 0.0], [100.0, 50.0], -4.0, [1.0; 4]);
        assert_f32_eq(negative.pack(1.0).radius_px(), 0.0, "radio negativo → 0");

        // Radio exactamente válido se conserva.
        let exact = Rect::new([0.0, 0.0], [100.0, 50.0], 20.0, [1.0; 4]);
        assert_f32_eq(
            exact.pack(1.0).radius_px(),
            20.0,
            "radio válido sin cambios",
        );
    }

    #[test]
    fn negative_and_zero_sizes_are_flattened() {
        let negative = Rect::new([10.0, 10.0], [-100.0, 50.0], 0.0, [1.0; 4]);
        let packed = negative.pack(2.0);
        assert_f32_eq(packed.pos_size[2], 0.0, "ancho negativo → 0");
        assert_f32_eq(packed.pos_size[3], 100.0, "alto positivo sin cambios");

        let zero = Rect::new([0.0, 0.0], [0.0, 0.0], 0.0, [1.0; 4]);
        assert_slice_f32_eq(
            &zero.pack(1.0).pos_size,
            &[0.0, 0.0, 0.0, 0.0],
            "rect degenerado",
        );
    }

    #[test]
    fn revision_bumps_on_push_and_clear() {
        let mut scene = Scene::new();
        assert_eq!(scene.revision(), 0);
        scene.push_rect(Rect::new([0.0; 2], [1.0; 2], 0.0, [1.0; 4]));
        let after_push = scene.revision();
        assert_eq!(after_push, 1, "cada push sube la revisión");
        scene.clear();
        assert!(scene.is_empty(), "clear vacía la escena");
        assert_eq!(scene.revision(), after_push + 1, "clear también sube");
        // Y pack_into entrega el mismo orden que rects().
        scene.push_rect(Rect::new([0.0; 2], [1.0; 2], 0.0, [1.0; 4]));
        let mut packed = Vec::new();
        scene.pack_into(1.0, &mut packed);
        assert_eq!(packed.len(), scene.rects().len());
    }

    #[test]
    fn instance_bytes_round_trip_through_documented_layout() {
        // Serialización: los 80 bytes deben reconstruir los 16 f32 y los 4
        // u32 en orden native-endian (es el contrato con queue.write_buffer).
        let instance = RectInstance {
            pos_size: [21.0, 40.5, 61.0, 81.5],
            color: [0.25, 0.5, 0.75, 0.5],
            border_color: [0.6, 0.7, 0.8, 0.9],
            gradient_color: [0.11, 0.22, 0.33, 0.44],
            shape: [12.0f32.to_bits(), pack2x16(1.0, 2.0), pack2x16(3.0, 4.0), 1],
        };
        let bytes = instance.to_bytes();
        assert_eq!(bytes.len(), INSTANCE_SIZE_BYTES);

        let floats = [
            instance.pos_size[0],
            instance.pos_size[1],
            instance.pos_size[2],
            instance.pos_size[3],
            instance.color[0],
            instance.color[1],
            instance.color[2],
            instance.color[3],
            instance.border_color[0],
            instance.border_color[1],
            instance.border_color[2],
            instance.border_color[3],
        ];
        for (i, value) in floats.iter().enumerate() {
            let chunk: [u8; 4] = bytes[i * 4..][..4].try_into().expect("chunk de 4 bytes");
            assert_eq!(chunk, value.to_ne_bytes(), "f32 #{i} serializado");
        }
        for (i, value) in instance.gradient_color.iter().enumerate() {
            let offset = 64 + i * 4;
            let chunk: [u8; 4] = bytes[offset..][..4].try_into().expect("stop de gradiente");
            assert_eq!(chunk, value.to_ne_bytes(), "stop de gradiente #{i}");
        }
        for (i, value) in instance.shape.iter().enumerate() {
            let offset = 48 + i * 4;
            let chunk: [u8; 4] = bytes[offset..offset + 4]
                .try_into()
                .expect("chunk de 4 bytes");
            assert_eq!(chunk, value.to_ne_bytes(), "u32 shape #{i} serializado");
        }
        // Los accesores respetan la tabla del layout: radio, grosores y flag.
        assert_f32_eq(instance.radius_px(), 12.0, "radio desde shape[0]");
        assert_slice_f32_eq(
            &instance.border_widths_px(),
            &[1.0, 2.0, 3.0, 4.0],
            "grosores l,t,r,b desde f16",
        );
        assert!(instance.has_border(), "flags bit0");
    }

    #[test]
    fn packing_matches_non_integer_scale_factors() {
        // Escalas NO enteras (1.5x típico de Windows/ Linux híbridos, 1.25x
        // del 125% de Windows): posición Y tamaño completos, sin redondeo a
        // píxel — la decisión documentada en `logical_to_px` es dejar px
        // fraccionales y que el AA del SDF los cubra. Todos los valores son
        // exactos en f32 (racionales diádicos × 3/2 o × 5/4).
        let rect = Rect::new([10.0, 20.0], [30.0, 40.0], 8.0, [1.0; 4]);

        let packed = rect.pack(1.5);
        assert_slice_f32_eq(
            &packed.pos_size,
            &[15.0, 30.0, 45.0, 60.0],
            "pos_size @ escala 1.5",
        );
        assert_f32_eq(packed.radius_px(), 12.0, "radio @ escala 1.5");

        let packed = rect.pack(1.25);
        assert_slice_f32_eq(
            &packed.pos_size,
            &[12.5, 25.0, 37.5, 50.0],
            "pos_size @ escala 1.25",
        );
        assert_f32_eq(packed.radius_px(), 10.0, "radio @ escala 1.25");

        // Coordenadas lógicas fraccionales: 10.5·1.5 = 15.75 exacto, nunca
        // 15 ni 16 (redondear posición y tamaño por separado acumularía
        // huecos/solapes entre rects adyacentes).
        let fractional = Rect::new([10.5, 20.25], [30.5, 40.75], 0.0, [1.0; 4]);
        assert_slice_f32_eq(
            &fractional.pack(1.5).pos_size,
            &[15.75, 30.375, 45.75, 61.125],
            "lógicos fraccionales @ 1.5",
        );
        assert_slice_f32_eq(
            &fractional.pack(1.25).pos_size,
            &[13.125, 25.3125, 38.125, 50.9375],
            "lógicos fraccionales @ 1.25",
        );
    }

    #[test]
    fn radius_clamp_boundary_is_inclusive_and_degenerate_cases_flatten() {
        // FRONTERA EXACTA: radio == mitad del lado menor es un valor VÁLIDO
        // y debe conservarse tal cual (el clamp solo recorta lo ESTRICTAMENTE
        // mayor): 100×50 con radio 25.0 ya es un círculo perfecto.
        let circle = Rect::new([0.0, 0.0], [100.0, 50.0], 25.0, [1.0; 4]);
        assert_f32_eq(
            circle.pack(1.0).radius_px(),
            25.0,
            "radio == mitad exacta @ 1",
        );

        // La frontera se evalúa en px FÍSICOS: a escala 2 el rect mide
        // 200×100 px y el radio lógico 25 → 50 px físicos, justo la mitad
        // del lado menor físico: sigue en el límite y se conserva.
        assert_f32_eq(
            circle.pack(2.0).radius_px(),
            50.0,
            "radio == mitad exacta @ 2",
        );

        // Un radio negativo se aplasta a 0 también en escalas no enteras.
        let negative = Rect::new([0.0, 0.0], [100.0, 50.0], -4.0, [1.0; 4]);
        assert_f32_eq(
            negative.pack(1.5).radius_px(),
            0.0,
            "radio negativo @ 1.5 → 0",
        );

        // Rect degenerado (0×0): mitad del lado menor = 0 → CUALQUIER radio
        // (incluso uno válido como 3.0) clampa a 0; no hay esquinas en un
        // rect sin área.
        let degenerate = Rect::new([5.0, 5.0], [0.0, 0.0], 3.0, [1.0; 4]);
        assert_f32_eq(
            degenerate.pack(1.0).radius_px(),
            0.0,
            "radio en rect 0×0 → 0",
        );
    }

    #[test]
    fn non_finite_radius_and_sizes_flatten_to_zero() {
        // REGRESIÓN del saneamiento de NaN: `f32::clamp` PROPAGA NaN, y un
        // NaN en shape[0] llegaría al SDF de la GPU con resultado indefinido.
        // El empaquetado lo aplasta a 0 (rect cuadrado) — igual que los
        // tamaños NaN ya se aplastan con `.max(0.0)` (en Rust, max/min
        // devuelven el otro operando si hay NaN por medio).
        let nan_radius = Rect::new([0.0, 0.0], [100.0, 50.0], f32::NAN, [1.0; 4]);
        assert_f32_eq(nan_radius.pack(1.0).radius_px(), 0.0, "radio NaN → 0");
        assert_f32_eq(
            nan_radius.pack(2.0).radius_px(),
            0.0,
            "radio NaN @ escala 2 → 0",
        );

        // Radio +infinito (no NaN, pero tampoco válido): se clampea al
        // máximo geométrico, la mitad del lado menor.
        let inf_radius = Rect::new([0.0, 0.0], [100.0, 50.0], f32::INFINITY, [1.0; 4]);
        assert_f32_eq(inf_radius.pack(1.0).radius_px(), 25.0, "radio +inf → mitad");

        // Tamaño NaN → 0: el rect degenera (el SDF no pinta nada) y jamás
        // viaja un NaN en pos_size.zw.
        let nan_size = Rect::new([0.0, 0.0], [f32::NAN, 40.0], 0.0, [1.0; 4]);
        let packed = nan_size.pack(1.0);
        assert_f32_eq(packed.pos_size[2], 0.0, "ancho NaN → 0");
        assert_f32_eq(packed.pos_size[3], 40.0, "alto finito intacto");
    }

    #[test]
    fn pack_alpha_boundaries_reach_the_packed_layout() {
        // Los extremos de alpha atravesando TODO el camino de empaquetado
        // (Rect::pack → RectInstance), que es lo que consume la GPU:
        //
        // alpha 0.0 → rgb premultiplicado = 0 y alpha 0: instancia invisible
        // (con blending One/OneMinusSrcAlpha no aporta nada al framebuffer).
        let invisible = Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [0.8, 0.6, 0.4, 0.0]);
        assert_slice_f32_eq(
            &invisible.pack(1.0).color,
            &[0.0, 0.0, 0.0, 0.0],
            "alpha 0.0 → color todo a 0",
        );

        // alpha 1.0 → rgb = lineal exacto (multiplicar por 1.0 es identidad
        // en f32) y alpha intacta: la premultiplicación no se nota.
        let rgb = [0.8, 0.6, 0.4];
        let opaque = Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [rgb[0], rgb[1], rgb[2], 1.0]);
        let linear = srgb_to_linear([rgb[0], rgb[1], rgb[2], 1.0]);
        assert_slice_f32_eq(
            &opaque.pack(1.0).color,
            &[linear[0], linear[1], linear[2], 1.0],
            "alpha 1.0 → rgb lineal sin tocar",
        );
    }

    #[test]
    fn packed_bytes_match_documented_offsets() {
        // REGRESIÓN de offsets: los 80 bytes colocan cada campo en el offset
        // documentado en la tabla de `RectInstance` — 0/4/8/12 = pos_size,
        // 16/20/24/28 = color (alpha SIN premultiplicar en 28),
        // 32/36/40/44 = border_color, 48 = radio (bits f32),
        // 52/56 = grosores f16, 60 = flags, 64..80 = stop final. Valores
        // TODOS distintos para que cualquier permutación de campos falle.
        let shape = [0.5f32.to_bits(), pack2x16(1.5, 2.5), pack2x16(3.5, 4.5), 7];
        let instance = RectInstance {
            pos_size: [1.0, 2.0, 3.0, 4.0],
            color: [0.1, 0.2, 0.3, 0.4],
            border_color: [0.5, 0.6, 0.7, 0.8],
            gradient_color: [0.9, 0.8, 0.7, 0.6],
            shape,
        };
        let bytes = instance.to_bytes();

        let read_f32 = |offset: usize| -> f32 {
            let chunk: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
            f32::from_ne_bytes(chunk)
        };
        let read_u32 = |offset: usize| -> u32 {
            let chunk: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
            u32::from_ne_bytes(chunk)
        };

        assert_f32_eq(read_f32(0), 1.0, "offset 0 → pos_size[0] (x)");
        assert_f32_eq(read_f32(4), 2.0, "offset 4 → pos_size[1] (y)");
        assert_f32_eq(read_f32(8), 3.0, "offset 8 → pos_size[2] (ancho)");
        assert_f32_eq(read_f32(12), 4.0, "offset 12 → pos_size[3] (alto)");
        assert_f32_eq(read_f32(16), 0.1, "offset 16 → color[0] (r premul)");
        assert_f32_eq(read_f32(20), 0.2, "offset 20 → color[1] (g premul)");
        assert_f32_eq(read_f32(24), 0.3, "offset 24 → color[2] (b premul)");
        assert_f32_eq(read_f32(28), 0.4, "offset 28 → color[3] (alpha INTACTO)");
        assert_f32_eq(read_f32(32), 0.5, "offset 32 → border_color[0]");
        assert_f32_eq(read_f32(36), 0.6, "offset 36 → border_color[1]");
        assert_f32_eq(read_f32(40), 0.7, "offset 40 → border_color[2]");
        assert_f32_eq(read_f32(44), 0.8, "offset 44 → border_color[3]");
        assert_eq!(read_u32(48), shape[0], "offset 48 → radio (bits)");
        assert_eq!(read_u32(52), shape[1], "offset 52 → pack2x16(l, t)");
        assert_eq!(read_u32(56), shape[2], "offset 56 → pack2x16(r, b)");
        assert_eq!(read_u32(60), shape[3], "offset 60 → flags");
        assert_f32_eq(read_f32(64), 0.9, "offset 64 → gradient_color[0]");
        assert_f32_eq(read_f32(68), 0.8, "offset 68 → gradient_color[1]");
        assert_f32_eq(read_f32(72), 0.7, "offset 72 → gradient_color[2]");
        assert_f32_eq(read_f32(76), 0.6, "offset 76 → gradient_color[3]");
        assert_eq!(INSTANCE_SIZE_BYTES, 80, "instancia de 80 B");
    }

    #[test]
    fn border_widths_are_scaled_exactly_once_at_1_2_and_1_5() {
        // Grosores LÓGICOS [l,t,r,b] × scale una sola vez. Los valores son
        // exactos en f16 para comparar sin tolerancia.
        let rect = Rect::new([0.0, 0.0], [100.0, 100.0], 0.0, [1.0; 4])
            .with_border([2.0, 3.0, 4.0, 5.0], [1.0, 1.0, 1.0, 1.0]);

        assert_slice_f32_eq(
            &rect.pack(1.0).border_widths_px(),
            &[2.0, 3.0, 4.0, 5.0],
            "grosor @ escala 1",
        );
        assert_slice_f32_eq(
            &rect.pack(2.0).border_widths_px(),
            &[4.0, 6.0, 8.0, 10.0],
            "grosor @ escala 2 (no re-escalado)",
        );
        assert_slice_f32_eq(
            &rect.pack(1.5).border_widths_px(),
            &[3.0, 4.5, 6.0, 7.5],
            "grosor @ escala 1.5",
        );
    }

    #[test]
    fn pack2x16_round_trips_f16_with_low_component_in_low_bits() {
        let packed = pack2x16(1.5, 2.5);
        assert_eq!(unpack2x16(packed), [1.5, 2.5]);
        // El primer componente ocupa los 16 bits BAJOS (unpack2x16float).
        assert_eq!(
            (packed & 0xFFFF) as u16,
            half::f16::from_f32(1.5).to_bits(),
            "low = primer valor"
        );
        assert_eq!(
            (packed >> 16) as u16,
            half::f16::from_f32(2.5).to_bits(),
            "high = segundo valor"
        );
        // No finitos/negativos se empaquetan como 0 f16.
        assert_eq!(unpack2x16(pack2x16(f32::NAN, f32::INFINITY)), [0.0, 0.0]);
        assert_eq!(unpack2x16(pack2x16(-3.0, f32::NEG_INFINITY)), [0.0, 0.0]);
    }

    #[test]
    fn non_finite_values_never_reach_the_instance_buffer() {
        let rect = Rect::new(
            [f32::NAN, f32::INFINITY],
            [f32::INFINITY, f32::NAN],
            f32::NAN,
            [f32::NAN, f32::INFINITY, -1.0, 2.0],
        )
        .with_border(
            [f32::NAN, f32::INFINITY, -1.0, f32::NEG_INFINITY],
            [f32::NAN, f32::INFINITY, -1.0, 2.0],
        );
        let instance = rect.pack(1.5);
        assert!(instance.pos_size.iter().all(|value| value.is_finite()));
        assert!(instance.color.iter().all(|value| value.is_finite()));
        assert!(instance.border_color.iter().all(|value| value.is_finite()));
        assert!(instance.radius_px().is_finite());
        assert!(
            instance
                .border_widths_px()
                .iter()
                .all(|value| value.is_finite() && *value >= 0.0)
        );
    }

    #[test]
    fn borderless_rect_matches_previous_layout_with_flags_zero() {
        // Sin borde, la instancia debe ser EXACTAMENTE la del pipeline
        // anterior: misma pos/tamaño/color/radio y flags apagados.
        let plain = Rect::new([10.0, 20.0], [30.0, 40.0], 6.0, [0.5, 0.4, 0.3, 0.8]);
        let zero_border = plain.with_border([0.0; 4], [0.0; 4]);
        let before = plain.pack(1.5);
        let after = zero_border.pack(1.5);

        assert_eq!(after, before, "sin borde no cambia ningún campo");
        assert!(!after.has_border(), "flags bit0 = 0");
        assert_eq!(after.shape[3], 0, "shape[3] sin flags");
        assert_slice_f32_eq(&after.pos_size, &before.pos_size, "pos_size idéntico");
        assert_slice_f32_eq(&after.color, &before.color, "color idéntico");
        assert_f32_eq(after.radius_px(), before.radius_px(), "radio idéntico");
    }

    #[test]
    fn capacity_sequence_grows_without_losing_instances() {
        // Ciclo de vida del buffer simulando al renderer: la capacidad
        // arranca en MIN (256) y `grown_capacity` decide cada crecimiento.
        // Secuencia pedida: 255 → 256 → 257 → 600 instancias.
        fn fit(capacity: &mut usize, needed: usize) {
            if let Some(new_capacity) = grown_capacity(*capacity, needed) {
                *capacity = new_capacity;
            }
        }
        let mut capacity = MIN_INSTANCE_CAPACITY;
        let mut scene = Scene::new();

        // 255 rects: caben en la capacidad inicial — sin re-alocar.
        for i in 0..255 {
            scene.push_rect(Rect::new([i as f32, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        }
        fit(&mut capacity, scene.len());
        assert_eq!(
            capacity, MIN_INSTANCE_CAPACITY,
            "255 < 256: sin crecimiento"
        );

        // 256 rects: justo la capacidad — frontera inclusiva, sin crecer.
        scene.push_rect(Rect::new([255.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        fit(&mut capacity, scene.len());
        assert_eq!(
            capacity, MIN_INSTANCE_CAPACITY,
            "256 == 256: sin crecimiento"
        );

        // 257 rects: manda el duplicado (512), no `needed` (257).
        scene.push_rect(Rect::new([256.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        fit(&mut capacity, scene.len());
        assert_eq!(capacity, 512, "257 > 256: duplica a 512");

        // 600 rects: > 512 — duplicado (1024) gana sobre `needed` (600).
        for i in 257..600 {
            scene.push_rect(Rect::new([i as f32, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        }
        fit(&mut capacity, scene.len());
        assert_eq!(capacity, 1024, "600 > 512: duplica a 1024");

        // SIN PÉRDIDA DE DATOS: re-empaquetar tras los crecimientos entrega
        // las 600 instancias completas y en orden (la escena es la fuente de
        // verdad; el buffer re-creado se rellena entero desde ella).
        let mut packed = Vec::new();
        scene.pack_into(1.0, &mut packed);
        assert_eq!(packed.len(), 600);
        assert_f32_eq(packed[0].pos_size[0], 0.0, "primera instancia intacta");
        assert_f32_eq(
            packed[257].pos_size[0],
            257.0,
            "instancia del salto intacta",
        );
        assert_f32_eq(packed[599].pos_size[0], 599.0, "última instancia intacta");

        // Y el staging reutilizado no deja residuos: empaquetar una escena
        // menor sobre el mismo Vec lo trunca al tamaño nuevo.
        let mut small = Scene::new();
        small.push_rect(Rect::new([0.0, 0.0], [1.0, 1.0], 0.0, [1.0; 4]));
        small.pack_into(1.0, &mut packed);
        assert_eq!(packed.len(), 1, "pack_into vacía `out` antes de escribir");
    }

    #[test]
    fn clear_then_repush_identical_scene_changes_revision() {
        // Contrato de la cache de subida del renderer (clave = revisión +
        // bits del scale factor): tras `clear` + re-push de la MISMA escena,
        // la clave anterior NO debe servir. Si la revisión se repitiera, el
        // renderer reutilizaría la subida de una escena que pasó por un
        // clear (riesgo de servir contenido viejo/parcial de la GPU).
        let rect = Rect::new([7.0, 8.0], [9.0, 10.0], 1.0, [0.5, 0.5, 0.5, 0.5]);

        let mut scene = Scene::new();
        scene.push_rect(rect);
        let revision_before = scene.revision();
        assert_eq!(revision_before, 1);

        scene.clear();
        let revision_cleared = scene.revision();
        assert_ne!(
            revision_cleared, revision_before,
            "clear debe invalidar la revisión de la escena anterior"
        );

        scene.push_rect(rect); // escena IDÉNTICA a la de antes del clear.
        assert_ne!(
            scene.revision(),
            revision_before,
            "re-push idéntico tras clear NO debe repetir la revisión"
        );

        // El contenido empaquetado sí es idéntico (misma escena lógica); lo
        // que cambia —y obliga a re-subir— es solo la revisión.
        let mut rebuilt = Vec::new();
        scene.pack_into(1.0, &mut rebuilt);
        let mut fresh = Scene::new();
        fresh.push_rect(rect);
        let mut reference = Vec::new();
        fresh.pack_into(1.0, &mut reference);
        assert_eq!(
            rebuilt, reference,
            "misma escena lógica → mismas instancias"
        );

        // `clear` sobre una escena ya vacía TAMBIÉN sube la revisión: es
        // conservador (fuerza una re-subida inocua) pero jamás puede dejar
        // la clave igual a la de un estado previo con contenido.
        scene.clear();
        assert_eq!(scene.revision(), revision_before + 3);
        assert!(scene.is_empty());
    }

    // ==================================================================
    // Fase 3 — spans rect/texto, z-order exacto y layout binario de la
    // instancia de glifo.
    // ==================================================================

    /// Span de texto de prueba con un glifo en (x, y) dados. Usa un
    /// `FontData` de 4 bytes inventado (no toca fuentes del sistema: este
    /// test es de ESTRUCTURA, no de shaping).
    fn text_span(x: f32, y: f32, glyph_x: f32, glyph_y: f32) -> SceneTextSpan {
        SceneTextSpan {
            origin: [x, y],
            color: [1.0; 4],
            font: ResolvedFont::new(parley::FontData {
                data: fontique::Blob::new(std::sync::Arc::new(vec![0u8; 4])),
                index: 0,
            }),
            font_size: 14.0,
            coords: Vec::new(),
            glyphs: vec![SceneGlyph {
                id: 41,
                x: glyph_x,
                y: glyph_y,
            }],
        }
    }

    #[test]
    fn text_layer_bounds_include_descenders_and_ignore_zero_advance() {
        // Baseline en y=20, font_size=14: el margen conservador debe llegar a
        // baseline + 0.4·font_size (25.6) para no recortar descendentes.
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_text_spans(vec![text_span(10.0, 20.0, 0.0, 0.0)]);
        assert!(scene.end_layer(capture, 0.5, None, None, &[], None));
        let bounds = match scene.spans()[0] {
            SceneSpan::LayerBegin { bounds, .. } => bounds,
            other => panic!("se esperaba LayerBegin: {other:?}"),
        };
        assert!(
            bounds[1] <= 20.0 - 14.0 * 1.2 + 1e-4,
            "top debe cubrir 1.2·font_size sobre el baseline: {bounds:?}"
        );
        assert!(
            bounds[1] + bounds[3] >= 20.0 + 14.0 * 0.4 - 1e-4,
            "bottom debe cubrir descendentes: {bounds:?}"
        );

        // Glifo 0 y 1 comparten x (avance cero): el 0 se ignora aunque tenga
        // un y disparatado; si se incluyera, el top se iría a -1000.
        let mut span = text_span(10.0, 20.0, 40.0, 0.0);
        span.glyphs = vec![
            SceneGlyph {
                id: 1,
                x: 0.0,
                y: -1000.0,
            },
            SceneGlyph {
                id: 2,
                x: 0.0,
                y: 0.0,
            },
            SceneGlyph {
                id: 3,
                x: 40.0,
                y: 0.0,
            },
        ];
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_text_spans(vec![span]);
        assert!(scene.end_layer(capture, 0.5, None, None, &[], None));
        let bounds = match scene.spans()[0] {
            SceneSpan::LayerBegin { bounds, .. } => bounds,
            other => panic!("se esperaba LayerBegin: {other:?}"),
        };
        assert!(
            bounds[1] > -100.0,
            "el glifo de avance cero no debe aportar: {bounds:?}"
        );
    }

    #[test]
    fn interleaved_spans_preserve_exact_z_order() {
        // card (rect) → label (texto) → card 2 (rect): el texto debe quedar
        // ENCIMA de la card 1 y DEBAJO de la card 2 en el orden de dibujo.
        let mut scene = Scene::new();
        scene.push_rect(Rect::new([0.0, 0.0], [100.0, 50.0], 0.0, [0.1; 4]));
        scene.push_text_spans(vec![text_span(10.0, 12.0, 0.0, 11.0)]);
        scene.push_rect(Rect::new([0.0, 60.0], [100.0, 50.0], 0.0, [0.2; 4]));
        scene.push_text_spans(vec![text_span(10.0, 72.0, 0.0, 11.0)]);

        // 3 tramos alternados rect→texto→rect→texto… con rangos correctos.
        // (Los pushes SIN clip emiten tramos con `clip: None`.)
        assert_eq!(
            scene.spans(),
            &[
                SceneSpan::Rects {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Text {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Rects {
                    start: 1,
                    len: 1,
                    clip: None
                },
                SceneSpan::Text {
                    start: 1,
                    len: 1,
                    clip: None
                },
            ],
            "alternancia exacta de tramos"
        );
        // pack_into entrega los rects GLOBALES en orden de índice (0, 1) —
        // es el orden que referencian los spans Rects al dibujar por rango.
        let mut packed = Vec::new();
        scene.pack_into(1.0, &mut packed);
        assert_eq!(packed.len(), 2);
        // Dos pushes de texto consecutivos se FUSIONAN en un solo tramo.
        scene.push_text_spans(vec![text_span(0.0, 200.0, 0.0, 10.0)]);
        assert_eq!(
            scene.spans().last(),
            Some(&SceneSpan::Text {
                start: 1,
                len: 2,
                clip: None
            })
        );
        // Y la revisión sube con el push de texto (cache del renderer).
        let revision = scene.revision();
        scene.push_text_spans(vec![text_span(0.0, 300.0, 0.0, 10.0)]);
        assert_eq!(scene.revision(), revision + 1);
    }

    #[test]
    fn push_text_spans_with_no_spans_is_a_noop() {
        let mut scene = Scene::new();
        scene.push_rect(Rect::new([0.0; 2], [1.0; 2], 0.0, [1.0; 4]));
        let revision = scene.revision();
        scene.push_text_spans(Vec::new());
        assert_eq!(scene.revision(), revision, "push vacío no muta");
        assert!(scene.spans().len() == 1, "no se añadió tramo de texto");
    }

    #[test]
    fn glyph_instance_binary_layout_matches_documented_offsets() {
        // REGRESIÓN del layout binario de la instancia de texto: cada campo
        // en su offset exacto — 0/4/8/12 pos_size, 16/20/24/28 uv_rect,
        // 32/36 layer_meta (u32 crudo), 40/44/48/52 color. Valores TODOS
        // distintos para detectar cualquier permutación.
        let instance = GlyphInstance::new_with_flags(
            [1.0, 2.0, 3.0, 4.0],
            [0.125, 0.25, 0.375, 0.5],
            7,
            1,
            [0.1, 0.2, 0.3, 0.4],
        );
        assert_eq!(
            instance.to_parts(),
            (
                &[1.0, 2.0, 3.0, 4.0],
                &[0.125, 0.25, 0.375, 0.5],
                &[7, 1],
                &[0.1, 0.2, 0.3, 0.4]
            )
        );
        let bytes = instance.to_bytes();
        assert_eq!(bytes.len(), GLYPH_INSTANCE_SIZE_BYTES);

        let read_f32 = |offset: usize| -> f32 {
            let chunk: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
            f32::from_ne_bytes(chunk)
        };
        let read_u32 = |offset: usize| -> u32 {
            let chunk: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
            u32::from_ne_bytes(chunk)
        };

        assert_f32_eq(read_f32(0), 1.0, "offset 0 → pos_size[0] (x)");
        assert_f32_eq(read_f32(4), 2.0, "offset 4 → pos_size[1] (y)");
        assert_f32_eq(read_f32(8), 3.0, "offset 8 → pos_size[2] (ancho)");
        assert_f32_eq(read_f32(12), 4.0, "offset 12 → pos_size[3] (alto)");
        assert_f32_eq(read_f32(16), 0.125, "offset 16 → uv u0");
        assert_f32_eq(read_f32(20), 0.25, "offset 20 → uv v0");
        assert_f32_eq(read_f32(24), 0.375, "offset 24 → uv du");
        assert_f32_eq(read_f32(28), 0.5, "offset 28 → uv dv");
        assert_eq!(read_u32(32), 7, "offset 32 → capa como u32 crudo");
        assert_eq!(read_u32(36), 1, "offset 36 → flags bit0 = color");
        assert_f32_eq(read_f32(40), 0.1, "offset 40 → color r (premul)");
        assert_f32_eq(read_f32(44), 0.2, "offset 44 → color g");
        assert_f32_eq(read_f32(48), 0.3, "offset 48 → color b");
        assert_f32_eq(read_f32(52), 0.4, "offset 52 → color a");
    }

    #[test]
    fn glyph_instance_flags_constructor_sets_layer_meta_bit0() {
        let mono = GlyphInstance::new([0.0; 4], [0.0; 4], 3, [1.0; 4]);
        assert_eq!(mono.layer_meta, [3, 0], "por defecto: mono");
        let color = mono.with_flags(1);
        assert_eq!(color.layer_meta, [3, 1], "bit0 = glifo de color");
        let explicit = GlyphInstance::new_with_flags([0.0; 4], [0.0; 4], 9, 1, [1.0; 4]);
        assert_eq!(explicit.to_parts().2, &[9, 1]);
    }

    // ==================================================================
    // Fase 4 — clip por tramo: fusión, helpers de geometría y scissor.
    // ==================================================================

    #[test]
    fn clipped_spans_merge_only_with_equal_clip() {
        let mut scene = Scene::new();
        let clip_a = Some([0.0, 0.0, 100.0, 100.0]);
        let clip_b = Some([0.0, 100.0, 100.0, 100.0]);
        // Dos rects contiguos con el MISMO clip → un solo tramo fusionado.
        scene.push_clipped_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]), clip_a);
        scene.push_clipped_rect(Rect::new([10.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]), clip_a);
        assert_eq!(
            scene.spans(),
            &[SceneSpan::Rects {
                start: 0,
                len: 2,
                clip: clip_a
            }]
        );
        // Un clip distinto (aunque el rango sea contiguo) → tramo NUEVO.
        scene.push_clipped_rect(Rect::new([20.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]), clip_b);
        assert_eq!(
            scene.spans(),
            &[
                SceneSpan::Rects {
                    start: 0,
                    len: 2,
                    clip: clip_a
                },
                SceneSpan::Rects {
                    start: 2,
                    len: 1,
                    clip: clip_b
                },
            ]
        );
        // `None` tampoco se fusiona con `Some` (o viceversa).
        scene.push_clipped_rect(Rect::new([30.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]), None);
        assert_eq!(scene.spans().len(), 3);
        assert_eq!(
            scene.spans()[2],
            SceneSpan::Rects {
                start: 3,
                len: 1,
                clip: None
            }
        );
        // El rect SIN clip (push_rect) es equivalente a clip None.
        scene.push_rect(Rect::new([40.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        assert_eq!(
            scene.spans().last(),
            Some(&SceneSpan::Rects {
                start: 3,
                len: 2,
                clip: None
            }),
            "push_rect == push_clipped_rect(rect, None) y se fusionan"
        );
    }

    #[test]
    fn rect_contains_is_half_open_and_nan_safe() {
        let rect = [10.0, 20.0, 100.0, 50.0];
        assert!(
            rect_contains(rect, [10.0, 20.0]),
            "esquina sup-izq (inclusive)"
        );
        assert!(rect_contains(rect, [109.9, 69.9]), "casi el borde inf-der");
        assert!(
            !rect_contains(rect, [110.0, 50.0]),
            "borde derecho EXCLUYENTE"
        );
        assert!(
            !rect_contains(rect, [60.0, 70.0]),
            "borde inferior EXCLUYENTE"
        );
        assert!(
            !rect_contains(rect, [9.999, 50.0]),
            "fuera por la izquierda"
        );
        assert!(
            !rect_contains(rect, [f32::NAN, 50.0]) && !rect_contains(rect, [60.0, f32::NAN]),
            "NaN nunca está dentro"
        );
        // Un clip None siempre pasa; un clip real consulta el rect.
        assert!(
            clip_contains_point(None, [f32::NAN, 0.0]),
            "sin clip pasa TODO"
        );
        assert!(clip_contains_point(Some(rect), [10.0, 20.0]));
        assert!(!clip_contains_point(Some(rect), [110.0, 20.0]));
    }

    #[test]
    fn intersect_clips_none_passthrough_and_empty_intersection() {
        let a = Some([0.0, 0.0, 100.0, 100.0]);
        let b = Some([50.0, 50.0, 100.0, 100.0]);
        assert_eq!(intersect_clips(None, b), b, "None = infinito: pasa el otro");
        assert_eq!(intersect_clips(a, None), a);
        assert_eq!(intersect_clips(None, None), None);
        // Solape parcial: [50,50]..[100,100] → 50×50.
        assert_eq!(intersect_clips(a, b), Some([50.0, 50.0, 50.0, 50.0]));
        // Disjuntos → rect VACÍO (anclado donde se cruzarían), tamaño 0.
        let far = Some([200.0, 200.0, 10.0, 10.0]);
        assert_eq!(intersect_clips(a, far), Some([200.0, 200.0, 0.0, 0.0]));
        // Idénticos → idénticos (el caso trivial del clip repetido).
        assert_eq!(intersect_clips(a, a), a);
        // NaN en un clip: la intersección queda FINITA y no negativa (el
        // ancho/alto jamás es NaN — max/min descartan el operando NaN y la
        // resta se sanea a 0; la posición NaN solo haría "nunca dentro" vía
        // rect_contains, y span_scissor la degrada a Skip).
        let mixed = intersect_clips(a, Some([f32::NAN, 0.0, 10.0, 10.0]));
        let [x, y, width, height] = mixed.expect("con `a` presente el resultado es Some");
        assert!(
            x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite(),
            "sin NaN hacia la escena ({x}, {y}, {width}, {height})"
        );
        assert!(width >= 0.0 && height >= 0.0);
    }

    #[test]
    fn span_scissor_converts_logical_clip_to_clamped_physical_rect() {
        // Sin clip → Full (no se toca el scissor del pass).
        assert_eq!(span_scissor(None, 2.0, [800, 600]), SpanScissor::Full);

        // Escala 2 con clip de px enteros: conversión EXACTA.
        assert_eq!(
            span_scissor(Some([10.0, 20.0, 100.0, 50.0]), 2.0, [800, 600]),
            SpanScissor::Rect(20, 40, 200, 100)
        );

        // Escala fraccionaria (1.5): floor del borde sup-izq, ceil del
        // inf-der — conservador, nunca corta un píxel visible.
        // 10.5·1.5=15.75→15 ; (10.5+30.5)·1.5=61.5→62
        // 20.25·1.5=30.375→30 ; (20.25+40.75)·1.5=91.5→92
        assert_eq!(
            span_scissor(Some([10.5, 20.25, 30.5, 40.75]), 1.5, [800, 600]),
            SpanScissor::Rect(15, 30, 47, 62)
        );

        // Clip mayor que el framebuffer → clamped al tamaño completo.
        assert_eq!(
            span_scissor(Some([-100.0, -50.0, 5000.0, 5000.0]), 1.0, [256, 128]),
            SpanScissor::Rect(0, 0, 256, 128)
        );

        // Parcialmente fuera (izquierda/arriba negativos): solo la parte
        // visible queda dentro.
        assert_eq!(
            span_scissor(Some([-50.0, -50.0, 100.0, 100.0]), 1.0, [256, 128]),
            SpanScissor::Rect(0, 0, 50, 50)
        );

        // Totalmente fuera → Skip.
        assert_eq!(
            span_scissor(Some([1000.0, 1000.0, 10.0, 10.0]), 1.0, [256, 128]),
            SpanScissor::Skip
        );
        // Tamaño cero → Skip (un scissor 0×0 paniquearía en wgpu).
        assert_eq!(
            span_scissor(Some([5.0, 5.0, 0.0, 10.0]), 1.0, [256, 128]),
            SpanScissor::Skip
        );
        // Ancho negativo (clip degenerado) → Skip.
        assert_eq!(
            span_scissor(Some([5.0, 5.0, -10.0, 10.0]), 1.0, [256, 128]),
            SpanScissor::Skip
        );
        // NaN en el clip → degenera a vacío → Skip (nunca un rect inválido).
        assert_eq!(
            span_scissor(Some([f32::NAN, 0.0, 10.0, 10.0]), 1.0, [256, 128]),
            SpanScissor::Skip
        );
        // Scale factor ≤ 0 (blindaje): se trata como 1.0.
        assert_eq!(
            span_scissor(Some([10.0, 10.0, 10.0, 10.0]), 0.0, [256, 128]),
            SpanScissor::Rect(10, 10, 10, 10)
        );
    }

    // ==================================================================
    // F12 — texturas: misma secuencia de spans, z-order intercalado.
    // ==================================================================

    /// Handle de textura de prueba. El constructor real de [`TextureId`] es
    /// interno del almacén del renderer; para estos tests de ESTRUCTURA
    /// basta un id cualquiera.
    fn test_texture(id: u32) -> TextureId {
        TextureId::new(id as u64)
    }

    #[test]
    fn interleaved_rect_texture_text_preserve_exact_z_order() {
        // card (rect) → imagen (textura) → label (texto) → card 2 (rect): la
        // MISMA lista de spans debe conservar el orden de emisión exacto
        // intercalando los tres tipos (z-order del árbol).
        let mut scene = Scene::new();
        scene.push_rect(Rect::new([0.0, 0.0], [100.0, 50.0], 0.0, [0.1; 4]));
        scene.push_texture([0.0, 0.0, 100.0, 50.0], test_texture(7), None);
        scene.push_text_spans(vec![text_span(10.0, 12.0, 0.0, 11.0)]);
        scene.push_rect(Rect::new([0.0, 60.0], [100.0, 50.0], 0.0, [0.2; 4]));

        assert_eq!(
            scene.spans(),
            &[
                SceneSpan::Rects {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Texture {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Text {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Rects {
                    start: 1,
                    len: 1,
                    clip: None
                },
            ],
            "z-order intercalado rect→textura→texto→rect"
        );
        // La textura quedó registrada con su handle y su rect destino
        // intactos, referenciada por índice desde el span.
        assert_eq!(scene.textures().len(), 1);
        assert_eq!(scene.textures()[0].texture, test_texture(7));
        assert_slice_f32_eq(
            &scene.textures()[0].rect,
            &[0.0, 0.0, 100.0, 50.0],
            "rect destino en px lógicos",
        );
        // La revisión sube con cada push_texture (cache del renderer).
        let revision = scene.revision();
        scene.push_texture([5.0, 5.0, 10.0, 10.0], test_texture(8), None);
        assert_eq!(
            scene.revision(),
            revision + 1,
            "push_texture sube la revisión"
        );
    }

    #[test]
    fn texture_spans_merge_only_with_equal_clip_like_rects() {
        // Misma política de fusión que los rects (Fase 4): contiguo + mismo
        // clip → un tramo; clip distinto o None/Some cruzados → tramo nuevo.
        let mut scene = Scene::new();
        let clip_a = Some([0.0, 0.0, 100.0, 100.0]);
        let clip_b = Some([0.0, 100.0, 100.0, 100.0]);

        scene.push_texture([0.0, 0.0, 10.0, 10.0], test_texture(0), clip_a);
        scene.push_texture([10.0, 0.0, 10.0, 10.0], test_texture(1), clip_a);
        assert_eq!(
            scene.spans(),
            &[SceneSpan::Texture {
                start: 0,
                len: 2,
                clip: clip_a
            }],
            "dos texturas contiguas con el mismo clip se fusionan"
        );
        // Clip distinto (aunque el rango sea contiguo) → tramo NUEVO.
        scene.push_texture([20.0, 0.0, 10.0, 10.0], test_texture(2), clip_b);
        assert_eq!(scene.spans().len(), 2);
        assert_eq!(
            scene.spans()[1],
            SceneSpan::Texture {
                start: 2,
                len: 1,
                clip: clip_b
            }
        );
        // `None` no se fusiona con `Some` (ni viceversa), igual que rects.
        scene.push_texture([30.0, 0.0, 10.0, 10.0], test_texture(3), None);
        assert_eq!(
            scene.spans().last(),
            Some(&SceneSpan::Texture {
                start: 3,
                len: 1,
                clip: None
            })
        );
        // Y dos `None` contiguos SÍ se fusionan.
        scene.push_texture([40.0, 0.0, 10.0, 10.0], test_texture(4), None);
        assert_eq!(
            scene.spans().last(),
            Some(&SceneSpan::Texture {
                start: 3,
                len: 2,
                clip: None
            }),
            "texturas sin clip contiguas se fusionan"
        );
        // Las 5 texturas siguen en su lista global, en orden de emisión.
        assert_eq!(scene.textures().len(), 5);
    }

    #[test]
    fn push_texture_keeps_empty_clip_like_rects() {
        // Un clip VACÍO (tamaño 0) NO se descarta al push: los rects lo
        // conservan y el renderer decide el skip vía span_scissor; las
        // texturas replican exactamente ese contrato (decisión en la escena,
        // skip en el render).
        let empty_clip = Some([50.0, 50.0, 0.0, 0.0]);
        let mut scene = Scene::new();
        scene.push_clipped_rect(
            Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]),
            empty_clip,
        );
        scene.push_texture([0.0, 0.0, 10.0, 10.0], test_texture(0), empty_clip);

        assert_eq!(scene.rects().len(), 1, "el rect con clip vacío se conserva");
        assert_eq!(
            scene.textures().len(),
            1,
            "la textura con clip vacío se conserva"
        );
        assert_eq!(
            scene.spans().len(),
            2,
            "dos tramos (uno por tipo), ninguno saltado por la escena"
        );
        assert_eq!(
            scene.spans()[1],
            SceneSpan::Texture {
                start: 0,
                len: 1,
                clip: empty_clip
            },
            "el clip vacío viaja en el span intacto"
        );
        // La decisión de NO dibujar es del renderer (scissor), para ambos.
        assert_eq!(
            span_scissor(empty_clip, 1.0, [256, 128]),
            SpanScissor::Skip,
            "clip vacío → Skip en el renderer"
        );
        // El clip también queda accesible en el elemento (copia a propósito
        // del clip del span, ver SceneTexture).
        assert_eq!(scene.textures()[0].clip, empty_clip);
    }

    #[test]
    fn clear_resets_textures_and_restarts_indices() {
        // clear vacía las TRES listas y los spans (contrato de reconstrucción
        // por frame, sin re-alocar: los Vec conservan capacidad); tras el
        // re-push los índices globales de texturas reinician en 0.
        let mut scene = Scene::new();
        scene.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        scene.push_texture([0.0, 0.0, 10.0, 10.0], test_texture(0), None);
        scene.push_text_spans(vec![text_span(0.0, 0.0, 0.0, 10.0)]);
        assert!(!scene.is_empty());

        scene.clear();
        assert!(scene.is_empty(), "clear vacía rects, texto y texturas");
        assert!(scene.spans().is_empty());
        assert!(scene.rects().is_empty());
        assert!(scene.text_spans().is_empty());
        assert!(scene.textures().is_empty());

        // Reconstrucción por frame: los índices de textura reinician en 0
        // (los spans vuelven a apuntar al inicio de las listas).
        scene.push_texture([1.0, 1.0, 5.0, 5.0], test_texture(1), None);
        assert_eq!(
            scene.spans(),
            &[SceneSpan::Texture {
                start: 0,
                len: 1,
                clip: None
            }],
            "índices reiniciados tras clear"
        );
        assert_eq!(scene.textures()[0].texture, test_texture(1));
    }

    // ==================================================================
    // F13 — canvases: misma secuencia de spans, z-order intercalado.
    // ==================================================================

    /// Handle de canvas de prueba. El constructor real de [`CanvasHandle`]
    /// es interno del almacén del renderer; para estos tests de ESTRUCTURA
    /// basta un id cualquiera.
    fn test_canvas(id: u32) -> CanvasHandle {
        CanvasHandle::new(id as u64)
    }

    #[test]
    fn interleaved_rect_canvas_text_canvas_preserve_exact_z_order() {
        // card (rect) → canvas → label (texto) → canvas 2: la MISMA lista de
        // spans debe conservar el orden de emisión exacto intercalando los
        // tipos (z-order del árbol).
        let mut scene = Scene::new();
        scene.push_rect(Rect::new([0.0, 0.0], [100.0, 50.0], 0.0, [0.1; 4]));
        scene.push_canvas([0.0, 0.0, 100.0, 50.0], test_canvas(7), None);
        scene.push_text_spans(vec![text_span(10.0, 12.0, 0.0, 11.0)]);
        scene.push_canvas([0.0, 60.0, 100.0, 50.0], test_canvas(9), None);

        assert_eq!(
            scene.spans(),
            &[
                SceneSpan::Rects {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Canvas {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Text {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Canvas {
                    start: 1,
                    len: 1,
                    clip: None
                },
            ],
            "z-order intercalado rect→canvas→texto→canvas"
        );
        // El canvas quedó registrado con su handle y su rect destino
        // intactos, referenciado por índice desde el span.
        assert_eq!(scene.canvases().len(), 2);
        assert_eq!(scene.canvases()[0].canvas, test_canvas(7));
        assert_slice_f32_eq(
            &scene.canvases()[0].rect,
            &[0.0, 0.0, 100.0, 50.0],
            "rect destino en px lógicos",
        );
        // La revisión sube con cada push_canvas (cache del renderer).
        let revision = scene.revision();
        scene.push_canvas([5.0, 5.0, 10.0, 10.0], test_canvas(8), None);
        assert_eq!(
            scene.revision(),
            revision + 1,
            "push_canvas sube la revisión"
        );
    }

    #[test]
    fn canvas_spans_merge_only_with_equal_clip_like_rects() {
        // Misma política de fusión que los rects (Fase 4): contiguo + mismo
        // clip → un tramo; clip distinto o None/Some cruzados → tramo nuevo.
        let mut scene = Scene::new();
        let clip_a = Some([0.0, 0.0, 100.0, 100.0]);
        let clip_b = Some([0.0, 100.0, 100.0, 100.0]);

        scene.push_canvas([0.0, 0.0, 10.0, 10.0], test_canvas(0), clip_a);
        scene.push_canvas([10.0, 0.0, 10.0, 10.0], test_canvas(1), clip_a);
        assert_eq!(
            scene.spans(),
            &[SceneSpan::Canvas {
                start: 0,
                len: 2,
                clip: clip_a
            }],
            "dos canvases contiguos con el mismo clip se fusionan"
        );
        // Clip distinto (aunque el rango sea contiguo) → tramo NUEVO.
        scene.push_canvas([20.0, 0.0, 10.0, 10.0], test_canvas(2), clip_b);
        assert_eq!(scene.spans().len(), 2);
        assert_eq!(
            scene.spans()[1],
            SceneSpan::Canvas {
                start: 2,
                len: 1,
                clip: clip_b
            }
        );
        // `None` no se fusiona con `Some` (ni viceversa), igual que rects.
        scene.push_canvas([30.0, 0.0, 10.0, 10.0], test_canvas(3), None);
        assert_eq!(
            scene.spans().last(),
            Some(&SceneSpan::Canvas {
                start: 3,
                len: 1,
                clip: None
            })
        );
        // Y dos `None` contiguos SÍ se fusionan.
        scene.push_canvas([40.0, 0.0, 10.0, 10.0], test_canvas(4), None);
        assert_eq!(
            scene.spans().last(),
            Some(&SceneSpan::Canvas {
                start: 3,
                len: 2,
                clip: None
            }),
            "canvases sin clip contiguos se fusionan"
        );
        // Los 5 canvases siguen en su lista global, en orden de emisión.
        assert_eq!(scene.canvases().len(), 5);
    }

    #[test]
    fn push_canvas_keeps_empty_clip_like_rects() {
        // Un clip VACÍO (tamaño 0) NO se descarta al push: los rects y las
        // texturas lo conservan y el renderer decide el skip vía
        // span_scissor; los canvases replican exactamente ese contrato
        // (decisión en la escena, skip en el render).
        let empty_clip = Some([50.0, 50.0, 0.0, 0.0]);
        let mut scene = Scene::new();
        scene.push_clipped_rect(
            Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]),
            empty_clip,
        );
        scene.push_canvas([0.0, 0.0, 10.0, 10.0], test_canvas(0), empty_clip);

        assert_eq!(scene.rects().len(), 1, "el rect con clip vacío se conserva");
        assert_eq!(
            scene.canvases().len(),
            1,
            "el canvas con clip vacío se conserva"
        );
        assert_eq!(
            scene.spans().len(),
            2,
            "dos tramos (uno por tipo), ninguno saltado por la escena"
        );
        assert_eq!(
            scene.spans()[1],
            SceneSpan::Canvas {
                start: 0,
                len: 1,
                clip: empty_clip
            },
            "el clip vacío viaja en el span intacto"
        );
        // La decisión de NO dibujar es del renderer (scissor), para ambos.
        assert_eq!(
            span_scissor(empty_clip, 1.0, [256, 128]),
            SpanScissor::Skip,
            "clip vacío → Skip en el renderer"
        );
        // El clip también queda accesible en el elemento (copia a propósito
        // del clip del span, ver SceneCanvas).
        assert_eq!(scene.canvases()[0].clip, empty_clip);
    }

    #[test]
    fn clear_resets_canvases_and_restarts_indices() {
        // clear vacía las CUATRO listas y los spans (contrato de
        // reconstrucción por frame, sin re-alocar: los Vec conservan
        // capacidad); tras el re-push los índices globales de canvas
        // reinician en 0.
        let mut scene = Scene::new();
        scene.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        scene.push_canvas([0.0, 0.0, 10.0, 10.0], test_canvas(0), None);
        scene.push_text_spans(vec![text_span(0.0, 0.0, 0.0, 10.0)]);
        assert!(!scene.is_empty());

        scene.clear();
        assert!(
            scene.is_empty(),
            "clear vacía rects, texto, texturas y canvases"
        );
        assert!(scene.spans().is_empty());
        assert!(scene.rects().is_empty());
        assert!(scene.text_spans().is_empty());
        assert!(scene.textures().is_empty());
        assert!(scene.canvases().is_empty());

        // Reconstrucción por frame: los índices de canvas reinician en 0
        // (los spans vuelven a apuntar al inicio de las listas).
        scene.push_canvas([1.0, 1.0, 5.0, 5.0], test_canvas(1), None);
        assert_eq!(
            scene.spans(),
            &[SceneSpan::Canvas {
                start: 0,
                len: 1,
                clip: None
            }],
            "índices reiniciados tras clear"
        );
        assert_eq!(scene.canvases()[0].canvas, test_canvas(1));
    }

    // ==================================================================
    // Contador incremental de glifos (fix del O(n²) del `start`): los
    // offsets de los tramos de texto deben coincidir EXACTAMENTE con la
    // suma acumulada manual que producía el cálculo O(n²) previo.
    // ==================================================================

    /// Span de prueba con `n` glifos (ids consecutivos desde `base_id`), la
    /// variante multi-glifo del helper [`text_span`] para ejercitar pushes
    /// que aportan varios glifos por run.
    fn text_span_with_glyphs(origin: [f32; 2], n: usize, base_id: u32) -> SceneTextSpan {
        SceneTextSpan {
            origin,
            color: [1.0; 4],
            font: ResolvedFont::new(parley::FontData {
                data: fontique::Blob::new(std::sync::Arc::new(vec![0u8; 4])),
                index: 0,
            }),
            font_size: 14.0,
            coords: Vec::new(),
            glyphs: (0..n as u32)
                .map(|i| SceneGlyph {
                    id: base_id + i,
                    x: i as f32,
                    y: 10.0,
                })
                .collect(),
        }
    }

    #[test]
    fn text_span_glyph_offsets_match_manual_cumulative_sum() {
        // Tres pushes de texto con clips DIVERSOS (con y sin clip, y clips
        // distintos que impiden la fusión de tramos) intercalados con rects:
        // el `start` de cada tramo Text debe ser la suma acumulada de los
        // glifos de TODOS los runs previos — el valor EXACTO que producía
        // el cálculo O(n²) re-sumando `self.text` en cada push.
        let mut scene = Scene::new();
        let clip_a = Some([0.0, 0.0, 200.0, 200.0]);
        let clip_b = Some([0.0, 200.0, 200.0, 200.0]);

        // Push 1: 5 glifos con clip_a → start 0, len 5.
        scene.push_clipped_text_spans(vec![text_span_with_glyphs([0.0, 0.0], 5, 100)], clip_a);
        // Push 2 (intercalado con un rect y SIN clip): 3 glifos → start 5.
        scene.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        scene.push_clipped_text_spans(vec![text_span_with_glyphs([0.0, 30.0], 3, 200)], None);
        // Push 3 (dos RUNS en el mismo push, con clip_b): 2 + 4 glifos →
        // start 8, len 6 (un solo tramo para ambos runs).
        scene.push_clipped_text_spans(
            vec![
                text_span_with_glyphs([0.0, 60.0], 2, 300),
                text_span_with_glyphs([0.0, 90.0], 4, 310),
            ],
            clip_b,
        );

        let expected: &[SceneSpan] = &[
            SceneSpan::Text {
                start: 0,
                len: 5,
                clip: clip_a,
            },
            SceneSpan::Rects {
                start: 0,
                len: 1,
                clip: None,
            },
            SceneSpan::Text {
                start: 5,
                len: 3,
                clip: None,
            },
            SceneSpan::Text {
                start: 8,
                len: 6,
                clip: clip_b,
            },
        ];
        assert_eq!(
            scene.spans(),
            expected,
            "starts de glifos == suma acumulada manual (equivalencia con el O(n²) previo)"
        );

        // El contador interno sincroniza con la suma real sobre la lista:
        // es el invariante que hace válido el O(1).
        let sum_over_list: u32 = scene
            .text_spans()
            .iter()
            .map(|span| span.glyphs.len() as u32)
            .sum();
        assert_eq!(scene.text_glyph_count, sum_over_list);
        assert_eq!(scene.text_glyph_count, 14, "5 + 3 + 2 + 4 glifos en total");
    }

    #[test]
    fn text_glyph_count_resets_on_clear_and_rebuilds_identically() {
        // El contador DEBE resetearse con clear (reconstrucción por frame):
        // si quedara alto, los starts del rebuild apuntaría más allá de los
        // glifos emitidos. Tras clear + re-push, los tramos deben ser
        // IDÉNTICOS a los de una escena nueva con el mismo contenido.
        let mut scene = Scene::new();
        scene.push_clipped_text_spans(
            vec![
                text_span_with_glyphs([0.0, 0.0], 7, 10),
                text_span_with_glyphs([0.0, 20.0], 6, 20),
            ],
            None,
        );
        assert_eq!(scene.text_glyph_count, 13);

        scene.clear();
        assert_eq!(
            scene.text_glyph_count, 0,
            "clear resetea el contador con la lista"
        );

        // Re-push tras clear: mismos starts que una escena limpia. Un rect
        // entre ambos pushes de texto evita la FUSIÓN de tramos contiguos
        // con igual clip (`extend_span`), para poder verificar el `start`
        // incremental del segundo tramo (4).
        scene.push_clipped_text_spans(vec![text_span_with_glyphs([5.0, 5.0], 4, 30)], None);
        scene.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        scene.push_clipped_text_spans(vec![text_span_with_glyphs([5.0, 25.0], 9, 40)], None);
        let mut fresh = Scene::new();
        fresh.push_clipped_text_spans(vec![text_span_with_glyphs([5.0, 5.0], 4, 30)], None);
        fresh.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        fresh.push_clipped_text_spans(vec![text_span_with_glyphs([5.0, 25.0], 9, 40)], None);
        assert_eq!(
            scene.spans(),
            fresh.spans(),
            "rebuild tras clear == escena nueva (contador sincronizado)"
        );
        assert_eq!(
            scene.spans(),
            &[
                SceneSpan::Text {
                    start: 0,
                    len: 4,
                    clip: None
                },
                SceneSpan::Rects {
                    start: 0,
                    len: 1,
                    clip: None
                },
                SceneSpan::Text {
                    start: 4,
                    len: 9,
                    clip: None
                },
            ]
        );
    }

    // ==================================================================
    // Fase 1C — composición borde/fill: una sola cobertura exterior.
    // El oráculo CPU replica la fórmula de `shaders/rects.wgsl`.
    // ==================================================================

    #[test]
    fn composite_reference_opaque_fill_and_border_interior_ring_and_outer_edge() {
        let fill = [0.25, 0.5, 0.75, 1.0];
        let border = [0.5, 0.25, 0.125, 1.0];

        // Interior pleno (cov 1/1): b = 0 ⇒ fill exacto.
        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 1.0, 1.0, true),
            &fill,
            "interior pleno == fill",
        );

        // Anillo pleno (cov 1/0): b = 1 ⇒ border exacto.
        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 1.0, 0.0, true),
            &border,
            "anillo pleno == border",
        );

        // Borde exterior parcial (0.5/0): una sola cobertura ⇒ alfa 0.5,
        // NO el 0.75 de la fórmula anterior con doble cobertura.
        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 0.5, 0.0, true),
            &[0.25, 0.125, 0.0625, 0.5],
            "borde exterior 0.5/0 ⇒ alfa 0.5",
        );
    }

    #[test]
    fn composite_reference_transparent_fill_opaque_border() {
        let fill = [0.0, 0.0, 0.0, 0.0];
        let border = [0.5, 0.25, 0.125, 1.0];

        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 1.0, 0.0, true),
            &border,
            "anillo pleno con fondo transparente == borde",
        );
        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 1.0, 1.0, true),
            &fill,
            "interior con fondo transparente == fill (cero)",
        );
        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 0.5, 0.0, true),
            &[0.25, 0.125, 0.0625, 0.5],
            "borde exterior parcial con fondo transparente",
        );
    }

    #[test]
    fn composite_reference_opaque_fill_semitransparent_border_full_ring_is_opaque() {
        let fill = [0.25, 0.5, 0.75, 1.0];
        // Borde premultiplicado con alpha 0.5 (color original [1.0, 0.5, 0.25]).
        let border = [0.5, 0.25, 0.125, 0.5];

        // Anillo pleno: alfa = bα + fα·(1−bα) = 0.5 + 1·0.5 = 1.
        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 1.0, 0.0, true),
            &[0.625, 0.5, 0.5, 1.0],
            "fondo opaco + borde α 0.5 ⇒ anillo opaco",
        );
    }

    #[test]
    fn composite_reference_both_semitransparent_alpha_is_b_a_plus_f_a_times_one_minus() {
        // fill premul α 0.5; border premul α 0.25.
        let fill = [0.125, 0.25, 0.375, 0.5];
        let border = [0.25, 0.125, 0.0625, 0.25];

        let out = composite_rect_reference(fill, border, 1.0, 0.0, true);
        // rgb = border + fill·(1−bα); alfa = 0.25 + 0.5·0.75 = 0.625.
        assert_slice_f32_eq(
            &out,
            &[0.34375, 0.3125, 0.34375, 0.625],
            "alfa = bα + fα(1−bα)",
        );
    }

    #[test]
    fn composite_reference_outer_coverage_never_exceeds_cov_outer() {
        let fill = [0.25, 0.5, 0.75, 1.0];
        let border = [0.5, 0.25, 0.125, 1.0];

        for &cov_outer in &[0.0f32, 0.25, 0.5, 0.75, 1.0] {
            for &cov_inner in &[0.0f32, 0.5, 1.0] {
                let out = composite_rect_reference(fill, border, cov_outer, cov_inner, true);
                assert!(
                    out[3] <= cov_outer + f32::EPSILON,
                    "alfa {} > cov_outer {} (cov_inner {cov_inner})",
                    out[3],
                    cov_outer
                );
            }
            // Con ambos opacos, el anillo entero ve exactamente cov_outer.
            let ring = composite_rect_reference(fill, border, cov_outer, 0.0, true);
            assert_f32_eq(
                ring[3],
                cov_outer,
                &format!("anillo opaco: alfa == cov_outer ({cov_outer})"),
            );
        }

        // El caso reportado: cov_outer 0.5 y cov_inner 0 ⇒ alfa 0.5.
        assert_f32_eq(
            composite_rect_reference(fill, border, 0.5, 0.0, true)[3],
            0.5,
            "0.5/0 ⇒ alfa 0.5 (no 0.75)",
        );
    }

    #[test]
    fn composite_reference_inner_coverage_is_continuous_border_to_fill() {
        let fill = [0.25, 0.5, 0.75, 1.0];
        let border = [0.5, 0.25, 0.125, 1.0];

        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 1.0, 0.0, true),
            &border,
            "cov_inner 0 ⇒ border",
        );
        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 1.0, 1.0, true),
            &fill,
            "cov_inner 1 ⇒ fill",
        );
        // Transición lineal: a cov_inner 0.5 la mezcla es 50/50 y sigue opaca.
        assert_slice_f32_eq(
            &composite_rect_reference(fill, border, 1.0, 0.5, true),
            &[0.375, 0.375, 0.4375, 1.0],
            "cov_inner 0.5 ⇒ mezcla 50/50",
        );

        // Sin saltos: pasos finos de cov_inner con alfa constante 1.
        let mut prev = composite_rect_reference(fill, border, 1.0, 0.0, true);
        for i in 1..=100 {
            let cov_inner = i as f32 / 100.0;
            let out = composite_rect_reference(fill, border, 1.0, cov_inner, true);
            assert!(
                (out[3] - 1.0).abs() <= 1e-6,
                "alfa 1 con ambos opacos (cov_inner {cov_inner})"
            );
            for channel in 0..4 {
                assert!(
                    (out[channel] - prev[channel]).abs() <= 0.01,
                    "salto discontinuo en canal {channel} con cov_inner {cov_inner}"
                );
            }
            prev = out;
        }
    }

    #[test]
    fn composite_reference_without_border_is_fill_times_cov_outer_exactly() {
        let fill = [0.25, 0.5, 0.75, 1.0];
        let border = [0.5, 0.25, 0.125, 1.0];

        for &cov_outer in &[0.0f32, 0.25, 0.5, 1.0] {
            let expected = [
                fill[0] * cov_outer,
                fill[1] * cov_outer,
                fill[2] * cov_outer,
                fill[3] * cov_outer,
            ];
            for &cov_inner in &[0.0f32, 0.5, 1.0] {
                assert_slice_f32_eq(
                    &composite_rect_reference(fill, border, cov_outer, cov_inner, false),
                    &expected,
                    &format!("has_border=false ⇒ fill·cov_outer ({cov_outer}/{cov_inner})"),
                );
            }
        }

        // Grosor cero declarado pero sin borde activo: mismo camino exacto.
        assert_slice_f32_eq(
            &composite_rect_reference(fill, [0.0; 4], 0.5, 0.0, false),
            &[0.125, 0.25, 0.375, 0.5],
            "borde de grosor cero = fill·cov_outer",
        );
    }

    #[test]
    fn rects_shader_applies_outer_coverage_once_and_drops_double_coverage() {
        const RECTS_WGSL: &str = include_str!("shaders/rects.wgsl");

        assert!(
            RECTS_WGSL.contains("inside * cov_outer"),
            "el shader debe aplicar cov_outer UNA sola vez (inside * cov_outer)"
        );
        assert!(
            !RECTS_WGSL.contains("base * (1.0 - in.border_color.a * ring)"),
            "el shader no debe conservar la fórmula de doble cobertura"
        );
    }

    // ==================================================================
    // F7 — box-shadow: primitiva, orden, bounds y empaquetado.
    // ==================================================================

    fn shadow(offset: [f32; 2], blur: f32, spread: f32, inset: bool) -> BoxShadow {
        BoxShadow {
            offset,
            blur,
            spread,
            color: [0.0, 0.0, 0.0, 0.5],
            inset,
        }
    }

    #[test]
    fn shadow_span_order_is_insertion_order_and_fuses() {
        let mut scene = Scene::new();
        let base = SceneShadow::new(
            [0.0, 0.0, 100.0, 50.0],
            8.0,
            [0.0; 4],
            shadow([0.0; 2], 0.0, 0.0, false),
        );
        scene.push_shadow(base);
        scene.push_shadow(base);
        scene.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        scene.push_shadow(SceneShadow::new(
            [0.0, 0.0, 100.0, 50.0],
            8.0,
            [0.0; 4],
            shadow([0.0; 2], 0.0, 0.0, true),
        ));

        assert_eq!(scene.shadows().len(), 3);
        assert_eq!(scene.spans().len(), 3, "dos sombras contiguas se fusionan");
        assert!(matches!(
            scene.spans()[0],
            SceneSpan::Shadows {
                start: 0,
                len: 2,
                clip: None
            }
        ));
        assert!(matches!(scene.spans()[1], SceneSpan::Rects { .. }));
        assert!(matches!(
            scene.spans()[2],
            SceneSpan::Shadows {
                start: 2,
                len: 1,
                ..
            }
        ));
    }

    #[test]
    fn outer_shadow_bounds_include_offset_spread_and_three_sigma() {
        let primitive = SceneShadow::new(
            [10.0, 20.0, 100.0, 50.0],
            8.0,
            [0.0; 4],
            shadow([5.0, -3.0], 8.0, 4.0, false),
        );
        // sigma = 4, 3σ = 12; spread 4; offset (5,-3).
        assert_eq!(
            primitive.paint_bounds(),
            [-1.0, 1.0, 132.0, 82.0],
            "bounds = caja + spread + offset + 3σ"
        );
        let packed = primitive.pack(1.0);
        assert_eq!(packed.pos_size, [-1.0, 1.0, 132.0, 82.0]);
        assert!((packed.radius_px() - 12.0).abs() < 1e-6, "radio + spread");
        assert!(!packed.is_inset());
    }

    #[test]
    fn inset_shadow_bounds_stay_inside_the_padding_box() {
        let primitive = SceneShadow::new(
            [10.0, 20.0, 100.0, 50.0],
            8.0,
            [2.0, 3.0, 4.0, 5.0],
            shadow([1.0, 1.0], 4.0, 2.0, true),
        );
        assert_eq!(primitive.padding_box(), [12.0, 23.0, 94.0, 42.0]);
        assert_eq!(
            primitive.paint_bounds(),
            [12.0, 23.0, 94.0, 42.0],
            "inset no escapa de la caja interior"
        );
        let packed = primitive.pack(1.0);
        assert!(packed.is_inset());
        assert_eq!(packed.pos_size, [12.0, 23.0, 94.0, 42.0]);
        // El hueco se reduce por spread y se desplaza por offset.
        assert_eq!(packed.shape, [60.0, 45.0, 45.0, 19.0]);
        assert!((packed.sigma_px() - 2.0).abs() < 1e-6);
    }

    #[test]
    fn shadow_scale_multiplies_blur_spread_offset_and_radius() {
        let primitive = SceneShadow::new(
            [10.0, 20.0, 100.0, 50.0],
            8.0,
            [0.0; 4],
            shadow([5.0, -3.0], 8.0, 4.0, false),
        );
        let packed = primitive.pack(2.0);
        assert_eq!(packed.pos_size, [-2.0, 2.0, 264.0, 164.0]);
        assert!((packed.sigma_px() - 8.0).abs() < 1e-6);
        assert!((packed.radius_px() - 24.0).abs() < 1e-6);
        // Centro de la forma: caja original + offset, escalado.
        assert_eq!(packed.shape[0], 130.0, "centro x = (10+50+5)·2");
        assert_eq!(packed.shape[1], 84.0, "centro y = (20+25−3)·2");
    }

    #[test]
    fn shadow_instance_serializes_64_bytes_like_rects() {
        let instance = ShadowInstance {
            pos_size: [1.0, 2.0, 3.0, 4.0],
            shape: [5.0, 6.0, 7.0, 8.0],
            color: [0.1, 0.2, 0.3, 0.4],
            params: [9.0f32.to_bits(), 10.0f32.to_bits(), 1, 11.0f32.to_bits()],
        };
        let bytes = instance.to_bytes();
        assert_eq!(bytes.len(), SHADOW_INSTANCE_SIZE_BYTES);
        for (index, value) in [
            instance.pos_size[0],
            instance.pos_size[1],
            instance.pos_size[2],
            instance.pos_size[3],
            instance.shape[0],
            instance.shape[1],
            instance.shape[2],
            instance.shape[3],
            instance.color[0],
            instance.color[1],
            instance.color[2],
            instance.color[3],
        ]
        .iter()
        .enumerate()
        {
            let chunk: [u8; 4] = bytes[index * 4..][..4].try_into().unwrap();
            assert_eq!(chunk, value.to_ne_bytes(), "f32 #{index}");
        }
        for (index, value) in instance.params.iter().enumerate() {
            let offset = 48 + index * 4;
            let chunk: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
            assert_eq!(chunk, value.to_ne_bytes(), "u32 #{index}");
        }
    }

    #[test]
    fn layer_bounds_include_outer_shadow_but_not_beyond_inset_box() {
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_shadow(SceneShadow::new(
            [10.0, 10.0, 20.0, 20.0],
            0.0,
            [0.0; 4],
            shadow([0.0; 2], 0.0, 0.0, false),
        ));
        scene.push_shadow(SceneShadow::new(
            [12.0, 12.0, 10.0, 10.0],
            4.0,
            [0.0; 4],
            shadow([30.0, 30.0], 4.0, 0.0, true),
        ));
        assert!(scene.end_layer(capture, 0.5, None, None, &[], None));
        let bounds = match scene.spans()[0] {
            SceneSpan::LayerBegin { bounds, .. } => bounds,
            other => panic!("se esperaba LayerBegin: {other:?}"),
        };
        // La sombra exterior 20×20 es el bounds; la inset (12..22) queda
        // dentro y no lo agranda.
        assert_eq!(bounds, [10.0, 10.0, 20.0, 20.0]);
    }

    // ==================================================================
    // F7-U2 — filtros CSS: matrices de referencia y capa de composición.
    // ==================================================================

    /// Aplica una matriz 4×5 (por filas) a un color RGBA recto.
    fn apply_color_matrix(matrix: &[f32; 20], color: [f32; 4]) -> [f32; 4] {
        let vector = [color[0], color[1], color[2], color[3], 1.0];
        let mut out = [0.0; 4];
        for (row, slot) in out.iter_mut().enumerate() {
            *slot = matrix[row * 5..row * 5 + 5]
                .iter()
                .zip(vector.iter())
                .map(|(coefficient, value)| coefficient * value)
                .sum();
        }
        out
    }

    fn assert_color_close(actual: [f32; 4], expected: [f32; 4], ctx: &str) {
        for (index, (actual, expected)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (actual - expected).abs() < 1.0e-3,
                "{ctx}[{index}]: {actual} vs {expected}"
            );
        }
    }

    #[test]
    fn grayscale_one_of_pure_red_is_the_luminance_coefficient() {
        let matrix = color_matrix_for(&[FilterFn::Grayscale(1.0)]).expect("matriz");
        let out = apply_color_matrix(&matrix, [1.0, 0.0, 0.0, 1.0]);
        assert_f32_eq(out[0], 0.2126, "rojo → 0.2126");
        assert_f32_eq(out[1], 0.2126, "rojo → 0.2126 (g)");
        assert_f32_eq(out[2], 0.2126, "rojo → 0.2126 (b)");
        assert_f32_eq(out[3], 1.0, "alpha intacto");
    }

    #[test]
    fn saturate_zero_matches_grayscale_one_within_spec_coefficients() {
        // La spec define saturate con 0.213 y grayscale con 0.2126: la
        // diferencia (~4e-4) es la documentada, no un error de composición.
        let saturate = color_matrix_for(&[FilterFn::Saturate(0.0)]).expect("matriz");
        let grayscale = color_matrix_for(&[FilterFn::Grayscale(1.0)]).expect("matriz");
        for color in [[1.0, 0.0, 0.0, 1.0], [0.2, 0.6, 0.9, 1.0]] {
            assert_color_close(
                apply_color_matrix(&saturate, color),
                apply_color_matrix(&grayscale, color),
                "saturate(0) ≈ grayscale(1)",
            );
        }
    }

    #[test]
    fn hue_rotate_180_of_pure_red_matches_fe_color_matrix() {
        let matrix = color_matrix_for(&[FilterFn::HueRotate(180.0)]).expect("matriz");
        let out = apply_color_matrix(&matrix, [1.0, 0.0, 0.0, 1.0]);
        assert_color_close(out, [-0.574, 0.426, 0.426, 1.0], "hue-rotate(180) rojo");
    }

    #[test]
    fn brightness_contrast_invert_and_sepia_reference_matrices() {
        let brightness = color_matrix_for(&[FilterFn::Brightness(0.5)]).expect("matriz");
        assert_color_close(
            apply_color_matrix(&brightness, [1.0, 0.0, 0.0, 1.0]),
            [0.5, 0.0, 0.0, 1.0],
            "brightness(0.5)",
        );

        let contrast = color_matrix_for(&[FilterFn::Contrast(2.0)]).expect("matriz");
        assert_color_close(
            apply_color_matrix(&contrast, [0.25, 0.5, 0.75, 1.0]),
            [0.0, 0.5, 1.0, 1.0],
            "contrast(2) alrededor de 0.5",
        );

        let invert = color_matrix_for(&[FilterFn::Invert(1.0)]).expect("matriz");
        assert_color_close(
            apply_color_matrix(&invert, [1.0, 0.0, 0.5, 1.0]),
            [0.0, 1.0, 0.5, 1.0],
            "invert(1)",
        );

        let sepia = color_matrix_for(&[FilterFn::Sepia(1.0)]).expect("matriz");
        assert_color_close(
            apply_color_matrix(&sepia, [1.0, 0.0, 0.0, 1.0]),
            [0.393, 0.349, 0.272, 1.0],
            "sepia(1) rojo",
        );
    }

    #[test]
    fn color_filters_compose_in_css_order() {
        // brightness(0.5) y después invert(1): rojo → 0.5 → [0.5, 1, 1].
        let forward =
            color_matrix_for(&[FilterFn::Brightness(0.5), FilterFn::Invert(1.0)]).expect("matriz");
        assert_color_close(
            apply_color_matrix(&forward, [1.0, 0.0, 0.0, 1.0]),
            [0.5, 1.0, 1.0, 1.0],
            "brightness → invert",
        );
        // Orden inverso: rojo → [0, 1, 1] → [0, 0.5, 0.5].
        let reverse =
            color_matrix_for(&[FilterFn::Invert(1.0), FilterFn::Brightness(0.5)]).expect("matriz");
        assert_color_close(
            apply_color_matrix(&reverse, [1.0, 0.0, 0.0, 1.0]),
            [0.0, 0.5, 0.5, 1.0],
            "invert → brightness",
        );
    }

    #[test]
    fn scene_filters_open_layer_with_color_matrix() {
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        assert!(scene.end_layer(capture, 1.0, None, None, &[FilterFn::Grayscale(1.0)], None,));
        match scene.spans() {
            [
                SceneSpan::LayerBegin { params, .. },
                SceneSpan::Rects { .. },
                SceneSpan::LayerEnd,
            ] => {
                let layer = &scene.layer_params()[*params as usize];
                assert_f32_eq(layer.opacity, 1.0, "opacidad 1 pero hay filtros");
                let [FilterStep::Color(matrix)] = layer.filter_steps.as_slice() else {
                    panic!(
                        "se esperaba un único paso de color: {:?}",
                        layer.filter_steps
                    );
                };
                assert_f32_eq(matrix[0], 0.2126, "matriz de grayscale(1)");
            }
            other => panic!("se esperaba capa con matriz: {other:?}"),
        }
    }

    #[test]
    fn scene_without_filters_keeps_historical_spans() {
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        assert!(!scene.end_layer(capture, 1.0, None, None, &[], None));
        assert_eq!(
            scene.spans(),
            [SceneSpan::Rects {
                start: 0,
                len: 1,
                clip: None,
            }]
            .as_slice()
        );
    }

    #[test]
    fn scene_clip_shape_is_stored_by_index_and_clips_bounds() {
        let mut scene = Scene::new();
        let shape = ClipShape::Circle {
            center: [50.0, 50.0],
            radius: 20.0,
        };
        let capture = scene.begin_layer();
        scene.push_rect(Rect::new([0.0, 0.0], [100.0, 100.0], 0.0, [1.0; 4]));
        assert!(scene.end_layer(capture, 1.0, None, None, &[], Some(shape.clone()),));
        assert_eq!(scene.clip_shapes(), [shape].as_slice());
        match scene.spans() {
            [
                SceneSpan::LayerBegin { bounds, params, .. },
                SceneSpan::Rects { .. },
                SceneSpan::LayerEnd,
            ] => {
                let layer = &scene.layer_params()[*params as usize];
                assert_eq!(layer.clip_shape, Some(0));
                assert_eq!(*bounds, [30.0, 30.0, 40.0, 40.0]);
            }
            other => panic!("se esperaba capa con clip-path: {other:?}"),
        }
        scene.clear();
        assert!(scene.clip_shapes().is_empty(), "clear vacía las formas");
        assert!(
            scene.layer_params().is_empty(),
            "clear vacía los parámetros"
        );
    }

    #[test]
    fn scene_span_keeps_a_compact_size_after_clip_path_index() {
        // `LayerBegin` solo lleva `bounds`, `clip` y el índice a
        // `Scene::layer_params`; la matriz de color y el drop-shadow viven en
        // la tabla lateral. El span vuelve a un tamaño compacto (~44 B).
        assert!(
            core::mem::size_of::<SceneSpan>() <= 48,
            "SceneSpan mide {} B",
            core::mem::size_of::<SceneSpan>()
        );
    }

    #[test]
    fn scene_blur_only_filter_opens_layer_without_color_matrix() {
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_rect(Rect::new([0.0, 0.0], [10.0, 10.0], 0.0, [1.0; 4]));
        assert!(scene.end_layer(capture, 1.0, None, None, &[FilterFn::Blur(2.0)], None));
        match scene.spans() {
            [
                SceneSpan::LayerBegin { params, .. },
                SceneSpan::Rects { .. },
                SceneSpan::LayerEnd,
            ] => {
                assert_eq!(
                    scene.layer_params()[*params as usize].filter_steps,
                    [FilterStep::Blur(2.0)]
                );
            }
            other => panic!("se esperaba capa sin matriz de color: {other:?}"),
        }
    }

    #[test]
    fn scene_blur_expands_bounds_by_three_sigma_and_stores_sigma() {
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_rect(Rect::new([10.0, 10.0], [20.0, 20.0], 0.0, [1.0; 4]));
        assert!(scene.end_layer(capture, 1.0, None, None, &[FilterFn::Blur(2.0)], None));
        match scene.spans() {
            [
                SceneSpan::LayerBegin { bounds, params, .. },
                SceneSpan::Rects { .. },
                SceneSpan::LayerEnd,
            ] => {
                assert_eq!(
                    scene.layer_params()[*params as usize].filter_steps,
                    [FilterStep::Blur(2.0)]
                );
                // 3·2 = 6 px por lado.
                assert_eq!(*bounds, [4.0, 4.0, 32.0, 32.0]);
            }
            other => panic!("se esperaba capa con blur: {other:?}"),
        }
    }

    #[test]
    fn multiple_blur_filters_combine_sigma_in_quadrature() {
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_rect(Rect::new([10.0, 10.0], [20.0, 20.0], 0.0, [1.0; 4]));
        assert!(scene.end_layer(
            capture,
            1.0,
            None,
            None,
            &[FilterFn::Blur(3.0), FilterFn::Blur(4.0)],
            None,
        ));
        match scene.spans() {
            [
                SceneSpan::LayerBegin { bounds, params, .. },
                SceneSpan::Rects { .. },
                SceneSpan::LayerEnd,
            ] => {
                assert_eq!(
                    scene.layer_params()[*params as usize].filter_steps,
                    [FilterStep::Blur(5.0)],
                    "sqrt(3² + 4²) = 5 en un único paso"
                );
                // 3·5 = 15 px por lado.
                assert_eq!(*bounds, [-5.0, -5.0, 50.0, 50.0]);
            }
            other => panic!("se esperaba capa con blur: {other:?}"),
        }
    }

    #[test]
    fn scene_drop_shadow_expands_bounds_by_offset_and_three_blur() {
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_rect(Rect::new([10.0, 10.0], [20.0, 20.0], 0.0, [1.0; 4]));
        let shadow = FilterFn::DropShadow {
            offset: [4.0, -6.0],
            blur: 2.0,
            color: [0.0, 0.0, 0.0, 0.5],
        };
        assert!(scene.end_layer(capture, 1.0, None, None, &[shadow], None));
        match scene.spans() {
            [
                SceneSpan::LayerBegin { bounds, params, .. },
                SceneSpan::Rects { .. },
                SceneSpan::LayerEnd,
            ] => {
                let layer = &scene.layer_params()[*params as usize];
                let [FilterStep::DropShadow(stored)] = layer.filter_steps.as_slice() else {
                    panic!(
                        "se esperaba un único paso drop-shadow: {:?}",
                        layer.filter_steps
                    );
                };
                // Soporte: x [min(0, 4-6), max(20, 20+4+6)] = [-2, 30];
                // y [min(0, -6-6), max(20, 20-6+6)] = [-12, 20].
                assert_eq!(*bounds, [8.0, -2.0, 32.0, 32.0]);
                assert_eq!(stored.offset, [4.0, -6.0]);
                assert_eq!(stored.blur, 2.0);
                assert_eq!(stored.color, [0.0, 0.0, 0.0, 0.5]);
            }
            other => panic!("se esperaba capa con drop-shadow: {other:?}"),
        }
    }

    #[test]
    fn blur_and_drop_shadow_bounds_accumulate_support_in_order() {
        let mut scene = Scene::new();
        let capture = scene.begin_layer();
        scene.push_rect(Rect::new([10.0, 10.0], [20.0, 20.0], 0.0, [1.0; 4]));
        let shadow = FilterFn::DropShadow {
            offset: [4.0, -6.0],
            blur: 2.0,
            color: [0.0, 0.0, 0.0, 1.0],
        };
        assert!(scene.end_layer(
            capture,
            1.0,
            None,
            None,
            &[FilterFn::Blur(3.0), shadow],
            None,
        ));
        match scene.spans() {
            [
                SceneSpan::LayerBegin { bounds, params, .. },
                SceneSpan::Rects { .. },
                SceneSpan::LayerEnd,
            ] => {
                let layer = &scene.layer_params()[*params as usize];
                let [FilterStep::Blur(sigma), FilterStep::DropShadow(shadow)] =
                    layer.filter_steps.as_slice()
                else {
                    panic!("se esperaba blur y drop-shadow: {:?}", layer.filter_steps);
                };
                assert_f32_eq(*sigma, 3.0, "sigma del Blur");
                assert_eq!(shadow.offset, [4.0, -6.0]);
                // El blur expande 9 por lado y la sombra expande el soporte
                // resultante: x [-11, 39], y [-21, 29] relativos a [10,10].
                assert_eq!(*bounds, [-1.0, -11.0, 50.0, 50.0]);
            }
            other => panic!("se esperaba capa con blur y drop-shadow: {other:?}"),
        }
    }

    #[test]
    fn filter_steps_follow_css_order_and_group_consecutive_color_functions() {
        let shadow = FilterFn::DropShadow {
            offset: [2.0, 3.0],
            blur: 4.0,
            color: [0.0, 0.0, 0.0, 0.5],
        };

        // opacity es una función de COLOR: el grupo previo al drop-shadow queda
        // en un único paso de matriz y la sombra va después.
        let steps = filter_steps_for(&[FilterFn::Opacity(0.5), shadow]);
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert!(matches!(steps[0], FilterStep::Color(_)));
        assert!(matches!(steps[1], FilterStep::DropShadow(_)));

        // [drop-shadow, blur] y [blur, drop-shadow] NO se reordenan.
        let drop_then_blur = filter_steps_for(&[shadow, FilterFn::Blur(2.0)]);
        assert_eq!(drop_then_blur.len(), 2, "{drop_then_blur:?}");
        assert!(matches!(drop_then_blur[0], FilterStep::DropShadow(_)));
        assert!(matches!(drop_then_blur[1], FilterStep::Blur(_)));

        let blur_then_drop = filter_steps_for(&[FilterFn::Blur(2.0), shadow]);
        assert_eq!(blur_then_drop.len(), 2, "{blur_then_drop:?}");
        assert!(matches!(blur_then_drop[0], FilterStep::Blur(_)));
        assert!(matches!(blur_then_drop[1], FilterStep::DropShadow(_)));

        // Color consecutivo: un solo paso (camino rápido en composición).
        let color_only = filter_steps_for(&[FilterFn::Grayscale(1.0), FilterFn::Sepia(1.0)]);
        assert_eq!(color_only.len(), 1, "{color_only:?}");
        assert!(matches!(color_only[0], FilterStep::Color(_)));
    }

    #[test]
    fn filter_steps_keep_each_drop_shadow_and_sanitize_values() {
        let first = FilterFn::DropShadow {
            offset: [f32::NAN, 3.0],
            blur: -4.0,
            color: [2.0, -1.0, f32::INFINITY, 0.25],
        };
        let second = FilterFn::DropShadow {
            offset: [50.0, 50.0],
            blur: 9.0,
            color: [1.0; 4],
        };
        let steps = filter_steps_for(&[FilterFn::Blur(1.0), first, second]);
        let [
            FilterStep::Blur(sigma),
            FilterStep::DropShadow(first),
            FilterStep::DropShadow(second),
        ] = steps.as_slice()
        else {
            panic!("se esperaban dos sombras ordenadas: {steps:?}");
        };
        assert_f32_eq(*sigma, 1.0, "sigma del blur");
        assert_eq!(first.offset, [0.0, 3.0], "NaN → 0");
        assert_eq!(first.blur, 0.0, "blur negativo → 0");
        assert_eq!(first.color, [1.0, 0.0, 0.0, 0.25]);
        assert_eq!(second.offset, [50.0, 50.0], "la segunda no se descarta");
    }

    #[test]
    fn blur_sigma_is_none_without_blur_filters() {
        assert_eq!(blur_sigma_for(&[]), None);
        assert_eq!(
            blur_sigma_for(&[FilterFn::Grayscale(1.0), FilterFn::Opacity(0.5)]),
            None
        );
        assert_eq!(blur_sigma_for(&[FilterFn::Blur(0.0)]), Some(0.0));
    }

    // ==================================================================
    // F9b-1 — fragmentos de escena (View Transitions): re-basado de índices.
    // ==================================================================

    /// Runs cuyos glifos caen por completo en `[start, start + len)` del
    /// contador global de glifos (el rango que usa [`SceneSpan::Text`]).
    fn text_runs_in_range(scene: &Scene, start: u32, len: u32) -> Vec<SceneTextSpan> {
        let end = start + len;
        let mut cursor = 0u32;
        let mut runs = Vec::new();
        for run in scene.text_spans() {
            let run_end = cursor + run.glyphs.len() as u32;
            if cursor >= start && run_end <= end {
                runs.push(run.clone());
            }
            cursor = run_end;
        }
        runs
    }

    /// Forma de `clip-path` resuelta de una capa (índice re-basado).
    fn resolved_layer_shape(scene: &Scene, params: &LayerParams) -> Option<ClipShape> {
        params
            .clip_shape
            .map(|index| scene.clip_shapes()[index as usize].clone())
    }

    #[test]
    fn append_fragment_rebases_tables_and_keeps_layers_balanced() {
        // Fragmento: rect + texto + capa interna (opacity 0.5) con otro rect
        // y `clip-path`. Es el caso completo de índices anidados.
        let mut fragment = Scene::new();
        fragment.push_rect(Rect::new(
            [10.0, 20.0],
            [30.0, 40.0],
            0.0,
            [1.0, 0.0, 0.0, 1.0],
        ));
        fragment.push_text_spans(vec![text_span_with_glyphs([12.0, 24.0], 3, 7)]);
        let inner = fragment.begin_layer();
        fragment.push_rect(Rect::new(
            [15.0, 25.0],
            [10.0, 10.0],
            0.0,
            [0.0, 1.0, 0.0, 1.0],
        ));
        assert!(fragment.end_layer(
            inner,
            0.5,
            None,
            None,
            &[],
            Some(ClipShape::Circle {
                center: [20.0, 30.0],
                radius: 10.0,
            }),
        ));
        let fragment_len = fragment.spans().len();
        // Bounds esperados de la capa EXTERNA: unión de las primitivas del
        // fragmento (la capa interna ya aporta sus bounds compuestos).
        let expected_bounds = union_bounds(
            union_bounds(
                Some([10.0, 20.0, 30.0, 40.0]),
                text_run_bounds(&fragment.text_spans()[0]).expect("texto"),
            ),
            [15.0, 25.0, 10.0, 10.0],
        )
        .expect("bounds no vacíos");

        // Escena destino con contenido PREVIO en TODAS las tablas relevantes:
        // una capa con clip-path (params 0, clip_shape 0), un run de texto y
        // dos rects. Así cualquier índice sin re-basar choca con datos ajenos.
        let mut scene = Scene::new();
        let pre = scene.begin_layer();
        scene.push_rect(Rect::new([0.0, 0.0], [5.0, 5.0], 0.0, [0.2; 4]));
        assert!(scene.end_layer(
            pre,
            0.5,
            None,
            None,
            &[],
            Some(ClipShape::Inset {
                rect: [0.0, 0.0, 5.0, 5.0],
                radius: 0.0,
            }),
        ));
        scene.push_text_spans(vec![text_span(0.0, 0.0, 0.0, 5.0)]);
        scene.push_rect(Rect::new([1.0, 1.0], [5.0, 5.0], 0.0, [0.3; 4]));
        let before = scene.spans().len();
        assert_eq!(before, 5, "capa previa (3) + texto + rect");

        let transform = [1.0, 0.0, 0.0, 1.0, 40.0, 5.0];
        let clip = Some([0.0, 0.0, 500.0, 500.0]);
        assert!(scene.append_fragment(&fragment, 0.8, Some(transform), clip));
        assert!(scene.append_fragment(&fragment, 0.8, Some(transform), clip));

        // Capas balanceadas: 2 internas del fragmento + 2 externas (una por
        // copia), con su LayerEnd correspondiente.
        let begins = scene
            .spans()
            .iter()
            .filter(|span| matches!(span, SceneSpan::LayerBegin { .. }))
            .count();
        let ends = scene
            .spans()
            .iter()
            .filter(|span| matches!(span, SceneSpan::LayerEnd))
            .count();
        assert_eq!(begins, 5, "capa previa + 2 internas + 2 externas");
        assert_eq!(ends, begins, "marcadores balanceados");

        // Cada copia es [LayerBegin externo, spans del fragmento, LayerEnd].
        let copy_len = fragment_len + 2;
        for copy in 0..2 {
            let base = before + copy * copy_len;
            let SceneSpan::LayerBegin {
                bounds,
                clip: layer_clip,
                params,
            } = scene.spans()[base]
            else {
                panic!("se esperaba la capa externa de la copia {copy}");
            };
            let layer = &scene.layer_params()[params as usize];
            assert_f32_eq(layer.opacity, 0.8, "opacidad de la capa externa");
            assert_eq!(layer.transform, Some(transform));
            assert_eq!(layer.homography, None);
            assert_eq!(layer.clip_shape, None);
            assert_eq!(layer_clip, clip, "clip de composición");
            assert_eq!(bounds, expected_bounds, "bounds de la capa externa");
            assert!(params >= 2, "params re-basado sobre la capa previa");
            assert!(matches!(
                scene.spans()[base + copy_len - 1],
                SceneSpan::LayerEnd
            ));

            for (offset, fragment_span) in fragment.spans().iter().enumerate() {
                match (*fragment_span, scene.spans()[base + 1 + offset]) {
                    (
                        SceneSpan::Rects { start, len, clip },
                        SceneSpan::Rects {
                            start: actual_start,
                            len: actual_len,
                            clip: actual_clip,
                        },
                    )
                    | (
                        SceneSpan::Shadows { start, len, clip },
                        SceneSpan::Shadows {
                            start: actual_start,
                            len: actual_len,
                            clip: actual_clip,
                        },
                    )
                    | (
                        SceneSpan::Texture { start, len, clip },
                        SceneSpan::Texture {
                            start: actual_start,
                            len: actual_len,
                            clip: actual_clip,
                        },
                    )
                    | (
                        SceneSpan::Canvas { start, len, clip },
                        SceneSpan::Canvas {
                            start: actual_start,
                            len: actual_len,
                            clip: actual_clip,
                        },
                    ) => {
                        assert_eq!(actual_len, len, "longitud del tramo");
                        assert_eq!(actual_clip, clip, "clip del tramo");
                        assert!(
                            actual_start >= start,
                            "el índice debe re-basarse a la tabla destino"
                        );
                    }
                    (
                        SceneSpan::Text { start, len, clip },
                        SceneSpan::Text {
                            start: actual_start,
                            len: actual_len,
                            clip: actual_clip,
                        },
                    ) => {
                        assert_eq!(actual_len, len, "glifos del tramo de texto");
                        assert_eq!(actual_clip, clip, "clip del tramo de texto");
                        assert_eq!(
                            text_runs_in_range(&scene, actual_start, actual_len),
                            text_runs_in_range(&fragment, start, len),
                            "runs de texto resueltos por el rango re-basado"
                        );
                    }
                    (
                        SceneSpan::LayerBegin {
                            bounds,
                            clip,
                            params,
                        },
                        SceneSpan::LayerBegin {
                            bounds: actual_bounds,
                            clip: actual_clip,
                            params: actual_params,
                        },
                    ) => {
                        assert_eq!(actual_bounds, bounds, "bounds de la capa interna");
                        assert_eq!(actual_clip, clip, "clip de la capa interna");
                        let expected = &fragment.layer_params()[params as usize];
                        let actual = &scene.layer_params()[actual_params as usize];
                        assert_eq!(actual.opacity, expected.opacity);
                        assert_eq!(actual.transform, expected.transform);
                        assert_eq!(actual.homography, expected.homography);
                        assert_eq!(actual.filter_steps, expected.filter_steps);
                        assert_eq!(
                            resolved_layer_shape(&scene, actual),
                            resolved_layer_shape(&fragment, expected),
                            "clip_shape de la capa interna re-basado"
                        );
                        assert!(
                            actual_params >= params,
                            "el índice de params debe re-basarse"
                        );
                    }
                    (SceneSpan::LayerEnd, SceneSpan::LayerEnd) => {}
                    (expected, actual) => {
                        panic!("span {offset} de la copia {copy}: {expected:?} != {actual:?}")
                    }
                }
            }
        }

        // Las dos copias usan índices de clip_shape y params DISTINTOS entre sí
        // y por encima de los de la capa previa.
        let inner_shape_indices: Vec<u32> = scene
            .spans()
            .iter()
            .filter_map(|span| match span {
                SceneSpan::LayerBegin { params, .. } => {
                    scene.layer_params()[*params as usize].clip_shape
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            inner_shape_indices,
            vec![0, 1, 2],
            "shape previa + 2 copias"
        );
        assert_eq!(scene.text_spans().len(), 3, "texto previo + 2 copias");
        assert_eq!(scene.rects().len(), 6, "2 rects previos + 2 por copia");

        // Fragmento vacío: no toca la escena ni su revisión.
        let revision = scene.revision();
        let span_count = scene.spans().len();
        assert!(!scene.append_fragment(&Scene::new(), 0.5, None, None));
        assert_eq!(scene.revision(), revision);
        assert_eq!(scene.spans().len(), span_count);
    }
}
