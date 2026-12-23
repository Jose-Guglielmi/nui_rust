//! Perfil gráfico del adaptador: qué variante del shader de rects se compila
//! (P073).
//!
//! `rects.wgsl` recibe los cuatro grosores de borde como dos pares f16
//! empaquetados en `u32` ([`crate::scene::pack2x16`]). La ruta optimizada los
//! lee con `unpack2x16float`, que en naga 30 exige la capacidad
//! `SHADER_FLOAT16_IN_FLOAT32`. wgpu la deriva SOLO de
//! [`wgpu::DownlevelFlags::SHADER_F16_IN_F32`] (`wgpu-naga-bridge` 30.0.2), no
//! de [`wgpu::Features::SHADER_F16`], que es el tipo `f16` nativo y el motor
//! no pide. wgpu-hal 30.0.2 la anuncia en Metal, DX12 y GLES, y en Vulkan la
//! apaga con Mesa llvmpipe cuando falta `SHADER_F16`
//! (`vulkan/adapter.rs`). Sin ella, crear el módulo falla al validar.
//!
//! La variante compatible decodifica los mismos bits con operaciones `u32` y
//! `f32` básicas: mismo layout de instancia (80 bytes), mismo buffer, mismos
//! valores bit a bit. Cada variante es un módulo WGSL completo que se valida
//! por separado; no hay ramas dinámicas que mantengan la operación opcional.
//!
//! La decisión se toma UNA vez en cada `Renderer::new` con las capacidades
//! reales del adaptador (arranque, recuperación tras perder el device u otro
//! adaptador). Nunca por frame ni por nombre de dispositivo.

use std::fmt;

use wgpu::{Adapter, DownlevelFlags};

use crate::error::EngineError;

/// Cuerpo común de `rects.wgsl` + decodificador con `unpack2x16float`.
pub(crate) const RECTS_F16_WGSL: &str = concat!(
    include_str!("shaders/rects.wgsl"),
    include_str!("shaders/rects_border_f16.wgsl"),
);

/// Cuerpo común de `rects.wgsl` + decodificador con operaciones básicas.
pub(crate) const RECTS_COMPAT_WGSL: &str = concat!(
    include_str!("shaders/rects.wgsl"),
    include_str!("shaders/rects_border_compat.wgsl"),
);

/// Variante del shader de rects que compila un renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RectShader {
    /// Ruta optimizada: `unpack2x16float`.
    F16,
    /// Ruta para adaptadores sin `SHADER_F16_IN_F32`.
    Compatible,
}

impl RectShader {
    /// Variante para un adaptador con estos `DownlevelFlags`.
    #[must_use]
    pub(crate) fn select(downlevel: DownlevelFlags) -> Self {
        if downlevel.contains(DownlevelFlags::SHADER_F16_IN_F32) {
            Self::F16
        } else {
            Self::Compatible
        }
    }

    /// Fuente WGSL completa de la variante.
    #[must_use]
    pub(crate) fn source(self) -> &'static str {
        match self {
            Self::F16 => RECTS_F16_WGSL,
            Self::Compatible => RECTS_COMPAT_WGSL,
        }
    }

    /// Nombre corto para diagnósticos.
    #[must_use]
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::Compatible => "compatible",
        }
    }

    /// Etiqueta del módulo de shader en wgpu.
    #[must_use]
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::F16 => "engine.rects_shader.f16",
            Self::Compatible => "engine.rects_shader.compatible",
        }
    }
}

/// Lo que el renderer sabe del adaptador al crearse, para diagnóstico.
pub(crate) struct GpuProfile {
    info: wgpu::AdapterInfo,
    downlevel: wgpu::DownlevelCapabilities,
    shader_f16: bool,
    limits: wgpu::Limits,
    /// Variante elegida.
    pub(crate) rect_shader: RectShader,
    /// `true` si la eligió una prueba de QA y no el adaptador.
    forced: bool,
}

impl GpuProfile {
    /// Lee las capacidades de `adapter` y elige la variante.
    pub(crate) fn of(adapter: &Adapter) -> Self {
        let downlevel = adapter.get_downlevel_capabilities();
        let selected = RectShader::select(downlevel.flags);
        let (rect_shader, forced) = qa_override(selected);
        Self {
            info: adapter.get_info(),
            shader_f16: adapter.features().contains(wgpu::Features::SHADER_F16),
            limits: adapter.limits(),
            downlevel,
            rect_shader,
            forced,
        }
    }

    /// Dos líneas de diagnóstico por renderer creado (nunca por frame).
    pub(crate) fn log(&self) {
        eprintln!("[gpu] perfil: {self}");
        eprintln!(
            "[gpu] downlevel: shader_model={:?} flags={:?}; límites: \
             vertex_attributes={} vertex_buffers={} vertex_stride={} \
             texture_2d={} bind_groups={} uniform_binding={}",
            self.downlevel.shader_model,
            self.downlevel.flags,
            self.limits.max_vertex_attributes,
            self.limits.max_vertex_buffers,
            self.limits.max_vertex_buffer_array_stride,
            self.limits.max_texture_dimension_2d,
            self.limits.max_bind_groups,
            self.limits.max_uniform_buffer_binding_size,
        );
    }
}

impl fmt::Display for GpuProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let yes_no = |value: bool| if value { "sí" } else { "no" };
        write!(
            f,
            "adaptador={:?} backend={:?} tipo={:?} vendor={:#x} device={:#x} \
             driver={:?} info={:?} shader_f16={} f16_in_f32={} rects={}{}",
            self.info.name,
            self.info.backend,
            self.info.device_type,
            self.info.vendor,
            self.info.device,
            self.info.driver,
            self.info.driver_info,
            yes_no(self.shader_f16),
            yes_no(
                self.downlevel
                    .flags
                    .contains(DownlevelFlags::SHADER_F16_IN_F32)
            ),
            self.rect_shader.name(),
            if self.forced { " (forzada por QA)" } else { "" },
        )
    }
}

/// Aplica la variante forzada por QA, si la hay. Sin la feature
/// `qa-fault-injection` siempre manda el adaptador.
fn qa_override(selected: RectShader) -> (RectShader, bool) {
    #[cfg(feature = "qa-fault-injection")]
    {
        use crate::qa_faults::RectShaderOverride;
        match crate::qa_faults::rect_shader_override() {
            RectShaderOverride::Auto => (selected, false),
            RectShaderOverride::Compatible => (RectShader::Compatible, true),
            RectShaderOverride::F16 => (RectShader::F16, true),
        }
    }
    #[cfg(not(feature = "qa-fault-injection"))]
    {
        (selected, false)
    }
}

/// Resultado de crear los pipelines dentro del scope de validación:
/// un error capturado se devuelve como [`EngineError::GpuPipeline`].
pub(crate) fn pipeline_result(
    rect_shader: RectShader,
    error: Option<String>,
) -> Result<(), EngineError> {
    match error {
        None => Ok(()),
        Some(message) => Err(EngineError::GpuPipeline {
            rect_shader: rect_shader.name(),
            message,
        }),
    }
}

/// Espejo en Rust de `half_bits_to_f32` de `rects_border_compat.wgsl`, con las
/// mismas operaciones, para probarlo contra `half` sin GPU.
#[cfg(test)]
pub(crate) fn f16_bits_to_f32_compat(h: u32) -> f32 {
    let sign = (h & 0x8000) << 16;
    let exponent = (h >> 10) & 0x1F;
    let mantissa = h & 0x3FF;
    let normal = f32::from_bits(sign | ((exponent + 112) << 23) | (mantissa << 13));
    let small = f32::from_bits(sign | (mantissa as f32 * 5.960_464_5e-8).to_bits());
    let special = f32::from_bits(sign | 0x7F80_0000 | (mantissa << 13));
    if exponent == 0 {
        small
    } else if exponent == 31 {
        special
    } else {
        normal
    }
}

#[cfg(test)]
mod tests;
