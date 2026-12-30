//! Identidad Cargo de un crate, resuelta con `cargo metadata --no-deps`.
//!
//! El objetivo de este módulo es NO adivinar `Cargo.toml` con un parser TOML
//! casero: `cargo` es la fuente de verdad para el nombre del paquete, el
//! target de librería y los binarios. Se usa únicamente `std` (un parser JSON
//! mínimo para el subconjunto que emite `cargo metadata`), sin dependencias
//! nuevas.
//!
//! Se ejecuta `cargo metadata --no-deps --format-version 1 --manifest-path
//! <crate>/Cargo.toml`. La salida se filtra por el `manifest_path` pedido:
//! dentro de un workspace `cargo metadata` incluye todos los miembros, aunque
//! no sus dependencias.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Datos del paquete Cargo relevantes para la CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageMetadata {
    /// Nombre del paquete Cargo (`[package] name`).
    pub name: String,
    /// Ruta absoluta del `Cargo.toml` del paquete.
    pub manifest_path: PathBuf,
    /// Nombre del target de librería, si existe.
    pub lib_target: Option<String>,
    /// `true` si el target de librería declara `crate-type = ["cdylib", ...]`.
    pub lib_is_cdylib: bool,
    /// Nombres de los targets binarios del paquete.
    pub bins: Vec<String>,
    /// Directorio de artefactos de Cargo (`target_directory` del metadata).
    pub target_directory: PathBuf,
    /// Raíz del workspace Cargo consumidor (`workspace_root`).
    pub workspace_root: PathBuf,
    /// Cantidad de paquetes del workspace: comparten `target_directory`.
    pub workspace_members: usize,
    /// Dependencias declaradas con `path`, normalizadas contra el manifiesto.
    pub path_dependencies: Vec<PathBuf>,
    /// Crate `ui-view` resuelto en el grafo de dependencias, si aparece.
    pub ui_view: Option<UiViewMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiViewMetadata {
    pub manifest_dir: PathBuf,
    pub version: String,
    pub is_path: bool,
}

/// Ejecuta `cargo metadata --no-deps` para el manifiesto indicado y devuelve
/// la identidad del paquete dueño de ese manifiesto.
pub fn query(manifest_path: &Path) -> Result<PackageMetadata, String> {
    let mut parsed = query_no_deps(manifest_path)?;
    parsed.ui_view = find_path_ui_view(manifest_path, &mut Vec::new());
    Ok(parsed)
}

fn query_no_deps(manifest_path: &Path) -> Result<PackageMetadata, String> {
    let output = Command::new("cargo")
        .arg("metadata")
        .arg("--no-deps")
        .arg("--format-version")
        .arg("1")
        .arg("--manifest-path")
        .arg(manifest_path)
        .output()
        .map_err(|e| {
            format!(
                "no se pudo ejecutar `cargo metadata` para {}: {e}",
                manifest_path.display()
            )
        })?;

    if !output.status.success() {
        let codigo = output
            .status
            .code()
            .map(|c| format!("exit {c}"))
            .unwrap_or_else(|| "sin código de salida".to_string());
        return Err(format!(
            "`cargo metadata --no-deps` falló para {} ({codigo}): {}",
            manifest_path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let stdout = String::from_utf8(output.stdout).map_err(|_| {
        format!(
            "`cargo metadata` devolvió UTF-8 inválido para {}",
            manifest_path.display()
        )
    })?;
    parse_package(&stdout, manifest_path)
}

fn find_path_ui_view(manifest_path: &Path, visited: &mut Vec<PathBuf>) -> Option<UiViewMetadata> {
    let manifest_path = normalize_path(manifest_path);
    if visited.contains(&manifest_path) {
        return None;
    }
    visited.push(manifest_path.clone());
    let package = query_no_deps(&manifest_path).ok()?;
    if package.name == "ui-view" {
        return Some(UiViewMetadata {
            manifest_dir: package.manifest_path.parent()?.to_path_buf(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            is_path: true,
        });
    }
    if let Some(ui_view) = package.ui_view
        && !ui_view.is_path
    {
        return Some(ui_view);
    }
    for dependency in package.path_dependencies {
        if let Some(found) = find_path_ui_view(&dependency.join("Cargo.toml"), visited) {
            return Some(found);
        }
    }
    None
}

/// Parsea una salida JSON de `cargo metadata` y extrae el paquete cuyo
/// `manifest_path` coincide con `requested_manifest`.
///
/// Si el manifiesto corresponde a un workspace virtual (sin paquete propio)
/// con varios paquetes y ninguno coincide, se devuelve un error pidiendo la
/// ruta del crate concreto. Si no hay coincidencia exacta pero `cargo
/// metadata` devolvió un único paquete (p. ej. workspace de un solo miembro o
/// una ruta normalizada distinta), se usa ese único paquete.
pub fn parse_package(json: &str, requested_manifest: &Path) -> Result<PackageMetadata, String> {
    let root = parse_json(json).map_err(|e| format!("JSON inválido de `cargo metadata`: {e}"))?;
    let packages = root
        .get("packages")
        .and_then(Json::as_array)
        .ok_or_else(|| "cargo metadata no incluye la lista 'packages'".to_string())?;

    let requested = normalize_path(requested_manifest);
    let mut selected = packages.iter().find(|pkg| {
        pkg.get("manifest_path")
            .and_then(Json::as_str)
            .map(|p| normalize_path(Path::new(p)) == requested)
            .unwrap_or(false)
    });

    if selected.is_none() && packages.len() == 1 {
        selected = packages.first();
    }

    let pkg = selected.ok_or_else(|| {
        format!(
            "el manifiesto {} no corresponde a ningún paquete y cargo metadata \
             devolvió {} paquete(s); indicá la ruta del crate concreto, no la \
             raíz del workspace.",
            requested.display(),
            packages.len()
        )
    })?;

    let name = pkg
        .get("name")
        .and_then(Json::as_str)
        .ok_or_else(|| "el paquete de cargo metadata no tiene 'name'".to_string())?
        .to_string();

    let manifest_path = pkg
        .get("manifest_path")
        .and_then(Json::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| requested_manifest.to_path_buf());

    let target_directory = root
        .get("target_directory")
        .and_then(Json::as_str)
        .map(|path| normalize_path(Path::new(path)))
        .unwrap_or_else(|| {
            manifest_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("target")
        });
    let workspace_root = root
        .get("workspace_root")
        .and_then(Json::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            manifest_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf()
        });

    let workspace_members = root
        .get("workspace_members")
        .and_then(Json::as_array)
        .map_or(1, |members| members.len());

    let mut path_dependencies = Vec::new();
    if let Some(dependencies) = pkg.get("dependencies").and_then(Json::as_array) {
        let base = manifest_path.parent().unwrap_or_else(|| Path::new("."));
        for dependency in dependencies {
            let Some(path) = dependency.get("path").and_then(Json::as_str) else {
                continue;
            };
            let path = Path::new(path);
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                base.join(path)
            };
            path_dependencies.push(normalize_path(&resolved));
        }
    }

    let mut lib_target = None;
    let mut lib_is_cdylib = false;
    let mut bins = Vec::new();

    if let Some(targets) = pkg.get("targets").and_then(Json::as_array) {
        for target in targets {
            let Some(target_name) = target.get("name").and_then(Json::as_str) else {
                continue;
            };
            let kinds = string_array(target.get("kind"));
            let crate_types = string_array(target.get("crate_types"));

            if kinds.contains(&"bin") {
                bins.push(target_name.to_string());
            }

            let is_library = kinds
                .iter()
                .any(|k| matches!(*k, "lib" | "cdylib" | "staticlib" | "proc-macro"))
                || crate_types
                    .iter()
                    .any(|k| matches!(*k, "lib" | "rlib" | "cdylib" | "staticlib" | "proc-macro"));
            if is_library {
                let is_cdylib = crate_types.contains(&"cdylib");
                // Preferir el target cdylib si hubiera más de uno (no es el
                // caso normal, pero deja la identidad de Android sin ambigüedad).
                if lib_target.is_none() || (is_cdylib && !lib_is_cdylib) {
                    lib_target = Some(target_name.to_string());
                    lib_is_cdylib = is_cdylib;
                }
            }
        }
    }

    let ui_view = packages
        .iter()
        .filter(|package| package.get("name").and_then(Json::as_str) == Some("ui-view"))
        .find_map(|package| {
            let manifest = package.get("manifest_path")?.as_str()?;
            let version = package.get("version")?.as_str()?.to_string();
            Some(UiViewMetadata {
                manifest_dir: Path::new(manifest).parent()?.to_path_buf(),
                version,
                is_path: matches!(package.get("source"), None | Some(Json::Null)),
            })
        })
        .or_else(|| {
            pkg.get("dependencies")?
                .as_array()?
                .iter()
                .find(|dependency| dependency.get("name").and_then(Json::as_str) == Some("ui-view"))
                .and_then(|dependency| {
                    Some(UiViewMetadata {
                        manifest_dir: PathBuf::new(),
                        version: dependency.get("req")?.as_str()?.to_string(),
                        is_path: dependency.get("path").is_some(),
                    })
                })
        });

    Ok(PackageMetadata {
        name,
        manifest_path,
        lib_target,
        lib_is_cdylib,
        bins,
        target_directory,
        workspace_root,
        workspace_members,
        path_dependencies,
        ui_view,
    })
}

/// Normaliza una ruta para compararla con las rutas que emite cargo.
fn normalize_path(path: &Path) -> PathBuf {
    crate::paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Convierte un array JSON de strings en `Vec<&str>` (ignora otros tipos).
fn string_array(value: Option<&Json>) -> Vec<&str> {
    value
        .and_then(Json::as_array)
        .map(|items| items.iter().filter_map(Json::as_str).collect())
        .unwrap_or_default()
}

// ============================================================================
// Parser JSON mínimo (solo lo que emite `cargo metadata`)
// ============================================================================

/// Valor JSON suficiente para leer la salida de `cargo metadata`.
#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    /// Los booleanos de `cargo metadata` no se usan.
    Bool,
    /// Los números de `cargo metadata` no se usan; se validan al parsear.
    Number,
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Busca una clave en un objeto JSON.
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Vista de string, si el valor lo es.
    fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    /// Vista de array, si el valor lo es.
    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// Parsea un documento JSON completo.
fn parse_json(text: &str) -> Result<Json, String> {
    let mut parser = JsonParser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    let value = parser.value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!(
            "contenido extra tras el JSON en el byte {}",
            parser.pos
        ));
    }
    Ok(value)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl JsonParser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos += 1;
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b't') => self.literal(b"true", Json::Bool),
            Some(b'f') => self.literal(b"false", Json::Bool),
            Some(b'n') => self.literal(b"null", Json::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.number(),
            Some(byte) => Err(format!(
                "token inesperado '{}' en el byte {}",
                byte as char, self.pos
            )),
            None => Err("JSON vacío o truncado".to_string()),
        }
    }

    fn literal(&mut self, literal: &[u8], value: Json) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(literal) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err(format!("literal inválido en el byte {}", self.pos))
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(entries));
        }

        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!(
                    "se esperaba una clave string en el byte {}",
                    self.pos
                ));
            }
            let key = self.string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err(format!("se esperaba ':' en el byte {}", self.pos));
            }
            let value = self.value()?;
            entries.push((key, value));
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => return Ok(Json::Object(entries)),
                _ => return Err(format!("se esperaba ',' o '}}' en el byte {}", self.pos)),
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }

        loop {
            items.push(self.value()?);
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => return Ok(Json::Array(items)),
                _ => return Err(format!("se esperaba ',' o ']' en el byte {}", self.pos)),
            }
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "número JSON con bytes inválidos".to_string())?;
        raw.parse::<f64>()
            .map_err(|_| format!("número JSON inválido: '{raw}'"))?;
        Ok(Json::Number)
    }

    fn string(&mut self) -> Result<String, String> {
        if self.bump() != Some(b'"') {
            return Err("se esperaba una comilla de apertura".to_string());
        }
        let mut out = Vec::new();
        loop {
            let byte = self
                .bump()
                .ok_or_else(|| "string JSON sin comilla de cierre".to_string())?;
            match byte {
                b'"' => {
                    return String::from_utf8(out)
                        .map_err(|_| "string JSON con UTF-8 inválido".to_string());
                }
                b'\\' => {
                    let escape = self
                        .bump()
                        .ok_or_else(|| "escape JSON truncado".to_string())?;
                    match escape {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let mut code = self.hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.bump() != Some(b'\\') || self.bump() != Some(b'u') {
                                    return Err(
                                        "escape \\u con surrogate alto incompleto".to_string()
                                    );
                                }
                                let low = self.hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(
                                        "escape \\u con surrogate bajo inválido".to_string()
                                    );
                                }
                                code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err("escape \\u con surrogate bajo aislado".to_string());
                            }
                            let ch = char::from_u32(code)
                                .ok_or_else(|| "escape \\u fuera del rango Unicode".to_string())?;
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        otro => {
                            return Err(format!("escape JSON desconocido '\\{}'", otro as char));
                        }
                    }
                }
                byte if byte < 0x20 => {
                    return Err(format!(
                        "carácter de control sin escapar en el byte {}",
                        self.pos - 1
                    ));
                }
                byte => out.push(byte),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..4 {
            let byte = self
                .bump()
                .ok_or_else(|| "escape \\u truncado".to_string())?;
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => return Err("escape \\u con dígito hexadecimal inválido".to_string()),
            };
            value = value * 16 + u32::from(digit);
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixture con un paquete cuyo nombre difiere del directorio y cuya ruta
    /// contiene espacios (caso de crate externo).
    const METADATA_EXTERNAL: &str = r#"{
        "packages": [
            {
                "name": "external-demo",
                "manifest_path": "/tmp/uidectl dir con espacios/Cargo.toml",
                "dependencies": [
                    {"name": "engine", "path": "deps/engine"},
                    {"name": "otro", "path": "/opt/otro"},
                    {"name": "sin-path"}
                ],
                "targets": [
                    {
                        "kind": ["lib"],
                        "crate_types": ["cdylib", "rlib"],
                        "name": "external_demo",
                        "src_path": "/tmp/uidectl dir con espacios/src/lib.rs"
                    },
                    {
                        "kind": ["bin"],
                        "crate_types": ["bin"],
                        "name": "external-demo",
                        "src_path": "/tmp/uidectl dir con espacios/src/main.rs"
                    }
                ]
            }
        ],
        "target_directory": "/tmp/uidectl dir con espacios/target",
        "workspace_root": "/tmp/uidectl dir con espacios",
        "version": 1
    }"#;

    #[test]
    fn parsea_paquete_cuya_ruta_difiere_del_nombre() {
        let manifest = Path::new("/tmp/uidectl dir con espacios/Cargo.toml");
        let parsed = parse_package(METADATA_EXTERNAL, manifest).expect("metadata válida");
        assert_eq!(parsed.name, "external-demo");
        assert_eq!(parsed.manifest_path.as_path(), manifest);
        assert_eq!(parsed.lib_target.as_deref(), Some("external_demo"));
        assert!(parsed.lib_is_cdylib);
        assert_eq!(parsed.bins, vec!["external-demo".to_string()]);
        assert_eq!(
            parsed.target_directory,
            PathBuf::from("/tmp/uidectl dir con espacios/target")
        );
        assert_eq!(
            parsed.path_dependencies,
            vec![
                PathBuf::from("/tmp/uidectl dir con espacios/deps/engine"),
                PathBuf::from("/opt/otro"),
            ]
        );
    }

    #[test]
    fn paquete_sin_bin_ni_lib_es_valido_para_desktop() {
        let json = r#"{
            "packages": [{
                "name": "solo-lib",
                "manifest_path": "/w/solo-lib/Cargo.toml",
                "targets": [{
                    "kind": ["lib"],
                    "crate_types": ["rlib"],
                    "name": "solo_lib"
                }]
            }]
        }"#;
        let parsed =
            parse_package(json, Path::new("/w/solo-lib/Cargo.toml")).expect("metadata válida");
        assert_eq!(parsed.lib_target.as_deref(), Some("solo_lib"));
        assert!(!parsed.lib_is_cdylib);
        assert!(parsed.bins.is_empty());
    }

    #[test]
    fn manifiesto_no_encontrado_con_varios_paquetes_es_error() {
        let json = r#"{
            "packages": [
                {"name": "a", "manifest_path": "/w/a/Cargo.toml", "targets": []},
                {"name": "b", "manifest_path": "/w/b/Cargo.toml", "targets": []}
            ]
        }"#;
        let err = parse_package(json, Path::new("/w/Cargo.toml")).unwrap_err();
        assert!(err.contains("ruta del crate"), "mensaje: {err}");
    }

    #[test]
    fn manifiesto_no_coincide_pero_un_solo_paquete_se_usa() {
        let json = r#"{
            "packages": [
                {"name": "unico", "manifest_path": "/w/unico/Cargo.toml", "targets": []}
            ]
        }"#;
        let parsed = parse_package(json, Path::new("/w/Cargo.toml"))
            .expect("el fallback de un único paquete es válido");
        assert_eq!(parsed.name, "unico");
    }

    #[test]
    fn json_malformado_es_error_honesto() {
        let err = parse_package("{ nope", Path::new("/w/Cargo.toml")).unwrap_err();
        assert!(err.contains("JSON inválido"), "mensaje: {err}");
    }

    #[test]
    fn escapes_json_basicos_y_unicode() {
        let value = parse_json(r#""hola\nmundo \u00e9""#).expect("string válido");
        assert_eq!(value.as_str(), Some("hola\nmundo é"));
    }
}
