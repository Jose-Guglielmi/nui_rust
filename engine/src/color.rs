//! Conversión de color entre espacios sRGB y lineal.
//!
//! Los colores del motor se especifican en **sRGB** — es lo que se escribe
//! como hex (`#1a1a2e`) y lo que el ojo espera ver en pantalla. El GPU, en
//! cambio, opera en **lineal**: con un framebuffer de formato `*Srgb`, `wgpu`
//! recibe los valores de [`wgpu::LoadOp::Clear`] como lineales y los codifica
//! a sRGB al escribirlos en el attachment.
//!
//! Por eso pasar el valor sRGB directo como clear color produce una **doble
//! corrección gamma** (`srgb(srgb(x))`): un `#1a1a2e` se aclara hasta verse
//! `#5a5a76`. El remedio (ver [`crate::renderer`]) es:
//!
//! 1. preferir un formato de superficie `*Srgb` y
//! 2. convertir el clear color sRGB → lineal justo antes del render pass, de
//!    modo que el GPU re-codifique al valor original: `srgb(linear(srgb(x))) == srgb(x)`.
//!
//! Referencia: IEC 61966-2-1 (curva sRGB con tramo lineal, no la aproximación
//! `pow 2.2`).

/// Extremo superior del tramo lineal de la curva sRGB de entrada.
const SRGB_LINEAR_CUTOFF: f32 = 0.040_45;
/// Extremo superior del tramo lineal de la curva sRGB de salida (inversa).
const LINEAR_SRGB_CUTOFF: f32 = 0.003_130_8;

/// Convierte un canal sRGB `0.0..=1.0` a lineal (curva exacta, con tramo lineal).
#[must_use]
pub fn srgb_channel_to_linear(c: f32) -> f32 {
    if c <= SRGB_LINEAR_CUTOFF {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Inversa exacta de [`srgb_channel_to_linear`]: canal lineal → sRGB.
#[must_use]
pub fn linear_channel_to_srgb(c: f32) -> f32 {
    if c <= LINEAR_SRGB_CUTOFF {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Convierte un color RGBA **sRGB** `0.0..=1.0` a RGBA lineal.
///
/// El canal alpha se copia sin cambios: la curva sRGB solo aplica a RGB.
#[must_use]
pub fn srgb_to_linear(rgba: [f32; 4]) -> [f32; 4] {
    [
        srgb_channel_to_linear(rgba[0]),
        srgb_channel_to_linear(rgba[1]),
        srgb_channel_to_linear(rgba[2]),
        rgba[3],
    ]
}

/// Convierte un color RGBA lineal `0.0..=1.0` a RGBA **sRGB**.
///
/// El canal alpha se copia sin cambios.
#[must_use]
pub fn linear_to_srgb(rgba: [f32; 4]) -> [f32; 4] {
    [
        linear_channel_to_srgb(rgba[0]),
        linear_channel_to_srgb(rgba[1]),
        linear_channel_to_srgb(rgba[2]),
        rgba[3],
    ]
}

/// Decodifica un RGB en hex `0xRRGGBB` a RGBA **sRGB** `0.0..=1.0`.
///
/// Por ejemplo, `#1a1a2e` es `srgb_rgba_from_hex(0x1A_1A_2E, 1.0)`.
#[must_use]
pub fn srgb_rgba_from_hex(rgb: u32, alpha: f32) -> [f32; 4] {
    [
        f32::from(((rgb >> 16) & 0xFF) as u8) / 255.0,
        f32::from(((rgb >> 8) & 0xFF) as u8) / 255.0,
        f32::from((rgb & 0xFF) as u8) / 255.0,
        alpha,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32, tol: f32, ctx: &str) {
        assert!(
            (actual - expected).abs() <= tol,
            "{ctx}: esperado {expected}, obtenido {actual}"
        );
    }

    #[test]
    fn endpoints_are_exact() {
        // 0.0 cae en el tramo lineal: conversión exacta a nivel de bits.
        assert_eq!(srgb_channel_to_linear(0.0), 0.0);
        assert_eq!(linear_channel_to_srgb(0.0), 0.0);
        // 1.0 se desvía 1 ulp por el redondeo f32 de 0.055/1.055: invisible.
        assert_close(srgb_channel_to_linear(1.0), 1.0, 1e-6, "srgb 1.0");
        assert_close(linear_channel_to_srgb(1.0), 1.0, 1e-6, "lineal 1.0");
    }

    #[test]
    fn mid_gray_maps_to_quarter_linear() {
        // sRGB 0.5 ≈ lineal 0.214: si fuera lineal a secas seguiría siendo
        // 0.5, y con la aproximación pow 2.2 daría ~0.218 (menos exacta).
        let linear = srgb_channel_to_linear(0.5);
        assert_close(linear, 0.214, 1e-3, "srgb 0.5 -> lineal");
        assert_close(linear, 0.214_041_14, 1e-6, "srgb 0.5 -> lineal exacto");
        assert_close(linear_channel_to_srgb(linear), 0.5, 1e-6, "inversa de 0.5");
    }

    #[test]
    fn dark_values_use_the_linear_segment() {
        // Debajo del cutoff la curva es la recta c/12.92 (importa para
        // colores de UI muy oscuros como #1a1a2e).
        assert_close(
            srgb_channel_to_linear(0.01),
            0.01 / 12.92,
            1e-7,
            "tramo lineal",
        );
        assert_close(
            linear_channel_to_srgb(0.001),
            0.001 * 12.92,
            1e-7,
            "tramo lineal (inversa)",
        );
    }

    #[test]
    fn alpha_is_not_touched() {
        let rgba = [0.5, 0.25, 0.75, 0.25];
        assert_eq!(srgb_to_linear(rgba)[3], 0.25);
        assert_eq!(linear_to_srgb(rgba)[3], 0.25);
    }

    #[test]
    fn round_trip_preserves_every_srgb_byte() {
        // srgb -> lineal -> srgb debe devolver el byte original con tolerancia
        // de precisión f32 (sobran varios órdenes de magnitud).
        for byte in 0..=u8::MAX {
            let c = f32::from(byte) / 255.0;
            let back = linear_channel_to_srgb(srgb_channel_to_linear(c));
            assert_close(back, c, 1e-5, "round-trip sRGB");
        }
    }

    #[test]
    fn default_clear_color_round_trips_to_original_hex() {
        // #1a1a2e -> lineal -> re-codificado a sRGB == #1a1a2e. Es el mismo
        // camino que recorre el color en el GPU (clear lineal + framebuffer
        // *Srgb), así que el hex pedido es el que sale por pantalla.
        let srgb = srgb_rgba_from_hex(0x1A_1A_2E, 1.0);
        let linear = srgb_to_linear(srgb);
        let back = linear_to_srgb(linear);
        for (channel, expected) in back.iter().zip([0x1Au8, 0x1A, 0x2E, 0xFF]) {
            let byte = (channel * 255.0).round();
            assert!(
                (byte - f32::from(expected)).abs() <= 0.5,
                "canal {expected:#04x}: obtenido {byte}"
            );
        }
    }

    #[test]
    fn hex_decodes_into_exact_channels() {
        assert_eq!(srgb_rgba_from_hex(0x1A_1A_2E, 1.0)[0], 26.0 / 255.0);
        assert_eq!(srgb_rgba_from_hex(0x1A_1A_2E, 1.0)[1], 26.0 / 255.0);
        assert_eq!(srgb_rgba_from_hex(0x1A_1A_2E, 1.0)[2], 46.0 / 255.0);
        assert_eq!(srgb_rgba_from_hex(0xFF_00_7F, 0.5)[1], 0.0);
        assert_eq!(srgb_rgba_from_hex(0xFF_00_7F, 0.5)[3], 0.5);
    }
}
