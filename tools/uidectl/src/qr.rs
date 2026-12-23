//! Render de códigos QR a terminal para el pairing wireless de `uidectl`.
//!
//! Módulo privado del crate. Única dependencia externa: `qrcode` (con
//! `default-features = false`, feature `std`).
//!
//! # Convenciones del payload ADB
//!
//! El pairing wireless de Android usa el formato de "QR de WiFi" de ZXing,
//! con el tipo de red `ADB`:
//!
//! ```text
//! WIFI:T:ADB;S:<service>;P:<password>;;
//! ```
//!
//! `T:ADB` va en **MAYÚSCULAS** porque el formato distingue mayúsculas y
//! minúsculas en el tipo de red y el escáner de `adb` espera exactamente
//! `ADB`; `adb` en minúsculas no se reconoce y el emparejamiento falla.
//! El servicio (`S:`) y la contraseña (`P:`) se insertan tal cual.
//!
//! # Quiet zone
//!
//! La "quiet zone" es el margen de 4 módulos vacíos alrededor del código.
//! Es **obligatoria** para el escaneo: sin ella el detector no localiza los
//! patrones de posición y el QR no se lee. `qrcode` la activa por defecto
//! (4 módulos); aquí se fuerza explícitamente en las variantes compactas.

use qrcode::render::unicode::Dense1x2;
use qrcode::{EcLevel, QrCode};

/// Estilo de renderizado del QR en la terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrStyle {
    /// Half-blocks Unicode (`Dense1x2`): compacto, ~35 celdas de ancho.
    /// Para terminales de **FONDO CLARO**: los módulos oscuros se dibujan como
    /// bloques rellenos (que la terminal pinta con su foreground) y la quiet
    /// zone queda como espacio (= fondo del terminal).
    HalfBlocks,
    /// ASCII de doble ancho: seguro para fuentes raras.
    /// Ídem [`QrStyle::HalfBlocks`] (terminales de fondo claro), con caracteres
    /// de bloque de ancho doble.
    Ascii,
    /// Colores invertidos: para terminales de **FONDO OSCURO** (default
    /// recomendado — los desarrolladores casi siempre usan tema oscuro). Los
    /// módulos oscuros quedan como espacios (fondo oscuro de la terminal) y la
    /// zona clara (incluida la quiet zone) como bloques rellenos claros →
    /// "tarjeta blanca" con el QR oscuro, escaneable.
    Invert,
}

/// Renderiza `payload` a un `String` imprimible en terminal.
///
/// - `HalfBlocks`: `Dense1x2`, `module_dimensions(1, 1)`, `quiet_zone(true)`.
///   Pensado para terminales de fondo claro.
/// - `Ascii`: `render::<char>()`, `module_dimensions(2, 1)`, `dark_color('█')`,
///   `light_color(' ')`. `build()` devuelve `String` directo (no `Result`), por lo
///   que se envuelve en `Ok(...)` al retornar. Ídem `HalfBlocks`: para fondo
///   claro.
/// - `Invert`: igual que la variante compacta pero con los colores invertidos.
///   Es el estilo recomendado (y default) para terminales de FONDO OSCURO: los
///   módulos oscuros quedan como espacios y la quiet zone como bloque claro →
///   "tarjeta blanca" con el QR oscuro, escaneable por los móviles.
pub fn render_terminal(payload: &str, style: QrStyle) -> Result<String, String> {
    if payload.is_empty() {
        return Err(
            "payload vacío: no se puede generar un código QR (se necesita al \
             menos un carácter)"
                .to_owned(),
        );
    }

    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M)
        .map_err(|e| format!("no se pudo generar el código QR: {e}"))?;

    let rendered = match style {
        QrStyle::HalfBlocks => code
            .render::<Dense1x2>()
            .module_dimensions(1, 1)
            .quiet_zone(true)
            .build(),
        QrStyle::Ascii => code
            .render::<char>()
            .module_dimensions(2, 1)
            .dark_color('█')
            .light_color(' ')
            .build(),
        QrStyle::Invert => code
            .render::<Dense1x2>()
            .module_dimensions(1, 1)
            .quiet_zone(true)
            .dark_color(Dense1x2::Light)
            .light_color(Dense1x2::Dark)
            .build(),
    };

    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_adb_exacto() {
        let service = "abc";
        let password = "123";
        let payload = format!("WIFI:T:ADB;S:{service};P:{password};;");
        assert_eq!(payload, "WIFI:T:ADB;S:abc;P:123;;");
    }

    #[test]
    fn render_no_vacio_y_bloques_en_las_tres_variantes() {
        for style in [QrStyle::HalfBlocks, QrStyle::Ascii, QrStyle::Invert] {
            let out = render_terminal("hello", style).expect("render debe tener éxito");
            assert!(!out.is_empty(), "la salida no debe estar vacía");
            assert!(
                out.chars().any(|c| matches!(c, '█' | '▀' | '▄' | ' ')),
                "debe contener caracteres de bloque o espacio"
            );
        }
    }

    #[test]
    fn halfblocks_mas_angosto_que_ascii() {
        let hb = render_terminal("hello", QrStyle::HalfBlocks).expect("render");
        let asc = render_terminal("hello", QrStyle::Ascii).expect("render");
        let w_hb = hb.lines().map(|l| l.chars().count()).max().unwrap_or(0);
        let w_asc = asc.lines().map(|l| l.chars().count()).max().unwrap_or(0);
        assert!(w_hb < w_asc, "HalfBlocks ({w_hb}) < Ascii ({w_asc})");
    }

    #[test]
    fn determinismo_dos_renders_identicos() {
        let a = render_terminal("hello", QrStyle::HalfBlocks).expect("render");
        let b = render_terminal("hello", QrStyle::HalfBlocks).expect("render");
        assert_eq!(a, b);
    }

    #[test]
    fn payload_vacio_devuelve_err_accionable() {
        let err = render_terminal("", QrStyle::HalfBlocks).expect_err("debe fallar");
        assert!(!err.is_empty());
    }

    /// Proporción de caracteres de BLOQUE (no espacio) sobre el total en la
    /// primera línea del render (la quiet zone superior).
    fn proporcion_bloque_primera_linea(out: &str) -> f64 {
        let primera = out.lines().next().expect("debe tener al menos una línea");
        let total = primera.chars().count();
        assert!(total > 0, "la primera línea no debe estar vacía");
        let no_espacio = primera.chars().filter(|c| !c.is_whitespace()).count();
        no_espacio as f64 / total as f64
    }

    #[test]
    fn invert_renders_light_quiet_zone_para_fondo_oscuro() {
        // Quiet zone superior con `Invert`: casi toda caracteres de bloque
        // ("tarjeta clara" para terminales de fondo oscuro).
        let inv =
            render_terminal("WIFI:T:ADB;S:abc;P:123;;", QrStyle::Invert).expect("render Invert");
        let p_inv = proporcion_bloque_primera_linea(&inv);
        assert!(
            p_inv > 0.90,
            "en Invert la quiet zone superior debe ser casi toda bloque \
             (proporción {p_inv:.3}), es la 'tarjeta clara'"
        );

        // Con `HalfBlocks` esa misma línea es casi toda espacios (quiet zone =
        // fondo del terminal, apropiado solo para fondo claro).
        let hb = render_terminal("WIFI:T:ADB;S:abc;P:123;;", QrStyle::HalfBlocks)
            .expect("render HalfBlocks");
        let p_hb = proporcion_bloque_primera_linea(&hb);
        assert!(
            p_hb < 0.10,
            "en HalfBlocks la quiet zone superior debe ser casi toda espacio \
             (proporción {p_hb:.3})"
        );
    }
}
