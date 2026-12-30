//! Generación de proyectos independientes para `uidectl new`.
//!
//! El comando crea un crate Cargo AUTÓNOMO (con `[workspace]` propio) y un
//! scaffold Android con las clases Java del motor (`hasCode=true`,
//! `ActionModeNativeActivity`, source set Java) listo para
//! `uidectl build/install`.
//! Las plantillas textuales viven en `tools/uidectl/templates/` y se embeben
//! con `include_str!`/`include_bytes!`: el binario de la CLI es autocontenido
//! y no lee los demos en runtime.
//!
//! Reglas de la frontera:
//!
//! - El destino debe no existir o ser un directorio vacío; nunca se
//!   sobrescribe contenido ni se sigue un symlink final.
//! - `name`, `app-id`, `lib_name` y los valores interpolados se validan antes
//!   de formatear plantillas (TOML/XML/Gradle/Rust se escapan igualmente).
//! - `engine`/`ui` se resuelven y validan (`[package] name`) con lectura
//!   mínima, SIN ejecutar Cargo. Se escriben relativas si comparten carpeta con
//!   el proyecto y absolutas si no ([`scaffold::portable_path`]).
//! - [`init`] usa la carpeta actual: conserva `README.md` y `.gitignore`
//!   propios y, ante cualquier otro choque, no escribe nada.
//! - No se escribe nada hasta tener todas las validaciones y plantillas
//!   listas. Ante un fallo de escritura se intenta limpiar solo lo propio
//!   verificando identidad de filesystem; si hay duda, se deja parcial y se
//!   reporta la ruta en el error, sin forzar ni tocar contenido ajeno.
//! - La comprobación de symlinks es por `lstat` y `create_new`; la carrera
//!   TOCTOU residual con padres modificables por terceros no se cierra con
//!   `std` sin `unsafe` ni dependencias (`openat`/`O_NOFOLLOW`).

use std::fs;
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};

use crate::project;
use crate::scaffold;

/// Crate de la biblioteca que provee el motor.
const ENGINE_CRATE: &str = "engine";
/// Crate de la biblioteca que provee los componentes.
const UI_CRATE: &str = "ui";
/// ABI obligatoria del scaffold (igual que los demos existentes).
const ABI: &str = "arm64-v8a";

// Plantillas textuales propias (relativas a este archivo).
const CARGO_TOML_TMPL: &str = include_str!("../templates/Cargo.toml.tmpl");
const MAIN_RS_TMPL: &str = include_str!("../templates/src/main.rs.tmpl");
const LIB_RS_TMPL: &str = include_str!("../templates/src/lib.rs.tmpl");
const UI_RS_TMPL: &str = include_str!("../templates/src/ui.rs.tmpl");
const README_TMPL: &str = include_str!("../templates/README.md.tmpl");
const GITIGNORE_TMPL: &str = include_str!("../templates/gitignore.tmpl");
const SETTINGS_GRADLE_TMPL: &str = include_str!("../templates/android/settings.gradle.kts.tmpl");
const BUILD_GRADLE_TMPL: &str = include_str!("../templates/android/build.gradle.kts.tmpl");
const GRADLE_PROPERTIES_TMPL: &str = include_str!("../templates/android/gradle.properties.tmpl");
const APP_GRADLE_TMPL: &str = include_str!("../templates/android/app/build.gradle.kts.tmpl");
const MANIFEST_TMPL: &str =
    include_str!("../templates/android/app/src/main/AndroidManifest.xml.tmpl");
const DEBUG_MANIFEST_TMPL: &str =
    include_str!("../templates/android/app/src/debug/AndroidManifest.xml.tmpl");
const THEME_BASE_TMPL: &str =
    include_str!("../templates/android/app/src/main/res/values/themes.xml.tmpl");
const THEME_V28_TMPL: &str =
    include_str!("../templates/android/app/src/main/res/values-v28/themes.xml.tmpl");
const THEME_V30_TMPL: &str =
    include_str!("../templates/android/app/src/main/res/values-v30/themes.xml.tmpl");

// Wrapper Gradle versionado dentro de las plantillas de uidectl.
// Se embebe en compile-time para que la generación no dependa de los demos en
// runtime (demo9 fue eliminada; estos archivos son sus copias idénticas).
const GRADLEW: &str = include_str!("../templates/android/gradle-wrapper/gradlew");
const GRADLEW_BAT: &str = include_str!("../templates/android/gradle-wrapper/gradlew.bat");
const GRADLE_WRAPPER_PROPERTIES: &str =
    include_str!("../templates/android/gradle-wrapper/gradle/wrapper/gradle-wrapper.properties");
const GRADLE_WRAPPER_JAR: &[u8] =
    include_bytes!("../templates/android/gradle-wrapper/gradle/wrapper/gradle-wrapper.jar");

/// Entrada ya parseada de `uidectl new` (todos los valores opcionales salvo
/// la ruta destino).
pub struct NewOptions {
    /// Directorio destino, relativo al CWD o absoluto.
    pub path: String,
    /// `--name <paquete>`; default: basename del destino.
    pub name: Option<String>,
    /// `--app-id <id>`; default: `com.uidemo.<slug>` derivado del nombre.
    pub app_id: Option<String>,
    /// `--engine <ruta>`; default: crate del checkout compile-time.
    pub engine: Option<String>,
    /// `--ui <ruta>`; default: crate del checkout compile-time.
    pub ui: Option<String>,
}

/// Proyecto generado con éxito (datos para el resumen de la CLI).
#[derive(Debug)]
pub struct CreatedProject {
    /// Directorio absoluto del proyecto.
    pub dir: PathBuf,
    /// Ruta absoluta de su `Cargo.toml`.
    pub cargo_manifest: PathBuf,
    /// Ruta absoluta del motor usado.
    pub engine: PathBuf,
    /// Archivos que ya existían y se conservaron (solo [`init`]).
    pub kept: Vec<&'static str>,
    /// Nombre del paquete Cargo.
    pub name: String,
    /// applicationId Android.
    pub app_id: String,
    /// Nombre del cdylib (`android.app.lib_name`).
    pub lib_name: String,
}

/// Archivo a escribir, con su ruta relativa al destino y si debe ser
/// ejecutable en Unix.
struct PlannedFile {
    relative: &'static str,
    bytes: Vec<u8>,
    executable: bool,
}

/// Valores UTF-8 ya validados que se interpolan en las plantillas.
struct TemplateVars<'a> {
    name: &'a str,
    lib_name: &'a str,
    app_id: &'a str,
    engine_path: &'a str,
    ui_path: &'a str,
    /// Ruta a `engine/android/java` para el source set Java de Gradle.
    engine_java_path: &'a str,
}

/// Identidad de filesystem para no borrar un nodo que ya no es el nuestro.
#[cfg(any(unix, windows))]
type FileId = (u64, u64);
#[cfg(not(any(unix, windows)))]
type FileId = ();

/// Nodo propio creado por esta operación, con su identidad observada.
struct CreatedNode {
    path: PathBuf,
    id: Option<FileId>,
}

/// Estado de un componente que debe ser directorio real.
enum DirState {
    /// Existe y es un directorio real (no symlink).
    Dir,
    /// No existe.
    Missing,
}

/// Archivos que [`init`] conserva si ya existen: no afectan a la compilación.
const KEEP_ON_INIT: &[&str] = &["README.md", ".gitignore"];

/// Carpetas que [`init`] exige vacías o inexistentes: Cargo y Gradle compilan
/// lo que encuentren dentro.
const EMPTY_ON_INIT: &[&str] = &["src", "android"];

/// Valida todo y genera el proyecto en el destino indicado.
pub fn create(opts: &NewOptions) -> Result<CreatedProject, String> {
    let dir = resolve_destination(&opts.path)?;
    generate(dir, opts, false)
}

/// Genera el proyecto en la carpeta existente `opts.path` sin tocar lo que ya
/// contiene.
pub fn init(opts: &NewOptions) -> Result<CreatedProject, String> {
    let dir = crate::paths::canonicalize(&opts.path)
        .map_err(|e| format!("no se pudo abrir la carpeta '{}': {e}", opts.path))?;
    let home = crate::env::home().and_then(|home| crate::paths::canonicalize(home).ok());
    if dir.parent().is_none() || home.as_deref() == Some(dir.as_path()) {
        return Err(format!(
            "'{}' no es una carpeta de proyecto. Creá una y ejecutá `nui init` adentro, o usá \
             `nui new mi-app`.",
            dir.display()
        ));
    }
    if dir.join(".nui/scaffold.toml").is_file() && dir.join("Cargo.toml").is_file() {
        return Err("esta carpeta ya es una aplicación NUI. Para abrirla: `nui dev`.".to_string());
    }
    generate(dir, opts, true)
}

/// Choques entre `files` y el contenido previo de `dir`. No escribe.
///
/// Usa `symlink_metadata`: un enlace simbólico cuenta como contenido previo,
/// aunque esté roto.
fn init_conflicts(dir: &Path, files: &[PlannedFile]) -> Vec<String> {
    let mut conflicts: Vec<String> = EMPTY_ON_INIT
        .iter()
        .filter(|name| match fs::symlink_metadata(dir.join(name)) {
            Ok(meta) if meta.is_dir() => {
                fs::read_dir(dir.join(name)).is_ok_and(|mut entries| entries.next().is_some())
            }
            Ok(_) => true,
            Err(_) => false,
        })
        .map(|name| format!("{name}/ ya tiene contenido"))
        .collect();
    for file in files {
        if EMPTY_ON_INIT
            .iter()
            .any(|name| Path::new(file.relative).starts_with(name))
        {
            continue;
        }
        if fs::symlink_metadata(dir.join(file.relative)).is_ok() {
            conflicts.push(format!("{} ya existe", file.relative));
        }
    }
    conflicts
}

/// Valida nombre, identificador y motor, y escribe los archivos.
fn generate(dir: PathBuf, opts: &NewOptions, in_place: bool) -> Result<CreatedProject, String> {
    let (name, lib_name) = resolve_name(&dir, opts.name.as_deref())?;
    // MSVC genera el mismo .pdb para mi-app.exe y mi_app.dll. Mantener
    // el nombre del paquete, del ejecutable y el applicationId originales.
    #[cfg(windows)]
    let lib_name = format!("{lib_name}_lib");
    let app_id = match opts.app_id.as_deref() {
        Some(id) => {
            validate_app_id(id)?;
            id.to_string()
        }
        None => {
            let id = default_app_id(&name);
            validate_app_id(&id).map_err(|e| {
                format!(
                    "no se pudo derivar un --app-id válido desde '{name}': {e}\n\
                     Indicá --app-id <id>."
                )
            })?;
            id
        }
    };
    let engine = resolve_dependency("--engine", opts.engine.as_deref(), ENGINE_CRATE)?;
    let ui = resolve_dependency("--ui", opts.ui.as_deref(), UI_CRATE)?;

    // El scaffold con classes.dex compila las clases Java del motor desde el
    // checkout de `engine`. Se valida ANTES de escribir nada.
    let engine_java = engine.join(scaffold::ENGINE_JAVA_SUBDIR);
    let action_mode = engine_java.join(scaffold::ENGINE_ACTION_MODE_JAVA);
    if !action_mode.is_file() {
        return Err(format!(
            "el crate engine '{}' no contiene {}; el scaffold Android con \
             hasCode=true no podría compilar las clases Java del motor. \
             Indicá --engine <ruta> apuntando a un checkout que incluya \
             engine/android/java.",
            engine.display(),
            action_mode.display()
        ));
    }

    let engine_link = scaffold::portable_path(&engine, &dir);
    let ui_link = scaffold::portable_path(&ui, &dir);
    let engine_java_path = scaffold::portable_path(&engine_java, &dir.join("android"));

    // Las rutas que se interpolan en Cargo y Gradle deben ser UTF-8:
    // `display()` es lossy y no sirve para un manifiesto.
    utf8_path(&dir, "el destino")?;
    let mut files = {
        let vars = TemplateVars {
            name: &name,
            lib_name: &lib_name,
            app_id: &app_id,
            engine_path: utf8_path(&engine_link, "--engine")?,
            ui_path: utf8_path(&ui_link, "--ui")?,
            engine_java_path: utf8_path(&engine_java_path, "engine/android/java")?,
        };
        // Todas las validaciones pasaron: recién ahora se arman las
        // plantillas en memoria. Ningún archivo se escribe antes de este punto.
        plan_files(&vars)?
    };
    if let Some(lock) = engine_lockfile(&engine) {
        files.push(PlannedFile {
            relative: "Cargo.lock",
            bytes: lock.into_bytes(),
            executable: false,
        });
    }
    let mut kept = Vec::new();
    if in_place {
        files.retain(|file| {
            let keep = KEEP_ON_INIT.contains(&file.relative)
                && fs::symlink_metadata(dir.join(file.relative)).is_ok();
            if keep {
                kept.push(file.relative);
            }
            !keep
        });
        let conflicts = init_conflicts(&dir, &files);
        if !conflicts.is_empty() {
            return Err(format!(
                "no se puede crear la aplicación acá sin pisar archivos tuyos:\n  - {}\n\
                 No se escribió nada. Movelos, o creá la app en otra carpeta con \
                 `nui new mi-app`.",
                conflicts.join("\n  - ")
            ));
        }
    }
    write_files(&dir, &files)?;
    Ok(CreatedProject {
        cargo_manifest: dir.join("Cargo.toml"),
        dir,
        engine,
        kept,
        name,
        app_id,
        lib_name,
    })
}

/// `Cargo.lock` inicial con las versiones que el motor ya tiene probadas.
///
/// Sin él la primera compilación resuelve versiones nuevas: necesita Internet y
/// puede elegir una que el motor no probó. Se copian solo los paquetes de
/// registro; Cargo agrega los locales y descarta los que la app no usa. Si el
/// motor no trae un `Cargo.lock` reconocible, la app se genera sin él.
fn engine_lockfile(engine: &Path) -> Option<String> {
    // En Windows, Git suele dejar el archivo con CRLF.
    let text = fs::read_to_string(engine.parent()?.join("Cargo.lock"))
        .ok()?
        .replace("\r\n", "\n");
    let mut blocks = text.split("[[package]]\n");
    let header = blocks.next()?;
    if !header.lines().any(|line| line.trim() == "version = 4") {
        return None;
    }
    let packages: Vec<&str> = blocks
        .filter(|block| block.contains("\nsource = \"registry+"))
        .collect();
    if packages.is_empty() {
        return None;
    }
    let mut out = header.to_string();
    for package in packages {
        out.push_str("[[package]]\n");
        out.push_str(package);
    }
    Some(out)
}

/// Resuelve el destino a una ruta absoluta sin seguir un symlink final y
/// exige inexistente o directorio vacío.
fn resolve_destination(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("la ruta destino de `new` no puede estar vacía.".to_string());
    }
    let requested = Path::new(raw);
    let Some(file_name) = requested.file_name() else {
        // `.`, `..` o `/`: solo vale un directorio existente y vacío.
        return resolve_existing_destination(raw, requested);
    };
    if cfg!(windows)
        && let Some(name) = file_name.to_str()
        && crate::paths::is_windows_reserved(name)
    {
        return Err(format!(
            "'{name}' es un nombre reservado de Windows y no sirve para una carpeta. \
             Elegí otro, por ejemplo `nui new app-{}`.",
            name.to_lowercase()
        ));
    }
    let parent = requested
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = crate::paths::canonicalize(parent).map_err(|e| {
        format!(
            "no se pudo resolver el directorio padre de '{raw}': {e}\n\
             El destino debe estar dentro de una carpeta existente."
        )
    })?;
    let dir = parent.join(file_name);

    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "el destino '{}' es un symlink; `new` no escribe a través de \
             symlinks. Indicá un directorio real.",
            dir.display()
        )),
        Ok(meta) if meta.is_dir() => {
            ensure_empty_destination(&dir)?;
            Ok(dir)
        }
        Ok(_) => Err(format!(
            "el destino '{}' ya existe y es un archivo; `new` necesita una \
             carpeta nueva o vacía.",
            dir.display()
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(dir),
        Err(e) => Err(format!(
            "no se pudo comprobar el destino '{}': {e}",
            dir.display()
        )),
    }
}

/// Resuelve `.`, `..` o `/` como destino: solo se acepta un directorio
/// existente (no symlink final) y vacío.
fn resolve_existing_destination(raw: &str, requested: &Path) -> Result<PathBuf, String> {
    match fs::symlink_metadata(requested) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "el destino '{}' es un symlink; `new` no escribe a través de \
             symlinks. Indicá un directorio real.",
            requested.display()
        )),
        Ok(meta) if meta.is_dir() => {
            let dir = crate::paths::canonicalize(requested)
                .map_err(|e| format!("no se pudo resolver el destino '{raw}': {e}"))?;
            ensure_empty_destination(&dir)?;
            Ok(dir)
        }
        _ => Err(format!(
            "la ruta destino '{raw}' no nombra un directorio existente; \
             ejecutá `nui new mi-app` en la carpeta deseada."
        )),
    }
}

/// Exige que `dir` exista, sea directorio y esté vacío (sin entradas).
fn ensure_empty_destination(dir: &Path) -> Result<(), String> {
    let mut entries = fs::read_dir(dir)
        .map_err(|e| format!("no se pudo leer el destino '{}': {e}", dir.display()))?;
    if entries.next().is_some() {
        Err(format!(
            "el destino '{}' ya existe y no está vacío; `new` nunca \
             sobrescribe contenido. Elegí una carpeta nueva o vacía.",
            dir.display()
        ))
    } else {
        Ok(())
    }
}

/// Exige que la ruta sea UTF-8 antes de escribirla en Cargo/README/comandos.
fn utf8_path<'a>(path: &'a Path, label: &str) -> Result<&'a str, String> {
    path.to_str().ok_or_else(|| {
        format!(
            "{label}: la ruta '{}' contiene bytes que no son UTF-8. Cargo, \
             Gradle y los comandos necesitan rutas UTF-8; elegí otra ruta.",
            path.display()
        )
    })
}

/// Nombre de paquete explícito o basename del destino + `lib_name` derivado.
fn resolve_name(dir: &Path, explicit: Option<&str>) -> Result<(String, String), String> {
    let name = match explicit {
        Some(name) => {
            validate_package_name(name)?;
            name.to_string()
        }
        None => {
            let base = dir.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
                "no se pudo derivar el nombre del paquete desde el destino; \
                     indicá --name <paquete>."
                    .to_string()
            })?;
            validate_package_name(base).map_err(|e| {
                format!(
                    "'{base}' no sirve como nombre de paquete: {e}\n\
                     La carpeta puede llamarse así, pero el paquete necesita otro nombre: \
                     agregá `--name {}`.",
                    suggested_name(base)
                )
            })?;
            base.to_string()
        }
    };
    let lib_name = name.replace('-', "_");
    Ok((name, lib_name))
}

/// Nombre de paquete válido parecido a `name`, para sugerirlo en el error.
fn suggested_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.to_lowercase().chars() {
        let plain = match ch {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            ch if ch.is_ascii_alphanumeric() || ch == '_' => ch,
            _ => '-',
        };
        if plain != '-' || !(out.is_empty() || out.ends_with('-')) {
            out.push(plain);
        }
    }
    let out = out.trim_matches('-').to_string();
    if validate_package_name(&out).is_ok() {
        return out;
    }
    let prefixed = format!("app-{out}");
    match validate_package_name(&prefixed) {
        Ok(()) if !out.is_empty() => prefixed,
        _ => "mi-app".to_string(),
    }
}

/// Validación conservadora de un nombre de paquete Cargo y del target de
/// librería derivado (identificador Rust válido).
fn validate_package_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("el nombre del paquete está vacío".to_string());
    }
    if cfg!(windows) && crate::paths::is_windows_reserved(name) {
        return Err(format!("'{name}' es un nombre reservado de Windows"));
    }
    let mut chars = name.chars();
    let first = chars.next().ok_or_else(|| "nombre vacío".to_string())?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(format!(
            "'{name}' debe empezar con letra ASCII o '_' (no dígito, '-' ni \
             otro carácter)"
        ));
    }
    if let Some(ch) = name
        .chars()
        .find(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')))
    {
        return Err(format!(
            "'{name}' contiene {ch:?}; para Cargo solo se permiten ASCII \
             alfanumérico, '_' y '-'"
        ));
    }
    if name.chars().all(|ch| ch == '_') {
        return Err(format!("'{name}' no puede ser solo guiones bajos"));
    }
    let lib_name = name.replace('-', "_");
    if RUST_KEYWORDS.contains(&name) || RUST_KEYWORDS.contains(&lib_name.as_str()) {
        return Err(format!(
            "'{name}' es una palabra reservada de Rust (o su target de \
             librería '{lib_name}' lo es)"
        ));
    }
    if let Some(motivo) = reserved_dependency_name(&lib_name) {
        return Err(format!(
            "'{name}' genera el target de librería '{lib_name}', {motivo}.\n\
             Elegí otro nombre con --name (p. ej. --name mi-app)."
        ));
    }
    Ok(())
}

/// Nombres de dependencias de la plantilla que no pueden ser el `lib_name`
/// del proyecto generado. `winit` se mantiene reservado por compatibilidad con
/// los proyectos anteriores, cuya plantilla lo declaraba para Android.
fn reserved_dependency_name(lib_name: &str) -> Option<&'static str> {
    match lib_name {
        "engine" => Some("reservado porque la plantilla declara la dependencia path `engine`"),
        "ui" => Some("reservado porque la plantilla declara la dependencia path `ui`"),
        "winit" => Some(
            "reservado por compatibilidad: las plantillas anteriores declaraban \
             la dependencia `winit` en Android",
        ),
        _ => None,
    }
}

/// applicationId por defecto: `com.uidemo.<slug>` con slug Java válido.
fn default_app_id(name: &str) -> String {
    let mut slug: String = name
        .chars()
        .map(|ch| match ch {
            '-' => '_',
            other => other.to_ascii_lowercase(),
        })
        .collect();
    let first_ok = slug
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic());
    if !first_ok || JAVA_KEYWORDS.contains(&slug.as_str()) {
        slug = format!("app_{slug}");
    }
    format!("com.uidemo.{slug}")
}

/// Valida un applicationId Android: al menos dos segmentos, cada uno con
/// inicial alfabética y solo ASCII alfanumérico/'_'. Rechaza keywords Java.
fn validate_app_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("--app-id no puede estar vacío.".to_string());
    }
    if id.len() > 255 {
        return Err("--app-id supera los 255 bytes; usá un identificador más corto.".to_string());
    }
    if !id.is_ascii() {
        return Err("--app-id solo admite ASCII (identificador Android).".to_string());
    }
    let mut segments = 0usize;
    for segment in id.split('.') {
        if segment.is_empty() {
            return Err(format!(
                "--app-id '{id}' tiene un segmento vacío; el formato es \
                 `com.ejemplo.app`."
            ));
        }
        let mut chars = segment.chars();
        let Some(first) = chars.next() else {
            return Err(format!("--app-id '{id}' tiene un segmento vacío."));
        };
        if !first.is_ascii_alphabetic() {
            return Err(format!(
                "el segmento '{segment}' de --app-id debe empezar con una \
                 letra ASCII."
            ));
        }
        if let Some(ch) = segment
            .chars()
            .find(|ch| !(ch.is_ascii_alphanumeric() || *ch == '_'))
        {
            return Err(format!(
                "el segmento '{segment}' de --app-id contiene {ch:?}; solo \
                 se permite ASCII alfanumérico y '_'."
            ));
        }
        if JAVA_KEYWORDS.contains(&segment) {
            return Err(format!(
                "el segmento '{segment}' de --app-id es una palabra reservada \
                 de Java."
            ));
        }
        segments += 1;
    }
    if segments < 2 {
        return Err(format!(
            "--app-id '{id}' necesita al menos dos segmentos separados por \
             '.' (p. ej. com.ejemplo.app)."
        ));
    }
    Ok(())
}

/// Resuelve `--engine`/`--ui` o el crate del checkout compile-time, y valida
/// el `[package] name` sin invocar Cargo.
pub(crate) fn resolve_dependency(
    flag: &str,
    explicit: Option<&str>,
    expected: &str,
) -> Result<PathBuf, String> {
    let dir = match explicit {
        Some(raw) => resolve_dependency_dir(flag, raw)?,
        None => {
            let default = project::workspace_root().join(expected);
            crate::paths::canonicalize(&default).map_err(|e| {
                format!(
                    "no se encontró el crate `{expected}` del checkout en {}: \
                     {e}\nSi moviste la biblioteca, indicá {flag} <ruta>.",
                    default.display()
                )
            })?
        }
    };
    let manifest = dir.join("Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .map_err(|e| format!("{flag}: no se pudo leer {}: {e}", manifest.display()))?;
    let package = parse_package_name(&text).ok_or_else(|| {
        format!(
            "{flag}: {} no declara `[package] name = \"...\"` de forma \
             legible.",
            manifest.display()
        )
    })?;
    if package != expected {
        return Err(format!(
            "{flag} apunta a '{}' (paquete '{package}'); se esperaba un crate \
             '{expected}'.",
            dir.display()
        ));
    }
    Ok(dir)
}

/// Acepta un directorio de crate o la ruta a su `Cargo.toml`.
fn resolve_dependency_dir(flag: &str, raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err(format!("{flag} no acepta una ruta vacía."));
    }
    let requested = Path::new(raw);
    let canonical = crate::paths::canonicalize(requested).map_err(|e| {
        format!(
            "{flag}: no se pudo resolver la ruta '{}': {e}",
            requested.display()
        )
    })?;
    if canonical.is_dir() {
        return Ok(canonical);
    }
    if canonical.file_name().and_then(|n| n.to_str()) == Some("Cargo.toml") {
        return canonical.parent().map(Path::to_path_buf).ok_or_else(|| {
            format!(
                "{flag}: '{}' no tiene un directorio padre",
                canonical.display()
            )
        });
    }
    Err(format!(
        "{flag} espera un directorio de crate o su Cargo.toml, no '{}'.",
        canonical.display()
    ))
}

/// Lectura mínima de `[package] name` en un Cargo.toml (sin parser TOML ni
/// subprocess). Los crates engine/ui del repo declaran el nombre explícito.
fn parse_package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for raw_line in manifest.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "name" {
            continue;
        }
        let value = value.trim();
        let (quote, rest) = if let Some(rest) = value.strip_prefix('"') {
            ('"', rest)
        } else {
            ('\'', value.strip_prefix('\'')?)
        };
        let end = rest.find(quote)?;
        return Some(rest[..end].to_string());
    }
    None
}

/// Arma todos los archivos en memoria (ninguno se escribe todavía).
fn plan_files(vars: &TemplateVars<'_>) -> Result<Vec<PlannedFile>, String> {
    let render = |template: &str| render_template(template, vars);
    Ok(vec![
        PlannedFile {
            relative: "Cargo.toml",
            bytes: render(CARGO_TOML_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "assets/icon.png",
            bytes: default_icon_png()?,
            executable: false,
        },
        PlannedFile {
            relative: "src/main.rs",
            bytes: render(MAIN_RS_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "src/lib.rs",
            bytes: render(LIB_RS_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "src/ui.rs",
            bytes: render(UI_RS_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: ".gitignore",
            bytes: render(GITIGNORE_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "README.md",
            bytes: render(README_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/settings.gradle.kts",
            bytes: render(SETTINGS_GRADLE_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/build.gradle.kts",
            bytes: render(BUILD_GRADLE_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/gradle.properties",
            bytes: render(GRADLE_PROPERTIES_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/app/build.gradle.kts",
            bytes: render(APP_GRADLE_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/app/src/main/AndroidManifest.xml",
            bytes: render(MANIFEST_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/app/src/debug/AndroidManifest.xml",
            bytes: render(DEBUG_MANIFEST_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/app/src/main/res/values/themes.xml",
            bytes: render(THEME_BASE_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/app/src/main/res/values-v28/themes.xml",
            bytes: render(THEME_V28_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/app/src/main/res/values-v30/themes.xml",
            bytes: render(THEME_V30_TMPL).into_bytes(),
            executable: false,
        },
        PlannedFile {
            relative: "android/gradlew",
            bytes: GRADLEW.as_bytes().to_vec(),
            executable: true,
        },
        PlannedFile {
            relative: "android/gradlew.bat",
            bytes: GRADLEW_BAT.as_bytes().to_vec(),
            executable: false,
        },
        PlannedFile {
            relative: "android/gradle/wrapper/gradle-wrapper.properties",
            bytes: GRADLE_WRAPPER_PROPERTIES.as_bytes().to_vec(),
            executable: false,
        },
        PlannedFile {
            relative: "android/gradle/wrapper/gradle-wrapper.jar",
            bytes: GRADLE_WRAPPER_JAR.to_vec(),
            executable: false,
        },
        PlannedFile {
            relative: ".nui/scaffold.toml",
            bytes: scaffold::marker_contents(&["android"]).into_bytes(),
            executable: false,
        },
    ])
}

/// Dibuja el `assets/icon.png` por defecto con la API de `nui-app-icons`.
///
/// Es un cuadrado redondeado azul con un círculo blanco, de 1024×1024. Se
/// genera en memoria al hacer `nui new`; el usuario puede reemplazar el PNG.
fn default_icon_png() -> Result<Vec<u8>, String> {
    const SIDE: u32 = 1024;
    const BACKGROUND: [u8; 4] = [0x23, 0x50, 0xB4, 0xFF];
    const FOREGROUND: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
    const MARGIN: i64 = 64;
    const RADIUS: i64 = 180;
    const CIRCLE_RADIUS: i64 = 300;

    let side = i64::from(SIDE);
    let center = side / 2;
    let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for index in 0..(SIDE * SIDE) as usize {
        let x = (index as i64) % side;
        let y = (index as i64) / side;
        let inside_rounded = rounded_rect(
            x,
            y,
            MARGIN,
            MARGIN,
            side - MARGIN - 1,
            side - MARGIN - 1,
            RADIUS,
        );
        let dx = x - center;
        let dy = y - center;
        let inside_circle = dx * dx + dy * dy <= CIRCLE_RADIUS * CIRCLE_RADIUS;
        let pixel = if inside_circle {
            FOREGROUND
        } else if inside_rounded {
            BACKGROUND
        } else {
            [0, 0, 0, 0]
        };
        rgba.extend_from_slice(&pixel);
    }

    nui_app_icons::IconImage::from_rgba(SIDE, SIDE, rgba)
        .and_then(|image| image.png_bytes())
        .map_err(|e| format!("no se pudo generar el icono por defecto: {e}"))
}

/// ¿`(x, y)` cae dentro del rectángulo redondeado indicado?
fn rounded_rect(x: i64, y: i64, left: i64, top: i64, right: i64, bottom: i64, radius: i64) -> bool {
    if x < left || x > right || y < top || y > bottom {
        return false;
    }
    let dx = if x < left + radius {
        left + radius - x
    } else if x > right - radius {
        x - (right - radius)
    } else {
        0
    };
    let dy = if y < top + radius {
        top + radius - y
    } else if y > bottom - radius {
        y - (bottom - radius)
    } else {
        0
    };
    dx * dx + dy * dy <= radius * radius
}

/// Sustituye tokens por valores YA escapados según el formato de destino.
fn render_template(template: &str, vars: &TemplateVars<'_>) -> String {
    let replacements = [
        ("{{package_name_toml}}", escape_toml_basic(vars.name)),
        ("{{lib_name_toml}}", escape_toml_basic(vars.lib_name)),
        ("{{engine_path_toml}}", escape_toml_basic(vars.engine_path)),
        ("{{ui_path_toml}}", escape_toml_basic(vars.ui_path)),
        ("{{app_id_gradle}}", escape_gradle_string(vars.app_id)),
        ("{{root_project_gradle}}", escape_gradle_string(vars.name)),
        (
            "{{engine_java_path_kts}}",
            escape_gradle_string(vars.engine_java_path),
        ),
        ("{{abi}}", ABI.to_string()),
        ("{{app_label_xml}}", escape_xml_attr(vars.name)),
        ("{{lib_name_xml}}", escape_xml_attr(vars.lib_name)),
        ("{{title_rust_literal}}", rust_string_literal(vars.name)),
        ("{{crate_ident}}", vars.lib_name.to_string()),
        ("{{name_md}}", vars.name.to_string()),
        ("{{lib_name_md}}", vars.lib_name.to_string()),
        ("{{app_id_md}}", vars.app_id.to_string()),
    ];
    // Sustitución en UNA pasada: los valores insertados nunca se reinterpretan
    // como tokens (una ruta podría contener literalmente `{{...}}`).
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find("}}") else {
            out.push_str(after);
            return out;
        };
        let token = &after[..end + 2];
        let mut replaced = false;
        for (key, value) in &replacements {
            if *key == token {
                out.push_str(value);
                replaced = true;
                break;
            }
        }
        if !replaced {
            out.push_str(token);
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// Escribe las plantillas, creando solo los directorios/archivos necesarios.
///
/// Los componentes se comprueban con `symlink_metadata` antes de crear/escribir
/// y cada archivo se abre con `create_new`. Esto rechaza symlinks intermedios
/// ya presentes o insertados antes de la comprobación. Queda una carrera
/// residual TOCTOU si un tercero con permiso sobre los padres modifica la
/// jerarquía ENTRE la comprobación y la syscall: cerrarla de forma atómica
/// requiere `openat`/`O_NOFOLLOW` o equivalentes, fuera del alcance de std sin
/// `unsafe` ni dependencias nuevas.
fn write_files(dir: &Path, files: &[PlannedFile]) -> Result<(), String> {
    let missing_dirs = missing_directories(dir, files)?;
    let mut created_dirs: Vec<CreatedNode> = Vec::new();
    for current in missing_dirs {
        // Antes de crear un hijo, el padre (y el destino) deben seguir siendo
        // directorios reales. No elimina la carrera residual TOCTOU, pero
        // rechaza symlinks observables insertados antes de este punto.
        if current.as_path() != dir {
            let relative = match current.strip_prefix(dir) {
                Ok(relative) => relative,
                Err(_) => {
                    let msg = format!("ruta interna fuera del destino: '{}'", current.display());
                    return Err(failure_with_cleanup(msg, dir, &[], &created_dirs));
                }
            };
            if let Err(e) = validate_parent_path(dir, relative) {
                let msg = format!(
                    "no se pudo validar el padre de '{}': {e}",
                    current.display()
                );
                return Err(failure_with_cleanup(msg, dir, &[], &created_dirs));
            }
        }
        if let Err(e) = fs::create_dir(&current) {
            // Todavía no se creó nada: no hay restos que explicar.
            if created_dirs.is_empty() {
                let hint = if e.kind() == std::io::ErrorKind::PermissionDenied {
                    "\nNo tenés permiso para escribir ahí. Probá en una carpeta tuya."
                } else {
                    ""
                };
                return Err(format!(
                    "no se pudo crear el directorio '{}': {e}{hint}",
                    current.display()
                ));
            }
            let msg = format!(
                "no se pudo crear el directorio '{}': {e}",
                current.display()
            );
            return Err(failure_with_cleanup(msg, dir, &[], &created_dirs));
        }
        // Recién creado: verificarlo por lstat evita adoptar un symlink que
        // haya reemplazado al directorio inmediatamente.
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => meta,
            Ok(_) => {
                let msg = format!(
                    "el directorio '{}' cambió a un symlink o a otro tipo \
                     durante la generación; se aborta sin borrarlo.",
                    current.display()
                );
                let _previous_cleanup = cleanup(dir, &[], &created_dirs);
                return Err(generation_failure(msg, dir, false));
            }
            Err(e) => {
                let msg = format!(
                    "no se pudo verificar el directorio '{}' recién creado: \
                     {e}",
                    current.display()
                );
                let _previous_cleanup = cleanup(dir, &[], &created_dirs);
                return Err(generation_failure(msg, dir, false));
            }
        };
        created_dirs.push(created_node(&current, &meta));
    }

    let mut created_files: Vec<CreatedNode> = Vec::new();
    for file in files {
        // Ctrl+C a mitad de la escritura: se limpia lo propio y se informa.
        if crate::dev::interrupted() {
            return Err(failure_with_cleanup(
                "creación interrumpida".to_string(),
                dir,
                &created_files,
                &created_dirs,
            ));
        }
        if let Err(e) = validate_file_parent(dir, file.relative) {
            let msg = format!("no se pudo validar el padre de '{}': {e}", file.relative);
            return Err(failure_with_cleanup(
                msg,
                dir,
                &created_files,
                &created_dirs,
            ));
        }
        let path = dir.join(file.relative);
        // `create_new` nunca sigue un symlink final ni sobrescribe.
        let mut handle = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(handle) => handle,
            Err(e) => {
                let msg = format!("no se pudo crear '{}': {e}", path.display());
                return Err(failure_with_cleanup(
                    msg,
                    dir,
                    &created_files,
                    &created_dirs,
                ));
            }
        };
        let meta = match handle.metadata() {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => {
                drop(handle);
                let msg = format!(
                    "el archivo '{}' no es un archivo regular tras crearse; \
                     no se adopta para limpieza.",
                    path.display()
                );
                let _previous_cleanup = cleanup(dir, &created_files, &created_dirs);
                return Err(generation_failure(msg, dir, false));
            }
            Err(e) => {
                drop(handle);
                let msg = format!(
                    "no se pudo verificar el archivo '{}' recién creado: {e}",
                    path.display()
                );
                let _previous_cleanup = cleanup(dir, &created_files, &created_dirs);
                return Err(generation_failure(msg, dir, false));
            }
        };
        created_files.push(created_node(&path, &meta));
        if let Err(e) = handle.write_all(file.bytes.as_slice()) {
            drop(handle);
            let msg = format!("no se pudo escribir '{}': {e}", path.display());
            return Err(failure_with_cleanup(
                msg,
                dir,
                &created_files,
                &created_dirs,
            ));
        }
        let set_mode = if file.executable {
            make_executable_handle(&handle)
        } else {
            Ok(())
        };
        if let Err(e) = set_mode {
            drop(handle);
            let msg = format!(
                "no se pudo marcar como ejecutable '{}': {e}",
                path.display()
            );
            return Err(failure_with_cleanup(
                msg,
                dir,
                &created_files,
                &created_dirs,
            ));
        }
        drop(handle);
    }
    Ok(())
}

/// Directorios inexistentes dentro del destino, de menos a más profundos.
///
/// Usa `symlink_metadata`: un componente que ya es symlink (aunque su target
/// sea un directorio) es un error, nunca se sigue.
fn missing_directories(dir: &Path, files: &[PlannedFile]) -> Result<Vec<PathBuf>, String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    match dir_state(dir)? {
        DirState::Dir => {}
        DirState::Missing => push_missing(dir, &mut dirs),
    }
    for file in files {
        let parent = Path::new(file.relative).parent().unwrap_or(Path::new(""));
        let mut current = dir.to_path_buf();
        for component in parent.components() {
            match component {
                Component::Normal(part) => current.push(part),
                Component::CurDir => continue,
                _ => {
                    return Err(format!(
                        "ruta relativa inválida para el scaffold: '{}'",
                        file.relative
                    ));
                }
            }
            if matches!(dir_state(&current)?, DirState::Missing) {
                push_missing(&current, &mut dirs);
            }
        }
    }
    dirs.sort_by_key(|path| path.components().count());
    Ok(dirs)
}

/// Añade un directorio inexistente sin duplicarlo.
fn push_missing(path: &Path, dirs: &mut Vec<PathBuf>) {
    if !dirs.iter().any(|known| known.as_path() == path) {
        dirs.push(path.to_path_buf());
    }
}

/// Comprueba un componente que debe ser directorio real.
fn dir_state(path: &Path) -> Result<DirState, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "el componente '{}' es un symlink; `new` no escribe a través de \
             symlinks intermedios.",
            path.display()
        )),
        Ok(meta) if meta.is_dir() => Ok(DirState::Dir),
        Ok(_) => Err(format!(
            "el componente '{}' existe y no es un directorio.",
            path.display()
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(DirState::Missing),
        Err(e) => Err(format!(
            "no se pudo comprobar el componente '{}': {e}",
            path.display()
        )),
    }
}

/// Valida todos los componentes padre de una ruta relativa antes de escribir.
fn validate_file_parent(dir: &Path, relative: &str) -> Result<(), String> {
    validate_parent_path(dir, Path::new(relative))
}

/// Valida el destino y cada componente padre de `relative`.
fn validate_parent_path(dir: &Path, relative: &Path) -> Result<(), String> {
    if matches!(dir_state(dir)?, DirState::Missing) {
        return Err(format!(
            "el destino '{}' desapareció antes de operar sobre '{}'.",
            dir.display(),
            relative.display()
        ));
    }
    let parent = relative.parent().unwrap_or(Path::new(""));
    let mut current = dir.to_path_buf();
    for component in parent.components() {
        match component {
            Component::Normal(part) => current.push(part),
            Component::CurDir => continue,
            _ => {
                return Err(format!(
                    "ruta relativa inválida para el scaffold: '{}'",
                    relative.display()
                ));
            }
        }
        if matches!(dir_state(&current)?, DirState::Missing) {
            return Err(format!(
                "el directorio '{}' desapareció o no existe antes de operar \
                 sobre '{}'.",
                current.display(),
                relative.display()
            ));
        }
    }
    Ok(())
}

/// Identidad observada del nodo (dev+ino en Unix; sin identidad portable en
/// otros targets, donde la limpieza es conservadora).
#[cfg(unix)]
fn identity(_path: &Path, meta: &fs::Metadata) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;

    Some((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn identity(path: &Path, _meta: &fs::Metadata) -> Option<FileId> {
    let info = crate::win::file_info(path)?;
    Some((info.volume, info.index))
}
#[cfg(not(any(unix, windows)))]
fn identity(_path: &Path, _meta: &fs::Metadata) -> Option<FileId> {
    None
}

/// Construye el registro de un nodo propio con su identidad.
fn created_node(path: &Path, meta: &fs::Metadata) -> CreatedNode {
    CreatedNode {
        path: path.to_path_buf(),
        id: identity(path, meta),
    }
}

/// Elimina SOLO nodos cuyo path sigue teniendo la identidad registrada.
///
/// Devuelve `false` si algún nodo no pudo limpiarse o su identidad cambió;
/// nunca fuerza, nunca sigue symlinks y nunca usa `remove_dir_all`.
fn cleanup(dir: &Path, files: &[CreatedNode], dirs: &[CreatedNode]) -> bool {
    let mut complete = true;
    for node in files.iter().rev() {
        if !remove_owned_node(dir, node, false) {
            complete = false;
        }
    }
    for node in dirs.iter().rev() {
        if !remove_owned_node(dir, node, true) {
            complete = false;
        }
    }
    complete
}

/// Elimina un nodo solo si padre e identidad siguen siendo los observados.
fn remove_owned_node(dir: &Path, node: &CreatedNode, is_dir: bool) -> bool {
    let Some(expected) = node.id else {
        return false;
    };
    let Ok(relative) = node.path.strip_prefix(dir) else {
        return false;
    };
    // Rechaza symlinks intermedios observables también al limpiar.
    if validate_parent_path(dir, relative).is_err() {
        return false;
    }
    match fs::symlink_metadata(&node.path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || identity(&node.path, &meta) != Some(expected) {
                return false;
            }
            if is_dir {
                meta.is_dir() && fs::remove_dir(&node.path).is_ok()
            } else {
                meta.is_file() && fs::remove_file(&node.path).is_ok()
            }
        }
        // Ya no existe: no hay nada propio que borrar.
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// Mensaje de fallo con el error original, la ruta y el estado de limpieza.
fn generation_failure(original: String, dir: &Path, cleaned: bool) -> String {
    if cleaned {
        format!(
            "{original}\nLa creación no se completó: se borraron los archivos que ya se habían \
             escrito en '{}'.",
            dir.display()
        )
    } else {
        format!(
            "{original}\nLa generación quedó PARCIAL en '{}': no se pudieron \
             limpiar con certeza todos los archivos/dirs propios. Revisá esa \
             ruta y borrá manualmente solo lo que reconozcas.",
            dir.display()
        )
    }
}

/// Limpia los nodos propios y arma el error final sin ocultar fallos.
fn failure_with_cleanup(
    original: String,
    dir: &Path,
    files: &[CreatedNode],
    dirs: &[CreatedNode],
) -> String {
    let cleaned = cleanup(dir, files, dirs);
    generation_failure(original, dir, cleaned)
}

/// Aplica modo ejecutable al HANDLE abierto, sin volver a resolver el path.
fn make_executable_handle(handle: &fs::File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut permissions = handle.metadata()?.permissions();
        permissions.set_mode(0o755);
        handle.set_permissions(permissions)
    }
    #[cfg(not(unix))]
    {
        let _ = handle;
        Ok(())
    }
}

/// Cita un valor para un shell POSIX con comillas simples.
///
/// Es seguro para `$()`, backticks, espacios, comillas dobles y saltos de
/// línea. Una comilla simple se cierra, escapa y reabre (`'\''`). No se debe
/// usar para `cmd.exe` de Windows.
pub(crate) fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Escapa un valor para una cadena básica TOML entre comillas dobles.
pub(crate) fn escape_toml_basic(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{:04X}", ch as u32));
            }
            other => out.push(other),
        }
    }
    out
}

/// Escapa un valor para un atributo XML entre comillas dobles.
fn escape_xml_attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Escapa un valor para una string literal Kotlin/Gradle.
///
/// Delegado en [`scaffold::escape_kotlin_string`] para compartir exactamente
/// las mismas reglas con `nui sync android`.
pub(crate) fn escape_gradle_string(value: &str) -> String {
    scaffold::escape_kotlin_string(value)
}

/// Literal Rust (`"..."`) con escapes, para interpolar el título en `ui.rs`.
fn rust_string_literal(value: &str) -> String {
    format!("{value:?}")
}

/// Palabras reservadas de Rust (edición 2024) que no pueden ser nombre de
/// paquete ni target de librería.
const RUST_KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
    "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where",
    "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final", "macro",
    "override", "priv", "try", "typeof", "unsized", "virtual", "yield", "gen",
];

/// Palabras reservadas de Java que no son identificadores válidos en un
/// segmento de package/applicationId.
const JAVA_KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "void",
    "volatile",
    "while",
    "_",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("uidectl-new-{label}-{}-{n}", std::process::id()))
    }

    fn fake_crate(base: &Path, name: &str) -> PathBuf {
        let dir = base.join(name);
        std::fs::create_dir_all(dir.join("src")).expect("crear crate falso");
        // El scaffold Android con classes.dex exige las clases Java del motor.
        let java = dir.join("android/java/com/thinkly/engine/android");
        std::fs::create_dir_all(&java).expect("crear android/java del crate falso");
        std::fs::write(
            java.join("ActionModeNativeActivity.java"),
            "package com.thinkly.engine.android;\n",
        )
        .expect("clase Java del crate falso");
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
        )
        .expect("escribir Cargo.toml falso");
        std::fs::write(dir.join("src/lib.rs"), "").expect("escribir lib.rs falso");
        crate::paths::canonicalize(&dir).expect("canonicalizar crate falso")
    }

    fn fake_libraries(root: &Path) -> (PathBuf, PathBuf) {
        let _ = std::fs::remove_dir_all(root);
        std::fs::create_dir_all(root).expect("crear raíz temporal");
        (fake_crate(root, "engine"), fake_crate(root, "ui"))
    }

    fn options(
        dest: &Path,
        name: Option<&str>,
        app_id: Option<&str>,
        engine: &Path,
        ui: &Path,
    ) -> NewOptions {
        NewOptions {
            path: dest.display().to_string(),
            name: name.map(str::to_string),
            app_id: app_id.map(str::to_string),
            engine: Some(engine.display().to_string()),
            ui: Some(ui.display().to_string()),
        }
    }

    fn planned(relative: &'static str, content: &str, executable: bool) -> PlannedFile {
        PlannedFile {
            relative,
            bytes: content.as_bytes().to_vec(),
            executable,
        }
    }

    #[test]
    fn genera_proyecto_en_ruta_con_espacios_y_nombre_con_guion() {
        let root = temp_root("proyecto con espacios");
        let (engine, ui) = fake_libraries(&root);
        let dest = root.join("mi app con espacios");

        let created =
            create(&options(&dest, Some("mi-app"), None, &engine, &ui)).expect("generar proyecto");
        assert_eq!(created.name, "mi-app");
        let expected_lib = if cfg!(windows) {
            "mi_app_lib"
        } else {
            "mi_app"
        };
        assert_eq!(created.lib_name, expected_lib);
        assert_eq!(created.app_id, "com.uidemo.mi_app");
        assert_eq!(
            created.dir.file_name().and_then(|n| n.to_str()),
            Some("mi app con espacios")
        );

        for rel in [
            "Cargo.toml",
            "src/main.rs",
            "src/lib.rs",
            "src/ui.rs",
            "README.md",
            "assets/icon.png",
            "android/settings.gradle.kts",
            "android/build.gradle.kts",
            "android/gradle.properties",
            "android/gradlew",
            "android/gradlew.bat",
            "android/gradle/wrapper/gradle-wrapper.properties",
            "android/gradle/wrapper/gradle-wrapper.jar",
            "android/app/build.gradle.kts",
            "android/app/src/main/AndroidManifest.xml",
            "android/app/src/debug/AndroidManifest.xml",
            "android/app/src/main/res/values/themes.xml",
            "android/app/src/main/res/values-v28/themes.xml",
            "android/app/src/main/res/values-v30/themes.xml",
        ] {
            assert!(created.dir.join(rel).is_file(), "falta {rel}");
        }

        let cargo = std::fs::read_to_string(created.dir.join("Cargo.toml"))
            .expect("leer Cargo.toml generado");
        assert!(cargo.contains("[workspace]"), "Cargo.toml: {cargo}");
        assert!(cargo.contains("resolver = \"3\""), "Cargo.toml: {cargo}");
        assert!(cargo.contains("[profile.release]"), "Cargo.toml: {cargo}");
        assert!(cargo.contains("strip = \"symbols\""), "Cargo.toml: {cargo}");
        assert!(cargo.contains("edition = \"2024\""), "Cargo.toml: {cargo}");
        assert!(
            cargo.contains("crate-type = [\"cdylib\", \"rlib\"]"),
            "Cargo.toml: {cargo}"
        );
        assert!(cargo.contains("name = \"mi-app\""), "Cargo.toml: {cargo}");
        assert!(
            cargo.contains(&format!("name = \"{expected_lib}\"")),
            "Cargo.toml: {cargo}"
        );
        assert!(
            cargo.contains("[package.metadata.nui.icon]"),
            "Cargo.toml: {cargo}"
        );
        assert!(
            cargo.contains("source = \"assets/icon.png\""),
            "Cargo.toml: {cargo}"
        );
        assert!(
            cargo.contains("[package.metadata.nui.signing]")
                && cargo.contains("NUI_KEYSTORE_PASSWORD")
                && cargo.contains("NUI_KEY_PASSWORD"),
            "Cargo.toml debe documentar metadata de firma sin contraseñas: {cargo}"
        );
        assert!(
            !cargo.contains("store_password =") && !cargo.contains("key_password ="),
            "Cargo.toml no debe almacenar contraseñas de firma: {cargo}"
        );
        let generated_readme =
            std::fs::read_to_string(created.dir.join("README.md")).expect("leer README generado");
        assert!(
            generated_readme.contains("bundleRelease")
                && generated_readme.contains("NUI_KEYSTORE_PASSWORD"),
            "README generado debe explicar publicación Android: {generated_readme}"
        );
        // Rutas relativas: la carpeta que contiene app y motor se puede mover.
        for (name, library) in [("engine", &engine), ("ui", &ui)] {
            assert!(
                cargo.contains(&format!("{name} = {{ path = \"../{name}\" }}")),
                "Cargo.toml: {cargo}"
            );
            assert_eq!(
                crate::paths::canonicalize(created.dir.join("..").join(name))
                    .expect("ruta relativa"),
                crate::paths::canonicalize(library).expect("biblioteca"),
            );
        }

        // El parser REAL del scaffold lee la app-id, el ABI y el lib_name.
        let gradle = std::fs::read_to_string(created.dir.join("android/app/build.gradle.kts"))
            .expect("leer build.gradle.kts");
        assert_eq!(
            project::parse_gradle_string_field(&gradle, "applicationId").as_deref(),
            Some("com.uidemo.mi_app")
        );
        assert_eq!(
            project::parse_gradle_string_field(&gradle, "namespace").as_deref(),
            Some("com.uidemo.mi_app")
        );
        assert_eq!(
            project::parse_gradle_abi_filter(&gradle).as_deref(),
            Some("arm64-v8a")
        );

        let manifest =
            std::fs::read_to_string(created.dir.join("android/app/src/main/AndroidManifest.xml"))
                .expect("leer manifest");
        assert_eq!(
            project::parse_manifest_meta_value(&manifest, "android.app.lib_name").as_deref(),
            Some(expected_lib)
        );
        assert_eq!(
            project::parse_manifest_activity_name(&manifest).as_deref(),
            Some("com.thinkly.engine.android.ActionModeNativeActivity")
        );
        assert!(manifest.contains("android:hasCode=\"true\""), "{manifest}");
        assert!(manifest.contains("android:exported=\"true\""), "{manifest}");
        let debug_manifest = std::fs::read_to_string(
            created
                .dir
                .join("android/app/src/debug/AndroidManifest.xml"),
        )
        .expect("leer manifest debug");
        assert!(
            debug_manifest.contains("android.permission.INTERNET"),
            "{debug_manifest}"
        );
        assert!(manifest.contains("android:configChanges="), "{manifest}");
        // 012-A: la Activity del motor se reutiliza cuando está arriba.
        assert_eq!(
            scaffold::engine_activity_launch_mode(&manifest),
            scaffold::LaunchModeReport::Found {
                activity: scaffold::ACTION_MODE_ACTIVITY.to_string(),
                mode: Some("singleTop".to_string()),
            },
            "{manifest}"
        );
        // Atributos previos intactos y sin políticas de task más agresivas.
        let info = scaffold::parse_manifest(&manifest);
        assert_eq!(info.exported.as_deref(), Some("true"));
        assert_eq!(
            info.config_changes.as_deref(),
            Some(
                "orientation|keyboardHidden|screenSize|screenLayout|smallestScreenSize|keyboard|navigation"
            )
        );
        assert_eq!(info.has_code.as_deref(), Some("true"));
        assert_eq!(info.lib_name.as_deref(), Some(expected_lib));
        assert!(info.has_launcher);
        for prohibido in [
            "singleTask",
            "singleInstance",
            "taskAffinity",
            "clearTaskOnLaunch",
            "alwaysRetainTaskState",
            "<data",
            "android.intent.action.VIEW",
            "uses-permission",
        ] {
            assert!(!manifest.contains(prohibido), "{prohibido}: {manifest}");
        }
        assert_eq!(manifest.matches("<activity").count(), 1, "{manifest}");
        assert!(
            manifest.contains("android:theme=\"@style/AppTheme\""),
            "{manifest}"
        );

        // El source set Java apunta al engine seleccionado con una ruta
        // relativa portable desde android/.
        assert!(gradle.contains("sourceSets"), "build.gradle.kts: {gradle}");
        assert!(
            gradle.contains("java.srcDir(rootProject.file(\"../../engine/android/java\"))"),
            "build.gradle.kts: {gradle}"
        );
        assert!(
            gradle.contains("nui.icon.res") && gradle.contains("manifestPlaceholders"),
            "build.gradle.kts sin hook de icono: {gradle}"
        );
        assert!(
            manifest.contains("android:icon=\"${nuiIcon}\""),
            "manifest sin placeholder de icono: {manifest}"
        );
        assert!(
            created.dir.join(".nui/scaffold.toml").is_file(),
            "falta .nui/scaffold.toml"
        );
        let marker =
            std::fs::read_to_string(created.dir.join(".nui/scaffold.toml")).expect("leer marcador");
        assert!(marker.contains("version = 2"), "{marker}");
        assert!(marker.contains("platforms = [\"android\"]"), "{marker}");
        // classes.dex: hasCode=true + source set + Activity del motor.
        assert!(gradle.contains("compileOptions"), "{gradle}");

        let ui_rs = std::fs::read_to_string(created.dir.join("src/ui.rs")).expect("leer ui.rs");
        assert!(ui_rs.contains("UiContext"), "ui.rs: {ui_rs}");
        assert!(ui_rs.contains("demo_config"), "ui.rs: {ui_rs}");

        let wrapper = std::fs::read_to_string(
            created
                .dir
                .join("android/gradle/wrapper/gradle-wrapper.properties"),
        )
        .expect("leer wrapper properties");
        assert!(wrapper.contains("gradle-8.9-bin.zip"), "{wrapper}");
        let jar = std::fs::read(
            created
                .dir
                .join("android/gradle/wrapper/gradle-wrapper.jar"),
        )
        .expect("leer wrapper jar");
        assert!(jar.starts_with(b"PK"), "el wrapper jar debe ser un zip/jar");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(created.dir.join("android/gradlew"))
                .expect("metadata gradlew")
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "gradlew debe ser ejecutable: {mode:o}");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wrapper_presente_y_gradlew_ejecutable() {
        let root = temp_root("wrapper");
        let (engine, ui) = fake_libraries(&root);
        let dest = root.join("app");
        let created = create(&options(&dest, None, None, &engine, &ui))
            .expect("generar proyecto con wrapper");

        let wrapper = std::fs::read_to_string(
            created
                .dir
                .join("android/gradle/wrapper/gradle-wrapper.properties"),
        )
        .expect("wrapper properties presente");
        assert!(wrapper.contains("gradle-8.9-bin.zip"), "{wrapper}");
        let jar = std::fs::read(
            created
                .dir
                .join("android/gradle/wrapper/gradle-wrapper.jar"),
        )
        .expect("wrapper jar presente");
        assert!(jar.starts_with(b"PK"), "wrapper jar inválido");
        assert!(created.dir.join("android/gradlew").is_file());
        assert!(created.dir.join("android/gradlew.bat").is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(created.dir.join("android/gradlew"))
                .expect("metadata gradlew")
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "gradlew debe ser ejecutable: {mode:o}");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn icono_por_defecto_es_un_png_valido() {
        let bytes = default_icon_png().expect("generar PNG por defecto");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "no es un PNG");
        assert!(
            nui_app_icons::IconImage::from_png(&bytes).is_ok(),
            "el PNG por defecto debe decodificar"
        );
    }

    #[test]
    fn destino_vacio_existente_se_acepta() {
        let root = temp_root("destino-vacio");
        let (engine, ui) = fake_libraries(&root);
        let dest = root.join("vacio");
        std::fs::create_dir(&dest).expect("crear destino vacío");

        let created =
            create(&options(&dest, None, None, &engine, &ui)).expect("generar en destino vacío");
        assert_eq!(created.name, "vacio");
        assert_eq!(created.app_id, "com.uidemo.vacio");
        assert!(created.cargo_manifest.is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_sobrescribe_destino_no_vacio() {
        let root = temp_root("no-overwrite");
        let (engine, ui) = fake_libraries(&root);
        let dest = root.join("ocupado");
        std::fs::create_dir(&dest).expect("crear destino");
        let sentinel = dest.join("no-tocar.txt");
        std::fs::write(&sentinel, "contenido ajeno").expect("escribir sentinel");

        let err =
            create(&options(&dest, None, None, &engine, &ui)).expect_err("no debe sobrescribir");
        assert!(err.contains("no está vacío"), "mensaje: {err}");
        assert_eq!(
            std::fs::read_to_string(&sentinel).expect("leer sentinel"),
            "contenido ajeno"
        );
        assert!(!dest.join("Cargo.toml").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn destino_archivo_es_err() {
        let root = temp_root("destino-archivo");
        let (engine, ui) = fake_libraries(&root);
        let dest = root.join("archivo");
        std::fs::write(&dest, "soy un archivo").expect("crear archivo destino");

        let err = create(&options(&dest, None, None, &engine, &ui))
            .expect_err("un archivo no es destino");
        assert!(err.contains("archivo"), "mensaje: {err}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn destino_symlink_no_se_sigue() {
        use std::os::unix::fs::symlink;

        let root = temp_root("symlink");
        let (engine, ui) = fake_libraries(&root);
        let real = root.join("real");
        std::fs::create_dir(&real).expect("crear destino real");
        let link = root.join("link");
        symlink(&real, &link).expect("crear symlink");

        let err = create(&options(&link, None, None, &engine, &ui))
            .expect_err("un symlink no debe seguirse");
        assert!(err.contains("symlink"), "mensaje: {err}");
        assert!(
            std::fs::read_dir(&real)
                .expect("leer real")
                .next()
                .is_none(),
            "el symlink no debe haber escrito en el destino real"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dependencias_por_defecto_del_checkout_son_absolutas() {
        for (flag, expected) in [("--engine", "engine"), ("--ui", "ui")] {
            let dir = resolve_dependency(flag, None, expected).expect("crate del checkout");
            assert!(dir.is_absolute(), "{} debe ser absoluta", dir.display());
            assert!(dir.join("Cargo.toml").is_file());
        }
    }

    #[test]
    fn engine_ui_equivocados_son_err() {
        let root = temp_root("deps-equivocadas");
        let (engine, ui) = fake_libraries(&root);
        let no_engine = fake_crate(&root, "motor");
        let dest = root.join("app");

        let err = create(&options(&dest, None, None, &no_engine, &ui))
            .expect_err("engine con paquete incorrecto");
        assert!(err.contains("--engine"), "mensaje: {err}");
        assert!(err.contains("engine"), "mensaje: {err}");
        assert!(!dest.exists(), "no se escribe al fallar una dependencia");

        let err = create(&options(&dest, None, None, &engine, &no_engine))
            .expect_err("ui con paquete incorrecto");
        assert!(err.contains("--ui"), "mensaje: {err}");
        assert!(!dest.exists(), "no se escribe al fallar una dependencia");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn engine_sin_android_java_falla_antes_de_escribir() {
        let root = temp_root("engine-sin-java");
        let (engine, ui) = fake_libraries(&root);
        std::fs::remove_dir_all(engine.join("android")).expect("quitar android/java del engine");
        let dest = root.join("app");

        let err =
            create(&options(&dest, None, None, &engine, &ui)).expect_err("engine sin android/java");
        assert!(err.contains("android/java"), "mensaje: {err}");
        assert!(
            !dest.exists(),
            "no se escribe sin las clases Java del motor"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn source_set_usa_ruta_relativa_con_espacios() {
        let root = temp_root("source-set-espacios");
        let engine_base = root.join("mi engine dir");
        std::fs::create_dir_all(&engine_base).expect("crear base con espacios");
        let engine = fake_crate(&engine_base, "engine");
        let ui = fake_crate(&root, "ui");
        let dest = root.join("mi app");

        let created = create(&options(&dest, Some("mi-app"), None, &engine, &ui))
            .expect("generar con engine en ruta con espacios");
        let gradle = std::fs::read_to_string(created.dir.join("android/app/build.gradle.kts"))
            .expect("leer gradle");
        assert!(
            gradle.contains(
                "java.srcDir(rootProject.file(\"../../mi engine dir/engine/android/java\"))"
            ),
            "gradle: {gradle}"
        );
        // Los espacios viven dentro de las comillas Kotlin; no se rompe el string.
        assert!(!gradle.contains("\"\"../../"), "gradle: {gradle}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validaciones_no_escriben_el_destino() {
        let root = temp_root("sin-escritura");
        let (engine, ui) = fake_libraries(&root);
        let dest = root.join("destino");

        let err = create(&options(&dest, None, Some("invalido"), &engine, &ui))
            .expect_err("app-id inválida");
        assert!(err.contains("--app-id"), "mensaje: {err}");
        assert!(
            !dest.exists(),
            "no se debe crear el destino antes de validar"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nombres_de_paquete_invalidos_son_err() {
        for name in [
            "", "mi app", "1app", "-app", "match", "Self", "gen", "_", "app$",
        ] {
            assert!(
                validate_package_name(name).is_err(),
                "debe rechazar {name:?}"
            );
        }
        for name in ["mi-app", "_privada", "app2", "MiApp"] {
            assert!(validate_package_name(name).is_ok(), "debe aceptar {name:?}");
        }
    }

    #[test]
    fn default_app_id_es_slug_java_valido() {
        assert_eq!(default_app_id("mi-app"), "com.uidemo.mi_app");
        assert_eq!(default_app_id("MiApp"), "com.uidemo.miapp");
        assert_eq!(default_app_id("class"), "com.uidemo.app_class");
        assert_eq!(default_app_id("_foo"), "com.uidemo.app__foo");
        for name in ["mi-app", "class", "_foo"] {
            assert!(
                validate_app_id(&default_app_id(name)).is_ok(),
                "app-id default inválido para {name:?}"
            );
        }
    }

    #[test]
    fn app_id_explicito_se_valida() {
        for id in ["com.ejemplo.app", "com.ejemplo.App_2", "a.b"] {
            assert!(validate_app_id(id).is_ok(), "debe aceptar {id:?}");
        }
        for id in [
            "",
            "uno",
            "com..app",
            "com.ejemplo.",
            "com.1ejemplo.app",
            "com.ejemplo.app con espacio",
            "com.ejemplo.class",
            "com/e.jemplo",
        ] {
            assert!(validate_app_id(id).is_err(), "debe rechazar {id:?}");
        }
    }

    #[test]
    fn escapes_de_formatos() {
        assert_eq!(
            escape_toml_basic("a\"b\\c\n\t\u{7f}"),
            "a\\\"b\\\\c\\n\\t\\u007F"
        );
        assert_eq!(
            escape_xml_attr("a&b<c>\"d\"'"),
            "a&amp;b&lt;c&gt;&quot;d&quot;&apos;"
        );
        assert_eq!(escape_gradle_string("a\"b\\c$d\n"), "a\\\"b\\\\c\\$d\\n");
        assert_eq!(rust_string_literal("mi-app"), "\"mi-app\"");
    }

    #[cfg(unix)]
    #[test]
    fn path_deps_escapan_comillas_y_backslash_en_toml() {
        // La ruta canónica puede contener comillas/backslashes en Unix; el
        // token TOML debe escaparlos, no romper el manifiesto.
        let root = temp_root("escape");
        // La carpeta especial queda dentro de la ruta relativa app → motor.
        let (engine, ui) = fake_libraries(&root.join("lib\"raria\\dir"));
        let dest = root.join("app");
        let created =
            create(&options(&dest, None, None, &engine, &ui)).expect("generar con ruta escapada");

        let cargo =
            std::fs::read_to_string(&created.cargo_manifest).expect("leer Cargo.toml escapado");
        assert!(
            cargo.contains(r#"engine = { path = "../lib\"raria\\dir/engine" }"#),
            "comillas y backslashes de la ruta deben escaparse: {cargo}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn el_lockfile_del_motor_admite_crlf() {
        let root = temp_root("lock-crlf");
        fs::create_dir_all(&root).expect("crear carpeta");
        let lock = "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n\
                    source = \"registry+https://example.invalid\"\n";
        let read = |text: &str| {
            fs::write(root.join("Cargo.lock"), text).expect("escribir lock");
            engine_lockfile(&root.join("engine"))
        };
        assert_eq!(read(lock).as_deref(), Some(lock));
        assert_eq!(read(&lock.replace('\n', "\r\n")).as_deref(), Some(lock));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn nombres_reservados_de_windows_no_crean_destino() {
        for name in ["CON", "nul", "com1", "aux"] {
            let error = resolve_destination(name).expect_err(name);
            assert!(error.contains("reservado de Windows"), "{error}");
            assert!(validate_package_name(name).is_err(), "{name}");
        }
        assert!(validate_package_name("consola").is_ok());
        assert_eq!(suggested_name("CON"), "app-con");
    }

    #[test]
    fn nombres_reservados_de_deps_no_crean_destino() {
        let root = temp_root("nombres-reservados");
        let (engine, ui) = fake_libraries(&root);
        for reserved in ["engine", "ui", "winit"] {
            let dest = root.join(format!("dest-{reserved}"));
            let err = create(&options(&dest, Some(reserved), None, &engine, &ui))
                .expect_err("lib_name reservado");
            assert!(err.contains("reservado"), "{reserved}: {err}");
            assert!(err.contains("--name"), "{reserved}: {err}");
            assert!(!dest.exists(), "{reserved} no debe crear el destino");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shell_quote_posix_escapa_metacaracteres() {
        assert_eq!(shell_quote("simple"), "'simple'");
        assert_eq!(shell_quote("x'y"), "'x'\\''y'");
        assert_eq!(shell_quote("$(touch pwn) `id`"), "'$(touch pwn) `id`'");
    }

    #[cfg(unix)]
    #[test]
    fn readme_no_copia_rutas_peligrosas_ni_ejecuta_shell() {
        let root = temp_root("readme $(touch pwn) `id` 'q'");
        let (engine, ui) = fake_libraries(&root);
        let dest = root.join("app");
        let created =
            create(&options(&dest, None, None, &engine, &ui)).expect("generar con ruta peligrosa");
        let readme = std::fs::read_to_string(created.dir.join("README.md")).expect("leer README");

        // Los comandos se ejecutan en la carpeta de la app: no hace falta citar
        // ninguna ruta de esta computadora.
        let root_text = root.to_str().expect("raíz UTF-8");
        assert!(!readme.contains(root_text), "{readme}");
        assert!(!readme.contains("touch pwn"), "{readme}");
        for command in [
            "nui dev\n",
            "nui dev android",
            "nui run",
            "nui build apk",
            "nui doctor",
        ] {
            assert!(readme.contains(command), "falta `{command}`: {readme}");
        }
        // No se ejecutó ningún shell: el path es literal, no una sustitución.
        assert!(!root.join("pwn").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn utf8_path_rechaza_bytes_invalidos() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let raw = OsString::from_vec(vec![b'/', b't', b'm', b'p', b'/', 0xFF]);
        let path = PathBuf::from(raw);
        let err = utf8_path(&path, "el destino").expect_err("ruta no UTF-8");
        assert!(err.contains("UTF-8"), "mensaje: {err}");
    }

    #[cfg(unix)]
    #[test]
    fn write_files_rechaza_symlink_intermedio_y_victima_intacta() {
        use std::os::unix::fs::symlink;

        let root = temp_root("write-symlink-intermedio");
        let _ = std::fs::remove_dir_all(&root);
        let dest = root.join("dest");
        let victim = root.join("victim");
        std::fs::create_dir_all(&dest).expect("dest");
        std::fs::create_dir_all(&victim).expect("victim");
        symlink(&victim, dest.join("src")).expect("symlink intermedio");

        let files = vec![
            planned("Cargo.toml", "no se escribe", false),
            planned("src/pwn.txt", "pwn", false),
        ];
        let err = write_files(&dest, &files).expect_err("symlink intermedio");
        assert!(err.contains("symlink"), "mensaje: {err}");
        assert!(!victim.join("pwn.txt").exists());
        assert!(!dest.join("Cargo.toml").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn write_files_rechaza_destino_symlink() {
        use std::os::unix::fs::symlink;

        let root = temp_root("write-destino-symlink");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("root");
        let victim = root.join("victim");
        std::fs::create_dir_all(&victim).expect("victim");
        let dest = root.join("dest");
        symlink(&victim, &dest).expect("symlink destino");

        let files = vec![planned("pwn.txt", "pwn", false)];
        let err = write_files(&dest, &files).expect_err("destino symlink");
        assert!(err.contains("symlink"), "mensaje: {err}");
        let mut entries = std::fs::read_dir(&victim).expect("victim");
        assert!(
            entries.next().is_none(),
            "la víctima no debe recibir archivos"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_no_borra_symlink_ajeno_ni_victima() {
        use std::os::unix::fs::symlink;

        let root = temp_root("cleanup-symlink");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("root");
        let own = root.join("owned");
        let victim = root.join("victim");
        std::fs::write(&own, "propio").expect("owned");
        std::fs::write(&victim, "victima").expect("victim");
        let id = identity(
            &own,
            &std::fs::symlink_metadata(&own).expect("metadata owned"),
        )
        .expect("identidad unix");
        std::fs::remove_file(&own).expect("borrar owned");
        symlink(&victim, &own).expect("reemplazar por symlink");

        let complete = cleanup(
            &root,
            &[CreatedNode {
                path: own.clone(),
                id: Some(id),
            }],
            &[],
        );
        assert!(!complete, "cleanup debe reportar que no limpió");

        assert_eq!(
            std::fs::read_to_string(&victim).expect("victim intacta"),
            "victima"
        );
        assert!(
            std::fs::symlink_metadata(&own)
                .expect("symlink sigue")
                .file_type()
                .is_symlink()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_no_borra_archivo_reemplazado() {
        let root = temp_root("cleanup-reemplazo");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("root");
        let own = root.join("owned");
        let foreign = root.join("foreign");
        std::fs::write(&own, "propio").expect("owned");
        std::fs::write(&foreign, "ajeno").expect("foreign");
        let id = identity(
            &own,
            &std::fs::symlink_metadata(&own).expect("metadata owned"),
        )
        .expect("identidad unix");
        std::fs::remove_file(&own).expect("borrar owned");
        std::fs::rename(&foreign, &own).expect("reemplazar owned");

        let complete = cleanup(
            &root,
            &[CreatedNode {
                path: own.clone(),
                id: Some(id),
            }],
            &[],
        );
        assert!(!complete, "cleanup debe reportar que no limpió");
        assert_eq!(
            std::fs::read_to_string(&own).expect("archivo ajeno"),
            "ajeno"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn failure_with_cleanup_reporta_parcial_sin_borrar_ajeno() {
        let root = temp_root("failure-parcial");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("root");
        let own = root.join("owned");
        let foreign = root.join("foreign");
        std::fs::write(&own, "propio").expect("owned");
        std::fs::write(&foreign, "ajeno").expect("foreign");
        let id = identity(
            &own,
            &std::fs::symlink_metadata(&own).expect("metadata owned"),
        )
        .expect("identidad unix");
        std::fs::remove_file(&own).expect("borrar owned");
        std::fs::rename(&foreign, &own).expect("reemplazar owned");

        let msg = failure_with_cleanup(
            "fallo original".to_string(),
            &root,
            &[CreatedNode {
                path: own.clone(),
                id: Some(id),
            }],
            &[],
        );
        assert!(msg.contains("fallo original"), "mensaje: {msg}");
        assert!(msg.contains("PARCIAL"), "mensaje: {msg}");
        assert!(msg.contains(&root.display().to_string()), "mensaje: {msg}");
        assert_eq!(
            std::fs::read_to_string(&own).expect("archivo ajeno"),
            "ajeno"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_files_fallo_reporta_ruta_y_preserva_ajeno() {
        let root = temp_root("write-fallo");
        let _ = std::fs::remove_dir_all(&root);
        let dest = root.join("dest");
        std::fs::create_dir_all(&dest).expect("dest");
        let foreign_dir = dest.join("conflicto.txt");
        std::fs::create_dir(&foreign_dir).expect("directorio ajeno");

        let files = vec![
            planned("ok.txt", "ok", false),
            planned("conflicto.txt", "x", false),
        ];
        let err = write_files(&dest, &files).expect_err("fallo inducible");
        assert!(err.contains("no se pudo crear"), "mensaje: {err}");
        assert!(err.contains(&dest.display().to_string()), "mensaje: {err}");
        assert!(
            err.contains("no se completó") || err.contains("PARCIAL"),
            "mensaje: {err}"
        );
        if cfg!(any(unix, windows)) {
            assert!(!dest.join("ok.txt").exists(), "debe limpiar lo propio");
        } else {
            assert!(
                dest.join("ok.txt").exists(),
                "sin identidad portable no debe borrar por path"
            );
        }
        assert!(foreign_dir.is_dir(), "no debe borrar lo ajeno");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Ejecuta `init` sobre `dir` sin cambiar la carpeta actual del proceso.
    fn init_in(dir: &Path, name: Option<&str>, root: &Path) -> Result<CreatedProject, String> {
        let engine = root.join("engine");
        let ui = root.join("ui");
        init(&options(dir, name, None, &engine, &ui))
    }

    fn listing(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).expect("listar").flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.push((path.clone(), Vec::new()));
                out.extend(listing(&path));
            } else {
                out.push((path.clone(), std::fs::read(&path).expect("leer")));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn init_genera_lo_mismo_que_new() {
        let root = temp_root("init-igual");
        let (engine, ui) = fake_libraries(&root);
        let made = create(&options(&root.join("tienda"), None, None, &engine, &ui)).expect("new");
        let other = root.join("aparte/tienda");
        std::fs::create_dir_all(&other).expect("carpeta vacía");
        // Misma profundidad respecto del motor: se compara con otra `new`.
        let twin = create(&options(
            &root.join("aparte/gemela"),
            Some("tienda"),
            None,
            &engine,
            &ui,
        ))
        .expect("new gemela");
        let created = init_in(&other, None, &root).expect("init");
        assert_eq!((created.name.as_str(), created.kept.len()), ("tienda", 0));
        assert_eq!(created.app_id, made.app_id);
        let names = |dir: &Path| -> Vec<(PathBuf, Vec<u8>)> {
            listing(dir)
                .into_iter()
                .map(|(path, bytes)| (path.strip_prefix(dir).expect("dentro").to_path_buf(), bytes))
                .collect()
        };
        assert_eq!(names(&created.dir), names(&twin.dir));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_conserva_readme_gitignore_y_git() {
        let root = temp_root("init-conserva");
        fake_libraries(&root);
        let dir = root.join("tienda");
        std::fs::create_dir_all(dir.join(".git")).expect("carpeta con git");
        std::fs::write(dir.join("README.md"), "mío").expect("README");
        std::fs::write(dir.join(".gitignore"), "propio").expect(".gitignore");
        std::fs::write(dir.join("notas.txt"), "notas").expect("notas");
        let mut created = init_in(&dir, None, &root).expect("init");
        created.kept.sort();
        assert_eq!(created.kept, [".gitignore", "README.md"]);
        for (name, content) in [
            ("README.md", "mío"),
            (".gitignore", "propio"),
            ("notas.txt", "notas"),
        ] {
            assert_eq!(
                std::fs::read_to_string(dir.join(name)).expect(name),
                content
            );
        }
        assert!(dir.join("src/ui.rs").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_con_conflictos_no_escribe_nada() {
        let root = temp_root("init-conflicto");
        fake_libraries(&root);
        let dir = root.join("tienda");
        std::fs::write(root.join("Cargo.lock"), LOCK).expect("lock del motor");
        std::fs::create_dir_all(dir.join("src")).expect("src");
        std::fs::write(dir.join("src/main.rs"), "fn main() {}").expect("main");
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"mía\"\n").expect("Cargo");
        std::fs::write(dir.join("Cargo.lock"), "x").expect("lock");
        let before = listing(&dir);
        let error = init_in(&dir, None, &root).expect_err("hay conflictos");
        for expected in ["src/", "Cargo.toml", "Cargo.lock", "nui new"] {
            assert!(error.contains(expected), "{expected}: {error}");
        }
        assert_eq!(listing(&dir), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_sobre_una_app_nui_dice_como_abrirla() {
        let root = temp_root("init-app");
        fake_libraries(&root);
        let dir = root.join("tienda");
        std::fs::create_dir_all(&dir).expect("carpeta");
        init_in(&dir, None, &root).expect("primera vez");
        let before = listing(&dir);
        let error = init_in(&dir, None, &root).expect_err("ya es una app");
        assert!(error.contains("nui dev"), "{error}");
        assert_eq!(listing(&dir), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn init_no_escribe_a_traves_de_enlaces() {
        let root = temp_root("init-enlace");
        fake_libraries(&root);
        let (dir, outside) = (root.join("tienda"), root.join("afuera"));
        std::fs::create_dir_all(&dir).expect("carpeta");
        std::fs::create_dir_all(&outside).expect("afuera");
        std::os::unix::fs::symlink(&outside, dir.join("src")).expect("enlace");
        assert!(init_in(&dir, None, &root).is_err());
        assert!(listing(&outside).is_empty(), "no se escribe afuera");
        assert!(!dir.join("Cargo.toml").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn una_carpeta_con_nombre_invalido_sugiere_name() {
        let root = temp_root("init-nombre");
        fake_libraries(&root);
        let dir = root.join("Mi tienda ñ");
        std::fs::create_dir_all(&dir).expect("carpeta");
        let error = init_in(&dir, None, &root).expect_err("nombre inválido");
        assert!(error.contains("--name mi-tienda-n"), "{error}");
        assert!(listing(&dir).is_empty());
        let created = init_in(&dir, Some("mi-tienda"), &root).expect("con --name");
        assert_eq!(created.name, "mi-tienda");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn la_app_nueva_no_nombra_carpetas_de_esta_computadora() {
        let root = temp_root("portable");
        let (engine, ui) = fake_libraries(&root);
        let created =
            create(&options(&root.join("tienda"), None, None, &engine, &ui)).expect("new");
        let here = crate::paths::canonicalize(&root)
            .expect("raíz")
            .display()
            .to_string();
        for (path, bytes) in listing(&created.dir) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                !text.contains(&here),
                "{} contiene una ruta absoluta",
                path.display()
            );
        }
        let ignored = std::fs::read_to_string(created.dir.join(".gitignore")).expect(".gitignore");
        assert!(ignored.lines().any(|line| line == "/target/"), "{ignored}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn el_proyecto_y_el_motor_se_mueven_juntos() {
        let root = temp_root("mover");
        let (engine, ui) = fake_libraries(&root.join("junto"));
        create(&options(
            &root.join("junto/tienda"),
            None,
            None,
            &engine,
            &ui,
        ))
        .expect("new");
        std::fs::rename(root.join("junto"), root.join("otro lugar")).expect("mover");
        let moved = root.join("otro lugar/tienda");
        assert_eq!(crate::preflight::engine(&moved), Ok(()));
        assert_eq!(crate::preflight::engine_java(&moved), Ok(()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_engine_repara_una_app_movida() {
        use crate::sync::SyncMode;
        let root = temp_root("reparar");
        let (engine, ui) = fake_libraries(&root);
        create(&options(&root.join("tienda"), None, None, &engine, &ui)).expect("new");
        std::fs::create_dir_all(root.join("a/b")).expect("carpetas");
        let moved = root.join("a/b/tienda");
        std::fs::rename(root.join("tienda"), &moved).expect("mover");

        let broken = crate::preflight::engine(&moved).expect_err("rutas rotas");
        assert!(
            broken.contains("nui sync engine") && broken.contains("--apply"),
            "{broken}"
        );
        assert!(crate::preflight::engine_java(&moved).is_err());

        let engine_text = engine.display().to_string();
        let before = listing(&moved);
        let plan =
            crate::relink::run(&moved, Some(&engine_text), None, SyncMode::Plan).expect("plan");
        assert_eq!((plan.changes.len(), plan.applied), (3, false), "{plan:?}");
        assert_eq!(listing(&moved), before, "el plan no escribe");

        let done =
            crate::relink::run(&moved, Some(&engine_text), None, SyncMode::Apply).expect("apply");
        assert!(done.applied && done.conflicts.is_empty(), "{done:?}");
        assert_eq!(crate::preflight::engine(&moved), Ok(()));
        assert_eq!(crate::preflight::engine_java(&moved), Ok(()));
        let again = crate::relink::run(&moved, None, None, SyncMode::Check).expect("check");
        assert!(again.changes.is_empty(), "{again:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_engine_cambia_solo_las_rutas() {
        use crate::sync::SyncMode;
        let root = temp_root("solo-rutas");
        let (engine, ui) = fake_libraries(&root);
        let other = root.join("otro motor");
        let (new_engine, _) = {
            std::fs::create_dir_all(&other).expect("otra carpeta");
            (fake_crate(&other, "engine"), fake_crate(&other, "ui"))
        };
        let dir = create(&options(&root.join("tienda"), None, None, &engine, &ui))
            .expect("new")
            .dir;
        let manifest = dir.join("Cargo.toml");
        let original = std::fs::read_to_string(&manifest).expect("Cargo.toml");
        let custom = format!("{original}\n# comentario propio con engine = \"../engine\"\n");
        std::fs::write(&manifest, &custom).expect("personalizar");
        let target = new_engine.display().to_string();
        crate::relink::run(&dir, Some(&target), None, SyncMode::Apply).expect("apply");
        let after = std::fs::read_to_string(&manifest).expect("Cargo.toml");
        let expected = custom
            .replace(
                "engine = { path = \"../engine\"",
                "engine = { path = \"../otro motor/engine\"",
            )
            .replace(
                "ui = { path = \"../ui\"",
                "ui = { path = \"../otro motor/ui\"",
            );
        assert_eq!(after, expected);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_engine_no_reemplaza_dependencias_que_no_son_rutas() {
        use crate::sync::SyncMode;
        let root = temp_root("no-ruta");
        let (engine, ui) = fake_libraries(&root);
        let dir = create(&options(&root.join("tienda"), None, None, &engine, &ui))
            .expect("new")
            .dir;
        let manifest = dir.join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest)
            .expect("Cargo.toml")
            .replace(
                "engine = { path = \"../engine\"",
                "engine = { git = \"https://ejemplo.invalid/motor\"",
            );
        std::fs::write(&manifest, &text).expect("git");
        let target = engine.display().to_string();
        let report =
            crate::relink::run(&dir, Some(&target), None, SyncMode::Apply).expect("informe");
        assert!(
            !report.applied && !report.conflicts.is_empty(),
            "{report:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&manifest).expect("Cargo.toml"),
            text
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    const LOCK: &str = "version = 4\n\n\
        [[package]]\nname = \"engine\"\nversion = \"0.1.0\"\n\n\
        [[package]]\nname = \"libc\"\nversion = \"0.2.1\"\n\
        source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";

    #[test]
    fn la_app_nueva_hereda_las_versiones_probadas_del_motor() {
        let root = temp_root("lock");
        let (engine, ui) = fake_libraries(&root);
        std::fs::write(root.join("Cargo.lock"), LOCK).expect("lock del motor");
        let created =
            create(&options(&root.join("tienda"), None, None, &engine, &ui)).expect("new");
        let lock = std::fs::read_to_string(created.dir.join("Cargo.lock")).expect("Cargo.lock");
        assert!(lock.contains("name = \"libc\""), "{lock}");
        assert!(
            !lock.contains("name = \"engine\""),
            "solo crates publicados: {lock}"
        );

        // Con un formato desconocido decide Cargo.
        std::fs::write(
            root.join("Cargo.lock"),
            LOCK.replace("version = 4", "version = 9"),
        )
        .expect("lock futuro");
        let created = create(&options(&root.join("otra"), None, None, &engine, &ui)).expect("new");
        assert!(!created.dir.join("Cargo.lock").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
