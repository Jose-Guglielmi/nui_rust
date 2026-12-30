//! `nui doctor`: diagnóstico **estático** del proyecto Cargo + scaffold Android.
//!
//! A diferencia del doctor de entorno histórico, este flujo no ejecuta Cargo,
//! Gradle, ADB, rustup, red ni ningún otro proceso. Solo lee archivos del
//! proyecto y parsea su estructura:
//!
//! - `Cargo.toml`: paquete, `[lib]` cdylib y dependencia `engine` por path.
//! - `engine/android/java`: clases Java del motor (IME/ActionMode).
//! - `AndroidManifest.xml`: `hasCode`, activity, `lib_name`, tema y launcher.
//! - `build.gradle.kts`: `applicationId`, `namespace`, SDK, ABI y source set.
//! - wrapper de Gradle, `settings.gradle.kts` y marcador `.nui/scaffold.toml`.
//!
//! Cada check se clasifica como OK, warning, error bloqueante, legacy migrable
//! o personalizado no auto-corregible. Solo los bloqueantes hacen que el
//! comando salga con código distinto de cero.

use std::fs;
use std::path::Path;

use crate::scaffold::{
    ACTION_MODE_ACTIVITY, ENGINE_ACTION_MODE_JAVA, LaunchModeReport, MARKER_VERSION,
    NATIVE_ACTIVITY, Snapshot, engine_activity_launch_mode,
};

/// Clasificación de un check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Cumple.
    Ok,
    /// Funciona pero conviene revisar.
    Warning,
    /// Impide compilar/empaquetar correctamente.
    Blocking,
    /// El scaffold viejo se puede migrar con `nui sync android --apply`.
    Legacy,
    /// Personalización que `sync` no debe tocar.
    Custom,
}

impl Status {
    fn symbol(self) -> &'static str {
        match self {
            Status::Ok => "✔",
            Status::Warning => "⚠",
            Status::Blocking => "✘",
            Status::Legacy => "↻",
            Status::Custom => "✎",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Status::Ok => "OK",
            Status::Warning => "warning",
            Status::Blocking => "BLOQUEANTE",
            Status::Legacy => "legacy migrable",
            Status::Custom => "personalizado",
        }
    }
}

/// Un diagnóstico individual.
#[derive(Debug, Clone)]
pub struct Check {
    /// Nombre corto.
    pub name: String,
    /// Clasificación.
    pub status: Status,
    /// Detalle legible.
    pub detail: String,
    /// Acción sugerida (cuando aplica).
    pub hint: Option<String>,
}

fn check(name: &str, status: Status, detail: impl Into<String>, hint: Option<&str>) -> Check {
    Check {
        name: name.to_string(),
        status,
        detail: detail.into(),
        hint: hint.map(str::to_string),
    }
}

/// Ejecuta todos los checks estáticos del proyecto.
pub fn diagnose(root: &Path) -> Vec<Check> {
    let snapshot = Snapshot::load(root);
    let mut checks = Vec::new();

    if !snapshot.read_errors.is_empty() {
        checks.push(check(
            "lectura",
            Status::Blocking,
            snapshot.read_errors.join(" · "),
            Some("Revisá permisos/rutas del proyecto antes de compilar."),
        ));
    }

    // Una app sin `android/` es solo de escritorio: no hay nada que bloquear.
    let desktop_only = snapshot.cargo.is_some() && !snapshot.root.join("android").exists();
    check_cargo(&snapshot, desktop_only, &mut checks);
    check_engine(&snapshot, &mut checks);
    if desktop_only {
        checks.push(check(
            "Android",
            Status::Warning,
            "la app no tiene android/: es solo de escritorio",
            Some("Para agregar Android creá una app con `nui new` y copiá su carpeta android/."),
        ));
        return checks;
    }
    check_manifest(&snapshot, &mut checks);
    check_gradle(&snapshot, &mut checks);
    check_wrapper(&snapshot, &mut checks);
    check_marker(&snapshot, &mut checks);

    checks
}

fn check_cargo(snapshot: &Snapshot, desktop_only: bool, checks: &mut Vec<Check>) {
    let Some(cargo) = &snapshot.cargo else {
        checks.push(check(
            "Cargo.toml",
            Status::Blocking,
            "no se encontró/parseó Cargo.toml en la raíz del proyecto",
            Some("Indicá la raíz del crate con --project o ejecutá nui desde ella."),
        ));
        return;
    };
    checks.push(check(
        "Cargo.toml",
        Status::Ok,
        format!(
            "{} (paquete {}{}{})",
            snapshot.root.join("Cargo.toml").display(),
            cargo.package_name.as_deref().unwrap_or("?"),
            cargo
                .version
                .as_deref()
                .map(|v| format!(" v{v}"))
                .unwrap_or_default(),
            if cargo.has_workspace {
                ", workspace propio"
            } else {
                ""
            }
        ),
        None,
    ));
    if let Some(edition) = &cargo.edition {
        checks.push(check(
            "edition",
            Status::Ok,
            format!("edition = {edition}"),
            None,
        ));
    }
    match &cargo.package_name {
        Some(name) => checks.push(check(
            "paquete Cargo",
            Status::Ok,
            format!("name = {name}"),
            None,
        )),
        None => checks.push(check(
            "paquete Cargo",
            Status::Blocking,
            "no se pudo leer [package] name",
            Some("Declará [package] name = \"...\" en Cargo.toml."),
        )),
    }
    if cargo.is_cdylib() {
        checks.push(check(
            "cdylib",
            Status::Ok,
            "crate-type incluye cdylib",
            None,
        ));
    } else if !desktop_only {
        checks.push(check(
            "cdylib",
            Status::Blocking,
            "crate-type no incluye cdylib",
            Some("Android necesita [lib] crate-type = [\"cdylib\", \"rlib\"]."),
        ));
    }
}

fn check_engine(snapshot: &Snapshot, checks: &mut Vec<Check>) {
    let engine_dependency = snapshot
        .cargo
        .as_ref()
        .and_then(|cargo| cargo.engine.as_ref());
    if let Some(crate::scaffold::Dependency::Unresolvable(raw)) = engine_dependency {
        checks.push(check(
            "engine (path)",
            Status::Blocking,
            format!(
                "engine no es una dependencia path local (`{raw}`); doctor no \
                 puede ubicar engine/android/java sin ejecutar Cargo ni red."
            ),
            Some("Declará engine como dependencia path local en Cargo.toml."),
        ));
    } else {
        match snapshot.engine_dir() {
            Ok(engine) => {
                let manifest = engine.join("Cargo.toml");
                let package = fs::read_to_string(&manifest)
                    .ok()
                    .map(|text| crate::scaffold::parse_cargo(&text))
                    .and_then(|info| info.package_name);
                match package {
                    Some(name) if name == "engine" => checks.push(check(
                        "engine (path)",
                        Status::Ok,
                        format!("{}", engine.display()),
                        None,
                    )),
                    Some(name) => checks.push(check(
                        "engine (path)",
                        Status::Warning,
                        format!(
                            "la ruta apunta al paquete '{name}', no a 'engine' ({})",
                            engine.display()
                        ),
                        Some("Verificá que la dependencia engine apunte al crate del motor."),
                    )),
                    None => checks.push(check(
                        "engine (path)",
                        Status::Blocking,
                        format!("no se pudo leer [package] name de {}", manifest.display()),
                        Some("Verificá que el path de engine contenga un Cargo.toml válido."),
                    )),
                }
            }
            Err(message) => checks.push(check(
                "engine (path)",
                Status::Blocking,
                message,
                Some(if engine_dependency.is_some() {
                    "Si moviste la app o el motor: `nui sync engine --apply`."
                } else {
                    "Declará engine como dependencia path local en Cargo.toml."
                }),
            )),
        }
    }

    // `ui` también debe ser path y existir como crate para no dar un OK falso.
    match snapshot.cargo.as_ref().and_then(|cargo| cargo.ui.as_ref()) {
        Some(crate::scaffold::Dependency::Path(raw)) => {
            let candidate = snapshot.root.join(raw);
            match crate::paths::canonicalize(&candidate) {
                Ok(dir) if dir.is_dir() && dir.join("Cargo.toml").is_file() => checks.push(check(
                    "ui (path)",
                    Status::Ok,
                    format!("{}", dir.display()),
                    None,
                )),
                Ok(dir) if dir.is_dir() => checks.push(check(
                    "ui (path)",
                    Status::Blocking,
                    format!(
                        "la dependencia ui apunta a '{}', que no contiene Cargo.toml",
                        dir.display()
                    ),
                    Some("Corregí el path de ui o indicá otra copia del crate."),
                )),
                Ok(_) => checks.push(check(
                    "ui (path)",
                    Status::Blocking,
                    format!(
                        "la dependencia ui apunta a '{}', que no es un directorio",
                        candidate.display()
                    ),
                    Some("Corregí el path de ui en Cargo.toml."),
                )),
                Err(e) => checks.push(check(
                    "ui (path)",
                    Status::Blocking,
                    format!(
                        "la dependencia ui apunta a '{}', que no se pudo resolver: {e}",
                        candidate.display()
                    ),
                    Some("Verificá que el path de ui exista en el checkout."),
                )),
            }
        }
        Some(crate::scaffold::Dependency::Unresolvable(raw)) => checks.push(check(
            "ui (path)",
            Status::Warning,
            format!("la dependencia ui no es path (`{raw}`)"),
            Some("Sin path local no se puede auditar el checkout de ui sin Cargo/red."),
        )),
        None => checks.push(check(
            "ui (path)",
            Status::Warning,
            "Cargo.toml no declara la dependencia `ui`",
            None,
        )),
    }

    match snapshot.engine_java_dir() {
        Ok(java) => {
            let class = java.join(ENGINE_ACTION_MODE_JAVA);
            if class.is_file() {
                checks.push(check(
                    "engine/android/java",
                    Status::Ok,
                    format!("{}", java.display()),
                    None,
                ));
            } else {
                checks.push(check(
                    "engine/android/java",
                    Status::Blocking,
                    format!("falta {}", class.display()),
                    Some(
                        "El APK con classes.dex necesita ActionModeNativeActivity.java \
                         en el crate engine.",
                    ),
                ));
            }
        }
        Err(message) => checks.push(check(
            "engine/android/java",
            Status::Blocking,
            message,
            Some("Usá un checkout de engine que incluya android/java."),
        )),
    }
}

/// `android:launchMode` de la Activity del motor. Solo informa: nunca
/// bloquea ni modifica el manifest, y respeta las políticas personalizadas.
fn check_launch_mode(manifest_text: &str, checks: &mut Vec<Check>) {
    const NAME: &str = "manifest launchMode";
    const ADD_HINT: &str = "Agregá android:launchMode=\"singleTop\" al <activity> del motor. \
         Sin eso, abrir la app otra vez desde el launcher o desde un intent con la app \
         arriba crea una segunda Activity del motor, que solo reenvía el intent y se cierra \
         (ver ANDROID.md, «launchMode»).";
    let (activity, mode) = match engine_activity_launch_mode(manifest_text) {
        LaunchModeReport::Found { activity, mode } => (activity, mode),
        LaunchModeReport::NoEngineActivity => {
            checks.push(check(
                NAME,
                Status::Custom,
                "no se identificó la Activity del motor (ni ActionModeNativeActivity/\
                 NativeActivity ni una con meta-data android.app.lib_name); \
                 no se verifica launchMode",
                Some("Si usás una Activity propia, revisá su launchMode manualmente."),
            ));
            return;
        }
        LaunchModeReport::Invalid(reason) => {
            checks.push(check(
                NAME,
                Status::Warning,
                format!("no se pudo verificar launchMode: {reason}"),
                Some("Corregí el XML de AndroidManifest.xml y volvé a ejecutar nui doctor."),
            ));
            return;
        }
    };
    match mode.as_deref() {
        Some("singleTop") => checks.push(check(
            NAME,
            Status::Ok,
            format!("android:launchMode=\"singleTop\" en {activity}"),
            None,
        )),
        None => checks.push(check(
            NAME,
            Status::Warning,
            format!(
                "{activity} no declara android:launchMode (equivale a standard); \
                 se recomienda singleTop"
            ),
            Some(ADD_HINT),
        )),
        Some("standard") => checks.push(check(
            NAME,
            Status::Warning,
            format!("{activity} usa android:launchMode=\"standard\"; se recomienda singleTop"),
            Some(ADD_HINT),
        )),
        Some(policy @ ("singleTask" | "singleInstance" | "singleInstancePerTask")) => {
            checks.push(check(
                NAME,
                Status::Custom,
                format!(
                    "{activity} usa android:launchMode=\"{policy}\": política personalizada \
                     con otras consecuencias para la navegación y el back stack; \
                     nui no la modifica"
                ),
                Some("Se respeta tu configuración. Revisá ANDROID.md si querés volver a singleTop."),
            ));
        }
        Some(value) if value.starts_with("${") || value.starts_with('@') || value.starts_with('?') => {
            checks.push(check(
                NAME,
                Status::Warning,
                format!(
                    "android:launchMode=\"{value}\" es un placeholder o recurso: \
                     no se pudo verificar estáticamente"
                ),
                Some("Comprobá el manifest final del APK (aapt2 dump xmltree)."),
            ));
        }
        Some(other) => checks.push(check(
            NAME,
            Status::Custom,
            format!("android:launchMode=\"{other}\" no es un valor reconocido"),
            Some("Revisá el valor; los válidos son standard, singleTop, singleTask, singleInstance y singleInstancePerTask."),
        )),
    }
}

fn check_manifest(snapshot: &Snapshot, checks: &mut Vec<Check>) {
    let Some(info) = &snapshot.manifest else {
        checks.push(check(
            "AndroidManifest.xml",
            Status::Blocking,
            "no existe o no se pudo leer android/app/src/main/AndroidManifest.xml",
            Some("Generá el scaffold con nui new o revisá la ruta del proyecto."),
        ));
        return;
    };
    checks.push(check(
        "AndroidManifest.xml",
        Status::Ok,
        "manifest presente",
        None,
    ));

    match info.has_code.as_deref() {
        Some("true") => checks.push(check(
            "manifest hasCode",
            Status::Ok,
            "android:hasCode=\"true\" (clases Java del motor en classes.dex)",
            None,
        )),
        Some("false") => checks.push(check(
            "manifest hasCode",
            Status::Legacy,
            "android:hasCode=\"false\" (el APK no empaqueta classes.dex)",
            Some("Migrá con `nui sync android --apply`."),
        )),
        Some(other) => checks.push(check(
            "manifest hasCode",
            Status::Custom,
            format!("android:hasCode=\"{other}\" no reconocido"),
            Some("Revisá el manifest manualmente."),
        )),
        None => checks.push(check(
            "manifest hasCode",
            Status::Custom,
            "el <application> no declara android:hasCode",
            Some("Agregá android:hasCode=\"true\" manualmente o regenerá el scaffold."),
        )),
    }

    match info.activity.as_deref() {
        Some(ACTION_MODE_ACTIVITY) => checks.push(check(
            "manifest activity",
            Status::Ok,
            format!(
                "{ACTION_MODE_ACTIVITY} (exported={}, configChanges={})",
                info.exported.as_deref().unwrap_or("?"),
                info.config_changes.is_some()
            ),
            None,
        )),
        Some(NATIVE_ACTIVITY) => checks.push(check(
            "manifest activity",
            Status::Legacy,
            format!("{NATIVE_ACTIVITY} (sin puente IME/ActionMode)"),
            Some(
                "Migrá a com.thinkly.engine.android.ActionModeNativeActivity con \
                 `nui sync android --apply`.",
            ),
        )),
        Some(other) => checks.push(check(
            "manifest activity",
            Status::Custom,
            format!("activity personalizada: {other}"),
            Some("nui sync no reemplaza activities personalizadas."),
        )),
        None => checks.push(check(
            "manifest activity",
            Status::Custom,
            "no se encontró <activity android:name=...>",
            Some("Revisá el manifest manualmente."),
        )),
    }

    if let Some(text) = &snapshot.manifest_text {
        check_launch_mode(text, checks);
    }

    // Coherencia crate/lib/manifest.
    let cargo = snapshot.cargo.as_ref();
    let expected = cargo.and_then(|info| info.lib_target());
    match (&info.lib_name, &expected) {
        (Some(actual), Some(expected)) if actual == expected => checks.push(check(
            "lib_name",
            Status::Ok,
            format!("android.app.lib_name = {actual}"),
            None,
        )),
        (Some(actual), Some(expected)) => checks.push(check(
            "lib_name",
            Status::Blocking,
            format!(
                "lib_name '{actual}' ≠ target Cargo '{expected}'; la \
                 NativeActivity buscaría lib{actual}.so"
            ),
            Some("Alineá [lib] name de Cargo.toml con android.app.lib_name."),
        )),
        (None, _) => checks.push(check(
            "lib_name",
            Status::Blocking,
            "falta meta-data android.app.lib_name",
            Some("Agregá android.app.lib_name con el nombre del cdylib."),
        )),
        (_, None) => checks.push(check(
            "lib_name",
            Status::Warning,
            "no se pudo derivar el target de librería de Cargo",
            None,
        )),
    }

    match (&info.theme, info.has_launcher) {
        (Some(theme), true) => checks.push(check(
            "tema/launcher",
            Status::Ok,
            format!("theme = {theme}; intent-filter MAIN/LAUNCHER"),
            None,
        )),
        (None, _) => checks.push(check(
            "tema/launcher",
            Status::Warning,
            "el <application> no declara android:theme",
            Some("El scaffold generado usa @style/AppTheme."),
        )),
        (_, false) => checks.push(check(
            "tema/launcher",
            Status::Warning,
            "falta el intent-filter MAIN/LAUNCHER",
            Some("Sin launcher la app no aparece en el cajón de apps."),
        )),
    }
}

fn check_gradle(snapshot: &Snapshot, checks: &mut Vec<Check>) {
    let Some(gradle) = &snapshot.gradle else {
        checks.push(check(
            "build.gradle.kts",
            Status::Blocking,
            "no existe o no se pudo leer android/app/build.gradle.kts",
            Some("Generá el scaffold con nui new o revisá la ruta del proyecto."),
        ));
        return;
    };
    checks.push(check(
        "build.gradle.kts",
        Status::Ok,
        if gradle.has_build_types {
            "scaffold Gradle presente (buildTypes)"
        } else {
            "scaffold Gradle presente (sin buildTypes)"
        },
        None,
    ));

    match (&gradle.version_code, &gradle.version_name) {
        (Some(code), Some(name)) => checks.push(check(
            "versión Android",
            Status::Ok,
            format!("versionCode={code} versionName={name}"),
            None,
        )),
        _ => checks.push(check(
            "versión Android",
            Status::Warning,
            "faltan versionCode/versionName",
            Some("El scaffold generado declara versionCode 1 y versionName 0.1.0."),
        )),
    }

    match (&gradle.namespace, &gradle.application_id) {
        (Some(namespace), Some(app_id)) if namespace == app_id => checks.push(check(
            "namespace/applicationId",
            Status::Ok,
            app_id.to_string(),
            None,
        )),
        (Some(namespace), Some(app_id)) => checks.push(check(
            "namespace/applicationId",
            Status::Warning,
            format!("namespace '{namespace}' ≠ applicationId '{app_id}'"),
            Some("AGP lo permite, pero el scaffold generado usa el mismo valor."),
        )),
        (None, Some(app_id)) => checks.push(check(
            "namespace/applicationId",
            Status::Warning,
            format!("applicationId = {app_id}; falta namespace"),
            Some("AGP 8 requiere namespace explícito."),
        )),
        (_, None) => checks.push(check(
            "namespace/applicationId",
            Status::Blocking,
            "no se encontró applicationId",
            Some("Declará applicationId = \"com.ejemplo.app\" en defaultConfig."),
        )),
    }

    let mut sdk_problems = Vec::new();
    if gradle.compile_sdk.is_none() {
        sdk_problems.push("compileSdk");
    }
    if gradle.min_sdk.is_none() {
        sdk_problems.push("minSdk");
    }
    if gradle.target_sdk.is_none() {
        sdk_problems.push("targetSdk");
    }
    if sdk_problems.is_empty() {
        let min = gradle.min_sdk.as_deref().unwrap_or("");
        let compile = gradle.compile_sdk.as_deref().unwrap_or("");
        let target = gradle.target_sdk.as_deref().unwrap_or("");
        if min != "26" || (compile != "35" && target != "35") {
            checks.push(check(
                "SDK",
                Status::Warning,
                format!("compileSdk={compile} minSdk={min} targetSdk={target}"),
                Some("El scaffold generado usa minSdk 26 y compileSdk/targetSdk 35."),
            ));
        } else {
            checks.push(check(
                "SDK",
                Status::Ok,
                format!("compileSdk={compile} minSdk={min} targetSdk={target}"),
                None,
            ));
        }
    } else {
        checks.push(check(
            "SDK",
            Status::Warning,
            format!("faltan {}", sdk_problems.join(", ")),
            Some("Declará compileSdk, minSdk y targetSdk en build.gradle.kts."),
        ));
    }

    match &gradle.abi {
        Some(abi) => checks.push(check("ABI", Status::Ok, format!("abiFilters {abi}"), None)),
        None => checks.push(check(
            "ABI",
            Status::Warning,
            "no se encontró abiFilters",
            Some("El scaffold generado usa abiFilters += \"arm64-v8a\"."),
        )),
    }

    let engine_java = snapshot.engine_java_dir();
    match engine_java {
        Ok(engine_java) => {
            if snapshot.source_set_matches(&engine_java) {
                checks.push(check(
                    "Java source set",
                    Status::Ok,
                    format!("java.srcDir → {}", engine_java.display()),
                    None,
                ));
            } else if let Some(missing) = snapshot.missing_engine_java() {
                checks.push(check(
                    "Java source set",
                    Status::Blocking,
                    format!("java.srcDir apunta a una carpeta que no existe: {missing}"),
                    Some("Si moviste la app o el motor: `nui sync engine --apply`."),
                ));
            } else if gradle.has_source_sets {
                checks.push(check(
                    "Java source set",
                    Status::Custom,
                    "sourceSets existe pero no apunta a engine/android/java",
                    Some("nui sync no reescribe source sets personalizados."),
                ));
            } else {
                checks.push(check(
                    "Java source set",
                    Status::Legacy,
                    "falta java.srcDir(rootProject.file(\".../engine/android/java\"))",
                    Some("Migrá con `nui sync android --apply`."),
                ));
            }
        }
        Err(_) => checks.push(check(
            "Java source set",
            Status::Warning,
            "no evaluable sin una ruta local de engine",
            None,
        )),
    }
}

fn check_wrapper(snapshot: &Snapshot, checks: &mut Vec<Check>) {
    let wrapper =
        snapshot.has_gradlew && snapshot.wrapper_properties.is_some() && snapshot.has_wrapper_jar;
    if wrapper {
        checks.push(check(
            "Gradle wrapper",
            Status::Ok,
            "gradlew + wrapper.properties + wrapper.jar",
            None,
        ));
    } else {
        checks.push(check(
            "Gradle wrapper",
            Status::Warning,
            "wrapper incompleto (gradlew / gradle-wrapper.properties / .jar)",
            Some("Regenerá el scaffold o copiá el wrapper versionado."),
        ));
    }

    if snapshot.settings.is_some() {
        checks.push(check(
            "settings.gradle.kts",
            Status::Ok,
            "settings presente",
            None,
        ));
    } else {
        checks.push(check(
            "settings.gradle.kts",
            Status::Warning,
            "falta android/settings.gradle.kts",
            Some("El scaffold generado incluye settings con include(\":app\")."),
        ));
    }
}

fn check_marker(snapshot: &Snapshot, checks: &mut Vec<Check>) {
    match (&snapshot.marker, &snapshot.marker_text) {
        (Some(marker), _) => {
            if !marker.other_keys.is_empty() {
                checks.push(check(
                    "scaffold marker",
                    Status::Custom,
                    format!(
                        ".nui/scaffold.toml tiene claves ajenas: {}",
                        marker.other_keys.join(", ")
                    ),
                    Some("nui sync no reescribe un marcador personalizado."),
                ));
                return;
            }
            match marker.version {
                Some(version) if version > MARKER_VERSION => checks.push(check(
                    "scaffold marker",
                    Status::Warning,
                    format!(
                        "version = {version} es más nueva que la soportada \
                         ({MARKER_VERSION})"
                    ),
                    Some("Actualizá nui para migrar scaffolds futuros."),
                )),
                Some(version) if version < MARKER_VERSION => checks.push(check(
                    "scaffold marker",
                    Status::Legacy,
                    format!("version = {version}; se migra a {MARKER_VERSION}"),
                    Some("Migrá con `nui sync android --apply`."),
                )),
                Some(_) if marker.platforms.iter().any(|p| p == "android") => checks.push(check(
                    "scaffold marker",
                    Status::Ok,
                    "version = 2 platforms = [\"android\"]",
                    None,
                )),
                Some(_) => checks.push(check(
                    "scaffold marker",
                    Status::Legacy,
                    "version actual pero platforms no incluye android",
                    Some("Migrá el marcador con `nui sync android --apply`."),
                )),
                None => checks.push(check(
                    "scaffold marker",
                    Status::Custom,
                    ".nui/scaffold.toml no declara version",
                    Some("Corregí el marcador a version = 2."),
                )),
            }
        }
        (None, Some(_)) => checks.push(check(
            "scaffold marker",
            Status::Custom,
            ".nui/scaffold.toml no se pudo parsear",
            Some("Corregilo a `version = 2` o eliminá el archivo."),
        )),
        (None, None) => checks.push(check(
            "scaffold marker",
            Status::Legacy,
            "no hay .nui/scaffold.toml (legacy migrable, no irreversible)",
            Some("Migrá con `nui sync android --apply`."),
        )),
    }
}

/// `true` si hay al menos un check bloqueante.
pub fn has_blocking(checks: &[Check]) -> bool {
    checks.iter().any(|c| c.status == Status::Blocking)
}

/// Renderiza el reporte y el resumen por clasificación.
pub fn render(checks: &[Check]) -> String {
    if checks.is_empty() {
        return "Doctor: no se ejecutó ningún check.\n".to_string();
    }
    let mut out = render_checks(checks);
    let count = |status: Status| checks.iter().filter(|c| c.status == status).count();
    let ok = count(Status::Ok);
    let warnings = count(Status::Warning);
    let blocking = count(Status::Blocking);
    let legacy = count(Status::Legacy);
    let custom = count(Status::Custom);
    out.push_str(&format!(
        "\nResumen: {ok} ok · {warnings} warning · {blocking} bloqueantes · \
         {legacy} legacy migrables · {custom} personalizados\n"
    ));
    if blocking > 0 {
        out.push_str("  → Corregí los checks ✘ antes de compilar/empaquetar.\n");
    } else if legacy > 0 {
        out.push_str("  → Hay scaffold legacy: `nui sync android --apply` lo migra.\n");
    }
    out
}

/// Una línea por check, con su acción sugerida.
pub fn render_checks(checks: &[Check]) -> String {
    let width = checks.iter().map(|c| c.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for check in checks {
        out.push_str(&format!(
            "{} {name:<width$} [{label}] — {detail}\n",
            check.status.symbol(),
            name = check.name,
            width = width,
            label = check.status.label(),
            detail = check.detail
        ));
        if let Some(hint) = &check.hint {
            out.push_str(&format!("   ↳ {hint}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const ENGINE_JAVA: &str = "com/thinkly/engine/android/ActionModeNativeActivity.java";

    fn temp_root(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "uidectl-doctor-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ))
    }

    #[derive(Clone, Copy)]
    enum Variant {
        Correct,
        Legacy,
        CustomActivity,
        MissingHasCode,
        CustomSourceSet,
        AndroidTestSourceSet,
        MissingEngine,
        WorkspaceEngine,
        MissingUi,
        WithUi,
        NoMarker,
    }

    fn fixture(label: &str, variant: Variant) -> PathBuf {
        let root = temp_root(label);
        let _ = fs::remove_dir_all(&root);
        let engine = root.join("engine");
        fs::create_dir_all(engine.join("android/java/com/thinkly/engine/android"))
            .expect("engine java");
        fs::write(
            engine.join("android/java").join(ENGINE_JAVA),
            "package com.thinkly.engine.android;\n",
        )
        .expect("clase Java");
        fs::write(engine.join("Cargo.toml"), "[package]\nname = \"engine\"\n")
            .expect("Cargo engine");

        let engine_path = engine
            .strip_prefix(&root)
            .map(|relative| relative.to_path_buf())
            .unwrap_or_else(|_| engine.clone());
        let engine_line = match variant {
            Variant::WorkspaceEngine => "engine = { workspace = true }".to_string(),
            Variant::MissingEngine => "engine = { path = \"engine-que-no-existe\" }".to_string(),
            _ => format!("engine = {{ path = \"{}\" }}", engine_path.display()),
        };
        let ui_line = match variant {
            Variant::MissingUi => "\nui = { path = \"ui-que-no-existe\" }",
            Variant::WithUi => "\nui = { path = \"ui\" }",
            _ => "",
        };
        fs::write(
            root.join("Cargo.toml"),
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                 [lib]\nname = \"app_lib\"\ncrate-type = [\"cdylib\", \"rlib\"]\n\n\
                 [dependencies]\n{engine_line}{ui_line}\n"
            ),
        )
        .expect("Cargo app");
        if matches!(variant, Variant::WithUi) {
            fs::create_dir_all(root.join("ui")).expect("ui dir");
            fs::write(
                root.join("ui/Cargo.toml"),
                "[package]\nname = \"ui\"\nversion = \"0.1.0\"\n",
            )
            .expect("ui Cargo");
        }

        let (has_code, activity) = match variant {
            Variant::Correct => ("true", ACTION_MODE_ACTIVITY),
            _ => ("false", NATIVE_ACTIVITY),
        };
        let application = if matches!(variant, Variant::MissingHasCode) {
            "<application android:label=\"App\" android:theme=\"@style/AppTheme\">".to_string()
        } else {
            format!(
                "<application android:label=\"App\" android:hasCode=\"{has_code}\" \
                 android:theme=\"@style/AppTheme\">"
            )
        };
        let activity_name = if matches!(variant, Variant::CustomActivity) {
            "com.ejemplo.MainActivity"
        } else {
            activity
        };
        fs::create_dir_all(root.join("android/app/src/main/res/values")).expect("android");
        fs::write(
            root.join("android/app/src/main/AndroidManifest.xml"),
            format!(
                "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n\
                 {application}\n\
                 <activity android:name=\"{activity_name}\" android:exported=\"true\" \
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

        let source_sets = match variant {
            Variant::Correct => {
                "    sourceSets {\n        getByName(\"main\") {\n            \
                 java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n    }\n"
            }
            Variant::CustomSourceSet | Variant::MissingHasCode | Variant::CustomActivity => {
                "    sourceSets {\n        getByName(\"main\") {\n            \
                 java.srcDir(rootProject.file(\"../otro/java\"))\n        }\n    }\n"
            }
            Variant::AndroidTestSourceSet => {
                "    sourceSets {\n        getByName(\"androidTest\") {\n            \
                 java.srcDir(rootProject.file(\"../engine/android/java\"))\n        }\n    }\n"
            }
            _ => "",
        };
        fs::write(
            root.join("android/app/build.gradle.kts"),
            format!(
                "android {{\n    namespace = \"com.ejemplo.app\"\n    compileSdk = 35\n\n    \
                 defaultConfig {{\n        applicationId = \"com.ejemplo.app\"\n        \
                 minSdk = 26\n        targetSdk = 35\n        versionCode = 1\n        \
                 versionName = \"0.1.0\"\n        ndk {{ abiFilters += \"arm64-v8a\" }}\n    }}\n\n\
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
        .expect("props");
        fs::write(root.join("android/gradlew"), "#!/bin/sh\n").expect("gradlew");
        fs::write(
            root.join("android/gradle/wrapper/gradle-wrapper.jar"),
            b"PK",
        )
        .expect("jar");

        // `Legacy` representa el scaffold anterior al marcador: sin archivo.
        if !matches!(variant, Variant::NoMarker | Variant::Legacy) {
            fs::create_dir_all(root.join(".nui")).expect(".nui");
            fs::write(
                root.join(".nui/scaffold.toml"),
                "version = 2\nplatforms = [\"android\"]\n",
            )
            .expect("marker");
        }
        root
    }

    fn status(checks: &[Check], name: &str) -> Status {
        checks
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("falta el check {name}: {checks:?}"))
            .status
    }

    #[test]
    fn correcto_no_tiene_bloqueantes() {
        let root = fixture("correcto", Variant::Correct);
        let checks = diagnose(&root);
        assert!(!has_blocking(&checks), "{checks:#?}");
        assert_eq!(status(&checks, "cdylib"), Status::Ok);
        assert_eq!(status(&checks, "engine/android/java"), Status::Ok);
        assert_eq!(status(&checks, "manifest hasCode"), Status::Ok);
        assert_eq!(status(&checks, "manifest activity"), Status::Ok);
        assert_eq!(status(&checks, "Java source set"), Status::Ok);
        assert_eq!(status(&checks, "scaffold marker"), Status::Ok);
        let rendered = render(&checks);
        assert!(rendered.contains("0 bloqueantes"), "{rendered}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_es_migrable_no_bloqueante() {
        let root = fixture("legacy", Variant::Legacy);
        let checks = diagnose(&root);
        assert!(!has_blocking(&checks), "{checks:#?}");
        assert_eq!(status(&checks, "manifest hasCode"), Status::Legacy);
        assert_eq!(status(&checks, "manifest activity"), Status::Legacy);
        assert_eq!(status(&checks, "Java source set"), Status::Legacy);
        assert_eq!(status(&checks, "scaffold marker"), Status::Legacy);
        let rendered = render(&checks);
        assert!(rendered.contains("nui sync android --apply"), "{rendered}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn absence_de_marcador_es_legacy_no_irreversible() {
        let root = fixture("sin-marcador", Variant::NoMarker);
        let checks = diagnose(&root);
        let marker = checks
            .iter()
            .find(|c| c.name == "scaffold marker")
            .expect("marker");
        assert_eq!(marker.status, Status::Legacy);
        assert!(marker.detail.contains("no irreversible"), "{marker:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn activity_personalizada_es_custom() {
        let root = fixture("custom-activity", Variant::CustomActivity);
        let checks = diagnose(&root);
        assert_eq!(status(&checks, "manifest activity"), Status::Custom);
        assert!(!has_blocking(&checks), "{checks:#?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hascode_ausente_es_custom() {
        let root = fixture("sin-hascode", Variant::MissingHasCode);
        let checks = diagnose(&root);
        assert_eq!(status(&checks, "manifest hasCode"), Status::Custom);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_set_personalizado_es_custom() {
        let root = fixture("custom-source", Variant::CustomSourceSet);
        let checks = diagnose(&root);
        assert_eq!(status(&checks, "Java source set"), Status::Custom);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_set_solo_en_android_test_es_custom() {
        let root = fixture("android-test-source", Variant::AndroidTestSourceSet);
        let checks = diagnose(&root);
        assert_eq!(status(&checks, "Java source set"), Status::Custom);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn engine_inexistente_es_bloqueante() {
        let root = fixture("sin-engine", Variant::MissingEngine);
        let checks = diagnose(&root);
        assert!(has_blocking(&checks), "{checks:#?}");
        assert_eq!(status(&checks, "engine (path)"), Status::Blocking);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn engine_workspace_no_afirma_path_inexistente() {
        let root = fixture("engine-workspace", Variant::WorkspaceEngine);
        let checks = diagnose(&root);
        let engine = checks
            .iter()
            .find(|check| check.name == "engine (path)")
            .expect("engine (path)");
        assert_eq!(engine.status, Status::Blocking);
        assert!(engine.detail.contains("path local"), "{engine:?}");
        assert!(!engine.detail.contains("no existe"), "{engine:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ui_path_inexistente_es_bloqueante() {
        let root = fixture("sin-ui", Variant::MissingUi);
        let checks = diagnose(&root);
        assert_eq!(status(&checks, "ui (path)"), Status::Blocking);
        let ui = checks
            .iter()
            .find(|check| check.name == "ui (path)")
            .expect("ui (path)");
        assert!(ui.detail.contains("no se pudo resolver"), "{ui:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ui_path_valida_es_ok() {
        let root = fixture("con-ui", Variant::WithUi);
        let checks = diagnose(&root);
        assert_eq!(status(&checks, "ui (path)"), Status::Ok);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn render_simbolos_y_resumen() {
        let checks = vec![
            check("a", Status::Ok, "ok", None),
            check("b", Status::Warning, "warn", Some("hint")),
            check("c", Status::Blocking, "block", None),
            check("d", Status::Legacy, "legacy", None),
            check("e", Status::Custom, "custom", None),
        ];
        let rendered = render(&checks);
        for symbol in ["✔", "⚠", "✘", "↻", "✎"] {
            assert!(rendered.contains(symbol), "{rendered}");
        }
        assert!(
            rendered.contains("1 ok · 1 warning · 1 bloqueantes"),
            "{rendered}"
        );
        assert!(rendered.contains("Corregí los checks"), "{rendered}");
    }

    // --- launchMode de la Activity del motor (012-A) ---

    fn launch_check(label: &str, activities: &str) -> Check {
        let root = fixture(label, Variant::Correct);
        let manifest = format!(
            "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n\
             <application android:hasCode=\"true\" android:theme=\"@style/AppTheme\">\n\
             {activities}\n</application>\n</manifest>\n"
        );
        fs::write(
            root.join("android/app/src/main/AndroidManifest.xml"),
            manifest,
        )
        .expect("manifest");
        let checks = diagnose(&root);
        let found = checks
            .iter()
            .find(|c| c.name == "manifest launchMode")
            .cloned()
            .unwrap_or_else(|| panic!("falta el check manifest launchMode: {checks:#?}"));
        assert!(
            !has_blocking(&checks) || found.status != Status::Blocking,
            "{checks:#?}"
        );
        let _ = fs::remove_dir_all(&root);
        found
    }

    fn motor(attrs: &str) -> String {
        format!(
            "<activity android:name=\"{ACTION_MODE_ACTIVITY}\" android:exported=\"true\" {attrs}>\n\
             <meta-data android:name=\"android.app.lib_name\" android:value=\"app_lib\" />\n\
             <intent-filter>\n\
             <action android:name=\"android.intent.action.MAIN\" />\n\
             <category android:name=\"android.intent.category.LAUNCHER\" />\n\
             </intent-filter>\n</activity>"
        )
    }

    #[test]
    fn launch_mode_single_top_es_ok() {
        let c = launch_check("lm-ok", &motor("android:launchMode=\"singleTop\""));
        assert_eq!(c.status, Status::Ok, "{c:?}");
    }

    #[test]
    fn launch_mode_ausente_y_standard_advierten() {
        for attrs in ["", "android:launchMode=\"standard\""] {
            let c = launch_check("lm-warn", &motor(attrs));
            assert_eq!(c.status, Status::Warning, "{c:?}");
            assert!(c.detail.contains("singleTop"), "{c:?}");
            assert!(
                c.hint
                    .as_deref()
                    .unwrap_or("")
                    .contains("android:launchMode=\"singleTop\""),
                "{c:?}"
            );
        }
    }

    #[test]
    fn launch_mode_politicas_personalizadas_son_custom() {
        for value in ["singleTask", "singleInstance", "singleInstancePerTask"] {
            let c = launch_check(
                "lm-custom",
                &motor(&format!("android:launchMode=\"{value}\"")),
            );
            assert_eq!(c.status, Status::Custom, "{c:?}");
            assert!(c.detail.contains(value), "{c:?}");
            assert!(c.detail.contains("política personalizada"), "{c:?}");
        }
    }

    #[test]
    fn launch_mode_valor_desconocido_es_custom() {
        let c = launch_check("lm-raro", &motor("android:launchMode=\"loQueSea\""));
        assert_eq!(c.status, Status::Custom, "{c:?}");
    }

    #[test]
    fn launch_mode_placeholder_no_se_puede_verificar() {
        for value in ["${launchMode}", "@string/launch_mode"] {
            let c = launch_check("lm-ph", &motor(&format!("android:launchMode=\"{value}\"")));
            assert_eq!(c.status, Status::Warning, "{c:?}");
            assert!(c.detail.contains("no se pudo verificar"), "{c:?}");
        }
    }

    #[test]
    fn launch_mode_evalua_la_activity_correcta() {
        let otra =
            "<activity android:name=\"com.ejemplo.Otra\" android:launchMode=\"singleTop\" />";
        let c = launch_check("lm-multi", &format!("{otra}\n{}", motor("")));
        assert_eq!(c.status, Status::Warning, "{c:?}");
        let c = launch_check(
            "lm-multi2",
            &format!("{otra}\n{}", motor("android:launchMode=\"singleTop\"")),
        );
        assert_eq!(c.status, Status::Ok, "{c:?}");
    }

    #[test]
    fn launch_mode_en_comentario_no_cuenta() {
        let c = launch_check(
            "lm-comment",
            &format!("<!-- android:launchMode=\"singleTop\" -->\n{}", motor("")),
        );
        assert_eq!(c.status, Status::Warning, "{c:?}");
    }

    #[test]
    fn launch_mode_sin_activity_del_motor_no_se_asume() {
        let c = launch_check(
            "lm-ajena",
            "<activity android:name=\"com.ejemplo.Main\" android:launchMode=\"singleTop\" />",
        );
        assert_eq!(c.status, Status::Custom, "{c:?}");
        assert!(c.detail.contains("no se identificó"), "{c:?}");
    }

    #[test]
    fn launch_mode_manifest_invalido_no_se_pudo_verificar() {
        let c = launch_check("lm-inval", "<activity android:name=\"x\" ");
        assert_eq!(c.status, Status::Warning, "{c:?}");
        assert!(c.detail.contains("no se pudo verificar"), "{c:?}");
    }

    #[test]
    fn proyecto_sin_android_no_emite_launch_mode() {
        let root = fixture("lm-sin-android", Variant::Correct);
        fs::remove_dir_all(root.join("android")).expect("quitar android");
        let checks = diagnose(&root);
        assert!(
            checks.iter().all(|c| c.name != "manifest launchMode"),
            "{checks:#?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn doctor_no_modifica_archivos() {
        let root = fixture("lm-readonly", Variant::Correct);
        let snapshot = |root: &std::path::Path| {
            let mut files = Vec::new();
            let mut stack = vec![root.to_path_buf()];
            while let Some(dir) = stack.pop() {
                for entry in fs::read_dir(&dir).expect("dir") {
                    let path = entry.expect("entry").path();
                    if path.is_dir() {
                        stack.push(path);
                    } else {
                        let bytes = fs::read(&path).expect("leer");
                        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
                        files.push((path, bytes, mtime));
                    }
                }
            }
            files.sort_by(|a, b| a.0.cmp(&b.0));
            files
        };
        let before = snapshot(&root);
        let _ = diagnose(&root);
        assert_eq!(before, snapshot(&root));
        let _ = fs::remove_dir_all(&root);
    }
}
