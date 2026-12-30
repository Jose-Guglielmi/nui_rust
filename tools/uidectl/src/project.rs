//! Parseo/identidad de proyectos para la CLI `uidectl`.
//!
//! Un proyecto se puede indicar por **nombre** (los demos del workspace:
//! `demo19`) o por **ruta** absoluta/relativa a un crate existente. La
//! identidad Cargo (nombre de paquete, targets) se resuelve con `cargo
//! metadata --no-deps`, no asumiendo que el directorio se llame igual que el
//! paquete ni que la librería se llame igual que el paquete.
//!
//! Hay dos niveles:
//!
//! - [`CrateProject`]: un crate Cargo válido. No exige scaffold Android; es
//!   lo que necesita `install -mac` para ejecutar el binario desktop.
//! - [`DemoProject`]: el crate + su scaffold Android (`android/app/...`), con
//!   `applicationId`, `lib_name`, `abiFilters` y activity del manifest.
//!
//! El parsing del scaffold Android es deliberadamente simple: búsqueda por
//! líneas, `contains` y extracción de lo entrecomillado. Sin regex, sin parser
//! XML completo: los snippets son controlados y cualquier cambio de formato lo
//! delatan los tests inline. Limitaciones documentadas:
//!
//! - Los atributos de un mismo elemento pueden repartirse en varias líneas
//!   (así está escrito el manifest real), pero cada atributo va completo en
//!   una sola línea.
//! - No se resuelve XML anidado ni escapes; no hace falta para estos archivos.

use std::path::{Path, PathBuf};

use crate::metadata;

/// Ruta absoluta del ROOT del workspace, resuelta en compile-time.
///
/// `env!("CARGO_MANIFEST_DIR")` es `<root>/tools/uidectl` (el crate de la
/// CLI), así que dos `parent()` hacia arriba dan el ROOT del workspace.
/// Esto evita depender del CWD al construir las rutas de los proyectos.
const WORKSPACE_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../");

/// ROOT del workspace resuelto en compile-time.
///
/// Se expone al módulo `new_project` (`pub(crate)`) para que el scaffold
/// generado use las dependencias `engine`/`ui` del checkout SIN depender del
/// CWD ni invocar `cargo metadata`. La resolución clásica por nombre/ruta
/// ([`resolve_crate_dir`]) conserva exactamente su comportamiento.
pub(crate) fn workspace_root() -> &'static Path {
    Path::new(WORKSPACE_ROOT)
}

/// Crate Cargo resuelto: sirve tanto para Android como para desktop.
///
/// No exige scaffold Android. El nombre del paquete y los targets provienen
/// de `cargo metadata`; `name` es solo la etiqueta del directorio de entrada.
pub struct CrateProject {
    /// Etiqueta legible (basename del directorio, p. ej. `"demo9"`).
    pub name: String,
    /// Nombre del paquete Cargo (`[package] name`), base de `cargo -p`.
    pub package: String,
    /// Directorio absoluto del crate.
    pub dir: PathBuf,
    /// Ruta absoluta del `Cargo.toml` del crate.
    pub cargo_manifest: PathBuf,
    /// Nombre del target de librería (puede diferir del paquete).
    pub lib_target: Option<String>,
    /// `true` si la librería declara `crate-type = ["cdylib", ...]`.
    pub lib_is_cdylib: bool,
    /// Nombres de los targets binarios (para `install -mac`).
    pub bins: Vec<String>,
}

/// Crate + scaffold Android ya parseado (build/install/launch).
pub struct DemoProject {
    /// Etiqueta legible del proyecto (basename del directorio).
    pub name: String,
    /// Nombre del paquete Cargo (puede diferir del directorio).
    pub package: String,
    /// Ruta absoluta del `Cargo.toml` del crate.
    pub cargo_manifest: PathBuf,
    /// Nombre del target de librería Cargo (puede diferir del paquete).
    pub lib_target: Option<String>,
    /// `true` si la librería declara `crate-type = ["cdylib", ...]`.
    pub lib_is_cdylib: bool,
    /// Directorio raíz del proyecto.
    pub dir: PathBuf,
    /// `android.app.lib_name` del manifest (`"demo9"`).
    pub lib_name: String,
    /// `applicationId` de gradle.kts (`com.thinkly.uidemo9`).
    pub application_id: String,
    /// `android:name` del `<activity>` del manifest.
    pub activity: String,
    /// Primer `abiFilters` de gradle.kts; default `"arm64-v8a"`.
    pub abi: String,
    /// `.so` esperado: `jniLibs/<abi>/lib<lib_name>.so`.
    pub so_path: PathBuf,
    /// `AndroidManifest.xml` del proyecto.
    pub manifest: PathBuf,
}

impl DemoProject {
    /// Directorio donde cargo-ndk deja el `.so` (`app/src/main/jniLibs`).
    pub fn jni_libs_dir(&self) -> PathBuf {
        self.dir.join("android/app/src/main/jniLibs")
    }

    /// APK producido por gradle para `build_type` (`"debug"` / `"release"`).
    ///
    /// Ruta convencional de AGP: `build/outputs/apk/<type>/app-<type>.apk`.
    pub fn apk_path(&self, build_type: &str) -> PathBuf {
        self.dir
            .join("android")
            .join("app")
            .join("build")
            .join("outputs")
            .join("apk")
            .join(build_type)
            .join(format!("app-{build_type}.apk"))
    }

    /// Clase de activity resuelta según las 3 reglas del manifest (delega en
    /// `crate::adb::resolve_activity` para expandir actividades relativas
    /// como `.MainActivity` → paquete + clase).
    ///
    /// Devuelve SOLO la clase resuelta; el caller arma el componente completo
    /// `<applicationId>/<componente>` para `adb shell am start`.
    pub fn launch_component(&self) -> String {
        crate::adb::resolve_activity(&self.activity, &self.application_id)
    }

    /// Valida los valores que se interpolan en `adb shell` al lanzar:
    /// `applicationId` y `android:name` del activity.
    ///
    /// Solo se acepta ASCII alfanumérico, `_`, `.` y `$` (este último para
    /// clases anidadas tipo `Outer$Inner`). Así se admiten nombres completos
    /// (`android.app.NativeActivity`) y relativos (`.MainActivity`) sin
    /// permitir espacios, comillas, `;`, saltos de línea ni otros metacaracteres
    /// de shell. No se impone la estructura de un package Java (no se limita el
    /// nombre del paquete Rust).
    pub fn validate_launch_values(&self) -> Result<(), String> {
        validate_adb_shell_value("applicationId", &self.application_id)?;
        validate_adb_shell_value("android:name del activity", &self.activity)
    }

    /// Valida las **fuentes/scaffold** antes de compilar. NO exige el `.so`:
    /// el artefacto se comprueba después de compilar con
    /// [`DemoProject::validate_artifacts`].
    ///
    /// Comprobaciones:
    /// 1. Existen `android/app/build.gradle.kts` y el `AndroidManifest.xml`.
    /// 2. El crate declara `crate-type = ["cdylib", ...]`.
    /// 3. `lib_name` del manifest == target de librería Cargo (si no hay
    ///    target de librería, se compara con el paquete). Si no coincide, el
    ///    sistema busca otro `lib<...>.so` y la NativeActivity muere.
    pub fn validate_scaffold(&self) -> Result<(), String> {
        let gradle_kts = self.dir.join("android/app/build.gradle.kts");
        for required in [&gradle_kts, &self.manifest] {
            if !required.is_file() {
                return Err(format!(
                    "el proyecto '{}' no tiene scaffold Android: falta {}.\n\
                     Para escritorio usá `nui install -mac {}`.",
                    self.name,
                    required.display(),
                    self.dir.display()
                ));
            }
        }

        if !self.lib_is_cdylib {
            return Err(format!(
                "el crate '{}' no declara `crate-type = [\"cdylib\", ...]`; \
                 Android necesita un cdylib para producir el `.so`.",
                self.package
            ));
        }

        let esperado = self.lib_target.as_deref().unwrap_or(self.package.as_str());
        if self.lib_name != esperado {
            return Err(format!(
                "lib_name del manifest ('{}') no coincide con el target cdylib \
                 de Cargo ('{}').\n\
                 La NativeActivity busca 'lib{}.so'; con 'lib{}.so' morirá al arrancar.\n\
                 Corrige android:app.lib_name en {} (debe ser \"{}\") \
                 o ajusta el nombre del target de librería en Cargo.toml.",
                self.lib_name,
                esperado,
                esperado,
                self.lib_name,
                self.manifest.display(),
                esperado,
            ));
        }
        Ok(())
    }

    /// Valida el **artefacto compilado**: el `.so` esperado existe.
    ///
    /// Se llama después de `cargo ndk` y antes de Gradle. Si el `.so` falta,
    /// el APK se instalaría pero la NativeActivity moriría al arrancar.
    pub fn validate_artifacts(&self) -> Result<(), String> {
        if !self.so_path.is_file() {
            return Err(format!(
                "falta el .so esperado del proyecto '{}': {}\n\
                 Se compila con `nui build {}` (cargo ndk; paquete Cargo '{}').",
                self.name,
                self.so_path.display(),
                self.name,
                self.package,
            ));
        }
        Ok(())
    }
}

/// Valida un valor que se interpola en la cadena de `adb shell`.
fn validate_adb_shell_value(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!(
            "{field} está vacío; no se puede lanzar la actividad."
        ));
    }
    if let Some(ch) = value
        .chars()
        .find(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '$')))
    {
        return Err(format!(
            "{field} contiene el carácter no permitido {ch:?} en '{value}'. \
             Para interpolar en `adb shell` solo se permiten ASCII alfanumérico, \
             '_', '.' y '$'."
        ));
    }
    Ok(())
}

/// Carga un crate por nombre o ruta, SIN exigir scaffold Android.
///
/// Acepta:
/// - nombres de demos del workspace (`"demo19"`),
/// - rutas absolutas o relativas a un directorio de crate,
/// - la ruta a un `Cargo.toml` (se usa su directorio).
///
/// La identidad Cargo se delega a `cargo metadata --no-deps`, así que el
/// directorio puede llamarse distinto que el paquete y contener espacios.
///
/// Los comandos pueden pasar `"."` para resolver el directorio de invocación
/// (CWD); esta función no cambia su resolución clásica.
pub fn load_crate(spec: &str) -> Result<CrateProject, String> {
    let dir = resolve_crate_dir(spec)?;
    let cargo_manifest = dir.join("Cargo.toml");
    if !cargo_manifest.is_file() {
        return Err(format!("el crate en {} no tiene Cargo.toml", dir.display()));
    }

    let meta = metadata::query(&cargo_manifest).map_err(|e| {
        format!(
            "no se pudo resolver la identidad Cargo de '{}': {e}",
            dir.display()
        )
    })?;

    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| meta.name.clone());

    Ok(CrateProject {
        name,
        package: meta.name,
        dir,
        cargo_manifest: meta.manifest_path,
        lib_target: meta.lib_target,
        lib_is_cdylib: meta.lib_is_cdylib,
        bins: meta.bins,
    })
}

/// Carga un proyecto Android por nombre o ruta y parsea su scaffold.
///
/// Un crate desktop sin `android/` no es un error de [`load_crate`], pero sí
/// de esta función (build/install/logcat/dev necesitan el scaffold). El error
/// sugiere `nui install -mac`. El caller puede pasar `"."` para el CWD.
pub fn load(spec: &str) -> Result<DemoProject, String> {
    let krate = load_crate(spec)?;
    load_android_scaffold(krate)
}

/// Construye el [`DemoProject`] a partir de un crate ya resuelto, parseando
/// `build.gradle.kts` y `AndroidManifest.xml`.
fn load_android_scaffold(krate: CrateProject) -> Result<DemoProject, String> {
    let CrateProject {
        name,
        package,
        dir,
        cargo_manifest,
        lib_target,
        lib_is_cdylib,
        ..
    } = krate;

    let android = dir.join("android");
    let gradle_kts = android.join("app/build.gradle.kts");
    let manifest = android.join("app/src/main/AndroidManifest.xml");
    for required in [&gradle_kts, &manifest] {
        if !required.is_file() {
            return Err(format!(
                "el proyecto '{}' no tiene scaffold Android: falta {}.\n\
                 Para escritorio usá `nui install -mac {}`.",
                name,
                required.display(),
                dir.display()
            ));
        }
    }

    let kts = std::fs::read_to_string(&gradle_kts)
        .map_err(|e| format!("no se pudo leer {}: {e}", gradle_kts.display()))?;
    let xml = std::fs::read_to_string(&manifest)
        .map_err(|e| format!("no se pudo leer {}: {e}", manifest.display()))?;

    let lib_name = parse_manifest_meta_value(&xml, "android.app.lib_name").ok_or_else(|| {
        format!(
            "{}: no se encontró android.app.lib_name",
            manifest.display()
        )
    })?;
    let activity = parse_manifest_activity_name(&xml).ok_or_else(|| {
        format!(
            "{}: no se encontró <activity android:name=...>",
            manifest.display()
        )
    })?;
    let application_id = parse_gradle_string_field(&kts, "applicationId")
        .ok_or_else(|| format!("{}: no se encontró applicationId", gradle_kts.display()))?;
    // El namespace no es obligatorio para operar; el ABI sí se toma de la
    // configuración existente (no se impone una política nueva).
    let abi = parse_gradle_abi_filter(&kts).unwrap_or_else(|| "arm64-v8a".to_string());

    let so_path = dir
        .join("android/app/src/main/jniLibs")
        .join(&abi)
        .join(format!("lib{lib_name}.so"));

    let project = DemoProject {
        name,
        package,
        cargo_manifest,
        lib_target,
        lib_is_cdylib,
        dir,
        lib_name,
        application_id,
        activity,
        abi,
        so_path,
        manifest,
    };
    project.validate_launch_values()?;
    Ok(project)
}

/// Resuelve un nombre de demo o una ruta a un directorio de crate.
fn resolve_crate_dir(spec: &str) -> Result<PathBuf, String> {
    if spec.trim().is_empty() {
        return Err("indicá un nombre de demo o una ruta a un crate.".to_string());
    }
    // No se recorta la ruta: un directorio puede contener espacios (incluidos
    // los extremos) y debe resolverse tal como la recibió la CLI.
    let raw = spec;

    let candidate = Path::new(raw);
    if candidate.is_dir() {
        return canonical_dir(candidate);
    }
    if candidate.is_file() {
        if candidate.file_name().and_then(|n| n.to_str()) == Some("Cargo.toml") {
            let parent = candidate
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            return canonical_dir(parent);
        }
        return Err(format!(
            "la ruta '{}' no es un directorio de crate ni un Cargo.toml",
            candidate.display()
        ));
    }

    let looks_like_path = candidate.is_absolute()
        || raw.contains('/')
        || raw.contains('\\')
        || raw == "."
        || raw == "..";
    if looks_like_path {
        return Err(format!(
            "la ruta '{}' no existe o no es un directorio",
            candidate.display()
        ));
    }

    if !is_valid_project_name(raw) {
        return Err(format!("nombre de proyecto inválido: '{raw}'"));
    }

    let dir = Path::new(WORKSPACE_ROOT).join(raw);
    if dir.is_dir() {
        return canonical_dir(&dir);
    }
    Err(format!(
        "el proyecto '{raw}' no existe: {} no es un directorio \
         (tampoco una ruta existente)",
        dir.display()
    ))
}

/// Canonicaliza un directorio para que las rutas no dependan del CWD.
fn canonical_dir(path: &Path) -> Result<PathBuf, String> {
    crate::paths::canonicalize(path)
        .map_err(|e| format!("no se pudo resolver la ruta '{}': {e}", path.display()))
}

/// Sanidad mínima de un nombre de demo (no admite separadores ni `.`/`..`).
fn is_valid_project_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\\')
}

/// Sustituye los comentarios XML `<!-- ... -->` por espacios, preservando el
/// largo en bytes y los saltos de línea.
///
/// La máscara resultante tiene exactamente los mismos índices que el original,
/// así que se puede usar para localizar tags/atributos sin confundir texto
/// comentado y luego cortar el texto original con esos índices.
pub(crate) fn xml_comment_mask(xml: &str) -> String {
    let bytes = xml.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_comment = false;
    while i < bytes.len() {
        if !in_comment && bytes[i..].starts_with(b"<!--") {
            out.extend_from_slice(b"    ");
            i += 4;
            in_comment = true;
            continue;
        }
        if in_comment && bytes[i..].starts_with(b"-->") {
            out.extend_from_slice(b"   ");
            i += 3;
            in_comment = false;
            continue;
        }
        let byte = bytes[i];
        if in_comment {
            out.push(if byte == b'\n' || byte == b'\r' {
                byte
            } else {
                b' '
            });
        } else {
            out.push(byte);
        }
        i += 1;
    }
    // Solo se reemplazan bytes por ASCII espacio: el resultado sigue siendo
    // UTF-8 válido y conserva la longitud.
    String::from_utf8(out).unwrap_or_else(|_| xml.to_string())
}

/// Máscara de comentarios de Gradle/Kotlin (`//` y `/* ... */`) que conserva
/// el contenido de los strings.
///
/// Se usa para parsear valores (`applicationId`, `namespace`, rutas de source
/// sets): el texto comentado queda en espacios pero los índices y saltos de
/// línea no cambian.
pub(crate) fn gradle_comment_mask(text: &str) -> String {
    mask_gradle(text, true)
}

/// Máscara de comentarios **y** strings de Gradle/Kotlin.
///
/// Se usa para localizar estructura (bloques y llaves): un `{` o un `android`
/// dentro de un string o comentario no debe contar.
pub(crate) fn gradle_code_mask(text: &str) -> String {
    mask_gradle(text, false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GradleMaskState {
    Normal,
    LineComment,
    /// Comentario de bloque con profundidad: Kotlin permite `/* /* */ */`.
    BlockComment(u32),
    Str(u8),
}

fn mask_gradle(text: &str, keep_strings: bool) -> String {
    fn blank(byte: u8) -> u8 {
        if byte == b'\n' || byte == b'\r' {
            byte
        } else {
            b' '
        }
    }

    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut state = GradleMaskState::Normal;
    while i < bytes.len() {
        let byte = bytes[i];
        match state {
            GradleMaskState::Normal => {
                if byte == b'/' && bytes.get(i + 1) == Some(&b'/') {
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                    state = GradleMaskState::LineComment;
                } else if byte == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                    state = GradleMaskState::BlockComment(1);
                } else if byte == b'"' || byte == b'\'' {
                    out.push(if keep_strings { byte } else { b' ' });
                    i += 1;
                    state = GradleMaskState::Str(byte);
                } else {
                    out.push(byte);
                    i += 1;
                }
            }
            GradleMaskState::LineComment => {
                out.push(blank(byte));
                i += 1;
                if byte == b'\n' {
                    state = GradleMaskState::Normal;
                }
            }
            GradleMaskState::BlockComment(depth) => {
                if byte == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                    state = GradleMaskState::BlockComment(depth.saturating_add(1));
                } else if byte == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                    state = if depth <= 1 {
                        GradleMaskState::Normal
                    } else {
                        GradleMaskState::BlockComment(depth - 1)
                    };
                } else {
                    out.push(blank(byte));
                    i += 1;
                }
            }
            GradleMaskState::Str(quote) => {
                if keep_strings {
                    out.push(byte);
                    i += 1;
                    if byte == b'\\' && i < bytes.len() {
                        out.push(bytes[i]);
                        i += 1;
                    } else if byte == quote {
                        state = GradleMaskState::Normal;
                    }
                } else if byte == b'\\' && i + 1 < bytes.len() {
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                } else if byte == quote {
                    out.push(b' ');
                    i += 1;
                    state = GradleMaskState::Normal;
                } else {
                    out.push(blank(byte));
                    i += 1;
                }
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

/// Extrae lo entrecomillado a partir de `start` (índice tras la comilla de
/// apertura). Devuelve `None` si no hay comilla de cierre en la misma línea.
fn quoted_after(text: &str, start: usize) -> Option<String> {
    let rest = &text[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Extrae de una línea `campo = "valor"` el valor entrecomillado.
///
/// `line` debe contener ya `field` (el llamador filtra por línea); busca el
/// `= "` después de la ocurrencia del campo. Sin regex: los snippets son
/// controlados y cualquier cambio lo delatan los tests.
fn extract_field_value<'a>(line: &'a str, field: &str) -> Option<&'a str> {
    let at = line.find(field)?;
    let after_field = &line[at + field.len()..];
    let eq = after_field.find('=')?;
    let rest = &after_field[eq + 1..];
    let open = rest.trim_start().strip_prefix('"')?;
    let end = open.find('"')?;
    Some(&open[..end])
}

/// Devuelve la primera línea que contiene `needle` (sin recortes).
fn first_line_containing<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
    text.lines().find(|l| l.contains(needle))
}

/// Extrae un campo de tipo string de `build.gradle.kts`.
///
/// Busca la primera línea que contenga `field = "` (p. ej.
/// `applicationId = "com.thinkly.uidemo9"`) y devuelve lo entrecomillado.
///
/// Ejemplos de uso: `parse_gradle_string_field(kts, "applicationId")`,
/// `parse_gradle_string_field(kts, "namespace")`.
pub fn parse_gradle_string_field(kts: &str, field: &str) -> Option<String> {
    let masked = gradle_comment_mask(kts);
    let line = first_line_containing(&masked, &format!("{field} = \""))?;
    extract_field_value(line, field).map(str::to_string)
}

/// Extrae el primer ABI declarado en la línea de `abiFilters` de gradle.kts.
///
/// Acepta las formas habituales (`abiFilters += "arm64-v8a"`,
/// `abiFilters += listOf("arm64-v8a")`, `abiFilters.add("arm64-v8a")`):
/// devuelve el primer string entrecomillado que aparece tras `abiFilters`.
/// Si hubiera varios ABI, esta función sigue devolviendo el primero y los
/// tests documentan ese comportamiento.
pub fn parse_gradle_abi_filter(kts: &str) -> Option<String> {
    let masked = gradle_comment_mask(kts);
    for line in masked.lines().filter(|line| line.contains("abiFilters")) {
        let at = line.find("abiFilters")?;
        let rest = &line[at + "abiFilters".len()..];
        if let Some(quote_at) = rest.find('"') {
            return quoted_after(rest, quote_at + 1);
        }
    }
    None
}

/// Extrae `android:value` de un `<meta-data>` cuyo `android:name` sea
/// `meta_name` (p. ej. `android.app.lib_name`).
///
/// Soporta el manifest real donde el `<meta-data>` está repartido en varias
/// líneas:
///
/// ```xml
/// <meta-data
///     android:name="android.app.lib_name"
///     android:value="demo9" />
/// ```
///
/// Estrategia: localiza el atributo `android:name="<meta_name>"` y busca el
/// siguiente `android:value="..."` dentro de una ventana acotada (hasta 500
/// caracteres o hasta el cierre `>` del elemento), de modo que no capture
/// `android:value` de otro elemento posterior.
pub fn parse_manifest_meta_value(xml: &str, meta_name: &str) -> Option<String> {
    let masked = xml_comment_mask(xml);
    let xml = masked.as_str();
    let needle = format!("android:name=\"{meta_name}\"");
    let at = xml.find(&needle)?;
    let rest = &xml[at + needle.len()..];
    // Ventana acotada: el cierre '>' del elemento debe aparecer antes que
    // cualquier otro android:value relevante; si el elemento está mal
    // formado, cortamos por longitud para no leer medio archivo. El límite se
    // ajusta a un borde de carácter para no partir UTF-8.
    let mut window_len = rest.find('>').unwrap_or(500).min(500);
    while window_len > 0 && !rest.is_char_boundary(window_len) {
        window_len -= 1;
    }
    let window = &rest[..window_len];
    let marker = "android:value=\"";
    let at_value = window.find(marker)?;
    quoted_after(window, at_value + marker.len())
}

/// Extrae el `android:name` del primer `<activity ...>` del manifest.
///
/// Soporta el manifest real donde los atributos del `<activity>` ocupan
/// varias líneas: busca `<activity` con frontera de tag (no confunde
/// `<activity-alias`) y luego el primer `android:name="..."` antes del `>`
/// de cierre.
pub fn parse_manifest_activity_name(xml: &str) -> Option<String> {
    let masked = xml_comment_mask(xml);
    let xml = masked.as_str();
    let tag_at = xml.match_indices("<activity").find_map(|(at, _)| {
        let after = xml.get(at + "<activity".len()..)?;
        after
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace() || ch == '>' || ch == '/')
            .then_some(at)
    })?;

    let rest = &xml[tag_at..];
    // El android:name del activity aparece antes del '>' de apertura.
    let close = rest.find('>')?;
    let window = &rest[..close];
    let marker = "android:name=\"";
    let at = window.find(marker)?;
    quoted_after(window, at + marker.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Snippets LITERALES de demo9/android/app/build.gradle.kts ---

    const KTS_DEMO9: &str = r#"plugins {
    id("com.android.application")
}

android {
    namespace = "com.thinkly.uidemo9"
    // Si el SDK local no tiene platform 35, Android Studio lo descarga en la
    // primera sync (o bajamos este número al mayor instalado en
    // $ANDROID_HOME/platforms — ver BUILD.md).
    compileSdk = 35

    defaultConfig {
        applicationId = "com.thinkly.uidemo9"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        // El .so lo produce cargo-ndk en app/src/main/jniLibs/<abi>/.
        // arm64-v8a es el ABI OBLIGATORIO de la Fase 5 (emulador/AVD arm64
        // o dispositivo real). x86_64 es opcional para emuladores Intel
        // (requiere compilar el .so para ese target también).
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    // NativeActivity + hasCode=false (manifest): no hay código Java/Kotlin
    // que compilar ni AARs de Google; el APK es solo el .so + el manifest.
    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }
}"#;

    // --- Snippet LITERAL de demo9/android/app/src/main/AndroidManifest.xml ---

    const MANIFEST_DEMO9: &str = r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android">

    <application
        android:label="UI Engine demo9"
        android:hasCode="false"
        android:theme="@style/AppTheme">

        <activity
            android:name="android.app.NativeActivity"
            android:label="UI Engine demo9"
            android:exported="true"
            android:configChanges="orientation|keyboardHidden|screenSize|screenLayout|smallestScreenSize|keyboard|navigation">
            <meta-data
                android:name="android.app.lib_name"
                android:value="demo9" />
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
    </application>

</manifest>"#;

    #[test]
    fn gradle_application_id() {
        assert_eq!(
            parse_gradle_string_field(KTS_DEMO9, "applicationId"),
            Some("com.thinkly.uidemo9".to_string())
        );
    }

    #[test]
    fn gradle_namespace() {
        assert_eq!(
            parse_gradle_string_field(KTS_DEMO9, "namespace"),
            Some("com.thinkly.uidemo9".to_string())
        );
    }

    #[test]
    fn gradle_campo_inexistente_devuelve_none() {
        // `versionName` existe pero NO como `campo = "..."` con ese formato
        // de búsqueda... sí existe: `versionName = "0.1.0"`; usamos un campo
        // que de verdad no está en el snippet.
        assert_eq!(
            parse_gradle_string_field(KTS_DEMO9, "testInstrumentationRunner"),
            None
        );
        assert_eq!(
            parse_gradle_string_field(KTS_DEMO9, "applicationIdXyz"),
            None
        );
    }

    #[test]
    fn gradle_abi_filter() {
        assert_eq!(
            parse_gradle_abi_filter(KTS_DEMO9),
            Some("arm64-v8a".to_string())
        );
    }

    #[test]
    fn gradle_abi_filter_inexistente() {
        assert_eq!(parse_gradle_abi_filter("android {\n}"), None);
    }

    #[test]
    fn gradle_abi_filter_acepta_listof_y_add() {
        assert_eq!(
            parse_gradle_abi_filter("ndk {\n    abiFilters += listOf(\"x86_64\")\n}"),
            Some("x86_64".to_string())
        );
        assert_eq!(
            parse_gradle_abi_filter("ndk {\n    abiFilters.add(\"arm64-v8a\")\n}"),
            Some("arm64-v8a".to_string())
        );
    }

    #[test]
    fn gradle_ignora_campos_comentados_y_conserva_strings() {
        let kts = "android {\n    // applicationId = \"com.comentado\"\n    \
                   /* namespace = \"com.comentado\" */\n    \
                   applicationId = \"com//real\"\n    namespace = \"com.real\"\n    \
                   ndk {\n        // abiFilters += \"x86_64\"\n    }\n}";
        assert_eq!(
            parse_gradle_string_field(kts, "applicationId"),
            Some("com//real".to_string())
        );
        assert_eq!(
            parse_gradle_string_field(kts, "namespace"),
            Some("com.real".to_string())
        );
        assert_eq!(parse_gradle_abi_filter(kts), None);

        let mask = gradle_comment_mask(kts);
        assert_eq!(mask.len(), kts.len());
        assert_eq!(mask.lines().count(), kts.lines().count());
        assert!(mask.contains("com//real"), "{mask}");
        assert!(!mask.contains("com.comentado"), "{mask}");
    }

    #[test]
    fn gradle_comentarios_de_bloque_anidados_no_se_cierran_antes() {
        let kts = "/* outer\n   /* inner */\n   applicationId = \"com.falso\"\n   \
                   android { sourceSets { } }\n*/\nandroid {\n    \
                   applicationId = \"com.real\"\n}\n";
        assert_eq!(
            parse_gradle_string_field(kts, "applicationId"),
            Some("com.real".to_string())
        );

        let comments = gradle_comment_mask(kts);
        assert!(!comments.contains("com.falso"), "{comments}");
        assert!(!comments.contains("sourceSets"), "{comments}");

        let code = gradle_code_mask(kts);
        assert_eq!(code.matches("android").count(), 1, "{code}");
        assert!(!code.contains("sourceSets"), "{code}");
    }

    #[test]
    fn manifest_lib_name() {
        assert_eq!(
            parse_manifest_meta_value(MANIFEST_DEMO9, "android.app.lib_name"),
            Some("demo9".to_string())
        );
    }

    #[test]
    fn manifest_lib_name_inexistente() {
        assert_eq!(
            parse_manifest_meta_value(MANIFEST_DEMO9, "android.app.otra_cosa"),
            None
        );
    }

    #[test]
    fn manifest_activity_name() {
        assert_eq!(
            parse_manifest_activity_name(MANIFEST_DEMO9),
            Some("android.app.NativeActivity".to_string())
        );
    }

    #[test]
    fn manifest_sin_activity() {
        assert_eq!(parse_manifest_activity_name("<application/>"), None);
    }

    #[test]
    fn manifest_activity_ignora_activity_alias() {
        let xml = r#"<manifest>
            <activity-alias android:name=".Alias" android:targetActivity=".Real" />
            <activity android:name="android.app.NativeActivity" android:exported="true" />
        </manifest>"#;
        assert_eq!(
            parse_manifest_activity_name(xml),
            Some("android.app.NativeActivity".to_string())
        );

        let solo_alias = r#"<manifest><activity-alias android:name=".Alias" /></manifest>"#;
        assert_eq!(parse_manifest_activity_name(solo_alias), None);
    }

    #[test]
    fn manifest_ignora_meta_y_activity_comentados() {
        let xml = r#"<manifest>
    <!-- <meta-data android:name="android.app.lib_name" android:value="falso" /> -->
    <meta-data android:name="android.app.lib_name" android:value="real" />
    <!-- <activity android:name="android.app.NativeActivity" /> -->
    <activity android:name="com.thinkly.engine.android.ActionModeNativeActivity" />
</manifest>"#;
        assert_eq!(
            parse_manifest_meta_value(xml, "android.app.lib_name"),
            Some("real".to_string())
        );
        assert_eq!(
            parse_manifest_activity_name(xml),
            Some("com.thinkly.engine.android.ActionModeNativeActivity".to_string())
        );
    }

    #[test]
    fn manifest_meta_value_truncado_no_panickea() {
        let xml = format!(
            "<meta-data android:name=\"android.app.lib_name\" android:value=\"{}\" />",
            "é".repeat(400)
        );
        assert_eq!(
            parse_manifest_meta_value(&xml, "android.app.lib_name"),
            None
        );
    }

    #[test]
    fn xml_comment_mask_conserva_longitud_y_lineas() {
        let xml = "<!-- <application\nandroid:hasCode=\"false\"/> -->\n<application android:hasCode=\"true\"/>";
        let mask = xml_comment_mask(xml);
        assert_eq!(mask.len(), xml.len());
        assert_eq!(mask.lines().count(), xml.lines().count());
        assert!(!mask.contains("<application\nandroid"), "{mask}");
        assert!(
            mask.contains("<application android:hasCode=\"true\"/>"),
            "{mask}"
        );
    }

    fn demo_con_launch(application_id: &str, activity: &str) -> DemoProject {
        DemoProject {
            name: "demo".to_string(),
            package: "demo".to_string(),
            cargo_manifest: PathBuf::new(),
            lib_target: None,
            lib_is_cdylib: false,
            dir: PathBuf::new(),
            lib_name: "demo".to_string(),
            application_id: application_id.to_string(),
            activity: activity.to_string(),
            abi: "arm64-v8a".to_string(),
            so_path: PathBuf::new(),
            manifest: PathBuf::new(),
        }
    }

    #[test]
    fn validate_launch_values_acepta_valores_legitimos() {
        for (application_id, activity) in [
            ("com.thinkly.uidemo9", "android.app.NativeActivity"),
            ("com.example.App_2", ".MainActivity"),
            ("com.example.app", "com.example.Outer$Inner"),
        ] {
            let project = demo_con_launch(application_id, activity);
            assert!(
                project.validate_launch_values().is_ok(),
                "debe aceptar {application_id}/{activity}"
            );
        }
    }

    #[test]
    fn validate_launch_values_rechaza_metacaracteres_de_shell() {
        for (application_id, activity) in [
            ("com.example; reboot", "android.app.NativeActivity"),
            ("com.example.App with space", "android.app.NativeActivity"),
            ("com.example.App", "android.app.NativeActivity\""),
            ("com.example.App", "android.app.NativeActivity\n"),
            ("com/example/App", "android.app.NativeActivity"),
            ("com.example.App", ""),
            ("com.example.App", "android.app.NativeActivity;id"),
        ] {
            let project = demo_con_launch(application_id, activity);
            assert!(
                project.validate_launch_values().is_err(),
                "debe rechazar {application_id:?}/{activity:?}"
            );
        }
    }

    #[test]
    fn load_android_scaffold_rechaza_application_id_peligroso() {
        let tmp = std::env::temp_dir().join("uidectl-test-load-app-inseguro");
        let _ = std::fs::remove_dir_all(&tmp);
        let main = tmp.join("android/app/src/main");
        std::fs::create_dir_all(&main).expect("crear scaffold temporal");
        std::fs::write(
            tmp.join("android/app/build.gradle.kts"),
            "android {\n    defaultConfig {\n        applicationId = \"com.example; reboot\"\n    }\n}\n",
        )
        .expect("escribir gradle de test");
        std::fs::write(
            main.join("AndroidManifest.xml"),
            r#"<manifest><application><activity android:name="android.app.NativeActivity">
                <meta-data android:name="android.app.lib_name" android:value="demo" />
            </activity></application></manifest>"#,
        )
        .expect("escribir manifest de test");

        let krate = CrateProject {
            name: "demo".to_string(),
            package: "demo".to_string(),
            dir: tmp.clone(),
            cargo_manifest: tmp.join("Cargo.toml"),
            lib_target: Some("demo".to_string()),
            lib_is_cdylib: true,
            bins: Vec::new(),
        };
        let err = match load_android_scaffold(krate) {
            Ok(_) => panic!("un applicationId con metacaracteres no debe cargarse"),
            Err(err) => err,
        };
        assert!(err.contains("applicationId"), "mensaje: {err}");
        assert!(err.contains("no permitido"), "mensaje: {err}");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `load("demo18")` contra el workspace real: conserva el flujo por nombre
    /// y resuelve la identidad Cargo con `cargo metadata --no-deps`.
    #[test]
    fn load_demo18_real() {
        let p = match load("demo18") {
            Ok(p) => p,
            // Si el workspace no tiene demo18, el test falla con el motivo real.
            Err(e) => panic!("load(\"demo18\") falló: {e}"),
        };
        assert_eq!(p.name, "demo18");
        assert_eq!(p.package, "demo18");
        assert_eq!(p.lib_target.as_deref(), Some("demo18"));
        assert!(p.lib_is_cdylib);
        assert!(p.cargo_manifest.ends_with("demo18/Cargo.toml"));
        assert_eq!(p.lib_name, "demo18");
        assert_eq!(p.application_id, "com.thinkly.uidemo18");
        assert_eq!(p.activity, "android.app.NativeActivity");
        assert_eq!(p.abi, "arm64-v8a");
        let so = p.so_path.display().to_string();
        assert!(
            p.so_path
                .ends_with("android/app/src/main/jniLibs/arm64-v8a/libdemo18.so"),
            "so_path: {so}"
        );
        // launch_component devuelve SOLO la clase de activity resuelta.
        assert_eq!(p.launch_component(), "android.app.NativeActivity");
    }

    /// Las rutas (absolutas o relativas) se aceptan aunque el directorio
    /// contenga espacios y su nombre no coincida con ningún paquete.
    #[test]
    fn ruta_externa_con_espacios_se_resuelve() {
        let tmp = std::env::temp_dir().join("uidectl test ruta externa");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("crear crate temporal");
        std::fs::write(tmp.join("Cargo.toml"), "[package]\nname = \"otro\"\n")
            .expect("escribir Cargo.toml");

        let resolved = resolve_crate_dir(tmp.to_str().expect("ruta UTF-8"))
            .expect("resolver ruta con espacios");
        assert_eq!(
            resolved,
            crate::paths::canonicalize(&tmp).expect("canonicalizar temp")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `load_crate` resuelve un crate externo cuyo directorio contiene
    /// espacios y cuyo paquete/targets NO coinciden con el nombre del
    /// directorio. Solo usa `cargo metadata` (sin SDK ni compilación).
    #[test]
    fn load_crate_externo_paquete_distinto_y_espacios() {
        let tmp = std::env::temp_dir().join("uidectl test external crate");
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        std::fs::create_dir_all(&src).expect("crear crate externo");
        std::fs::write(
            tmp.join("Cargo.toml"),
            "[package]\n\
             name = \"external-pkg\"\n\
             version = \"0.1.0\"\n\
             edition = \"2021\"\n\
             \n\
             [lib]\n\
             crate-type = [\"cdylib\", \"rlib\"]\n\
             \n\
             [[bin]]\n\
             name = \"external-bin\"\n\
             path = \"src/main.rs\"\n",
        )
        .expect("escribir Cargo.toml externo");
        std::fs::write(src.join("lib.rs"), "").expect("escribir lib.rs");
        std::fs::write(src.join("main.rs"), "fn main() {}\n").expect("escribir main.rs");

        let krate =
            load_crate(tmp.to_str().expect("ruta UTF-8")).expect("cargar crate externo por ruta");
        assert_eq!(krate.package, "external-pkg");
        assert_eq!(krate.lib_target.as_deref(), Some("external_pkg"));
        assert!(krate.lib_is_cdylib);
        assert_eq!(krate.bins, vec!["external-bin".to_string()]);
        assert_eq!(
            krate.dir,
            crate::paths::canonicalize(&tmp).expect("canonicalizar")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Un crate desktop sin `android/` es válido para `load_crate`/install -mac,
    /// pero `load` (Android) debe dar un error honesto que sugiere install -mac.
    #[test]
    fn desktop_sin_android_no_requiere_scaffold() {
        let tmp = std::env::temp_dir().join("uidectl-test-desktop-sin-android");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("crear crate temporal");

        let krate = CrateProject {
            name: "desktop".to_string(),
            package: "desktop-pkg".to_string(),
            dir: tmp.clone(),
            cargo_manifest: tmp.join("Cargo.toml"),
            lib_target: None,
            lib_is_cdylib: false,
            bins: vec!["desktop-pkg".to_string()],
        };
        let err = match load_android_scaffold(krate) {
            Ok(_) => panic!("un crate sin android no debe cargar como DemoProject"),
            Err(err) => err,
        };
        assert!(err.contains("scaffold Android"), "mensaje: {err}");
        assert!(
            err.contains("install -mac"),
            "debe sugerir install -mac: {err}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Escribe un scaffold Android mínimo en `tmp` (solo lo que valida la
    /// capa de fuentes; el parsing se prueba aparte con snippets).
    fn escribir_scaffold(tmp: &Path) {
        let main = tmp.join("android/app/src/main");
        std::fs::create_dir_all(&main).expect("crear scaffold temporal");
        std::fs::write(tmp.join("android/app/build.gradle.kts"), "android {\n}\n")
            .expect("escribir build.gradle.kts");
        std::fs::write(main.join("AndroidManifest.xml"), "<manifest/>\n")
            .expect("escribir AndroidManifest.xml");
    }

    /// La validación de scaffold NO exige el `.so` (build limpio); el
    /// artefacto se valida después de compilar.
    #[test]
    fn validate_scaffold_sin_so_y_artefacto_despues_de_compilar() {
        let tmp = std::env::temp_dir().join("uidectl-test-validate-artefactos");
        let _ = std::fs::remove_dir_all(&tmp);
        escribir_scaffold(&tmp);
        let abi_dir = tmp.join("android/app/src/main/jniLibs/arm64-v8a");
        std::fs::create_dir_all(&abi_dir).expect("crear jniLibs temporal");

        let project = DemoProject {
            name: "demo_otro".to_string(),
            package: "demo_otro".to_string(),
            cargo_manifest: tmp.join("Cargo.toml"),
            lib_target: Some("demo_otro".to_string()),
            lib_is_cdylib: true,
            dir: tmp.clone(),
            lib_name: "demo_otro".to_string(),
            application_id: "com.thinkly.uidemo_otro".to_string(),
            activity: "android.app.NativeActivity".to_string(),
            abi: "arm64-v8a".to_string(),
            so_path: abi_dir.join("libdemo_otro.so"),
            manifest: tmp.join("android/app/src/main/AndroidManifest.xml"),
        };

        assert!(project.validate_scaffold().is_ok());
        let err = project.validate_artifacts().unwrap_err();
        assert!(err.contains("falta el .so"), "mensaje: {err}");

        std::fs::write(&project.so_path, b"stub").expect("escribir stub .so");
        assert!(project.validate_artifacts().is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `lib_name` se compara contra el target cdylib de Cargo, no contra el
    /// nombre del directorio ni contra el paquete.
    #[test]
    fn validate_scaffold_falla_si_lib_name_distinto_del_target() {
        let tmp = std::env::temp_dir().join("uidectl-test-validate-libname");
        let _ = std::fs::remove_dir_all(&tmp);
        escribir_scaffold(&tmp);

        let project = DemoProject {
            name: "carpeta-rara".to_string(),
            package: "demo_otro".to_string(),
            cargo_manifest: tmp.join("Cargo.toml"),
            lib_target: Some("demo_otro".to_string()),
            lib_is_cdylib: true,
            dir: tmp.clone(),
            lib_name: "demo9".to_string(), // ≠ target Cargo
            application_id: "com.thinkly.uidemo_otro".to_string(),
            activity: "android.app.NativeActivity".to_string(),
            abi: "arm64-v8a".to_string(),
            so_path: tmp.join("so.so"),
            manifest: tmp.join("android/app/src/main/AndroidManifest.xml"),
        };
        let err = project.validate_scaffold().unwrap_err();
        assert!(err.contains("no coincide"), "mensaje: {err}");
        assert!(
            err.contains("demo_otro"),
            "debe nombrar el target Cargo: {err}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `apk_path` respeta la convención de AGP.
    #[test]
    fn apk_path_por_build_type() {
        let p = DemoProject {
            name: "demo9".to_string(),
            package: "demo9".to_string(),
            cargo_manifest: PathBuf::from("/w/demo9/Cargo.toml"),
            lib_target: Some("demo9".to_string()),
            lib_is_cdylib: true,
            dir: PathBuf::from("/w/demo9"),
            lib_name: "demo9".to_string(),
            application_id: "com.thinkly.uidemo9".to_string(),
            activity: "android.app.NativeActivity".to_string(),
            abi: "arm64-v8a".to_string(),
            so_path: PathBuf::from("/w/demo9/so.so"),
            manifest: PathBuf::from("/w/demo9/m.xml"),
        };
        assert_eq!(
            p.apk_path("debug"),
            PathBuf::from("/w/demo9/android/app/build/outputs/apk/debug/app-debug.apk")
        );
        assert_eq!(
            p.apk_path("release"),
            PathBuf::from("/w/demo9/android/app/build/outputs/apk/release/app-release.apk")
        );
    }
}
