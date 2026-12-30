//! Lectura **estática** del proyecto Cargo + scaffold Android.
//!
//! Este módulo alimenta `nui doctor` y `nui sync android`. No ejecuta Cargo,
//! Gradle, ADB, rustup, red ni ningún otro proceso: solo lee archivos y parsea
//! un subconjunto controlado de TOML/Gradle/XML.
//!
//! El parser es deliberadamente simple (líneas, secciones y strings
//! entrecomillados), suficiente para los manifiestos y scaffolds que genera
//! `nui new` y los de los demos del repo. No pretende ser un parser TOML/Kotlin
//! completo: cuando una construcción no se reconoce se reporta como
//! `personalizado` y `sync` no la toca.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::project;

/// Versión del marcador `.nui/scaffold.toml` que entiende esta CLI.
pub const MARKER_VERSION: u32 = 2;
/// Clase Java del motor que debe declarar el manifest.
pub const ACTION_MODE_ACTIVITY: &str = "com.thinkly.engine.android.ActionModeNativeActivity";
/// Activity legacy del sistema que `sync` puede migrar.
pub const NATIVE_ACTIVITY: &str = "android.app.NativeActivity";
/// Ruta relativa (dentro del crate `engine`) de las clases Java del motor.
pub const ENGINE_JAVA_SUBDIR: &str = "android/java";
/// Archivo que demuestra que las clases Java del motor están presentes.
pub const ENGINE_ACTION_MODE_JAVA: &str =
    "com/thinkly/engine/android/ActionModeNativeActivity.java";

/// Dependencia declarada en `Cargo.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dependency {
    /// `engine = { path = "../engine" }`; se guarda la ruta tal cual.
    Path(String),
    /// Versión, git o workspace: no se puede ubicar sin Cargo/red.
    Unresolvable(String),
}

/// Datos de `Cargo.toml` relevantes para el scaffold.
#[derive(Debug, Clone, Default)]
pub struct CargoInfo {
    /// `[package] name`.
    pub package_name: Option<String>,
    /// `[package] version`.
    pub version: Option<String>,
    /// `[package] edition`.
    pub edition: Option<String>,
    /// `[lib] name`.
    pub lib_name: Option<String>,
    /// `[lib] crate-type`.
    pub crate_types: Vec<String>,
    /// `true` si declara `[workspace]`.
    pub has_workspace: bool,
    /// Dependencia `engine`.
    pub engine: Option<Dependency>,
    /// Dependencia `ui`.
    pub ui: Option<Dependency>,
}

impl CargoInfo {
    /// Nombre del target de librería (explícito o derivado del paquete).
    pub fn lib_target(&self) -> Option<String> {
        self.lib_name.clone().or_else(|| {
            self.package_name
                .as_ref()
                .map(|name| name.replace('-', "_"))
        })
    }

    /// ¿La librería declara `crate-type = [..., "cdylib", ...]`?
    pub fn is_cdylib(&self) -> bool {
        self.crate_types.iter().any(|kind| kind == "cdylib")
    }
}

/// Marcador `.nui/scaffold.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// `version = N`.
    pub version: Option<u32>,
    /// `platforms = [...]`.
    pub platforms: Vec<String>,
    /// Claves que no son `version`/`platforms` (personalizaciones).
    pub other_keys: Vec<String>,
}

/// Datos de `android/app/build.gradle.kts`.
#[derive(Debug, Clone, Default)]
pub struct GradleInfo {
    /// `applicationId`.
    pub application_id: Option<String>,
    /// `namespace`.
    pub namespace: Option<String>,
    /// `compileSdk`.
    pub compile_sdk: Option<String>,
    /// `minSdk`.
    pub min_sdk: Option<String>,
    /// `targetSdk`.
    pub target_sdk: Option<String>,
    /// `versionCode`.
    pub version_code: Option<String>,
    /// `versionName`.
    pub version_name: Option<String>,
    /// Primer `abiFilters`.
    pub abi: Option<String>,
    /// ¿Hay un bloque/llamada `sourceSets`?
    pub has_source_sets: bool,
    /// Argumentos de `java.srcDir(...)`/`java.srcDirs(...)`.
    pub java_src_dirs: Vec<String>,
    /// ¿Hay un bloque `buildTypes`?
    pub has_build_types: bool,
}

/// Datos del `AndroidManifest.xml`.
#[derive(Debug, Clone, Default)]
pub struct ManifestInfo {
    /// `android:hasCode`.
    pub has_code: Option<String>,
    /// `android:name` del primer `<activity>`.
    pub activity: Option<String>,
    /// `android:app.lib_name` del meta-data.
    pub lib_name: Option<String>,
    /// `android:theme` de `<application>`.
    pub theme: Option<String>,
    /// `android:exported` de `<activity>`.
    pub exported: Option<String>,
    /// `android:configChanges` de `<activity>`.
    pub config_changes: Option<String>,
    /// ¿Declara el intent-filter MAIN/LAUNCHER?
    pub has_launcher: bool,
}

/// Foto estática del proyecto.
#[derive(Debug)]
pub struct Snapshot {
    /// Raíz canónica del proyecto.
    pub root: PathBuf,
    /// `Cargo.toml` parseado.
    pub cargo: Option<CargoInfo>,
    /// Texto de `Cargo.toml`.
    pub cargo_text: Option<String>,
    /// `android/app/build.gradle.kts` parseado.
    pub gradle: Option<GradleInfo>,
    /// Texto de `android/app/build.gradle.kts`.
    pub gradle_text: Option<String>,
    /// `AndroidManifest.xml` parseado.
    pub manifest: Option<ManifestInfo>,
    /// Texto del `AndroidManifest.xml`.
    pub manifest_text: Option<String>,
    /// Marcador si existe.
    pub marker: Option<Marker>,
    /// Texto del marcador si existe.
    pub marker_text: Option<String>,
    /// `android/settings.gradle.kts` si existe.
    pub settings: Option<String>,
    /// `android/gradle/wrapper/gradle-wrapper.properties` si existe.
    pub wrapper_properties: Option<String>,
    /// `android/gradlew` es archivo.
    pub has_gradlew: bool,
    /// `android/gradle/wrapper/gradle-wrapper.jar` es archivo.
    pub has_wrapper_jar: bool,
    /// Errores de lectura distintos de "no existe".
    pub read_errors: Vec<String>,
}

impl Snapshot {
    /// Lee el proyecto sin ejecutar procesos.
    ///
    /// La raíz se canonicaliza (si es posible) para que las rutas relativas
    /// calculadas para Gradle sean estables aunque el CWD/temp use symlinks
    /// (`/tmp` → `/private/tmp` en macOS).
    pub fn load(root: &Path) -> Snapshot {
        let root = crate::paths::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut errors = Vec::new();
        let cargo_path = root.join("Cargo.toml");
        let gradle_path = root.join("android/app/build.gradle.kts");
        let manifest_path = root.join("android/app/src/main/AndroidManifest.xml");
        let marker_path = root.join(".nui/scaffold.toml");

        let cargo_text = read_optional(&cargo_path, &mut errors);
        let gradle_text = read_optional(&gradle_path, &mut errors);
        let manifest_text = read_optional(&manifest_path, &mut errors);
        let marker_text = read_optional(&marker_path, &mut errors);
        let settings = read_optional(&root.join("android/settings.gradle.kts"), &mut errors);
        let wrapper_properties = read_optional(
            &root.join("android/gradle/wrapper/gradle-wrapper.properties"),
            &mut errors,
        );

        Snapshot {
            root: root.to_path_buf(),
            cargo: cargo_text.as_deref().map(parse_cargo),
            cargo_text,
            gradle: gradle_text.as_deref().map(parse_gradle),
            gradle_text,
            manifest: manifest_text.as_deref().map(parse_manifest),
            manifest_text,
            marker: marker_text
                .as_deref()
                .and_then(|text| parse_marker(text).ok()),
            marker_text,
            settings,
            wrapper_properties,
            has_gradlew: root.join("android/gradlew").is_file(),
            has_wrapper_jar: root
                .join("android/gradle/wrapper/gradle-wrapper.jar")
                .is_file(),
            read_errors: errors,
        }
    }

    /// Ruta absoluta del crate `engine` declarado como path dependency.
    pub fn engine_dir(&self) -> Result<PathBuf, String> {
        let cargo = self
            .cargo
            .as_ref()
            .ok_or_else(|| "no se pudo leer/parsear Cargo.toml del proyecto.".to_string())?;
        match &cargo.engine {
            Some(Dependency::Path(raw)) => {
                let candidate = self.root.join(raw);
                let canonical = crate::paths::canonicalize(&candidate).map_err(|e| {
                    format!(
                        "la dependencia engine apunta a '{}', que no se pudo \
                         resolver: {e}",
                        candidate.display()
                    )
                })?;
                if !canonical.is_dir() {
                    return Err(format!(
                        "la dependencia engine apunta a '{}', que no es un \
                         directorio de crate.",
                        canonical.display()
                    ));
                }
                Ok(canonical)
            }
            Some(Dependency::Unresolvable(raw)) => Err(format!(
                "la dependencia engine no es una ruta local (`{raw}`); no se \
                 ejecuta Cargo ni se usa red. Declarala como path local \
                 (`engine = {{ path = \"...\" }}` o \
                 `[dependencies.engine] path = \"...\"`) para ubicar \
                 engine/android/java."
            )),
            None => Err("Cargo.toml no declara la dependencia `engine` (se espera \
                 `engine = { path = \"...\" }`)."
                .to_string()),
        }
    }

    /// Directorio `engine/android/java` del crate `engine`.
    pub fn engine_java_dir(&self) -> Result<PathBuf, String> {
        let engine = self.engine_dir()?;
        let java = engine.join(ENGINE_JAVA_SUBDIR);
        if !java.is_dir() {
            return Err(format!(
                "el crate engine '{}' no contiene {}; el scaffold con \
                 classes.dex no podría compilar las clases Java del motor.",
                engine.display(),
                ENGINE_JAVA_SUBDIR
            ));
        }
        Ok(java)
    }

    /// ¿El Gradle declara un `java.srcDir` de engine dentro del source set
    /// `main` (no en `androidTest` ni helpers)?
    pub fn source_set_matches(&self, engine_java: &Path) -> bool {
        let Some(gradle_text) = &self.gradle_text else {
            return false;
        };
        let android = self.root.join("android");
        let Some(expected) = crate::paths::canonicalize(engine_java).ok() else {
            return false;
        };
        main_java_src_dirs(gradle_text).iter().any(|raw| {
            let candidate = Path::new(raw);
            let candidate = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                android.join(candidate)
            };
            crate::paths::canonicalize(candidate)
                .map(|actual| actual == expected)
                .unwrap_or(false)
        })
    }

    /// `srcDir` de `engine/android/java` que ya no existe en el disco.
    ///
    /// Gradle ignora en silencio un directorio de fuentes inexistente: el APK
    /// se genera sin las clases Java del motor y la app se cierra al abrir.
    pub fn missing_engine_java(&self) -> Option<String> {
        let android = self.root.join("android");
        main_java_src_dirs(self.gradle_text.as_deref()?)
            .into_iter()
            .find(|raw| Path::new(raw).ends_with(ENGINE_JAVA_SUBDIR) && !android.join(raw).is_dir())
    }

    /// Ruta (relativa desde `android/` o absoluta) para el source set.
    ///
    /// Prefiere una ruta relativa portable; si no puede relativizar (p. ej.
    /// otra raíz en Windows) devuelve la absoluta explícita.
    pub fn engine_java_source_path(&self) -> Result<String, String> {
        let engine_java = self.engine_java_dir()?;
        let android = self.root.join("android");
        let path = portable_path(&engine_java, &android);
        path.to_str().map(str::to_string).ok_or_else(|| {
            format!(
                "la ruta de engine/android/java '{}' no es UTF-8; Gradle no \
                 puede usarla.",
                path.display()
            )
        })
    }
}

/// Calcula `target` relativo a `base` (`..` incluidos) si comparten raíz.
pub fn relative_path(target: &Path, base: &Path) -> Option<PathBuf> {
    let base_components: Vec<Component<'_>> = base.components().collect();
    let target_components: Vec<Component<'_>> = target.components().collect();
    if base_components.first() != target_components.first() {
        return None;
    }
    let mut common = 0;
    while common < base_components.len()
        && common < target_components.len()
        && base_components[common] == target_components[common]
    {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..base_components.len() {
        out.push("..");
    }
    for component in &target_components[common..] {
        out.push(component.as_os_str());
    }
    Some(out)
}

/// Ruta a `target` para escribir en un archivo de `base` que se comparte.
///
/// Relativa si ambos viven bajo una carpeta común propia (`~/proyectos`), así
/// el conjunto se puede mover o clonar entero. Si solo comparten la raíz o la
/// carpeta de usuarios, una relativa atravesaría todo el disco sin ganar
/// portabilidad y se rompería al mover la app sola: queda la absoluta.
pub fn portable_path(target: &Path, base: &Path) -> PathBuf {
    let path = link_path(target, base);
    // Cargo y Gradle admiten / en Windows. No interpretar escapes TOML/Kotlin.
    #[cfg(windows)]
    if let Some(text) = path.to_str()
        && !text.starts_with(r"\\?\")
    {
        return PathBuf::from(text.replace('\\', "/"));
    }
    path
}

fn link_path(target: &Path, base: &Path) -> PathBuf {
    let shared = target
        .components()
        .zip(base.components())
        .take_while(|(a, b)| a == b)
        .filter(|(component, _)| matches!(component, Component::Normal(_)))
        .count();
    if shared < 2 {
        return target.to_path_buf();
    }
    relative_path(target, base).unwrap_or_else(|| target.to_path_buf())
}

// ---------------------------------------------------------------------------
// Lectura
// ---------------------------------------------------------------------------

fn read_optional(path: &Path, errors: &mut Vec<String>) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            errors.push(format!("no se pudo leer {}: {e}", path.display()));
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Parser TOML mínimo (Cargo.toml y marcador)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Package,
    Lib,
    Deps,
    DepEngine,
    DepUi,
    Workspace,
    Other,
}

/// Normaliza una cabecera TOML `[...]` a sus segmentos simples.
///
/// Admite espacios alrededor de segmentos y puntos y claves simples
/// entrecomilladas (`[dependencies."engine"]`, `[ target . 'cfg(x)' . deps ]`).
/// No interpreta puntos dentro de comillas como separadores. Devuelve `None`
/// ante una cabecera mal formada o con segmentos vacíos.
fn table_segments(line: &str) -> Option<Vec<String>> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?.trim();
    if inner.is_empty() {
        return None;
    }
    let mut segments: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                current.push(ch);
                if ch == '\\' {
                    current.extend(chars.next());
                } else if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    current.push(ch);
                }
                '.' => {
                    segments.push(current.trim().to_string());
                    current.clear();
                }
                _ => current.push(ch),
            },
        }
    }
    if quote.is_some() {
        return None;
    }
    segments.push(current.trim().to_string());
    if segments.iter().any(|segment| segment.is_empty()) {
        return None;
    }
    Some(
        segments
            .into_iter()
            .map(|seg| unquote_simple_key(&seg))
            .collect(),
    )
}

/// Quita las comillas de una clave simple (`"engine"` → `engine`). No toca
/// claves con escapes ni comillas internas: se consideran no simples.
fn unquote_simple_key(segment: &str) -> String {
    let bytes = segment.as_bytes();
    if bytes.len() >= 2 {
        let quote = bytes[0];
        if (quote == b'"' || quote == b'\'') && bytes[bytes.len() - 1] == quote {
            let inner = &segment[1..segment.len() - 1];
            if !inner.contains(quote as char) && !inner.contains('\\') {
                return inner.to_string();
            }
        }
    }
    segment.to_string()
}

/// Clasifica una cabecera TOML sin inventar rutas: lo no reconocido es `Other`.
fn classify_table(line: &str) -> Section {
    let segments = table_segments(line).unwrap_or_default();
    match segments.as_slice() {
        [package] if package.as_str() == "package" => Section::Package,
        [lib] if lib.as_str() == "lib" => Section::Lib,
        [workspace] if workspace.as_str() == "workspace" => Section::Workspace,
        [dependencies] if dependencies.as_str() == "dependencies" => Section::Deps,
        [dependencies, engine]
            if dependencies.as_str() == "dependencies" && engine.as_str() == "engine" =>
        {
            Section::DepEngine
        }
        [dependencies, ui] if dependencies.as_str() == "dependencies" && ui.as_str() == "ui" => {
            Section::DepUi
        }
        [target, .., dependencies, engine]
            if target.as_str() == "target"
                && dependencies.as_str() == "dependencies"
                && engine.as_str() == "engine" =>
        {
            Section::DepEngine
        }
        [target, .., dependencies, ui]
            if target.as_str() == "target"
                && dependencies.as_str() == "dependencies"
                && ui.as_str() == "ui" =>
        {
            Section::DepUi
        }
        [target, .., dependencies]
            if target.as_str() == "target" && dependencies.as_str() == "dependencies" =>
        {
            Section::Deps
        }
        [workspace, ..] if workspace.as_str() == "workspace" => Section::Workspace,
        _ => Section::Other,
    }
}

/// Quita un comentario `#` fuera de strings entre comillas.
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(q) => {
                if ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    quote = None;
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch == '#' {
                    return &line[..i];
                }
            }
        }
    }
    line
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

/// Parsea un literal entre comillas; devuelve el contenido y los bytes consumidos.
fn parse_string_literal(value: &str) -> Option<(String, usize)> {
    let mut chars = value.char_indices();
    let (_, open) = chars.next()?;
    if open != '"' && open != '\'' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for (i, ch) in chars {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == open {
            return Some((out, i + ch.len_utf8()));
        } else {
            out.push(ch);
        }
    }
    None
}

/// Extrae todos los strings entrecomillados de un texto, en orden.
fn quoted_strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some((index, _)) = rest
        .char_indices()
        .find(|(_, ch)| *ch == '"' || *ch == '\'')
    {
        let candidate = &rest[index..];
        match parse_string_literal(candidate) {
            Some((value, consumed)) => {
                out.push(value);
                rest = &candidate[consumed..];
            }
            None => break,
        }
    }
    out
}

/// Busca `needle` fuera de strings entre comillas.
fn find_unquoted(text: &str, needle: char) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(q) => {
                if ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    quote = None;
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch == needle {
                    return Some(i);
                }
            }
        }
    }
    None
}

/// Parsea los pares `clave = valor` de una tabla inline (`{ ... }`).
fn inline_table_pairs(value: &str) -> Vec<(String, String)> {
    let inner = value
        .trim()
        .strip_prefix('{')
        .unwrap_or(value)
        .strip_suffix('}')
        .unwrap_or(value);
    let mut pairs = Vec::new();
    let mut rest = inner;
    loop {
        rest = rest.trim_start().trim_start_matches(',').trim_start();
        if rest.is_empty() {
            break;
        }
        let Some(eq) = find_unquoted(rest, '=') else {
            break;
        };
        let key = rest[..eq].trim().to_string();
        let after = rest[eq + 1..].trim_start();
        if let Some((value, consumed)) = parse_string_literal(after) {
            pairs.push((key, value));
            rest = &after[consumed..];
        } else {
            let end = find_unquoted(after, ',').unwrap_or(after.len());
            pairs.push((key, after[..end].trim().to_string()));
            rest = &after[end..];
        }
    }
    pairs
}

fn parse_dependency(value: &str) -> Dependency {
    let pairs = inline_table_pairs(value);
    if pairs.is_empty() {
        return Dependency::Unresolvable(value.to_string());
    }
    for (key, item) in &pairs {
        if key == "path" {
            return Dependency::Path(item.clone());
        }
    }
    Dependency::Unresolvable(value.to_string())
}

/// Registra una dependencia; una ruta local gana sobre una declaración no
/// resoluble (workspace/registry/git) leída antes.
fn set_dependency(target: &mut Option<Dependency>, dependency: Dependency) {
    if matches!(target, Some(Dependency::Path(_))) {
        return;
    }
    *target = Some(dependency);
}

/// Valor entrecomillado o, si no hay comillas, el texto tal cual.
fn quoted_or_raw(value: &str) -> String {
    quoted_strings(value)
        .into_iter()
        .next()
        .unwrap_or_else(|| value.trim().to_string())
}

/// Parsea `Cargo.toml` con el subconjunto que necesita el scaffold.
pub fn parse_cargo(text: &str) -> CargoInfo {
    let mut info = CargoInfo::default();
    let lines: Vec<&str> = text.lines().collect();
    let mut section = Section::Other;
    let mut i = 0usize;

    while i < lines.len() {
        let line = strip_comment(lines[i]).trim().to_string();
        i += 1;
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = classify_table(&line);
            if section == Section::Workspace {
                info.has_workspace = true;
            }
            continue;
        }
        let Some((key, value)) = split_key_value(&line) else {
            continue;
        };

        match section {
            Section::Package => match key {
                "name" => info.package_name = quoted_strings(value).into_iter().next(),
                "version" => info.version = quoted_strings(value).into_iter().next(),
                "edition" => info.edition = quoted_strings(value).into_iter().next(),
                _ => {}
            },
            Section::Lib => match key {
                "name" => info.lib_name = quoted_strings(value).into_iter().next(),
                "crate-type" => {
                    let mut array = value.to_string();
                    while !array.contains(']') && i < lines.len() {
                        array.push(' ');
                        array.push_str(strip_comment(lines[i]).trim());
                        i += 1;
                    }
                    info.crate_types = quoted_strings(&array);
                }
                _ => {}
            },
            Section::Deps => {
                if key == "engine" || key == "ui" {
                    let mut table = value.to_string();
                    while table.trim_start().starts_with('{')
                        && !table.contains('}')
                        && i < lines.len()
                    {
                        table.push(' ');
                        table.push_str(strip_comment(lines[i]).trim());
                        i += 1;
                    }
                    let dependency = parse_dependency(&table);
                    let target = if key == "engine" {
                        &mut info.engine
                    } else {
                        &mut info.ui
                    };
                    set_dependency(target, dependency);
                    continue;
                }
                // Clave punteada: `engine.path = "..."`, `ui.path = "..."`.
                let Some((name, sub)) = key.split_once('.') else {
                    continue;
                };
                let name = name.trim();
                let sub = sub.trim();
                let target = match name {
                    "engine" => &mut info.engine,
                    "ui" => &mut info.ui,
                    _ => continue,
                };
                if sub == "path" {
                    *target = Some(Dependency::Path(quoted_or_raw(value)));
                } else {
                    set_dependency(
                        target,
                        Dependency::Unresolvable(format!("{name}.{sub} = {value}")),
                    );
                }
            }
            Section::DepEngine | Section::DepUi => {
                let target = if section == Section::DepEngine {
                    &mut info.engine
                } else {
                    &mut info.ui
                };
                if key == "path" {
                    *target = Some(Dependency::Path(quoted_or_raw(value)));
                } else {
                    set_dependency(target, Dependency::Unresolvable(format!("{key} = {value}")));
                }
            }
            Section::Workspace | Section::Other => {}
        }
    }
    info
}

/// Parsea `.nui/scaffold.toml`.
pub fn parse_marker(text: &str) -> Result<Marker, String> {
    let mut marker = Marker {
        version: None,
        platforms: Vec::new(),
        other_keys: Vec::new(),
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let line = strip_comment(lines[i]).trim().to_string();
        i += 1;
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            return Err(format!(
                "el marcador contiene una sección no reconocida: '{line}'"
            ));
        }
        let Some((key, value)) = split_key_value(&line) else {
            return Err(format!("el marcador contiene una línea inválida: '{line}'"));
        };
        match key {
            "version" => {
                let raw = value.trim();
                marker.version = Some(raw.parse::<u32>().map_err(|_| {
                    format!("`version = {raw}` no es un entero válido en el marcador")
                })?);
            }
            "platforms" => {
                let mut array = value.to_string();
                while !array.contains(']') && i < lines.len() {
                    array.push(' ');
                    array.push_str(strip_comment(lines[i]).trim());
                    i += 1;
                }
                marker.platforms = quoted_strings(&array);
            }
            other => marker.other_keys.push(other.to_string()),
        }
    }
    Ok(marker)
}

// ---------------------------------------------------------------------------
// Parser de Gradle mínimo
// ---------------------------------------------------------------------------

fn gradle_scalar(kts: &str, field: &str) -> Option<String> {
    let prefix = format!("{field} =");
    for raw in kts.lines() {
        let line = raw.trim();
        if !line.starts_with(&prefix) {
            continue;
        }
        let value = line[prefix.len()..].trim();
        if let Some((text, _)) = parse_string_literal(value) {
            return Some(text);
        }
        let end = value
            .find(|ch: char| ch.is_whitespace() || ch == ';')
            .unwrap_or(value.len());
        let text = value[..end].trim().trim_end_matches(',').trim();
        if !text.is_empty() {
            return Some(text.to_string());
        }
    }
    None
}

/// Parsea `build.gradle.kts` con el subconjunto que necesita el scaffold.
pub fn parse_gradle(text: &str) -> GradleInfo {
    // Los comentarios (`//` y `/* ... */`) no deben producir falsos OK ni
    // conflictos; la máscara conserva strings e índices.
    let masked = project::gradle_comment_mask(text);
    let mut info = GradleInfo {
        application_id: project::parse_gradle_string_field(&masked, "applicationId"),
        namespace: project::parse_gradle_string_field(&masked, "namespace"),
        version_name: project::parse_gradle_string_field(&masked, "versionName"),
        compile_sdk: gradle_scalar(&masked, "compileSdk"),
        min_sdk: gradle_scalar(&masked, "minSdk"),
        target_sdk: gradle_scalar(&masked, "targetSdk"),
        version_code: gradle_scalar(&masked, "versionCode"),
        abi: project::parse_gradle_abi_filter(&masked),
        ..GradleInfo::default()
    };
    for raw in masked.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains("sourceSets") {
            info.has_source_sets = true;
        }
        if line.contains("buildTypes") {
            info.has_build_types = true;
        }
        if line.contains("java.srcDir") {
            info.java_src_dirs.extend(quoted_strings(line));
        }
    }
    info
}

// ---------------------------------------------------------------------------
// Parser de AndroidManifest.xml mínimo
// ---------------------------------------------------------------------------

fn tag_window<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let masked = project::xml_comment_mask(xml);
    let needle = format!("<{tag}");
    let at = masked.match_indices(&needle).find_map(|(at, _)| {
        let after = masked.get(at + needle.len()..)?;
        after
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace() || ch == '>' || ch == '/')
            .then_some(at)
    })?;
    let rest = &masked[at..];
    let close = rest.find('>')?;
    Some(&xml[at..at + close])
}

/// Posición (relativa a `window`) del valor de `name="..."`.
fn attr_value_span(window: &str, name: &str) -> Option<(usize, usize)> {
    let masked = project::xml_comment_mask(window);
    let marker = format!("{name}=\"");
    let at = masked.find(&marker)?;
    let value_at = at + marker.len();
    let end = masked[value_at..].find('"')? + value_at;
    Some((value_at, end))
}

fn attr_value(window: &str, name: &str) -> Option<String> {
    let (start, end) = attr_value_span(window, name)?;
    window.get(start..end).map(str::to_string)
}

/// Parsea el manifest Android.
pub fn parse_manifest(xml: &str) -> ManifestInfo {
    let application = tag_window(xml, "application");
    let activity = tag_window(xml, "activity");
    let masked = project::xml_comment_mask(xml);
    ManifestInfo {
        has_code: application.and_then(|w| attr_value(w, "android:hasCode")),
        activity: project::parse_manifest_activity_name(xml),
        lib_name: project::parse_manifest_meta_value(xml, "android.app.lib_name"),
        theme: application.and_then(|w| attr_value(w, "android:theme")),
        exported: activity.and_then(|w| attr_value(w, "android:exported")),
        config_changes: activity.and_then(|w| attr_value(w, "android:configChanges")),
        has_launcher: masked.contains("android.intent.action.MAIN")
            && masked.contains("android.intent.category.LAUNCHER"),
    }
}

// ---------------------------------------------------------------------------
// Transformaciones quirúrgicas (las usa `sync`)
// ---------------------------------------------------------------------------

/// Reemplaza SOLO el valor de `android:hasCode` de `<application>`.
pub fn set_manifest_has_code(xml: &str, value: &str) -> Option<String> {
    let window = tag_window(xml, "application")?;
    let (value_at, end) = attr_value_span(window, "android:hasCode")?;
    let absolute_start = window.as_ptr() as usize - xml.as_ptr() as usize + value_at;
    let absolute_end = window.as_ptr() as usize - xml.as_ptr() as usize + end;
    let mut out = String::with_capacity(xml.len() + value.len());
    out.push_str(&xml[..absolute_start]);
    out.push_str(value);
    out.push_str(&xml[absolute_end..]);
    Some(out)
}

/// Reemplaza SOLO el `android:name` del primer `<activity>` si es `old`.
pub fn set_manifest_activity(xml: &str, old: &str, new: &str) -> Option<String> {
    let window = tag_window(xml, "activity")?;
    let (value_at, end) = attr_value_span(window, "android:name")?;
    if window.get(value_at..end)? != old {
        return None;
    }
    let absolute_start = window.as_ptr() as usize - xml.as_ptr() as usize + value_at;
    let absolute_end = window.as_ptr() as usize - xml.as_ptr() as usize + end;
    let mut out = String::with_capacity(xml.len() + new.len());
    out.push_str(&xml[..absolute_start]);
    out.push_str(new);
    out.push_str(&xml[absolute_end..]);
    Some(out)
}

/// Resultado del análisis de `android:launchMode` de la Activity del motor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchModeReport {
    /// Se identificó la Activity del motor.
    Found {
        /// `android:name` de la Activity.
        activity: String,
        /// Valor literal de `android:launchMode`, si lo declara.
        mode: Option<String>,
    },
    /// Ninguna `<activity>` es identificable como Activity del motor.
    NoEngineActivity,
    /// El manifest no se pudo analizar (XML mal formado).
    Invalid(String),
}

/// Una `<activity>` ya delimitada dentro del manifest.
struct ActivityBlock<'a> {
    /// Atributos del tag de apertura, en orden de aparición.
    attrs: Vec<(String, String)>,
    /// Contenido entre `<activity ...>` y `</activity>` (vacío si se autocierra).
    body: &'a str,
}

impl ActivityBlock<'_> {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Lee los atributos de un tag de apertura que empieza en `from` (justo
/// después del nombre del tag). Devuelve los atributos, si se autocierra y la
/// posición posterior al `>`. Respeta comillas simples/dobles, así que un `>`
/// dentro de un valor no corta el tag, y admite saltos de línea y espacios
/// alrededor del `=`.
/// Atributos, ¿autocerrado? y posición posterior al `>` de un tag de apertura.
type OpenTag = (Vec<(String, String)>, bool, usize);

fn read_open_tag(xml: &str, from: usize) -> Result<OpenTag, String> {
    let bytes = xml.as_bytes();
    let mut attrs = Vec::new();
    let mut i = from;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        match bytes.get(i) {
            None => return Err("tag <activity> sin cerrar".to_string()),
            Some(b'>') => return Ok((attrs, false, i + 1)),
            Some(b'/') if bytes.get(i + 1) == Some(&b'>') => return Ok((attrs, true, i + 2)),
            Some(_) => {}
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/' | b'"' | b'\'')
        {
            i += 1;
        }
        if i == name_start {
            return Err(format!("carácter inesperado en <activity> (byte {i})"));
        }
        let name = xml[name_start..i].to_string();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            return Err(format!("el atributo {name} no tiene valor"));
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = match bytes.get(i) {
            Some(q @ (b'"' | b'\'')) => *q,
            _ => return Err(format!("el atributo {name} no está entre comillas")),
        };
        i += 1;
        let value_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(format!("el valor de {name} no cierra sus comillas"));
        }
        attrs.push((name, xml[value_start..i].to_string()));
        i += 1;
    }
}

/// Lista las `<activity>` del manifest (sin comentarios y sin confundir
/// `<activity-alias>`). `Err` si el XML está truncado o desbalanceado.
fn activity_blocks(xml: &str) -> Result<Vec<ActivityBlock<'_>>, String> {
    let masked = project::xml_comment_mask(xml);
    if !masked.contains("<manifest") || !masked.contains("</manifest>") {
        return Err("no se encontró un elemento <manifest> completo".to_string());
    }
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    while let Some(found) = masked[cursor..].find("<activity") {
        let at = cursor + found;
        let after = at + "<activity".len();
        let boundary = masked[after..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace() || ch == '>' || ch == '/');
        if !boundary {
            cursor = after;
            continue;
        }
        let (attrs, self_closing, body_start) = read_open_tag(&masked, after)?;
        if self_closing {
            blocks.push(ActivityBlock { attrs, body: "" });
            cursor = body_start;
            continue;
        }
        let close = masked[body_start..]
            .find("</activity")
            .ok_or_else(|| "<activity> sin su cierre </activity>".to_string())?;
        // `masked` y `xml` tienen la misma longitud: el cuerpo real es el mismo rango.
        let body_end = body_start + close;
        blocks.push(ActivityBlock {
            attrs,
            body: xml
                .get(body_start..body_end)
                .ok_or_else(|| "rango UTF-8 inválido en <activity>".to_string())?,
        });
        cursor = body_end;
    }
    Ok(blocks)
}

/// Analiza `android:launchMode` de la Activity del motor.
///
/// La Activity del motor es la que cumple alguna de estas condiciones:
/// se llama [`ACTION_MODE_ACTIVITY`] o [`NATIVE_ACTIVITY`], o declara el
/// meta-data `android.app.lib_name` (una subclase propia de `NativeActivity`).
/// Si hay varias se prefiere la que tiene el filtro MAIN/LAUNCHER. Nunca se
/// asume que una Activity cualquiera pertenece al motor, y el análisis es
/// por elemento: el `launchMode` de otra Activity no se toma como propio.
pub fn engine_activity_launch_mode(xml: &str) -> LaunchModeReport {
    let blocks = match activity_blocks(xml) {
        Ok(blocks) => blocks,
        Err(message) => return LaunchModeReport::Invalid(message),
    };
    let is_engine = |block: &ActivityBlock<'_>| {
        matches!(
            block.attr("android:name"),
            Some(ACTION_MODE_ACTIVITY | NATIVE_ACTIVITY)
        ) || block.body.contains("android.app.lib_name")
    };
    let is_launcher = |block: &ActivityBlock<'_>| {
        block.body.contains("android.intent.action.MAIN")
            && block.body.contains("android.intent.category.LAUNCHER")
    };
    let chosen = blocks
        .iter()
        .find(|block| is_engine(block) && is_launcher(block))
        .or_else(|| blocks.iter().find(|block| is_engine(block)));
    match chosen {
        Some(block) => LaunchModeReport::Found {
            activity: block.attr("android:name").unwrap_or_default().to_string(),
            mode: block.attr("android:launchMode").map(str::to_string),
        },
        None => LaunchModeReport::NoEngineActivity,
    }
}

/// Escapa un valor para una string literal Kotlin/Gradle.
///
/// Los espacios son válidos dentro de las comillas; se escapan `\\`, `"`, `$`
/// y los caracteres de control.
pub fn escape_kotlin_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{:04X}", ch as u32));
            }
            other => out.push(other),
        }
    }
    out
}

fn is_gradle_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Inicio de la línea que contiene `index`.
fn line_start(text: &str, index: usize) -> usize {
    text[..index].rfind('\n').map(|at| at + 1).unwrap_or(0)
}

/// Índice del delimitador de cierre que balancea el de apertura en `open`.
/// Opera sobre una máscara (comentarios/strings ya neutralizados).
fn matching_delimiter(text: &str, open: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&open_ch) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if bytes[i] == open_ch {
            depth += 1;
        } else if bytes[i] == close_ch {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// `needle` aparece en `at` con límites de identificador Gradle.
fn token_bounds(text: &str, at: usize, needle: &str) -> bool {
    let bytes = text.as_bytes();
    let prev_ok = at == 0 || !is_gradle_ident_byte(bytes[at - 1]);
    let next = at + needle.len();
    let next_ok = next >= bytes.len() || !is_gradle_ident_byte(bytes[next]);
    prev_ok && next_ok
}

/// Primer `needle` completo a partir de `from`.
fn find_token(text: &str, from: usize, needle: &str) -> Option<usize> {
    let mut search = from.min(text.len());
    while let Some(relative) = text[search..].find(needle) {
        let at = search + relative;
        search = at + needle.len();
        if token_bounds(text, at, needle) {
            return Some(at);
        }
    }
    None
}

/// Primer byte no blanco a partir de `from` (índice en el texto).
fn next_non_space(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    (i < bytes.len()).then_some(i)
}

/// Rangos `(inicio, fin)` del cuerpo de los bloques de source set `main`.
///
/// Reconoce `sourceSets { getByName("main") { ... } }` y `sourceSets { main { ... } }`.
/// `code` es la máscara de comentarios+strings (para balancear llaves) y `text`
/// conserva strings (para leer el argumento `"main"`).
fn main_source_set_ranges(code: &str, text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut search = 0usize;
    while let Some(source_sets) = find_token(code, search, "sourceSets") {
        search = source_sets + "sourceSets".len();
        let Some(open) = next_non_space(code, search) else {
            continue;
        };
        if code.as_bytes().get(open) != Some(&b'{') {
            continue;
        }
        let Some(close) = matching_delimiter(code, open, b'{', b'}') else {
            continue;
        };
        let body_start = open + 1;

        // `getByName("main") { ... }`: el string se lee del texto sin máscara de
        // strings, pero la estructura de llaves se balancea sobre `code`.
        let mut inner = body_start;
        while let Some(at) = find_token(code, inner, "getByName") {
            if at >= close {
                break;
            }
            inner = at + "getByName".len();
            let rest = &text[at..close];
            let Some(rest) = rest.strip_prefix("getByName") else {
                continue;
            };
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix('(') else {
                continue;
            };
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix('"') else {
                continue;
            };
            let Some(end_quote) = rest.find('"') else {
                continue;
            };
            if &rest[..end_quote] != "main" {
                continue;
            }
            let rest = rest[end_quote + 1..].trim_start();
            let Some(rest) = rest.strip_prefix(')') else {
                continue;
            };
            let offset_after = close - rest.len();
            let Some(block_open) = next_non_space(code, offset_after) else {
                continue;
            };
            if block_open >= close || code.as_bytes().get(block_open) != Some(&b'{') {
                continue;
            }
            let Some(block_close) = matching_delimiter(code, block_open, b'{', b'}') else {
                continue;
            };
            if block_close > close {
                continue;
            }
            ranges.push((block_open + 1, block_close));
        }

        // `main { ... }` (el `main` de `getByName("main")` está enmascarado).
        let mut inner = body_start;
        while let Some(at) = find_token(code, inner, "main") {
            if at >= close {
                break;
            }
            inner = at + "main".len();
            let Some(block_open) = next_non_space(code, inner) else {
                continue;
            };
            if block_open >= close || code.as_bytes().get(block_open) != Some(&b'{') {
                continue;
            }
            let Some(block_close) = matching_delimiter(code, block_open, b'{', b'}') else {
                continue;
            };
            if block_close > close {
                continue;
            }
            ranges.push((block_open + 1, block_close));
        }
    }
    ranges
}

/// `java.srcDir(...)` declarados dentro de un source set `main`.
pub(crate) fn main_java_src_dirs(text: &str) -> Vec<String> {
    let code = project::gradle_code_mask(text);
    let strings = project::gradle_comment_mask(text);
    let mut out = Vec::new();
    for (start, end) in main_source_set_ranges(&code, &strings) {
        let mut search = start;
        while let Some(at) = find_token(&code, search, "java.srcDir") {
            if at >= end {
                break;
            }
            search = at + "java.srcDir".len();
            let Some(args_open) = next_non_space(&code, search) else {
                continue;
            };
            if args_open >= end || code.as_bytes().get(args_open) != Some(&b'(') {
                continue;
            }
            let Some(args_close) = matching_delimiter(&code, args_open, b'(', b')') else {
                continue;
            };
            if args_close > end {
                continue;
            }
            out.extend(quoted_strings(&strings[args_open + 1..args_close]));
        }
    }
    out
}

/// Localiza el bloque `android { ... }` por balance de llaves sobre la máscara
/// de código (sin comentarios ni strings).
///
/// Devuelve `(llave_apertura, llave_cierre)` en bytes del texto original (la
/// máscara conserva índices). `None` si no hay bloque reconocible o las llaves
/// no balancean.
fn android_block_bounds(masked: &str) -> Option<(usize, usize)> {
    let bytes = masked.as_bytes();
    let needle = "android";
    let mut from = 0usize;
    while let Some(relative) = masked[from..].find(needle) {
        let at = from + relative;
        from = at + needle.len();
        let prev_ok = at == 0 || !is_gradle_ident_byte(bytes[at - 1]);
        let next = at + needle.len();
        let next_ok = next >= bytes.len() || !is_gradle_ident_byte(bytes[next]);
        if !prev_ok || !next_ok {
            continue;
        }
        let mut brace = next;
        while brace < bytes.len() && bytes[brace].is_ascii_whitespace() {
            brace += 1;
        }
        if bytes.get(brace) != Some(&b'{') {
            continue;
        }
        let mut depth = 0i32;
        let mut cursor = brace;
        while cursor < bytes.len() {
            match bytes[cursor] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((brace, cursor));
                    }
                }
                _ => {}
            }
            cursor += 1;
        }
        // Primer bloque `android` sin cierre: no hay ancla segura.
        return None;
    }
    None
}

/// Posición de `buildTypes` al nivel superior del cuerpo de `android`.
fn top_level_build_types(masked: &str, open: usize, close: usize) -> Option<usize> {
    let bytes = masked.as_bytes();
    let needle = "buildTypes";
    let mut depth = 0i32;
    let mut i = open + 1;
    while i < close {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0 && bytes[i..].starts_with(needle.as_bytes()) {
            let prev_ok = i == 0 || !is_gradle_ident_byte(bytes[i - 1]);
            let next = i + needle.len();
            let next_ok = next >= bytes.len() || !is_gradle_ident_byte(bytes[next]);
            if prev_ok && next_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Inserta el source set `main.java.srcDir` al final del bloque `android`
/// (antes de `buildTypes` si existe). No reescribe otras líneas.
///
/// Devuelve `None` si no hay un bloque `android { ... }` balanceado o si no se
/// puede insertar en un inicio de línea sin partir código ajeno.
pub fn insert_java_source_set(gradle: &str, source_path: &str) -> Option<String> {
    let line = format!(
        "    sourceSets {{\n        getByName(\"main\") {{\n            \
         java.srcDir(rootProject.file(\"{}\"))\n        }}\n    }}\n",
        escape_kotlin_string(source_path)
    );
    let masked = project::gradle_code_mask(gradle);
    let (open, close) = android_block_bounds(&masked)?;
    let insert_at = match top_level_build_types(&masked, open, close) {
        Some(token) => {
            // Normalmente `buildTypes` abre su propia línea; si comparte línea
            // con código previo (p. ej. `android { buildTypes {`), se inserta
            // justo antes del token para no partir el `android {`.
            let offset = line_start(&masked, token);
            if masked[offset..token].trim().is_empty() {
                offset
            } else {
                token
            }
        }
        None => {
            let offset = line_start(&masked, close);
            if !masked[offset..close].trim().is_empty() {
                return None;
            }
            offset
        }
    };

    let mut out = String::with_capacity(gradle.len() + line.len());
    out.push_str(&gradle[..insert_at]);
    out.push_str(&line);
    out.push_str(&gradle[insert_at..]);
    Some(out)
}

/// Contenido canónico del marcador para una plataforma.
pub fn marker_contents(platforms: &[&str]) -> String {
    let mut out = format!("version = {MARKER_VERSION}\nplatforms = [");
    for (index, platform) in platforms.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(platform);
        out.push('"');
    }
    out.push_str("]\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO: &str = r#"[package]
name = "mi-app"
version = "0.1.0"
edition = "2024"

[lib]
name = "mi_app"
crate-type = [
    "cdylib",
    "rlib",
]

[dependencies]
engine = { path = "../engine" }
ui = { path = "../ui" }
serde = { version = "1" }

[workspace]
resolver = "3"
"#;

    #[test]
    fn parse_cargo_extrae_identidad_y_deps() {
        let info = parse_cargo(CARGO);
        assert_eq!(info.package_name.as_deref(), Some("mi-app"));
        assert_eq!(info.version.as_deref(), Some("0.1.0"));
        assert_eq!(info.edition.as_deref(), Some("2024"));
        assert_eq!(info.lib_name.as_deref(), Some("mi_app"));
        assert_eq!(info.lib_target().as_deref(), Some("mi_app"));
        assert_eq!(info.crate_types, vec!["cdylib", "rlib"]);
        assert!(info.is_cdylib());
        assert!(info.has_workspace);
        assert_eq!(info.engine, Some(Dependency::Path("../engine".to_string())));
        assert_eq!(info.ui, Some(Dependency::Path("../ui".to_string())));
    }

    #[test]
    fn parse_cargo_sin_lib_deriva_target_y_version_no_path() {
        let info =
            parse_cargo("[package]\nname = \"mi-app\"\n\n[dependencies]\nengine = \"0.1\"\n");
        assert_eq!(info.lib_target().as_deref(), Some("mi_app"));
        assert!(!info.is_cdylib());
        assert!(matches!(info.engine, Some(Dependency::Unresolvable(_))));
    }

    #[test]
    fn parse_cargo_tablas_de_dependencias_engine_y_ui() {
        let info = parse_cargo(
            "[package]\nname = \"app\"\n\n\
             [dependencies.engine]\npath = \"../engine\"\n\n\
             [dependencies.ui]\nworkspace = true\n",
        );
        assert_eq!(info.engine, Some(Dependency::Path("../engine".to_string())));
        assert!(matches!(info.ui, Some(Dependency::Unresolvable(_))));
    }

    #[test]
    fn parse_cargo_claves_punteadas_engine_path_y_ui_path() {
        let info = parse_cargo(
            "[package]\nname = \"app\"\n\n[dependencies]\n\
             engine.path = \"../engine\"\nui.path = \"../ui\"\n",
        );
        assert_eq!(info.engine, Some(Dependency::Path("../engine".to_string())));
        assert_eq!(info.ui, Some(Dependency::Path("../ui".to_string())));
    }

    #[test]
    fn parse_cargo_normaliza_cabeceras_espaciadas_y_entrecomilladas() {
        let info = parse_cargo(
            "[package]\nname = \"app\"\n\n\
             [ dependencies.engine ]\npath = \"../engine\"\n\n\
             [dependencies.\"ui\"]\npath = \"../ui\"\n",
        );
        assert_eq!(info.engine, Some(Dependency::Path("../engine".to_string())));
        assert_eq!(info.ui, Some(Dependency::Path("../ui".to_string())));

        let info = parse_cargo(
            "[package]\nname = \"app\"\n\n\
             [ target . 'cfg(unix)' . dependencies ]\n\
             engine = { path = \"../engine\" }\n\n\
             [ target . \"cfg(unix)\" . dependencies . \"ui\" ]\npath = \"../ui\"\n",
        );
        assert_eq!(info.engine, Some(Dependency::Path("../engine".to_string())));
        assert_eq!(info.ui, Some(Dependency::Path("../ui".to_string())));
    }

    #[test]
    fn parse_cargo_target_tables_y_path_gana_sobre_workspace() {
        let info = parse_cargo(
            "[package]\nname = \"app\"\n\n\
             [target.'cfg(target_os = \"android\")'.dependencies]\n\
             engine = { path = \"../engine\" }\nui = { workspace = true }\n",
        );
        assert_eq!(info.engine, Some(Dependency::Path("../engine".to_string())));
        assert!(matches!(info.ui, Some(Dependency::Unresolvable(_))));

        // Tabla específica de target: `[target.'cfg(...)'.dependencies.engine]`.
        let info = parse_cargo(
            "[package]\nname = \"app\"\n\n\
             [target.'cfg(unix)'.dependencies.engine]\npath = \"../engine\"\n",
        );
        assert_eq!(info.engine, Some(Dependency::Path("../engine".to_string())));

        // Una ruta local declarada después gana sobre el workspace leído antes.
        let info = parse_cargo(
            "[package]\nname = \"app\"\n\n[dependencies]\n\
             engine = { workspace = true }\n\n\
             [dependencies.engine]\npath = \"../engine\"\n",
        );
        assert_eq!(info.engine, Some(Dependency::Path("../engine".to_string())));
    }

    #[test]
    fn parse_marker_version_y_platforms() {
        let marker = parse_marker("version = 2\nplatforms = [\"android\"]\n").expect("marker");
        assert_eq!(marker.version, Some(2));
        assert_eq!(marker.platforms, vec!["android"]);
        assert!(marker.other_keys.is_empty());
    }

    #[test]
    fn parse_marker_version_invalida_es_err() {
        assert!(parse_marker("version = \"dos\"\n").is_err());
        assert!(parse_marker("[extra]\n").is_err());
    }

    #[test]
    fn parse_marker_registra_otras_claves() {
        let marker =
            parse_marker("version = 2\nplatforms = [\"android\"]\ncustom = 1\n").expect("marker");
        assert_eq!(marker.other_keys, vec!["custom"]);
    }

    #[test]
    fn parse_gradle_ignora_campos_y_source_sets_comentados() {
        let text = r#"android {
    // applicationId = "com.falso.linea"
    /* namespace = "com.falso.bloque" */
    applicationId = "com.real"
    namespace = "com.real"
    // sourceSets { getByName("main") { java.srcDir("falso") } }
    /* buildTypes { release { } } */
    ndk {
        // abiFilters += "x86_64"
    }
}"#;
        let info = parse_gradle(text);
        assert_eq!(info.application_id.as_deref(), Some("com.real"));
        assert_eq!(info.namespace.as_deref(), Some("com.real"));
        assert_eq!(info.abi, None);
        assert!(!info.has_source_sets, "{info:?}");
        assert!(!info.has_build_types, "{info:?}");
        assert!(info.java_src_dirs.is_empty(), "{info:?}");
    }

    #[test]
    fn parse_gradle_ignora_comentarios_de_bloque_anidados() {
        let text = "/* outer\n   /* inner */\n   applicationId = \"com.falso\"\n   \
                    android { sourceSets { } }\n*/\nandroid {\n    \
                    applicationId = \"com.real\"\n}\n";
        let info = parse_gradle(text);
        assert_eq!(info.application_id.as_deref(), Some("com.real"));
        assert!(!info.has_source_sets, "{info:?}");
    }

    #[test]
    fn parse_gradle_campos_y_source_sets() {
        let text = r#"android {
    namespace = "com.ejemplo.app"
    compileSdk = 35
    defaultConfig {
        applicationId = "com.ejemplo.app"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += "arm64-v8a" }
    }
    sourceSets {
        getByName("main") {
            java.srcDir(rootProject.file("../../engine/android/java"))
        }
    }
    buildTypes { release { isMinifyEnabled = false } }
}"#;
        let info = parse_gradle(text);
        assert_eq!(info.application_id.as_deref(), Some("com.ejemplo.app"));
        assert_eq!(info.namespace.as_deref(), Some("com.ejemplo.app"));
        assert_eq!(info.compile_sdk.as_deref(), Some("35"));
        assert_eq!(info.min_sdk.as_deref(), Some("26"));
        assert_eq!(info.target_sdk.as_deref(), Some("35"));
        assert_eq!(info.version_name.as_deref(), Some("0.1.0"));
        assert_eq!(info.abi.as_deref(), Some("arm64-v8a"));
        assert!(info.has_source_sets);
        assert!(info.has_build_types);
        assert_eq!(
            info.java_src_dirs,
            vec!["../../engine/android/java".to_string()]
        );
    }

    const MANIFEST: &str = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <application
        android:label="App"
        android:hasCode="false"
        android:theme="@style/AppTheme">
        <activity
            android:name="android.app.NativeActivity"
            android:exported="true"
            android:configChanges="orientation|screenSize">
            <meta-data
                android:name="android.app.lib_name"
                android:value="mi_app" />
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
    </application>
</manifest>"#;

    #[test]
    fn parse_manifest_campos() {
        let info = parse_manifest(MANIFEST);
        assert_eq!(info.has_code.as_deref(), Some("false"));
        assert_eq!(info.activity.as_deref(), Some(NATIVE_ACTIVITY));
        assert_eq!(info.lib_name.as_deref(), Some("mi_app"));
        assert_eq!(info.theme.as_deref(), Some("@style/AppTheme"));
        assert_eq!(info.exported.as_deref(), Some("true"));
        assert!(info.config_changes.is_some());
        assert!(info.has_launcher);
    }

    #[test]
    fn parse_manifest_ignora_tags_comentados() {
        let xml = r#"<manifest>
    <!-- <application android:hasCode="false" android:theme="@style/Fake">
        <activity android:name="android.app.NativeActivity" />
    </application> -->
    <application android:hasCode="true" android:theme="@style/Real">
        <activity android:name="com.thinkly.engine.android.ActionModeNativeActivity" />
        <!-- <meta-data android:name="android.app.lib_name" android:value="falso" /> -->
        <meta-data android:name="android.app.lib_name" android:value="real" />
    </application>
</manifest>"#;
        let info = parse_manifest(xml);
        assert_eq!(info.has_code.as_deref(), Some("true"));
        assert_eq!(info.theme.as_deref(), Some("@style/Real"));
        assert_eq!(info.activity.as_deref(), Some(ACTION_MODE_ACTIVITY));
        assert_eq!(info.lib_name.as_deref(), Some("real"));
    }

    #[test]
    fn transformaciones_ignoran_tags_comentados() {
        let xml = r#"<manifest>
    <!-- <application android:hasCode="false">
        <activity android:name="android.app.NativeActivity" />
    </application> -->
    <application android:hasCode="false">
        <activity android:name="android.app.NativeActivity" />
    </application>
</manifest>"#;
        let con_true = set_manifest_has_code(xml, "true").expect("hasCode real");
        assert!(
            con_true.contains("<application android:hasCode=\"true\">"),
            "{con_true}"
        );
        assert!(
            con_true.contains("<!-- <application android:hasCode=\"false\">"),
            "{con_true}"
        );

        let con_activity = set_manifest_activity(xml, NATIVE_ACTIVITY, ACTION_MODE_ACTIVITY)
            .expect("activity real");
        assert_eq!(
            con_activity.matches(ACTION_MODE_ACTIVITY).count(),
            1,
            "{con_activity}"
        );
        // El `NativeActivity` del comentario no se reemplaza.
        assert_eq!(
            con_activity.matches(NATIVE_ACTIVITY).count(),
            1,
            "{con_activity}"
        );
    }

    #[test]
    fn parse_manifest_meta_value_truncado_no_panickea() {
        let xml = format!(
            "<meta-data android:name=\"android.app.lib_name\" android:value=\"{}\" />",
            "é".repeat(400)
        );
        assert_eq!(
            project::parse_manifest_meta_value(&xml, "android.app.lib_name"),
            None
        );
    }

    #[test]
    fn transformaciones_son_quirurgicas() {
        let con_true = set_manifest_has_code(MANIFEST, "true").expect("hasCode");
        assert!(con_true.contains("android:hasCode=\"true\""));
        assert!(con_true.contains("android.app.lib_name"));
        assert!(con_true.contains("android:theme=\"@style/AppTheme\""));

        let con_activity = set_manifest_activity(MANIFEST, NATIVE_ACTIVITY, ACTION_MODE_ACTIVITY)
            .expect("activity");
        assert!(con_activity.contains(ACTION_MODE_ACTIVITY));
        assert!(con_activity.contains("android:hasCode=\"false\""));
        assert!(con_activity.contains("android:value=\"mi_app\""));

        assert!(set_manifest_activity(MANIFEST, "otra.Activity", ACTION_MODE_ACTIVITY).is_none());
    }

    #[test]
    fn insert_source_set_antes_de_build_types() {
        let gradle = "android {\n    defaultConfig {\n    }\n    buildTypes {\n    }\n}\n";
        let out = insert_java_source_set(gradle, "../../engine/android/java").expect("insertar");
        let source_at = out.find("sourceSets").expect("sourceSets");
        let build_at = out.find("buildTypes").expect("buildTypes");
        assert!(source_at < build_at, "{out}");
        assert!(out.contains("java.srcDir(rootProject.file(\"../../engine/android/java\"))"));
        assert!(out.starts_with("android {"));
        assert!(out.ends_with("}\n"));
    }

    #[test]
    fn insert_source_set_sin_build_types_y_dependencies_despues() {
        let gradle = "plugins {\n    id(\"com.android.application\")\n}\n\n\
                      android {\n    namespace = \"com.ejemplo.app\"\n}\n\n\
                      dependencies {\n    \
                      implementation(\"androidx.core:core-ktx:1.13.1\")\n}\n";
        let out = insert_java_source_set(gradle, "../../engine/android/java").expect("insertar");
        let namespace_at = out.find("namespace").expect("namespace");
        let source_at = out.find("sourceSets").expect("sourceSets");
        let dependencies_at = out.find("dependencies").expect("dependencies");
        assert!(namespace_at < source_at, "{out}");
        assert!(source_at < dependencies_at, "{out}");
        assert_eq!(out.matches("sourceSets").count(), 1, "{out}");
        assert!(
            out.contains("implementation(\"androidx.core:core-ktx:1.13.1\")"),
            "{out}"
        );
    }

    #[test]
    fn insert_source_set_sin_android_no_escribe() {
        let gradle = "dependencies {\n    implementation(\"x\")\n}\n";
        assert_eq!(insert_java_source_set(gradle, "../engine"), None);
    }

    #[test]
    fn insert_source_set_ignora_android_comentado_o_en_string() {
        let gradle = "// android { }\nval fake = \"android { }\"\ndependencies { }\n";
        assert_eq!(insert_java_source_set(gradle, "../engine"), None);
    }

    #[test]
    fn insert_source_set_ignora_android_en_comentario_anidado() {
        let gradle = "/* outer\n   /* inner */\n   android { sourceSets { fake } }\n*/\n\
                      android {\n    namespace = \"x\"\n}\n";
        let out = insert_java_source_set(gradle, "../engine").expect("insertar");
        assert!(
            out.starts_with("/* outer\n   /* inner */\n   android { sourceSets { fake } }\n*/\n"),
            "{out}"
        );
        let real_android = out.find("android {\n    namespace").expect("android real");
        assert_eq!(
            out[real_android..].matches("sourceSets").count(),
            1,
            "{out}"
        );
    }

    #[test]
    fn main_source_set_solo_incluye_java_src_dir_de_main() {
        let gradle = "android {\n    sourceSets {\n        getByName(\"androidTest\") {\n            \
                      java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n        \
                      helper {\n            \
                      java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n        \
                      getByName(\"main\") {\n            \
                      java.srcDir(rootProject.file(\"src/main/java\"))\n        }\n    }\n}\n";
        assert_eq!(
            main_java_src_dirs(gradle),
            vec!["src/main/java".to_string()]
        );
    }

    #[test]
    fn main_source_set_acepta_forma_main_directa() {
        let gradle = "android {\n    sourceSets {\n        androidTest {\n            \
                      java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n        \
                      main {\n            \
                      java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n    }\n}\n";
        assert_eq!(
            main_java_src_dirs(gradle),
            vec!["../engine/android/java".to_string()]
        );
    }

    #[test]
    fn insert_source_set_no_inserta_si_android_no_balancea() {
        let gradle = "android {\n    namespace = \"x\"\n";
        assert_eq!(insert_java_source_set(gradle, "../engine"), None);
    }

    #[test]
    fn insert_source_set_android_y_build_types_en_la_misma_linea() {
        let gradle = "android { buildTypes { } }\n";
        let out = insert_java_source_set(gradle, "../engine").expect("insertar");
        let source_at = out.find("sourceSets").expect("sourceSets");
        let build_at = out.find("buildTypes").expect("buildTypes");
        assert!(source_at < build_at, "{out}");
        assert!(out.starts_with("android { "), "{out}");
    }

    #[test]
    fn relative_path_calcula_puntos() {
        let base = Path::new("/w/app/android");
        let target = Path::new("/w/engine/android/java");
        assert_eq!(
            relative_path(target, base),
            Some(PathBuf::from("../../engine/android/java"))
        );
        assert_eq!(
            relative_path(Path::new("/w/app/android"), base),
            Some(PathBuf::new())
        );
    }

    #[test]
    fn marcador_canonico() {
        assert_eq!(
            marker_contents(&["android"]),
            "version = 2\nplatforms = [\"android\"]\n"
        );
    }

    #[test]
    fn snapshot_engine_java_y_source_set() {
        let root = std::env::temp_dir().join(format!(
            "uidectl-scaffold-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&root);
        let engine = root.join("engine");
        let java_root = engine.join(ENGINE_JAVA_SUBDIR);
        let pkg = java_root.join("com/thinkly/engine/android");
        fs::create_dir_all(&pkg).expect("crear engine java");
        fs::write(
            pkg.join("ActionModeNativeActivity.java"),
            "package com.thinkly.engine.android;\n",
        )
        .expect("clase Java");
        fs::write(engine.join("Cargo.toml"), "[package]\nname = \"engine\"\n")
            .expect("Cargo engine");
        fs::create_dir_all(root.join("android/app/src/main")).expect("android");
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"app\"\n\n[dependencies]\nengine = { path = \"engine\" }\n",
        )
        .expect("Cargo app");
        fs::write(
            root.join("android/app/build.gradle.kts"),
            "android {\n    sourceSets {\n        getByName(\"main\") {\n            \
             java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n    }\n}\n",
        )
        .expect("gradle");
        fs::write(
            root.join("android/app/src/main/AndroidManifest.xml"),
            MANIFEST,
        )
        .expect("manifest");

        let snapshot = Snapshot::load(&root);
        let java_dir = snapshot.engine_java_dir().expect("engine java");
        assert_eq!(
            java_dir,
            crate::paths::canonicalize(&java_root).expect("canonical")
        );
        // Desde app/android, `../engine/android/java` resuelve a root/engine.
        assert!(snapshot.source_set_matches(&java_dir));
        assert_eq!(
            snapshot.engine_java_source_path().expect("ruta"),
            "../engine/android/java"
        );

        let _ = fs::remove_dir_all(&root);
    }

    // --- android:launchMode de la Activity del motor (012-A) ---

    fn manifest_con(activities: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n\
             <application android:hasCode=\"true\">\n{activities}\n</application>\n\
             </manifest>\n"
        )
    }

    fn engine_activity(attrs: &str) -> String {
        format!(
            "<activity android:name=\"{ACTION_MODE_ACTIVITY}\" {attrs}>\n\
             <meta-data android:name=\"android.app.lib_name\" android:value=\"app\" />\n\
             <intent-filter>\n\
             <action android:name=\"android.intent.action.MAIN\" />\n\
             <category android:name=\"android.intent.category.LAUNCHER\" />\n\
             </intent-filter>\n</activity>"
        )
    }

    fn found(mode: Option<&str>) -> LaunchModeReport {
        LaunchModeReport::Found {
            activity: ACTION_MODE_ACTIVITY.to_string(),
            mode: mode.map(str::to_string),
        }
    }

    #[test]
    fn launch_mode_valores_literales() {
        for value in [
            "singleTop",
            "standard",
            "singleTask",
            "singleInstance",
            "singleInstancePerTask",
        ] {
            let xml = manifest_con(&engine_activity(&format!(
                "android:exported=\"true\" android:launchMode=\"{value}\""
            )));
            assert_eq!(engine_activity_launch_mode(&xml), found(Some(value)));
        }
    }

    #[test]
    fn launch_mode_ausente() {
        let xml = manifest_con(&engine_activity("android:exported=\"true\""));
        assert_eq!(engine_activity_launch_mode(&xml), found(None));
    }

    #[test]
    fn launch_mode_orden_distinto_y_multilinea() {
        let xml = manifest_con(&engine_activity(
            "android:launchMode=\"singleTop\"\n    android:configChanges=\"orientation\"\n    android:exported=\"true\"",
        ));
        assert_eq!(engine_activity_launch_mode(&xml), found(Some("singleTop")));
        let xml = manifest_con(&engine_activity(
            "android:exported=\"true\"\n\n   android:launchMode\n   =\n   \"singleTop\"",
        ));
        assert_eq!(engine_activity_launch_mode(&xml), found(Some("singleTop")));
        let xml = manifest_con(&engine_activity("android:launchMode='singleTop'"));
        assert_eq!(engine_activity_launch_mode(&xml), found(Some("singleTop")));
    }

    #[test]
    fn launch_mode_ignora_comentarios() {
        let xml = manifest_con(&format!(
            "<!-- android:launchMode=\"singleTop\" -->\n{}",
            engine_activity("android:exported=\"true\" <!-- android:launchMode=\"singleTop\" -->")
        ));
        assert_eq!(engine_activity_launch_mode(&xml), found(None));
        // Una activity entera comentada no cuenta.
        let xml = manifest_con(&format!(
            "<!-- {} -->",
            engine_activity("android:launchMode=\"singleTop\"")
        ));
        assert_eq!(
            engine_activity_launch_mode(&xml),
            LaunchModeReport::NoEngineActivity
        );
    }

    #[test]
    fn launch_mode_no_confunde_atributos_parecidos() {
        let xml = manifest_con(&engine_activity(
            "android:myLaunchMode=\"singleTop\" tools:launchMode=\"singleTop\" \
             android:label=\"android:launchMode=&quot;singleTop&quot;\"",
        ));
        assert_eq!(engine_activity_launch_mode(&xml), found(None));
    }

    #[test]
    fn launch_mode_multiples_activities_usa_la_del_motor() {
        let secundaria = "<activity android:name=\"com.ejemplo.Otra\" \
                          android:launchMode=\"singleTop\" />";
        let xml = manifest_con(&format!(
            "{secundaria}\n{}",
            engine_activity("android:launchMode=\"standard\"")
        ));
        assert_eq!(engine_activity_launch_mode(&xml), found(Some("standard")));
        // Secundaria singleTop y principal sin launchMode: no hereda.
        let xml = manifest_con(&format!(
            "{secundaria}\n{}",
            engine_activity("android:exported=\"true\"")
        ));
        assert_eq!(engine_activity_launch_mode(&xml), found(None));
        // Y al revés: la del motor primero, la ajena después.
        let xml = manifest_con(&format!(
            "{}\n{secundaria}",
            engine_activity("android:exported=\"true\"")
        ));
        assert_eq!(engine_activity_launch_mode(&xml), found(None));
    }

    #[test]
    fn launch_mode_activity_ajena_sin_motor_no_se_asume() {
        let xml = manifest_con(
            "<activity android:name=\"com.ejemplo.Main\" android:launchMode=\"singleTop\">\n\
             <intent-filter>\n<action android:name=\"android.intent.action.MAIN\" />\n\
             <category android:name=\"android.intent.category.LAUNCHER\" />\n\
             </intent-filter>\n</activity>",
        );
        assert_eq!(
            engine_activity_launch_mode(&xml),
            LaunchModeReport::NoEngineActivity
        );
        assert_eq!(
            engine_activity_launch_mode(&manifest_con("")),
            LaunchModeReport::NoEngineActivity
        );
    }

    #[test]
    fn launch_mode_activity_personalizada_con_lib_name_es_del_motor() {
        let xml = manifest_con(
            "<activity android:name=\"com.ejemplo.MiActivity\" android:launchMode=\"singleTop\">\n\
             <meta-data android:name=\"android.app.lib_name\" android:value=\"app\" />\n\
             </activity>",
        );
        assert_eq!(
            engine_activity_launch_mode(&xml),
            LaunchModeReport::Found {
                activity: "com.ejemplo.MiActivity".to_string(),
                mode: Some("singleTop".to_string()),
            }
        );
    }

    #[test]
    fn launch_mode_placeholder_se_devuelve_literal() {
        let xml = manifest_con(&engine_activity("android:launchMode=\"${launchMode}\""));
        assert_eq!(
            engine_activity_launch_mode(&xml),
            found(Some("${launchMode}"))
        );
    }

    #[test]
    fn launch_mode_manifest_invalido() {
        for xml in [
            "<manifest><application><activity android:name=\"x\"",
            "<manifest><application><activity android:name=\"x\" android:launchMode=\"singleTop></application></manifest>",
            "<manifest><application><activity android:name=\"x\"></application></manifest>",
            "esto no es xml",
            "",
        ] {
            assert!(
                matches!(
                    engine_activity_launch_mode(xml),
                    LaunchModeReport::Invalid(_)
                ),
                "{xml:?} → {:?}",
                engine_activity_launch_mode(xml)
            );
        }
    }

    #[test]
    fn portable_path_es_relativa_si_hay_una_carpeta_en_comun() {
        let cases = [
            ("/w/nui/engine", "/w/nui/tienda", "../engine"),
            ("/w/nui/engine", "/w/nui/apps/a/tienda", "../../../engine"),
            (
                "/w/mi motor ñ/x/engine",
                "/w/mi motor ñ/tienda",
                "../x/engine",
            ),
            ("/w/nui/engine", "/w/nui/engine/app", ".."),
        ];
        for (target, base, expected) in cases {
            let found = portable_path(Path::new(target), Path::new(base));
            assert_eq!(found, Path::new(expected), "{base} → {target}");
        }
    }

    #[test]
    fn portable_path_es_absoluta_si_no_viajan_juntas() {
        for (target, base) in [
            ("/opt/nui/engine", "/w/tienda"),
            ("/Users/ana/nui/engine", "/Users/luis/tienda"),
            ("/w/engine", "/w/tienda"),
        ] {
            let found = portable_path(Path::new(target), Path::new(base));
            assert_eq!(found, Path::new(target), "{base}");
        }
    }
}
