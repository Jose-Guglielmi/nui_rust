//! `nui sync android`: migración segura del scaffold Android.
//!
//! Reglas:
//!
//! - El default es **plan** (sin escritura). `--check` tampoco escribe y
//!   distingue drift; `--apply` es el único modo que modifica archivos.
//! - Solo se hacen ediciones quirúrgicas y reversibles:
//!   1. `android:hasCode="false"` → `"true"` (el APK necesita `classes.dex`);
//!   2. `android.app.NativeActivity` → `ActionModeNativeActivity` del motor;
//!   3. añadir el source set Java del motor si no existe;
//!   4. crear/migrar `.nui/scaffold.toml` a la versión actual.
//! - `lib_name`, `namespace`, `applicationId`, versión, SDK, ABI, tema y el
//!   código Rust no se tocan.
//! - Si una parte del archivo no se reconoce (activity personalizada,
//!   `sourceSets` propio, `hasCode` ausente, marcador con claves ajenas) se
//!   reporta **conflicto** y no se escribe NADA de ese plan.
//! - `--apply` hace preflight completo y reemplaza cada archivo de forma
//!   atómica (temp + rename en el mismo directorio). No es una transacción
//!   multiarchivo: si un rename posterior falla, los archivos ya reemplazados
//!   quedan aplicados y el error lo informa. Nunca borra archivos ajenos ni
//!   sigue symlinks.
//! - No ejecuta builds, Gradle, ADB ni Cargo.

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::scaffold::{
    self, ACTION_MODE_ACTIVITY, ENGINE_ACTION_MODE_JAVA, MARKER_VERSION, NATIVE_ACTIVITY, Snapshot,
};

/// Modo de ejecución de `nui sync android`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    /// Plan/dry-run: imprime cambios, no escribe.
    Plan,
    /// Verificación: no escribe y el caller sale con 2 si hay drift.
    Check,
    /// Aplica solo cambios seguros.
    Apply,
}

/// Estado global del scaffold respecto a lo que entiende esta CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStatus {
    /// Ya está en el estado esperado.
    Identical,
    /// Hay cambios seguros pendientes.
    Migratable,
    /// Hay personalizaciones que impiden una migración automática segura.
    Custom,
}

/// Cambio propuesto, resumido para la salida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSummary {
    /// Archivo relativo al proyecto.
    pub file: &'static str,
    /// Descripción legible del cambio.
    pub description: String,
}

/// Resultado de un plan/apply.
#[derive(Debug, Clone)]
pub struct SyncReport {
    /// Estado global.
    pub status: SyncStatus,
    /// Cambios propuestos o aplicados.
    pub edits: Vec<EditSummary>,
    /// Motivos de conflicto (vacío si no hay).
    pub conflicts: Vec<String>,
    /// Número de archivos efectivamente reemplazados.
    pub writes: usize,
}

/// Error de ejecución que el caller traduce a exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    /// Args/IO/validación (exit 1).
    Validation(String),
    /// Versión de marcador desconocida/futura (exit 4).
    UnknownVersion(String),
}

impl SyncError {
    /// Mensaje accionable en español.
    pub fn message(&self) -> &str {
        match self {
            SyncError::Validation(message) | SyncError::UnknownVersion(message) => message,
        }
    }

    /// Código de salida correspondiente.
    pub fn exit_code(&self) -> i32 {
        match self {
            SyncError::Validation(_) => 1,
            SyncError::UnknownVersion(_) => 4,
        }
    }
}

/// Cambio interno con el contenido final ya calculado.
struct Edit {
    relative: &'static str,
    updated: String,
    description: String,
}

struct Plan {
    status: SyncStatus,
    edits: Vec<Edit>,
    conflicts: Vec<String>,
}

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Calcula el plan y, si `mode == Apply`, lo aplica.
pub fn run(root: &Path, mode: SyncMode) -> Result<SyncReport, SyncError> {
    let plan = compute_plan(root)?;
    let mut report = SyncReport {
        status: plan.status,
        edits: plan
            .edits
            .iter()
            .map(|edit| EditSummary {
                file: edit.relative,
                description: edit.description.clone(),
            })
            .collect(),
        conflicts: plan.conflicts,
        writes: 0,
    };

    if mode != SyncMode::Apply || report.status != SyncStatus::Migratable {
        return Ok(report);
    }

    let canonical_root = crate::paths::canonicalize(root).map_err(|e| {
        SyncError::Validation(format!(
            "no se pudo resolver la raíz del proyecto '{}': {e}",
            root.display()
        ))
    })?;

    let files: Vec<(&'static str, &str)> = plan
        .edits
        .iter()
        .map(|edit| (edit.relative, edit.updated.as_str()))
        .collect();
    report.writes = replace_files(&canonical_root, &files)?;
    Ok(report)
}

/// Reemplaza varios archivos del proyecto y devuelve cuántos escribió.
///
/// `canonical_root` tiene que ser la ruta canónica. Comprueba todos los
/// destinos antes de la primera escritura; cada reemplazo es atómico, pero el
/// conjunto no es una transacción.
pub(crate) fn replace_files(
    canonical_root: &Path,
    files: &[(&'static str, &str)],
) -> Result<usize, SyncError> {
    // Preflight: ningún target puede ser symlink ni salirse del proyecto.
    // Se hace ANTES de la primera escritura.
    for (relative, _) in files {
        preflight_target(canonical_root, relative)?;
    }

    let mut written: Vec<&'static str> = Vec::new();
    for (relative, content) in files {
        match write_atomic(canonical_root, relative, content) {
            Ok(()) => written.push(relative),
            Err(e) => {
                let ya = if written.is_empty() {
                    "ninguno".to_string()
                } else {
                    written.join(", ")
                };
                return Err(SyncError::Validation(format!(
                    "{e}\nAplicación PARCIAL: ya se reemplazaron {ya}. El \
                     reemplazo es atómico por archivo, no una transacción \
                     multiarchivo; revisá el estado antes de reintentar."
                )));
            }
        }
    }
    Ok(written.len())
}

/// Texto para consola. Incluye instrucciones manuales si hay conflictos.
pub fn render(report: &SyncReport, mode: SyncMode) -> String {
    let modo = match mode {
        SyncMode::Plan => "plan (dry-run)",
        SyncMode::Check => "check",
        SyncMode::Apply => "apply",
    };
    let estado = match report.status {
        SyncStatus::Identical => "idéntico",
        SyncStatus::Migratable => "migrable",
        SyncStatus::Custom => "personalizado (conflicto)",
    };
    let mut out = format!("nui sync android [{modo}]\nEstado: {estado}\n");

    if report.edits.is_empty() {
        out.push_str("Cambios: ninguno\n");
    } else {
        out.push_str(&format!("Cambios ({}):\n", report.edits.len()));
        for edit in &report.edits {
            out.push_str(&format!("  - {}: {}\n", edit.file, edit.description));
        }
    }
    if !report.conflicts.is_empty() {
        out.push_str(&format!("Conflictos ({}):\n", report.conflicts.len()));
        for conflict in &report.conflicts {
            out.push_str(&format!("  - {conflict}\n"));
        }
        out.push_str(
            "No se escribió nada. Resolvé manualmente esos puntos (o alineá el \
             archivo con el scaffold generado por `nui new`) y volvé a ejecutar.\n",
        );
    }
    if mode == SyncMode::Apply {
        out.push_str(&format!("Archivos reemplazados: {}\n", report.writes));
    }
    out
}

// ---------------------------------------------------------------------------
// Cálculo del plan
// ---------------------------------------------------------------------------

fn compute_plan(root: &Path) -> Result<Plan, SyncError> {
    let snapshot = Snapshot::load(root);
    if !snapshot.read_errors.is_empty() {
        return Err(SyncError::Validation(format!(
            "no se pudo leer el proyecto:\n{}",
            snapshot.read_errors.join("\n")
        )));
    }
    if snapshot.cargo_text.is_none() {
        return Err(SyncError::Validation(format!(
            "no se encontró {}/Cargo.toml; indicá con --project la raíz del \
             crate.",
            root.display()
        )));
    }
    let manifest_text = snapshot.manifest_text.clone().ok_or_else(|| {
        SyncError::Validation(format!(
            "falta android/app/src/main/AndroidManifest.xml en {}; no hay \
             scaffold Android que sincronizar.",
            root.display()
        ))
    })?;
    let gradle_text = snapshot.gradle_text.clone().ok_or_else(|| {
        SyncError::Validation(format!(
            "falta android/app/build.gradle.kts en {}; no hay scaffold Android \
             que sincronizar.",
            root.display()
        ))
    })?;

    let mut edits: Vec<Edit> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();

    // 1. Marcador.
    plan_marker(&snapshot, &mut edits, &mut conflicts)?;

    // 2. Manifest.
    plan_manifest(&snapshot, &manifest_text, &mut edits, &mut conflicts);

    // 3. Gradle + source set.
    plan_gradle(&snapshot, &gradle_text, &mut edits, &mut conflicts)?;

    let status = if !conflicts.is_empty() {
        SyncStatus::Custom
    } else if edits.is_empty() {
        SyncStatus::Identical
    } else {
        SyncStatus::Migratable
    };

    Ok(Plan {
        status,
        edits,
        conflicts,
    })
}

fn plan_marker(
    snapshot: &Snapshot,
    edits: &mut Vec<Edit>,
    conflicts: &mut Vec<String>,
) -> Result<(), SyncError> {
    let Some(marker) = &snapshot.marker else {
        if snapshot.marker_text.is_some() {
            return Err(SyncError::UnknownVersion(
                "el marcador .nui/scaffold.toml no se pudo parsear; no se \
                 asume una versión. Corregilo (por ejemplo `version = 2`) o \
                 eliminá el archivo para tratarlo como legacy migrable."
                    .to_string(),
            ));
        }
        edits.push(Edit {
            relative: ".nui/scaffold.toml",
            updated: scaffold::marker_contents(&["android"]),
            description: "crear marcador (ausente = legacy migrable)".to_string(),
        });
        return Ok(());
    };

    if !marker.other_keys.is_empty() {
        conflicts.push(format!(
            ".nui/scaffold.toml tiene claves no reconocidas ({}); no se \
             reescribe un marcador personalizado.",
            marker.other_keys.join(", ")
        ));
        return Ok(());
    }
    let Some(version) = marker.version else {
        return Err(SyncError::UnknownVersion(
            ".nui/scaffold.toml no declara `version`; no se puede migrar sin \
             saber la versión."
                .to_string(),
        ));
    };
    if version > MARKER_VERSION {
        return Err(SyncError::UnknownVersion(format!(
            ".nui/scaffold.toml declara version = {version}, más nueva que la \
             que entiende esta CLI (version = {MARKER_VERSION}). Actualizá nui."
        )));
    }
    if version < MARKER_VERSION || !marker.platforms.iter().any(|p| p == "android") {
        edits.push(Edit {
            relative: ".nui/scaffold.toml",
            updated: scaffold::marker_contents(&["android"]),
            description: format!(
                "migrar marcador version = {version} → {MARKER_VERSION} \
                 platforms = [\"android\"]"
            ),
        });
    }
    Ok(())
}

fn plan_manifest(
    snapshot: &Snapshot,
    original: &str,
    edits: &mut Vec<Edit>,
    conflicts: &mut Vec<String>,
) {
    let Some(info) = &snapshot.manifest else {
        conflicts
            .push("el AndroidManifest.xml no se pudo parsear; revisalo manualmente.".to_string());
        return;
    };
    let mut updated = original.to_string();
    let mut descriptions: Vec<String> = Vec::new();

    match info.has_code.as_deref() {
        Some("true") => {}
        Some("false") => match scaffold::set_manifest_has_code(&updated, "true") {
            Some(next) => {
                updated = next;
                descriptions.push("android:hasCode false → true".to_string());
            }
            None => {
                conflicts.push("no se pudo editar android:hasCode de forma localizada.".to_string())
            }
        },
        Some(other) => conflicts.push(format!(
            "android:hasCode=\"{other}\" no es un valor reconocido; no se \
             reemplaza."
        )),
        None => conflicts.push(
            "el <application> no declara android:hasCode; no se agrega a un \
             manifest no reconocido."
                .to_string(),
        ),
    }

    match info.activity.as_deref() {
        Some(ACTION_MODE_ACTIVITY) => {}
        Some(NATIVE_ACTIVITY) => {
            match scaffold::set_manifest_activity(&updated, NATIVE_ACTIVITY, ACTION_MODE_ACTIVITY) {
                Some(next) => {
                    updated = next;
                    descriptions.push(format!(
                        "activity {NATIVE_ACTIVITY} → {ACTION_MODE_ACTIVITY}"
                    ));
                }
                None => conflicts.push(
                    "no se pudo editar android:name del <activity> de forma \
                     localizada."
                        .to_string(),
                ),
            }
        }
        Some(other) => conflicts.push(format!(
            "la activity '{other}' es personalizada; solo se migra \
             {NATIVE_ACTIVITY}."
        )),
        None => conflicts
            .push("no se encontró <activity android:name=...>; revisá el manifest.".to_string()),
    }

    if !descriptions.is_empty() {
        edits.push(Edit {
            relative: "android/app/src/main/AndroidManifest.xml",
            updated,
            description: descriptions.join("; "),
        });
    }
}

fn plan_gradle(
    snapshot: &Snapshot,
    original: &str,
    edits: &mut Vec<Edit>,
    conflicts: &mut Vec<String>,
) -> Result<(), SyncError> {
    let engine_java = snapshot.engine_java_dir().map_err(SyncError::Validation)?;
    let action_mode = engine_java.join(ENGINE_ACTION_MODE_JAVA);
    if !action_mode.is_file() {
        return Err(SyncError::Validation(format!(
            "el crate engine no contiene {}; sin esa clase el APK con \
             classes.dex no podría usar el puente IME/ActionMode.",
            action_mode.display()
        )));
    }

    if snapshot.source_set_matches(&engine_java) {
        return Ok(());
    }
    let Some(gradle) = &snapshot.gradle else {
        return Err(SyncError::Validation(
            "el build.gradle.kts no se pudo parsear; revisalo manualmente.".to_string(),
        ));
    };
    if let Some(missing) = snapshot.missing_engine_java() {
        conflicts.push(format!(
            "build.gradle.kts busca las clases Java del motor en '{missing}', que no \
             existe. Corregilo con `nui sync engine --apply`."
        ));
        return Ok(());
    }
    if gradle.has_source_sets {
        conflicts.push(
            "build.gradle.kts ya tiene un bloque/llamada `sourceSets` que no \
             apunta a engine/android/java; no se reescribe un source set \
             personalizado."
                .to_string(),
        );
        return Ok(());
    }

    let source_path = snapshot
        .engine_java_source_path()
        .map_err(SyncError::Validation)?;
    let Some(updated) = scaffold::insert_java_source_set(original, &source_path) else {
        conflicts.push(
            "no se encontró un bloque `android { ... }` balanceado con un \
             punto de inserción seguro en build.gradle.kts; no se modifica."
                .to_string(),
        );
        return Ok(());
    };
    // Verificación estructural: el texto resultante debe contener el srcDir.
    if !updated.contains("java.srcDir") {
        return Err(SyncError::Validation(
            "la inserción del source set no produjo un java.srcDir visible; \
             se aborta sin escribir."
                .to_string(),
        ));
    }
    edits.push(Edit {
        relative: "android/app/build.gradle.kts",
        updated,
        description: format!(
            "añadir sourceSets main.java.srcDir(rootProject.file(\"{source_path}\"))"
        ),
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Escritura atómica por archivo
// ---------------------------------------------------------------------------

fn preflight_target(root: &Path, relative: &str) -> Result<(), SyncError> {
    let target = root.join(relative);
    if !target.starts_with(root) {
        return Err(SyncError::Validation(format!(
            "la ruta '{}' queda fuera del proyecto '{}'.",
            target.display(),
            root.display()
        )));
    }
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(SyncError::Validation(format!(
                "'{}' es un symlink; sync no escribe a través de symlinks.",
                target.display()
            )));
        }
        Ok(meta) if !meta.is_file() => {
            return Err(SyncError::Validation(format!(
                "'{}' no es un archivo regular.",
                target.display()
            )));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(SyncError::Validation(format!(
                "no se pudo comprobar '{}': {e}",
                target.display()
            )));
        }
    }
    check_parent_chain(root, target.parent().unwrap_or(root))
}

fn check_parent_chain(root: &Path, parent: &Path) -> Result<(), SyncError> {
    let relative = parent.strip_prefix(root).map_err(|_| {
        SyncError::Validation(format!(
            "el padre '{}' queda fuera del proyecto '{}'.",
            parent.display(),
            root.display()
        ))
    })?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(SyncError::Validation(format!(
                    "el directorio '{}' es un symlink; sync no escribe fuera \
                     del proyecto.",
                    current.display()
                )));
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(SyncError::Validation(format!(
                    "el componente '{}' no es un directorio.",
                    current.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(SyncError::Validation(format!(
                    "no se pudo comprobar '{}': {e}",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

fn write_atomic(root: &Path, relative: &str, content: &str) -> Result<(), String> {
    let target = root.join(relative);
    let parent = target
        .parent()
        .ok_or_else(|| format!("la ruta '{}' no tiene padre.", target.display()))?;
    ensure_dirs(root, parent)?;

    // Revalidación justo antes de escribir (el preflight ya lo comprobó).
    if let Ok(meta) = fs::symlink_metadata(&target)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(format!(
            "'{}' es un symlink o no es un archivo regular; no se reemplaza.",
            target.display()
        ));
    }

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("nombre no UTF-8 en '{}'.", target.display()))?;
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{file_name}.nui-tmp-{}-{counter}",
        std::process::id()
    ));

    let mut handle = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| format!("no se pudo crear '{}': {e}", temp.display()))?;
    if let Err(e) = handle.write_all(content.as_bytes()) {
        drop(handle);
        let _ = fs::remove_file(&temp);
        return Err(format!("no se pudo escribir '{}': {e}", temp.display()));
    }
    if let Err(e) = handle.sync_all() {
        drop(handle);
        let _ = fs::remove_file(&temp);
        return Err(format!("no se pudo sincronizar '{}': {e}", temp.display()));
    }
    drop(handle);

    if let Ok(meta) = fs::metadata(&target) {
        let _ = fs::set_permissions(&temp, meta.permissions());
    }

    if let Err(e) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "no se pudo reemplazar '{}' de forma atómica: {e}",
            target.display()
        ));
    }
    Ok(())
}

fn ensure_dirs(root: &Path, parent: &Path) -> Result<(), String> {
    let relative = parent
        .strip_prefix(root)
        .map_err(|_| format!("'{}' queda fuera del proyecto.", parent.display()))?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "el directorio '{}' es un symlink; no se sigue.",
                    current.display()
                ));
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(format!(
                    "el componente '{}' existe y no es un directorio.",
                    current.display()
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|e| {
                    format!(
                        "no se pudo crear el directorio '{}': {e}",
                        current.display()
                    )
                })?;
            }
            Err(e) => {
                return Err(format!("no se pudo comprobar '{}': {e}", current.display()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const ENGINE_JAVA: &str = "com/thinkly/engine/android/ActionModeNativeActivity.java";

    fn temp_root(label: &str) -> PathBuf {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "uidectl-sync-{label}-{}-{counter}",
            std::process::id()
        ))
    }

    #[derive(Debug, Clone, Copy)]
    enum Fixture {
        Correct,
        Legacy,
        CustomActivity,
        CustomSourceSet,
        MissingEngine,
        WorkspaceEngine,
        UnknownVersion,
    }

    fn fixture(label: &str, kind: Fixture) -> PathBuf {
        let root = temp_root(label);
        let _ = fs::remove_dir_all(&root);
        let engine = root.join("engine");
        let java = engine.join("android/java");
        fs::create_dir_all(java.join("com/thinkly/engine/android")).expect("engine java");
        fs::write(
            java.join(ENGINE_JAVA),
            "package com.thinkly.engine.android;\n",
        )
        .expect("clase Java");
        fs::write(engine.join("Cargo.toml"), "[package]\nname = \"engine\"\n")
            .expect("Cargo engine");

        let engine_line = match kind {
            Fixture::MissingEngine => "engine = { path = \"engine-que-no-existe\" }".to_string(),
            Fixture::WorkspaceEngine => "engine = { workspace = true }".to_string(),
            _ => "engine = { path = \"engine\" }".to_string(),
        };
        fs::write(
            root.join("Cargo.toml"),
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                 [lib]\nname = \"app_lib\"\ncrate-type = [\"cdylib\", \"rlib\"]\n\n\
                 [dependencies]\n{engine_line}\n"
            ),
        )
        .expect("Cargo app");

        let (has_code, activity) = match kind {
            Fixture::Correct => ("true", ACTION_MODE_ACTIVITY),
            _ => ("false", NATIVE_ACTIVITY),
        };
        fs::create_dir_all(root.join("android/app/src/main/res/values")).expect("android");
        fs::write(
            root.join("android/app/src/main/AndroidManifest.xml"),
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
                 <manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n\
                 <application android:label=\"App\" android:hasCode=\"{has_code}\" \
                 android:theme=\"@style/AppTheme\">\n\
                 <activity android:name=\"{activity}\" android:exported=\"true\" \
                 android:configChanges=\"orientation|screenSize\">\n\
                 <meta-data android:name=\"android.app.lib_name\" android:value=\"app_lib\" />\n\
                 <intent-filter>\n\
                 <action android:name=\"android.intent.action.MAIN\" />\n\
                 <category android:name=\"android.intent.category.LAUNCHER\" />\n\
                 </intent-filter>\n\
                 </activity>\n\
                 </application>\n\
                 </manifest>\n"
            ),
        )
        .expect("manifest");
        fs::write(
            root.join("android/app/src/main/res/values/themes.xml"),
            "<resources/>\n",
        )
        .expect("tema");

        let source_sets = match kind {
            Fixture::Correct => {
                "    sourceSets {\n        getByName(\"main\") {\n            \
                 java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n    }\n"
            }
            Fixture::CustomSourceSet => {
                "    sourceSets {\n        getByName(\"main\") {\n            \
                 java.srcDir(rootProject.file(\"../otro/java\"))\n        }\n    }\n"
            }
            _ => "",
        };
        fs::write(
            root.join("android/app/build.gradle.kts"),
            format!(
                "plugins {{ id(\"com.android.application\") }}\n\nandroid {{\n    \
                 namespace = \"com.ejemplo.app\"\n    compileSdk = 35\n\n    \
                 defaultConfig {{\n        applicationId = \"com.ejemplo.app\"\n        \
                 minSdk = 26\n        targetSdk = 35\n        versionCode = 7\n        \
                 versionName = \"9.9.9\"\n        ndk {{ abiFilters += \"x86_64\" }}\n    }}\n\n\
                 {source_sets}\n    buildTypes {{\n        release {{ isMinifyEnabled = false }}\n    }}\n}}\n"
            ),
        )
        .expect("gradle");
        fs::write(
            root.join("android/settings.gradle.kts"),
            "include(\":app\")\n",
        )
        .expect("settings");
        fs::create_dir_all(root.join("android/gradle/wrapper")).expect("wrapper");
        fs::write(
            root.join("android/gradle/wrapper/gradle-wrapper.properties"),
            "distributionUrl=https://services.gradle.org/distributions/gradle-8.9-bin.zip\n",
        )
        .expect("wrapper props");
        fs::write(root.join("android/gradlew"), "#!/bin/sh\n").expect("gradlew");
        fs::write(
            root.join("android/gradle/wrapper/gradle-wrapper.jar"),
            b"PK",
        )
        .expect("wrapper jar");

        match kind {
            Fixture::Correct => {
                fs::create_dir_all(root.join(".nui")).expect(".nui");
                fs::write(
                    root.join(".nui/scaffold.toml"),
                    scaffold::marker_contents(&["android"]),
                )
                .expect("marker");
            }
            Fixture::UnknownVersion => {
                fs::create_dir_all(root.join(".nui")).expect(".nui");
                fs::write(
                    root.join(".nui/scaffold.toml"),
                    format!(
                        "version = {}\nplatforms = [\"android\"]\n",
                        MARKER_VERSION + 1
                    ),
                )
                .expect("marker futuro");
            }
            _ => {}
        }
        root
    }

    fn read(root: &Path, rel: &str) -> String {
        fs::read_to_string(root.join(rel)).expect("leer archivo del fixture")
    }

    #[test]
    fn plan_legacy_no_escribe() {
        let root = fixture("plan-legacy", Fixture::Legacy);
        let before_manifest = read(&root, "android/app/src/main/AndroidManifest.xml");
        let before_gradle = read(&root, "android/app/build.gradle.kts");

        let report = run(&root, SyncMode::Plan).expect("plan");
        assert_eq!(report.status, SyncStatus::Migratable);
        assert_eq!(report.writes, 0);
        assert!(report.conflicts.is_empty());
        assert!(
            report
                .edits
                .iter()
                .any(|e| e.file.ends_with("AndroidManifest.xml"))
        );
        assert!(
            report
                .edits
                .iter()
                .any(|e| e.file.ends_with("build.gradle.kts"))
        );
        assert!(report.edits.iter().any(|e| e.file == ".nui/scaffold.toml"));

        assert_eq!(
            read(&root, "android/app/src/main/AndroidManifest.xml"),
            before_manifest
        );
        assert_eq!(read(&root, "android/app/build.gradle.kts"), before_gradle);
        assert!(!root.join(".nui/scaffold.toml").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn check_legacy_no_escribe_y_reporta_drift() {
        let root = fixture("check-legacy", Fixture::Legacy);
        let before = read(&root, "android/app/src/main/AndroidManifest.xml");
        let report = run(&root, SyncMode::Check).expect("check");
        assert_eq!(report.status, SyncStatus::Migratable);
        assert_eq!(report.writes, 0);
        assert_eq!(
            read(&root, "android/app/src/main/AndroidManifest.xml"),
            before
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_migra_legacy_y_es_idempotente() {
        let root = fixture("apply-legacy", Fixture::Legacy);
        let report = run(&root, SyncMode::Apply).expect("apply");
        assert_eq!(report.status, SyncStatus::Migratable);
        assert_eq!(report.writes, 3, "{report:?}");

        let manifest = read(&root, "android/app/src/main/AndroidManifest.xml");
        assert!(manifest.contains("android:hasCode=\"true\""), "{manifest}");
        assert!(manifest.contains(ACTION_MODE_ACTIVITY), "{manifest}");
        assert!(manifest.contains("android:value=\"app_lib\""), "{manifest}");
        assert!(
            manifest.contains("android:theme=\"@style/AppTheme\""),
            "{manifest}"
        );
        assert!(manifest.contains("android:exported=\"true\""), "{manifest}");
        assert!(
            manifest.contains("android:configChanges=\"orientation|screenSize\""),
            "{manifest}"
        );

        let gradle = read(&root, "android/app/build.gradle.kts");
        assert!(gradle.contains("sourceSets"), "{gradle}");
        assert!(
            gradle.contains("java.srcDir(rootProject.file(\"../engine/android/java\"))"),
            "{gradle}"
        );
        // Preservación de identidad/config.
        for expected in [
            "namespace = \"com.ejemplo.app\"",
            "applicationId = \"com.ejemplo.app\"",
            "compileSdk = 35",
            "minSdk = 26",
            "targetSdk = 35",
            "versionCode = 7",
            "versionName = \"9.9.9\"",
            "abiFilters += \"x86_64\"",
        ] {
            assert!(gradle.contains(expected), "falta {expected}: {gradle}");
        }

        let marker = read(&root, ".nui/scaffold.toml");
        assert_eq!(marker, "version = 2\nplatforms = [\"android\"]\n");

        // Rust no se toca (no existe en el fixture, pero tampoco se crea).
        assert!(!root.join("src").exists());

        let second = run(&root, SyncMode::Apply).expect("segundo apply");
        assert_eq!(second.status, SyncStatus::Identical, "{second:?}");
        assert_eq!(second.writes, 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn correcto_es_identico_sin_escritura() {
        let root = fixture("correcto", Fixture::Correct);
        let before = read(&root, "android/app/src/main/AndroidManifest.xml");
        let report = run(&root, SyncMode::Apply).expect("apply");
        assert_eq!(report.status, SyncStatus::Identical, "{report:?}");
        assert_eq!(report.writes, 0);
        assert_eq!(
            read(&root, "android/app/src/main/AndroidManifest.xml"),
            before
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn activity_personalizada_es_conflicto_sin_escritura() {
        let root = fixture("custom-activity", Fixture::CustomActivity);
        let path = root.join("android/app/src/main/AndroidManifest.xml");
        let custom = read(&root, "android/app/src/main/AndroidManifest.xml")
            .replace(NATIVE_ACTIVITY, "com.ejemplo.MainActivity");
        fs::write(&path, &custom).expect("manifest custom");

        let report = run(&root, SyncMode::Apply).expect("apply");
        assert_eq!(report.status, SyncStatus::Custom);
        assert_eq!(report.writes, 0);
        assert!(!report.conflicts.is_empty());
        assert_eq!(
            read(&root, "android/app/src/main/AndroidManifest.xml"),
            custom
        );
        assert!(!root.join(".nui/scaffold.toml").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_set_personalizado_es_conflicto() {
        let root = fixture("custom-source", Fixture::CustomSourceSet);
        let before = read(&root, "android/app/build.gradle.kts");
        let report = run(&root, SyncMode::Apply).expect("apply");
        assert_eq!(report.status, SyncStatus::Custom);
        assert_eq!(report.writes, 0);
        assert_eq!(read(&root, "android/app/build.gradle.kts"), before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_set_solo_en_android_test_es_conflicto_sin_escritura() {
        let root = fixture("android-test-source", Fixture::Legacy);
        let gradle = "android {\n    sourceSets {\n        getByName(\"androidTest\") {\n            \
                      java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n    }\n}\n"
            .to_string();
        fs::write(root.join("android/app/build.gradle.kts"), &gradle).expect("gradle");
        let report = run(&root, SyncMode::Apply).expect("apply");
        assert_eq!(report.status, SyncStatus::Custom);
        assert_eq!(report.writes, 0);
        assert_eq!(read(&root, "android/app/build.gradle.kts"), gradle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gradle_sin_ancla_android_es_conflicto_sin_escritura() {
        let root = fixture("sin-ancla", Fixture::Legacy);
        let sin_android = "dependencies {\n    implementation(\"x\")\n}\n".to_string();
        fs::write(root.join("android/app/build.gradle.kts"), &sin_android)
            .expect("gradle sin android");
        let report = run(&root, SyncMode::Apply).expect("apply");
        assert_eq!(report.status, SyncStatus::Custom);
        assert_eq!(report.writes, 0);
        assert!(
            report
                .conflicts
                .iter()
                .any(|conflict| conflict.contains("android {")),
            "{report:?}"
        );
        assert_eq!(read(&root, "android/app/build.gradle.kts"), sin_android);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn engine_inexistente_es_error_de_validacion() {
        let root = fixture("missing-engine", Fixture::MissingEngine);
        let err = run(&root, SyncMode::Plan).expect_err("engine inexistente");
        assert_eq!(err.exit_code(), 1, "{err:?}");
        assert!(err.message().contains("engine"), "{err:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn engine_workspace_es_error_con_instruccion_de_path_local() {
        let root = fixture("workspace-engine", Fixture::WorkspaceEngine);
        let err = run(&root, SyncMode::Plan).expect_err("engine workspace");
        assert_eq!(err.exit_code(), 1, "{err:?}");
        let message = err.message();
        assert!(message.contains("path local"), "{message}");
        assert!(message.contains("Cargo"), "{message}");
        assert!(!message.contains("no existe"), "{message}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn version_futura_es_error_4() {
        let root = fixture("version-futura", Fixture::UnknownVersion);
        let err = run(&root, SyncMode::Plan).expect_err("versión futura");
        assert_eq!(err.exit_code(), 4, "{err:?}");
        assert!(err.message().contains("Actualizá nui"), "{err:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_fuera_del_proyecto_no_se_sigue() {
        use std::os::unix::fs::symlink;

        let root = fixture("symlink", Fixture::Legacy);
        let victim = temp_root("symlink-victima");
        let _ = fs::remove_dir_all(&victim);
        fs::create_dir_all(&victim).expect("victima");
        let victim_file = victim.join("AndroidManifest.xml");
        let legacy_manifest = read(&root, "android/app/src/main/AndroidManifest.xml");
        fs::write(&victim_file, &legacy_manifest).expect("victima manifest");

        let manifest = root.join("android/app/src/main/AndroidManifest.xml");
        fs::remove_file(&manifest).expect("quitar manifest");
        symlink(&victim_file, &manifest).expect("symlink manifest");

        let err = run(&root, SyncMode::Apply).expect_err("symlink");
        assert_eq!(err.exit_code(), 1, "{err:?}");
        assert!(err.message().contains("symlink"), "{err:?}");
        assert_eq!(
            fs::read_to_string(&victim_file).expect("victima intacta"),
            legacy_manifest
        );

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&victim);
    }

    #[test]
    fn apply_conserva_launch_mode_del_usuario_y_no_lo_agrega() {
        for (label, mode) in [
            ("sync-lm-standard", Some("standard")),
            ("sync-lm-task", Some("singleTask")),
            ("sync-lm-top", Some("singleTop")),
            ("sync-lm-ausente", None),
        ] {
            let root = fixture(label, Fixture::Legacy);
            let path = root.join("android/app/src/main/AndroidManifest.xml");
            let original = read(&root, "android/app/src/main/AndroidManifest.xml");
            let customized = match mode {
                Some(mode) => original.replacen(
                    "android:exported=\"true\"",
                    &format!("android:exported=\"true\" android:launchMode=\"{mode}\""),
                    1,
                ),
                None => original.clone(),
            };
            fs::write(&path, &customized).expect("manifest");
            let report = run(&root, SyncMode::Apply).expect("apply");
            assert_eq!(report.status, SyncStatus::Migratable, "{label}");
            let after = read(&root, "android/app/src/main/AndroidManifest.xml");
            assert_eq!(
                scaffold::engine_activity_launch_mode(&after),
                scaffold::LaunchModeReport::Found {
                    activity: ACTION_MODE_ACTIVITY.to_string(),
                    mode: mode.map(str::to_string),
                },
                "{label}: {after}"
            );
            // Segunda pasada: idempotente y sin tocar el manifest.
            let again = run(&root, SyncMode::Apply).expect("apply 2");
            assert_eq!(again.writes, 0, "{label}: {again:?}");
            assert_eq!(
                read(&root, "android/app/src/main/AndroidManifest.xml"),
                after
            );
            let _ = fs::remove_dir_all(&root);
        }
    }
}
