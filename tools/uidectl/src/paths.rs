//! Rutas canónicas que las demás herramientas entienden.
//!
//! En Windows, `std::fs::canonicalize` antepone `\\?\`. Cargo lo acepta, pero al
//! enlazar para Android las barras llegan duplicadas a `ld.lld` y la ruta deja de
//! existir. Tampoco conviene escribir ese prefijo en `Cargo.toml` ni en Gradle.

use std::io;
use std::path::{Path, PathBuf};

/// Largo máximo de una ruta común de Windows. Las más largas necesitan `\\?\`.
const MAX_PATH: usize = 260;

/// Como [`std::fs::canonicalize`], sin el prefijo `\\?\` cuando no hace falta.
///
/// Toda comparación entre rutas canónicas tiene que pasar por acá: con el
/// prefijo en un solo lado, dos rutas iguales no coinciden.
pub(crate) fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    if cfg!(windows)
        && let Some(plain) = canonical.to_str().and_then(strip_verbatim)
    {
        return Ok(PathBuf::from(plain));
    }
    Ok(canonical)
}

/// `\\?\D:\app` → `D:\app`. `None` si el prefijo es necesario o no está.
fn strip_verbatim(path: &str) -> Option<&str> {
    let plain = path.strip_prefix(r"\\?\")?;
    let bytes = plain.as_bytes();
    let on_disk =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    (on_disk && plain.encode_utf16().count() < MAX_PATH && plain.split('\\').all(is_plain_name))
        .then_some(plain)
}

/// Sin el prefijo, Windows recorta puntos y espacios finales y reserva nombres.
fn is_plain_name(name: &str) -> bool {
    !is_windows_reserved(name) && !name.ends_with(['.', ' '])
}

/// Nombres de dispositivos de Windows (`CON`, `nul.txt`, `COM1`…): no sirven
/// para archivos ni carpetas.
pub(crate) fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|word| stem.eq_ignore_ascii_case(word))
        || (stem.len() == 4
            && stem.is_char_boundary(3)
            && ["COM", "LPT"]
                .iter()
                .any(|word| stem[..3].eq_ignore_ascii_case(word))
            && stem.as_bytes()[3].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quita_el_prefijo_de_una_ruta_de_disco() {
        assert_eq!(
            strip_verbatim(r"\\?\D:\proyectos\ejemplo"),
            Some(r"D:\proyectos\ejemplo")
        );
        assert_eq!(strip_verbatim(r"\\?\C:\"), Some(r"C:\"));
    }

    #[test]
    fn conserva_el_prefijo_cuando_hace_falta() {
        let long = format!(r"\\?\C:\{}", "a".repeat(MAX_PATH));
        for path in [
            r"D:\sin-prefijo",
            r"\\?\UNC\servidor\recurso",
            r"\\?\Volume{0}\app",
            r"\\?\C:\app\nul.txt",
            r"\\?\C:\app\COM1",
            r"\\?\C:\app\punto.",
            long.as_str(),
        ] {
            assert_eq!(strip_verbatim(path), None, "{path}");
        }
    }

    #[test]
    fn la_ruta_canonica_no_lleva_prefijo() {
        let dir = canonicalize(".").expect("carpeta actual");
        assert!(dir.is_absolute());
        assert!(!dir.to_string_lossy().starts_with(r"\\?\"));
    }
}
