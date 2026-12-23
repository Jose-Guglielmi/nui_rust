//! Iconos de aplicación para `nui`.
//!
//! Lee la sección `[package.metadata.nui.icon]` del `Cargo.toml` del proyecto
//! y genera (o reutiliza desde caché) los recursos macOS y Android con
//! [`nui_app_icons`]. No instala, firma ni modifica un manifest: solo escribe
//! archivos nuevos bajo `<target>/nui/icons/<hash>`.
//!
//! Configuración:
//!
//! ```toml
//! [package.metadata.nui.icon]
//! source = "assets/icon.png"           # obligatorio
//! background = "#2350B4"               # opcional, color adaptive Android
//! foreground = "assets/icon-fg.png"    # opcional, foreground adaptive
//! monochrome = "assets/icon-mono.png"  # opcional, máscara API 33+
//! ```
//!
//! Sin sección no hay icono y no es un error.

use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};

use nui_app_icons::{AppIcon, IconImage};

/// Configuración de iconos ya parseada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IconConfig {
    /// PNG principal, relativo al proyecto.
    pub(crate) source: PathBuf,
    /// Color de fondo del icono adaptive Android.
    pub(crate) background: Option<[u8; 3]>,
    /// PNG del foreground adaptive Android.
    pub(crate) foreground: Option<PathBuf>,
    /// PNG de máscara monocroma Android (API 33+).
    pub(crate) monochrome: Option<PathBuf>,
}

/// Assets de icono generados o reutilizados desde caché.
#[derive(Debug, Clone)]
pub(crate) struct GeneratedIcons {
    /// `res/` que se pasa a Gradle como `-Pnui.icon.res`.
    pub(crate) android_res: PathBuf,
    /// `AppIcon.icns` que se copia al bundle macOS.
    pub(crate) macos_icns: PathBuf,
}

/// Lee la configuración de iconos de un `Cargo.toml`.
///
/// Devuelve `Ok(None)` si no existe `[package.metadata.nui.icon]`. Los errores
/// de lectura o de formato son accionables.
pub(crate) fn read_config(manifest: &Path) -> Result<Option<IconConfig>, String> {
    let text = fs::read_to_string(manifest).map_err(|e| {
        format!(
            "icono: no se pudo leer el Cargo.toml '{}': {e}",
            manifest.display()
        )
    })?;
    config_from_toml(&text)
}

/// Parsea `[package.metadata.nui.icon]` desde el texto de un `Cargo.toml`.
///
/// Es un parser deliberadamente acotado a esa tabla: no interpreta arrays,
/// tablas inline ni TOML completo. Los valores de `source`, `foreground` y
/// `monochrome` deben ser strings; `background` acepta `#RRGGBB`.
pub(crate) fn config_from_toml(text: &str) -> Result<Option<IconConfig>, String> {
    let mut has_section = false;
    let mut in_section = false;
    let mut source: Option<PathBuf> = None;
    let mut background: Option<[u8; 3]> = None;
    let mut foreground: Option<PathBuf> = None;
    let mut monochrome: Option<PathBuf> = None;

    for raw_line in text.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            let header = line.trim_start_matches('[').trim_end_matches(']').trim();
            in_section = header == "package.metadata.nui.icon";
            has_section |= in_section;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !matches!(key, "source" | "background" | "foreground" | "monochrome") {
            continue;
        }
        let value = value.trim();
        let Some(value) = parse_toml_string(value) else {
            return Err(format!(
                "icono: la clave '{key}' de [package.metadata.nui.icon] debe ser \
                 un string entre comillas."
            ));
        };
        match key {
            "source" => source = Some(PathBuf::from(value)),
            "background" => background = Some(parse_hex_color(&value)?),
            "foreground" => foreground = Some(PathBuf::from(value)),
            "monochrome" => monochrome = Some(PathBuf::from(value)),
            _ => {}
        }
    }

    if !has_section {
        return Ok(None);
    }
    let source = source.ok_or_else(|| {
        "icono: [package.metadata.nui.icon] requiere `source = \"...png\"`.".to_string()
    })?;
    if source.as_os_str().is_empty() {
        return Err(
            "icono: `source` de [package.metadata.nui.icon] no puede estar vacío.".to_string(),
        );
    }
    Ok(Some(IconConfig {
        source,
        background,
        foreground,
        monochrome,
    }))
}

/// Convierte `#RRGGBB` (o `RRGGBB`) en componentes RGB.
pub(crate) fn parse_hex_color(value: &str) -> Result<[u8; 3], String> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 || !hex.is_ascii() {
        return Err(format!(
            "icono: color '{value}' inválido; usá el formato #RRGGBB (p. ej. #2350B4)."
        ));
    }
    let channel = |range: std::ops::Range<usize>| {
        u8::from_str_radix(&hex[range], 16)
            .map_err(|_| format!("icono: color '{value}' inválido; usá hexadecimal #RRGGBB."))
    };
    Ok([channel(0..2)?, channel(2..4)?, channel(4..6)?])
}

/// Genera los assets de un proyecto, o `None` si no declaró icono.
pub(crate) fn generate_for_project(
    project_dir: &Path,
    manifest: &Path,
) -> Result<Option<GeneratedIcons>, String> {
    let Some(config) = read_config(manifest)? else {
        return Ok(None);
    };
    let metadata = crate::metadata::query(manifest)
        .map_err(|e| format!("icono: no se pudo resolver el target_directory de Cargo: {e}"))?;
    generate(project_dir, &metadata.target_directory, &config).map(Some)
}

/// Genera (o reutiliza) los assets de icono bajo `<target>/nui/icons/<hash>`.
///
/// El hash cubre las rutas configuradas, el color y los bytes de las imágenes.
/// Si el directorio ya existe se reutiliza. Si no, se escribe en una carpeta
/// temporal hermana con [`nui_app_icons::IconAssets::write_new`] y se publica
/// con un `rename` atómico.
pub(crate) fn generate(
    project_dir: &Path,
    target_directory: &Path,
    config: &IconConfig,
) -> Result<GeneratedIcons, String> {
    let source_bytes = read_icon_bytes(project_dir, &config.source, "source")?;
    let source_path = project_dir.join(&config.source);
    let source = decode_icon(&source_bytes, "source", &source_path)?;

    let foreground_bytes = read_optional(project_dir, config.foreground.as_deref(), "foreground")?;
    let monochrome_bytes = read_optional(project_dir, config.monochrome.as_deref(), "monochrome")?;

    let foreground = match (&config.foreground, foreground_bytes.as_deref()) {
        (Some(path), Some(bytes)) => {
            Some(decode_icon(bytes, "foreground", &project_dir.join(path))?)
        }
        _ => None,
    };
    let monochrome = match (&config.monochrome, monochrome_bytes.as_deref()) {
        (Some(path), Some(bytes)) => {
            Some(decode_icon(bytes, "monochrome", &project_dir.join(path))?)
        }
        _ => None,
    };

    let hash = hash_inputs(
        config,
        &source_bytes,
        foreground_bytes.as_deref(),
        monochrome_bytes.as_deref(),
    );

    let root = target_directory.join("nui").join("icons");
    fs::create_dir_all(&root).map_err(|e| {
        format!(
            "icono: no se pudo crear el directorio de caché '{}': {e}",
            root.display()
        )
    })?;
    let directory = root.join(&hash);

    if !directory.is_dir() {
        if directory.exists() {
            return Err(format!(
                "icono: la ruta de caché '{}' existe y no es un directorio.",
                directory.display()
            ));
        }
        let temp = root.join(format!(
            ".tmp-{hash}-{}-{}",
            process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        if temp.exists() {
            let _ = fs::remove_dir_all(&temp);
        }

        let mut icon = AppIcon::new(source);
        if let Some(background) = config.background {
            icon = icon.background(background);
        }
        if let Some(foreground) = foreground {
            icon = icon.adaptive_foreground(foreground);
        }
        if let Some(monochrome) = monochrome {
            icon = icon.monochrome(monochrome);
        }
        let assets = icon
            .generate()
            .map_err(|e| format!("icono: no se pudieron generar los assets: {e}"))?;
        if let Err(error) = assets.write_new(&temp) {
            let _ = fs::remove_dir_all(&temp);
            return Err(format!(
                "icono: no se pudo escribir la carpeta temporal '{}': {error}",
                temp.display()
            ));
        }

        match fs::rename(&temp, &directory) {
            Ok(()) => {}
            Err(error) => {
                let _ = fs::remove_dir_all(&temp);
                if !directory.is_dir() {
                    return Err(format!(
                        "icono: no se pudo publicar el caché '{}': {error}",
                        directory.display()
                    ));
                }
                // Otro proceso ganó la carrera y ya publicó el mismo hash.
            }
        }
    }

    Ok(GeneratedIcons {
        android_res: directory.join("android/res"),
        macos_icns: directory.join("macos/AppIcon.icns"),
    })
}

/// Contador para nombres temporales únicos dentro del proceso.
static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

/// Lee un PNG obligatorio con un error que nombra el rol y la ruta.
fn read_icon_bytes(project_dir: &Path, relative: &Path, label: &str) -> Result<Vec<u8>, String> {
    let path = project_dir.join(relative);
    fs::read(&path).map_err(|e| {
        format!(
            "icono: no se pudo leer el archivo {label} '{}': {e}",
            path.display()
        )
    })
}

/// Lee un PNG opcional; `None` en la configuración devuelve `None`.
fn read_optional(
    project_dir: &Path,
    relative: Option<&Path>,
    label: &str,
) -> Result<Option<Vec<u8>>, String> {
    match relative {
        Some(relative) => read_icon_bytes(project_dir, relative, label).map(Some),
        None => Ok(None),
    }
}

/// Decodifica un PNG y lo atribuye a `label`/`path` en el error.
fn decode_icon(bytes: &[u8], label: &str, path: &Path) -> Result<IconImage, String> {
    IconImage::from_png(bytes).map_err(|e| {
        format!(
            "icono: PNG inválido en el archivo {label} '{}': {e}",
            path.display()
        )
    })
}

/// Hash FNV-1a de 64 bits, sin dependencias externas.
struct Fnv1a(u64);

impl Fnv1a {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn finish(self) -> u64 {
        self.0
    }
}

/// Escribe un campo con su longitud para evitar colisiones por concatenación.
fn write_field(hasher: &mut Fnv1a, bytes: &[u8]) {
    hasher.write(&(bytes.len() as u64).to_le_bytes());
    hasher.write(bytes);
}

/// Hash estable de configuración + bytes de las imágenes.
fn hash_inputs(
    config: &IconConfig,
    source: &[u8],
    foreground: Option<&[u8]>,
    monochrome: Option<&[u8]>,
) -> String {
    let mut hasher = Fnv1a::new();
    write_field(&mut hasher, config.source.to_string_lossy().as_bytes());
    match config.background {
        Some(background) => {
            hasher.write(&[1]);
            hasher.write(&background);
        }
        None => hasher.write(&[0]),
    }
    match &config.foreground {
        Some(path) => {
            hasher.write(&[1]);
            write_field(&mut hasher, path.to_string_lossy().as_bytes());
        }
        None => hasher.write(&[0]),
    }
    match &config.monochrome {
        Some(path) => {
            hasher.write(&[1]);
            write_field(&mut hasher, path.to_string_lossy().as_bytes());
        }
        None => hasher.write(&[0]),
    }
    write_field(&mut hasher, source);
    match foreground {
        Some(bytes) => {
            hasher.write(&[1]);
            write_field(&mut hasher, bytes);
        }
        None => hasher.write(&[0]),
    }
    match monochrome {
        Some(bytes) => {
            hasher.write(&[1]);
            write_field(&mut hasher, bytes);
        }
        None => hasher.write(&[0]),
    }
    format!("{:016x}", hasher.finish())
}

/// Recorta un comentario TOML sin confundir `#` dentro de strings.
fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut quote = '\0';
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' && quote == '"' {
                escaped = true;
            } else if ch == quote {
                in_string = false;
            }
        } else if ch == '"' || ch == '\'' {
            in_string = true;
            quote = ch;
        } else if ch == '#' {
            return &line[..index];
        }
    }
    line
}

/// Interpreta un string TOML básico (doble comilla con escapes) o literal.
fn parse_toml_string(value: &str) -> Option<String> {
    let (quote, rest) = match value.as_bytes().first() {
        Some(&b'"') => ('"', &value[1..]),
        Some(&b'\'') => ('\'', &value[1..]),
        _ => return None,
    };
    let mut out = String::new();
    let mut chars = rest.chars();
    loop {
        let ch = chars.next()?;
        if ch == quote {
            return Some(out);
        }
        if quote == '"' && ch == '\\' {
            match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
        } else {
            out.push(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG_COMPLETA: &str = r##"
[package]
name = "demo"

[package.metadata.nui.icon]
source = "assets/icon.png"
background = "#2350B4"
foreground = "assets/fg.png"
monochrome = "assets/mono.png"
"##;

    #[test]
    fn sin_seccion_devuelve_none() {
        assert_eq!(
            config_from_toml("[package]\nname = \"demo\"\n").expect("parse"),
            None
        );
    }

    #[test]
    fn seccion_completa_se_parsea() {
        let config = config_from_toml(CONFIG_COMPLETA)
            .expect("parse")
            .expect("hay sección");
        assert_eq!(config.source, PathBuf::from("assets/icon.png"));
        assert_eq!(config.background, Some([0x23, 0x50, 0xB4]));
        assert_eq!(config.foreground, Some(PathBuf::from("assets/fg.png")));
        assert_eq!(config.monochrome, Some(PathBuf::from("assets/mono.png")));
    }

    #[test]
    fn seccion_sin_source_es_error() {
        let err = config_from_toml("[package.metadata.nui.icon]\nbackground = \"#000000\"\n")
            .expect_err("source obligatorio");
        assert!(err.contains("source"), "{err}");
    }

    #[test]
    fn color_hex_valido() {
        assert_eq!(
            parse_hex_color("#2350B4").expect("color"),
            [0x23, 0x50, 0xB4]
        );
        assert_eq!(
            parse_hex_color("2350b4").expect("color"),
            [0x23, 0x50, 0xB4]
        );
    }

    #[test]
    fn color_hex_invalido_es_error() {
        for value in ["", "#23", "#GG0000", "#2350B4FF"] {
            assert!(parse_hex_color(value).is_err(), "debe rechazar {value:?}");
        }
    }

    #[test]
    fn hash_estable_y_cambia_con_bytes_o_config() {
        let config = IconConfig {
            source: PathBuf::from("assets/icon.png"),
            background: Some([1, 2, 3]),
            foreground: None,
            monochrome: None,
        };
        let first = hash_inputs(&config, b"png-a", None, None);
        let second = hash_inputs(&config, b"png-a", None, None);
        assert_eq!(first, second, "el hash debe ser estable");

        let changed_bytes = hash_inputs(&config, b"png-b", None, None);
        assert_ne!(first, changed_bytes, "cambiar el PNG debe cambiar el hash");

        let changed_config = IconConfig {
            background: Some([4, 5, 6]),
            ..config.clone()
        };
        let changed_color = hash_inputs(&changed_config, b"png-a", None, None);
        assert_ne!(
            first, changed_color,
            "cambiar el color debe cambiar el hash"
        );
    }

    #[test]
    fn comentarios_no_rompen_el_parseo() {
        let text = r##"
[package.metadata.nui.icon] # icono de la app
source = "assets/icon.png" # principal
background = "#2350B4" # azul
"##;
        let config = config_from_toml(text).expect("parse").expect("sección");
        assert_eq!(config.source, PathBuf::from("assets/icon.png"));
        assert_eq!(config.background, Some([0x23, 0x50, 0xB4]));
    }
}
