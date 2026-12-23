//! Estilo de los íconos de las barras del sistema (Android).
//!
//! El motor elige por defecto el contraste de los íconos de la barra de estado
//! y de la barra de navegación a partir de la luminancia relativa del
//! [`EngineConfig::clear_color`](crate::EngineConfig::clear_color): fondos
//! claros reciben íconos oscuros y fondos oscuros, íconos claros.
//!
//! La app puede forzar el estilo desde el arranque
//! ([`EngineConfig::with_system_bar_style`](crate::EngineConfig::with_system_bar_style))
//! o en ejecución ([`set_system_bar_style`]). Fuera de Android ambas vías son
//! no-op: el estado se conserva pero ninguna ventana lo aplica.

// En hosts no-Android esta lógica solo se usa desde tests (la aplicación real
// vive en el frame Android gateado por `cfg`): no es código muerto.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::sync::atomic::{AtomicU8, Ordering};

/// Contraste de los íconos de las barras del sistema Android.
///
/// El valor por defecto ([`SystemBarStyle::Auto`]) se resuelve con la
/// luminancia relativa del `clear_color` de la configuración del motor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SystemBarStyle {
    /// Deriva el contraste del fondo (ver la documentación del módulo).
    #[default]
    Auto,
    /// Íconos claros, para fondos oscuros.
    LightContent,
    /// Íconos oscuros, para fondos claros.
    DarkContent,
}

const AUTO: u8 = 0;
const LIGHT_CONTENT: u8 = 1;
const DARK_CONTENT: u8 = 2;
/// Centinela inicial: nadie pidió nada y la App usa el estilo de su config.
const UNSET: u8 = 3;

/// Estilo pedido por la app en ejecución. `UNSET` = usar el de la config.
static REQUESTED: AtomicU8 = AtomicU8::new(UNSET);

impl SystemBarStyle {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Auto => AUTO,
            Self::LightContent => LIGHT_CONTENT,
            Self::DarkContent => DARK_CONTENT,
        }
    }

    const fn from_u8(value: u8) -> Option<Self> {
        match value {
            AUTO => Some(Self::Auto),
            LIGHT_CONTENT => Some(Self::LightContent),
            DARK_CONTENT => Some(Self::DarkContent),
            _ => None,
        }
    }
}

/// Pide a Android el contraste de los íconos de las barras del sistema.
///
/// Puede llamarse en cualquier plataforma y en cualquier momento; el motor lo
/// aplica en el siguiente frame de Android. Fuera de Android no tiene efecto
/// visible. El canal no bloquea: solo publica el estilo pedido, y el hilo del
/// event loop programa la llamada JNI en el hilo Java de la UI.
pub fn set_system_bar_style(style: SystemBarStyle) {
    REQUESTED.store(style.to_u8(), Ordering::Relaxed);
}

/// Olvida el estilo pedido en ejecución.
///
/// Tras un cierre por BACK el proceso puede seguir vivo: sin esto, la siguiente
/// apertura heredaría el estilo de la anterior en vez de usar el de su config.
#[cfg(any(target_os = "android", test))]
pub(crate) fn reset_requested() {
    REQUESTED.store(UNSET, Ordering::Relaxed);
}

/// Estilo pedido o, si la app nunca llamó a [`set_system_bar_style`], el
/// `fallback` (normalmente el campo `EngineConfig::system_bar_style`).
pub(crate) fn requested(fallback: SystemBarStyle) -> SystemBarStyle {
    SystemBarStyle::from_u8(REQUESTED.load(Ordering::Relaxed)).unwrap_or(fallback)
}

/// Resuelve [`SystemBarStyle::Auto`] a partir de la luminancia relativa.
///
/// Función pura: `Auto` se decide con [`relative_luminance`] (más de `0.5`
/// implica fondo claro e íconos oscuros); un estilo explícito se devuelve tal
/// cual.
pub(crate) fn resolve(style: SystemBarStyle, clear_color: [f32; 4]) -> SystemBarStyle {
    match style {
        SystemBarStyle::Auto => {
            if relative_luminance(clear_color) > 0.5 {
                SystemBarStyle::DarkContent
            } else {
                SystemBarStyle::LightContent
            }
        }
        explicit => explicit,
    }
}

/// Luminancia relativa del color sRGB (canales `0.0..=1.0`).
///
/// Convierte cada canal a lineal y aplica los coeficientes de la WCAG:
/// `0.2126 R + 0.7152 G + 0.0722 B`. El alfa no participa.
pub(crate) fn relative_luminance(color: [f32; 4]) -> f32 {
    fn linear(channel: f32) -> f32 {
        let channel = channel.clamp(0.0, 1.0);
        if channel <= 0.040_45 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luminancia_de_extremos() {
        assert!((relative_luminance([0.0, 0.0, 0.0, 1.0]) - 0.0).abs() < 1e-6);
        assert!((relative_luminance([1.0, 1.0, 1.0, 1.0]) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn luminancia_ignora_alfa_y_satura_fuera_de_rango() {
        assert_eq!(
            relative_luminance([1.0, 1.0, 1.0, 0.0]),
            relative_luminance([1.0, 1.0, 1.0, 1.0])
        );
        assert_eq!(
            relative_luminance([2.0, 2.0, 2.0, 1.0]),
            relative_luminance([1.0, 1.0, 1.0, 1.0])
        );
    }

    #[test]
    fn auto_resuelve_por_fondo() {
        // Fondo oscuro -> íconos claros; fondo claro -> íconos oscuros.
        assert_eq!(
            resolve(SystemBarStyle::Auto, [0.0, 0.0, 0.0, 1.0]),
            SystemBarStyle::LightContent
        );
        assert_eq!(
            resolve(SystemBarStyle::Auto, [1.0, 1.0, 1.0, 1.0]),
            SystemBarStyle::DarkContent
        );
        // #1a1a2e (default del motor): fondo oscuro.
        assert_eq!(
            resolve(
                SystemBarStyle::Auto,
                [26.0 / 255.0, 26.0 / 255.0, 46.0 / 255.0, 1.0]
            ),
            SystemBarStyle::LightContent
        );
    }

    #[test]
    fn auto_usa_el_umbral_estricto_de_0_5() {
        // Gris sRGB cuya luminancia lineal es exactamente 0.5.
        let gris = 1.055 * 0.5_f32.powf(1.0 / 2.4) - 0.055;
        assert!((relative_luminance([gris, gris, gris, 1.0]) - 0.5).abs() < 1e-5);
        assert_eq!(
            resolve(SystemBarStyle::Auto, [gris, gris, gris, 1.0]),
            SystemBarStyle::LightContent,
            "el umbral es estricto: 0.5 todavía pide íconos claros"
        );
        assert_eq!(
            resolve(SystemBarStyle::Auto, [0.8, 0.8, 0.8, 1.0]),
            SystemBarStyle::DarkContent
        );
    }

    #[test]
    fn estilos_explicitos_no_se_derivan_del_fondo() {
        assert_eq!(
            resolve(SystemBarStyle::DarkContent, [0.0, 0.0, 0.0, 1.0]),
            SystemBarStyle::DarkContent
        );
        assert_eq!(
            resolve(SystemBarStyle::LightContent, [1.0, 1.0, 1.0, 1.0]),
            SystemBarStyle::LightContent
        );
    }
}
