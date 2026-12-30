//! Pipeline de compilación Android para la CLI `uidectl`.
//!
//! Módulo privado del crate. Orquesta los dos pasos del flujo verificado en
//! `ANDROID.md`:
//!
//! 1. `cargo ndk -t <abi> -o <crate>/android/app/src/main/jniLibs build
//!    [--release] --manifest-path <crate>/Cargo.toml -p <paquete> --lib`, que
//!    produce solo el `.so` en `jniLibs/<abi>/`. No se asume CWD: el manifiesto
//!    y la ruta de salida son absolutos.
//! 2. `JAVA_HOME=<jdk17> ./gradlew assembleDebug` o, para release,
//!    `assembleRelease bundleRelease --no-daemon`
//!    (cwd = `<crate>/android`), que empaqueta el APK y, en release, el AAB.
//!
//! Al final se valida el APK esperado en `build/outputs/apk/<type>/`: para
//! `debug` es `app-debug.apk`; para `release` es `app-release.apk`, firmado
//! con el keystore de [`crate::signing`]. Release también exige
//! `build/outputs/bundle/release/app-release.aab`.
//!
//! Solo se usa `std`, sin dependencias externas. Todos los pasos heredan el
//! stdio del proceso padre para que el usuario vea el progreso de
//! `cargo`/`gradle` en vivo.

use std::cmp::Ordering;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Instant, SystemTime};

use crate::env::Env;
use crate::project::DemoProject;

/// Artefactos que se piden a Gradle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outputs {
    /// APK y, en release, también el AAB: el comportamiento de `nui build`.
    All,
    /// Solo el APK.
    Apk,
    /// Solo el AAB release.
    Aab,
}

/// Resultado de una compilación Android exitosa.
pub struct BuildOutcome {
    /// Ruta absoluta del APK producido por Gradle.
    pub apk: PathBuf,
    /// Ruta absoluta del AAB release, si se pidió release.
    pub aab: Option<PathBuf>,
    /// Tipo de build: `"debug"` o `"release"`.
    pub build_type: String,
}

/// Nombre del tipo de build (`"debug"` / `"release"`) a partir del flag.
pub fn build_type_for(release: bool) -> &'static str {
    if release { "release" } else { "debug" }
}

/// Tarea de Gradle correspondiente al tipo de build.
pub fn gradle_task_for(release: bool) -> &'static str {
    if release {
        "assembleRelease"
    } else {
        "assembleDebug"
    }
}

/// Tareas Gradle para un build. Release publica APK y App Bundle con la misma
/// configuración de firma; debug conserva el flujo de APK existente.
fn gradle_tasks_for(release: bool) -> Vec<&'static str> {
    if release {
        vec![gradle_task_for(true), "bundleRelease"]
    } else {
        vec![gradle_task_for(false)]
    }
}

/// Tareas Gradle para los artefactos pedidos, sin generar otros.
fn gradle_tasks_with(release: bool, outputs: Outputs) -> Vec<&'static str> {
    match outputs {
        Outputs::All => gradle_tasks_for(release),
        Outputs::Apk => vec![gradle_task_for(release)],
        Outputs::Aab => vec!["bundleRelease"],
    }
}

/// Ruta convencional del Android App Bundle de AGP.
fn aab_path(project: &DemoProject) -> PathBuf {
    project
        .dir
        .join("android/app/build/outputs/bundle/release/app-release.aab")
}

/// Construye los argumentos Gradle sin ejecutar Gradle (también usado por
/// tests para revisar el plan offline).
#[cfg(test)]
fn gradle_args_for(
    release: bool,
    gradle_daemon: bool,
    signing_properties: Option<&std::path::Path>,
    icon_arg: Option<&str>,
) -> Vec<String> {
    let tasks = gradle_tasks_for(release);
    gradle_args_with(tasks, gradle_daemon, signing_properties, icon_arg)
}

fn gradle_args_with(
    tasks: Vec<&'static str>,
    gradle_daemon: bool,
    signing_properties: Option<&std::path::Path>,
    icon_arg: Option<&str>,
) -> Vec<String> {
    let mut args = tasks.into_iter().map(str::to_string).collect::<Vec<_>>();
    if !gradle_daemon {
        args.push("--no-daemon".to_string());
    }
    if let Some(properties) = signing_properties {
        args.push(signing_property_arg(properties));
    }
    if let Some(icon) = icon_arg {
        args.push(icon.to_string());
    }
    args
}

/// Ruta del APK final para `build_type`.
///
/// AGP escribe los APKs en `android/app/build/outputs/apk/<type>/`:
///
/// - `debug`: `app-debug.apk` (siempre firmada con el debug keystore).
/// - `release`: `app-release.apk`, firmado con el signingConfig que `nui`
///   configura vía `-Pnui.signing.properties`. Ya no se acepta
///   `app-release-unsigned.apk`: un APK sin firmar no se puede instalar ni
///   actualizar y ocultaría un fallo de configuración de la firma.
fn apk_candidate_paths(project: &DemoProject, build_type: &str) -> Vec<PathBuf> {
    vec![project.apk_path(build_type)]
}

/// Argumento de Gradle que apunta al archivo de propiedades de firma.
fn signing_property_arg(properties: &std::path::Path) -> String {
    format!("-Pnui.signing.properties={}", properties.display())
}

/// Elige el candidato con mtime más reciente (función pura, sin tocar disco).
///
/// Si dos candidatos empatan en fecha, devuelve error: no hay un criterio
/// fiable para saber cuál generó la compilación sin borrar el obsoleto.
fn select_newest(candidates: &[(PathBuf, SystemTime)]) -> Result<PathBuf, String> {
    let mut selected: Option<&(PathBuf, SystemTime)> = None;
    for candidate in candidates {
        match selected {
            None => selected = Some(candidate),
            Some(best) => match candidate.1.cmp(&best.1) {
                Ordering::Greater => selected = Some(candidate),
                Ordering::Equal => {
                    return Err(format!(
                        "APKs candidatos con la misma fecha de modificación; no se puede \
                         determinar cuál generó esta compilación:\n  - {}\n  - {}\n\
                         Borrá el APK obsoleto o ejecutá una compilación limpia de Gradle.",
                        best.0.display(),
                        candidate.0.display()
                    ));
                }
                Ordering::Less => {}
            },
        }
    }
    selected
        .map(|(path, _)| path.clone())
        .ok_or_else(|| "no hay candidatos de APK para seleccionar".to_string())
}

/// Lee las mtimes de los candidatos que existen y delega la elección en
/// [`select_newest`]. Gradle incremental puede conservar APKs de builds
/// anteriores; la mera existencia no identifica el artefacto actual.
fn newest_existing_apk(candidates: &[PathBuf]) -> Result<PathBuf, String> {
    let mut found = Vec::new();
    for path in candidates.iter().filter(|path| path.is_file()) {
        let modified = std::fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .map_err(|e| {
                format!(
                    "no se pudo leer la fecha de modificación de {}: {e}",
                    path.display()
                )
            })?;
        found.push((path.clone(), modified));
    }

    if found.is_empty() {
        let buscadas = candidates
            .iter()
            .map(|path| format!("  - {}", path.display()))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "no se encontró el APK esperado tras la compilación.\nRutas buscadas:\n{buscadas}"
        ));
    }

    select_newest(&found)
}

/// Resuelve el APK final de la compilación: exige que exista al menos una
/// candidata y elige la de fecha de modificación más reciente.
fn apk_path_for(project: &DemoProject, build_type: &str) -> Result<PathBuf, String> {
    let candidates = apk_candidate_paths(project, build_type);
    newest_existing_apk(&candidates)
}

/// Decide qué variables de entorno hay que inyectar en el proceso hijo de
/// `cargo ndk` según cómo se eligió el NDK.
///
/// - `None` o `NdkSource::EnvVar` → vacío (cargo-ndk autodetecta / ya viene
///   del entorno).
/// - `NdkSource::KnownGood`, `NdkSource::HighestSemver` o `NdkSource::Explicit` → fija
///   `ANDROID_NDK_HOME` a la ruta elegida, para evitar que cargo-ndk agarre
///   otro NDK (p. ej. el 28) cuando hay varios instalados. `KnownGood` es el
///   NDK validado del proyecto: SIEMPRE se fija.
pub fn ndk_env_overrides(env: &Env) -> Vec<(String, String)> {
    match &env.ndk {
        Some((path, source)) => match source {
            crate::env::NdkSource::KnownGood
            | crate::env::NdkSource::HighestSemver
            | crate::env::NdkSource::Explicit => {
                vec![("ANDROID_NDK_HOME".to_string(), path.display().to_string())]
            }
            crate::env::NdkSource::EnvVar => Vec::new(),
        },
        None => Vec::new(),
    }
}

/// Script de Gradle que puede ejecutar este sistema.
fn gradlew_name() -> &'static str {
    if crate::env::is_windows() {
        "gradlew.bat"
    } else {
        "gradlew"
    }
}

/// Ajustes temporales de compilación para los `.so` debug Android.
///
/// Se quita DWARF del artefacto final, conservando la tabla de símbolos para
/// backtraces con nombres de función. No modifica perfiles desktop ni release.
pub(crate) fn android_cargo_env_overrides(env: &Env, release: bool) -> Vec<(String, String)> {
    let mut overrides = ndk_env_overrides(env);
    if !release {
        overrides.push(("CARGO_PROFILE_DEV_STRIP".into(), "debuginfo".into()));
    }
    overrides
}

/// Argumentos completos de `cargo ndk` para compilar el `.so` del proyecto.
///
/// El ABI sale de `project.abi` (configuración existente de Gradle). Se usa
/// `--manifest-path` explícito para no depender del CWD ni de que el crate
/// sea miembro del workspace desde el directorio actual.
pub(crate) fn cargo_ndk_args(project: &DemoProject, release: bool) -> Vec<String> {
    let mut args = vec![
        "ndk".to_string(),
        "-t".to_string(),
        project.abi.clone(),
        "-o".to_string(),
        project.jni_libs_dir().to_string_lossy().into_owned(),
        "build".to_string(),
    ];
    if release {
        args.push("--release".to_string());
    }
    args.push("--manifest-path".to_string());
    args.push(project.cargo_manifest.to_string_lossy().into_owned());
    args.push("-p".to_string());
    args.push(project.package.clone());
    // Android consume el cdylib; compilar también los bins del crate puede
    // intentar enlazar ejecutables que no forman parte del APK.
    args.push("--lib".to_string());
    args
}

/// Compila el proyecto Android: valida fuentes, ejecuta `cargo ndk` +
/// `gradlew`, valida el `.so` compilado y verifica que el APK final exista.
pub fn build(
    project: &DemoProject,
    env: &crate::env::Env,
    release: bool,
) -> Result<BuildOutcome, String> {
    build_with_daemon(project, env, release, false)
}

/// Build de `nui dev`: conserva el daemon caliente entre builds.
pub fn build_with_daemon(
    project: &DemoProject,
    env: &crate::env::Env,
    release: bool,
    gradle_daemon: bool,
) -> Result<BuildOutcome, String> {
    let (apk, aab) = build_outputs(project, env, release, gradle_daemon, Outputs::All)?;
    Ok(BuildOutcome {
        apk: apk.ok_or("Gradle terminó sin generar el APK.")?,
        aab,
        build_type: build_type_for(release).to_string(),
    })
}

/// Compila y empaqueta solo los artefactos pedidos: `(APK, AAB)`.
pub fn build_outputs(
    project: &DemoProject,
    env: &crate::env::Env,
    release: bool,
    gradle_daemon: bool,
    outputs: Outputs,
) -> Result<(Option<PathBuf>, Option<PathBuf>), String> {
    // 1) Validación de FUENTES/scaffold. El `.so` se valida después de
    // compilar, para permitir builds limpios sin artefactos previos.
    project.validate_scaffold()?;
    crate::preflight::engine_java(&project.dir)?;

    // Icono opcional: se genera/reutiliza antes de Gradle y se pasa como
    // source set de recursos. Sin `[package.metadata.nui.icon]` no hay coste.
    let icons = crate::icons::generate_for_project(&project.dir, &project.cargo_manifest)?;
    if icons.is_some() {
        warn_if_missing_icon_hooks(project);
    }
    let icon_arg = icons
        .as_ref()
        .map(|icons| format!("-Pnui.icon.res={}", icons.android_res.display()));

    let build_type = build_type_for(release).to_string();

    // ------------------------------------------------------------------
    // Paso 1/2: cargo ndk (manifiesto explícito; salida absoluta).
    // ------------------------------------------------------------------
    let cargo_args = cargo_ndk_args(project, release);
    let cargo_display = format!("cargo {}", cargo_args.join(" "));

    let overrides = android_cargo_env_overrides(env, release);
    if !overrides.is_empty()
        && let Some((ndk_path, _)) = &env.ndk
    {
        crate::output::detail(format!(
            "  NDK: se fija ANDROID_NDK_HOME={} (cargo-ndk podría elegir otro)",
            ndk_path.display()
        ));
    }

    println!("▶ paso 1/2: compilando Rust para {}…", project.abi);
    crate::output::detail(format!("  {cargo_display}"));

    let mut cargo_cmd = Command::new("cargo");
    cargo_cmd.args(&cargo_args);
    cargo_cmd.current_dir(&project.dir);
    cargo_cmd.envs(overrides.iter().map(|(k, v)| (k.as_str(), v.as_str())));

    let cargo_started = Instant::now();
    let cargo_output = cargo_cmd
        .output()
        .map_err(|e| format!("no se pudo ejecutar '{cargo_display}': {e}"))?;
    print!("{}", String::from_utf8_lossy(&cargo_output.stdout));
    eprint!("{}", String::from_utf8_lossy(&cargo_output.stderr));
    if !cargo_output.status.success() {
        let output = crate::hot_reload::cargo_output(
            &String::from_utf8_lossy(&cargo_output.stdout),
            &String::from_utf8_lossy(&cargo_output.stderr),
        );
        return Err(crate::hot_reload::relevant_cargo_errors(&output));
    }

    // El `.so` es el artefacto de esta fase: validarlo ahora, antes de
    // empaquetar, evita APKs que mueren al arrancar.
    project.validate_artifacts()?;
    eprintln!(
        "[nui] Android cargo ndk: {:.2}s",
        cargo_started.elapsed().as_secs_f64()
    );

    // ------------------------------------------------------------------
    // Paso 2/2: gradlew (cwd = <crate>/android).
    // ------------------------------------------------------------------
    let android_dir = project.dir.join("android");
    let gradlew = android_dir.join(gradlew_name());

    // En Unix, si gradlew no es ejecutable, le damos +x con un mensaje.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if gradlew.is_file()
            && let Ok(meta) = std::fs::metadata(&gradlew)
        {
            let mode = meta.permissions().mode();
            if mode & 0o111 == 0 {
                let mut perms = meta.permissions();
                perms.set_mode(mode | 0o111);
                if std::fs::set_permissions(&gradlew, perms).is_ok() {
                    println!("▶ se otorgó permiso de ejecución a {}", gradlew.display());
                }
            }
        }
    }

    // Release SIEMPRE con firma: usa el keystore custom configurado por
    // proyecto o, si no hay configuración, la clave estable de ~/.nui.
    let signing_properties = if release {
        Some(crate::signing::release_properties_for_project(
            &project.cargo_manifest,
        )?)
    } else {
        None
    };

    let gradle_args = gradle_args_with(
        gradle_tasks_with(release, outputs),
        gradle_daemon,
        signing_properties.as_ref().map(|file| file.path()),
        icon_arg.as_deref(),
    );
    let gradle_display = format!("./{} {}", gradlew_name(), gradle_args.join(" "));

    println!("▶ paso 2/2: empaquetando con Gradle (la primera vez descarga componentes y tarda)…");
    crate::output::detail(format!("  {gradle_display}"));

    let mut gradle_cmd = Command::new(&gradlew);
    gradle_cmd.args(&gradle_args).current_dir(&android_dir);
    // Las contraseñas ya están en el archivo temporal 0600 que recibe Gradle
    // por -P; no las heredamos como variables de entorno del proceso hijo.
    gradle_cmd
        .env_remove("NUI_KEYSTORE_PASSWORD")
        .env_remove("NUI_KEY_PASSWORD");
    if let Some(java_home) = &env.java_home {
        gradle_cmd.env("JAVA_HOME", java_home);
    }
    // Gradle solo conoce el SDK por entorno o `local.properties`; `nui` también
    // lo encuentra en su ubicación habitual.
    if let Some(sdk) = &env.sdk
        && std::env::var_os("ANDROID_HOME").is_none()
        && std::env::var_os("ANDROID_SDK_ROOT").is_none()
    {
        gradle_cmd.env("ANDROID_HOME", sdk);
    }

    let gradle_started = Instant::now();
    let gradle_status = gradle_cmd
        .status()
        .map_err(|e| format!("no se pudo ejecutar '{gradle_display}': {e}"))?;
    if !gradle_status.success() {
        let code = gradle_status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "desconocido".to_string());
        return Err(format!("falló: {gradle_display} (exit {code})"));
    }
    eprintln!(
        "[nui] Android Gradle empaquetado: {:.2}s",
        gradle_started.elapsed().as_secs_f64()
    );

    // ------------------------------------------------------------------
    // Verificación final del APK: debug usa `app-debug.apk` y release exige
    // `app-release.apk` (firmado). Un release sin firmar es un error.
    // ------------------------------------------------------------------
    let apk = match outputs {
        Outputs::Aab => None,
        Outputs::All | Outputs::Apk => Some(apk_path_for(project, &build_type)?),
    };
    let aab = if release && outputs != Outputs::Apk {
        let path = aab_path(project);
        if !path.is_file() {
            return Err(format!(
                "Gradle completó el release pero no se encontró el Android App Bundle:\n  - {}\n\
                 Asegurate de que la tarea `bundleRelease` esté disponible.",
                path.display()
            ));
        }
        Some(path)
    } else {
        None
    };

    Ok((apk, aab))
}

/// Aviso para proyectos Android ya generados sin el hook de iconos.
///
/// No se reescribe el Gradle ni el manifest del usuario: solo se explica qué
/// agregar para que `-Pnui.icon.res` y el placeholder tengan efecto.
fn warn_if_missing_icon_hooks(project: &DemoProject) {
    const HINT: &str = "\
⚠ el scaffold Android no tiene el hook de iconos; el icono no se aplicará.\n\
  Agregá en android/app/build.gradle.kts (dentro de `android { }`):\n\
    val nuiIconRes = providers.gradleProperty(\"nui.icon.res\").orNull\n\
    if (nuiIconRes != null) { sourceSets[\"main\"].res.srcDir(nuiIconRes) }\n\
    defaultConfig { manifestPlaceholders[\"nuiIcon\"] = \
if (nuiIconRes != null) \"@mipmap/ic_launcher\" else \"@android:drawable/sym_def_app_icon\" }\n\
  y en AndroidManifest.xml: android:icon=\"${nuiIcon}\" \
android:roundIcon=\"${nuiIcon}\"\n\
  (o regenerá el proyecto con `nui new`).";

    let gradle_path = project.dir.join("android/app/build.gradle.kts");
    let gradle = std::fs::read_to_string(gradle_path).unwrap_or_default();
    let manifest = std::fs::read_to_string(&project.manifest).unwrap_or_default();
    if !gradle.contains("nui.icon.res") || !manifest.contains("nuiIcon") {
        eprintln!("{HINT}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_sintetico() -> DemoProject {
        DemoProject {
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
        }
    }

    fn env_con_ndk(ndk: Option<(PathBuf, crate::env::NdkSource)>) -> crate::env::Env {
        crate::env::Env {
            sdk: None,
            adb: None,
            platform_tools_version: None,
            ndk,
            java_home: None,
            sdkmanager: None,
            emulator: None,
            avds: Vec::new(),
        }
    }

    #[test]
    fn build_type_debug_mapea_a_assemble_debug() {
        assert_eq!(build_type_for(false), "debug");
        assert_eq!(gradle_task_for(false), "assembleDebug");
        assert_eq!(gradle_tasks_for(false), vec!["assembleDebug"]);
        assert_eq!(
            gradle_args_for(false, false, None, None),
            vec!["assembleDebug", "--no-daemon"]
        );
    }

    #[test]
    fn build_type_release_mapea_a_assemble_release() {
        assert_eq!(build_type_for(true), "release");
        assert_eq!(gradle_task_for(true), "assembleRelease");
        assert_eq!(
            gradle_tasks_for(true),
            vec!["assembleRelease", "bundleRelease"]
        );
        assert_eq!(
            gradle_args_for(
                true,
                false,
                Some(std::path::Path::new("/tmp/nui signing.properties")),
                Some("-Pnui.icon.res=/tmp/icons/res"),
            ),
            vec![
                "assembleRelease",
                "bundleRelease",
                "--no-daemon",
                "-Pnui.signing.properties=/tmp/nui signing.properties",
                "-Pnui.icon.res=/tmp/icons/res",
            ]
        );
    }

    #[test]
    fn apk_path_debug_sintetico() {
        let p = demo_sintetico();
        assert_eq!(
            p.apk_path("debug"),
            PathBuf::from("/w/demo9/android/app/build/outputs/apk/debug/app-debug.apk")
        );
        assert_eq!(
            p.apk_path("release"),
            PathBuf::from("/w/demo9/android/app/build/outputs/apk/release/app-release.apk")
        );
        assert_eq!(
            aab_path(&p),
            PathBuf::from("/w/demo9/android/app/build/outputs/bundle/release/app-release.aab")
        );
    }

    #[test]
    fn ndk_overrides_none_y_envvar_vacio() {
        let env_none = env_con_ndk(None);
        assert!(ndk_env_overrides(&env_none).is_empty());

        let env_envvar = env_con_ndk(Some((
            PathBuf::from("/ndk/envvar"),
            crate::env::NdkSource::EnvVar,
        )));
        assert!(ndk_env_overrides(&env_envvar).is_empty());
    }

    #[test]
    fn android_debug_reduce_debuginfo_y_release_conserva_perfil() {
        let env = env_con_ndk(Some((
            PathBuf::from("/ndk/27"),
            crate::env::NdkSource::KnownGood,
        )));
        assert_eq!(
            android_cargo_env_overrides(&env, false),
            vec![
                ("ANDROID_NDK_HOME".into(), "/ndk/27".into()),
                ("CARGO_PROFILE_DEV_STRIP".into(), "debuginfo".into()),
            ]
        );
        assert_eq!(
            android_cargo_env_overrides(&env, true),
            vec![("ANDROID_NDK_HOME".into(), "/ndk/27".into())]
        );
    }

    #[test]
    fn ndk_overrides_highestsemver_y_explicit_fijan_ndk_home() {
        let env_hs = env_con_ndk(Some((
            PathBuf::from("/ndk/hs"),
            crate::env::NdkSource::HighestSemver,
        )));
        assert_eq!(
            ndk_env_overrides(&env_hs),
            vec![("ANDROID_NDK_HOME".to_string(), "/ndk/hs".to_string())]
        );

        let env_ex = env_con_ndk(Some((
            PathBuf::from("/ndk/ex"),
            crate::env::NdkSource::Explicit,
        )));
        assert_eq!(
            ndk_env_overrides(&env_ex),
            vec![("ANDROID_NDK_HOME".to_string(), "/ndk/ex".to_string())]
        );
    }

    #[test]
    fn ndk_overrides_knowngood_fija_ndk_home() {
        let env_kg = env_con_ndk(Some((
            PathBuf::from("/ndk/kg"),
            crate::env::NdkSource::KnownGood,
        )));
        assert_eq!(
            ndk_env_overrides(&env_kg),
            vec![("ANDROID_NDK_HOME".to_string(), "/ndk/kg".to_string())]
        );
    }

    /// El plan de `cargo ndk` usa el ABI de la configuración existente, el
    /// manifiesto explícito del crate y el paquete Cargo (no el directorio),
    /// y limita el build al cdylib Android.
    #[test]
    fn cargo_ndk_args_usa_abi_manifest_y_paquete() {
        let p = DemoProject {
            package: "external-pkg".to_string(),
            cargo_manifest: PathBuf::from("/tmp/ruta con espacios/Cargo.toml"),
            abi: "x86_64".to_string(),
            ..demo_sintetico()
        };
        let esperado_debug: Vec<String> = [
            "ndk",
            "-t",
            "x86_64",
            "-o",
            &PathBuf::from("/w/demo9")
                .join("android/app/src/main/jniLibs")
                .display()
                .to_string(),
            "build",
            "--manifest-path",
            "/tmp/ruta con espacios/Cargo.toml",
            "-p",
            "external-pkg",
            "--lib",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        assert_eq!(cargo_ndk_args(&p, false), esperado_debug);

        let esperado_release: Vec<String> = [
            "ndk",
            "-t",
            "x86_64",
            "-o",
            &PathBuf::from("/w/demo9")
                .join("android/app/src/main/jniLibs")
                .display()
                .to_string(),
            "build",
            "--release",
            "--manifest-path",
            "/tmp/ruta con espacios/Cargo.toml",
            "-p",
            "external-pkg",
            "--lib",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        assert_eq!(cargo_ndk_args(&p, true), esperado_release);
    }

    /// Un build limpio (sin `.so` previo) valida fuentes y produce un plan de
    /// `cargo ndk`; el artefacto se exige solo después de compilar.
    #[test]
    fn plan_de_build_limpio_sin_so() {
        let tmp = std::env::temp_dir().join("uidectl-test-build-sin-so");
        let _ = std::fs::remove_dir_all(&tmp);
        let main = tmp.join("android/app/src/main");
        std::fs::create_dir_all(&main).expect("crear scaffold temporal");
        std::fs::write(tmp.join("android/app/build.gradle.kts"), "android {\n}\n")
            .expect("gradle de test");
        let manifest = main.join("AndroidManifest.xml");
        std::fs::write(&manifest, "<manifest/>\n").expect("manifest de test");

        let project = DemoProject {
            dir: tmp.clone(),
            cargo_manifest: tmp.join("Cargo.toml"),
            manifest,
            so_path: main.join("jniLibs/arm64-v8a/libdemo9.so"),
            ..demo_sintetico()
        };

        assert!(project.validate_scaffold().is_ok());
        assert!(project.validate_artifacts().is_err());
        let args = cargo_ndk_args(&project, false);
        assert!(args.contains(&"--manifest-path".to_string()));
        assert!(args.contains(&tmp.join("Cargo.toml").to_string_lossy().into_owned()));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn apk_candidates_release_solo_firmada() {
        let p = demo_sintetico();
        assert_eq!(
            apk_candidate_paths(&p, "release"),
            vec![PathBuf::from(
                "/w/demo9/android/app/build/outputs/apk/release/app-release.apk"
            )]
        );
        assert_eq!(
            apk_candidate_paths(&p, "debug"),
            vec![PathBuf::from(
                "/w/demo9/android/app/build/outputs/apk/debug/app-debug.apk"
            )]
        );
    }

    #[test]
    fn argumento_de_gradle_apunta_a_las_propiedades_de_firma() {
        assert_eq!(
            signing_property_arg(std::path::Path::new("/home/u/.nui/release.properties")),
            "-Pnui.signing.properties=/home/u/.nui/release.properties"
        );
    }

    /// `select_newest` sigue eligiendo por mtime y falla ante un empate; la
    /// política de release ya no depende de dos candidatos, pero la función
    /// genérica conserva su contrato.
    #[test]
    fn select_newest_prefiere_la_fecha_mas_reciente_y_falla_en_empate() {
        let primero = PathBuf::from("/w/app-release.apk");
        let segundo = PathBuf::from("/w/otro.apk");
        let t = |secs: u64| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);

        assert_eq!(
            select_newest(&[(primero.clone(), t(1_000)), (segundo.clone(), t(2_000))])
                .expect("gana el más reciente"),
            segundo
        );
        assert_eq!(
            select_newest(&[(primero.clone(), t(2_000)), (segundo.clone(), t(1_000))])
                .expect("gana el más reciente"),
            primero
        );

        let err = select_newest(&[(primero, t(1_000)), (segundo, t(1_000))]).unwrap_err();
        assert!(err.contains("misma fecha"), "mensaje: {err}");
    }

    /// Release exige el APK firmado; un `app-release-unsigned.apk` obsoleto
    /// no se acepta como resultado de la compilación.
    #[test]
    fn apk_path_for_release_ignora_el_unsigned() {
        let tmp = std::env::temp_dir().join("uidectl-test-apk-release-firmado");
        let _ = std::fs::remove_dir_all(&tmp);
        let apk_dir = tmp.join("android/app/build/outputs/apk/release");
        std::fs::create_dir_all(&apk_dir).expect("crear dir de test");
        let signed = apk_dir.join("app-release.apk");
        let unsigned = apk_dir.join("app-release-unsigned.apk");
        let p = DemoProject {
            dir: tmp.clone(),
            ..demo_sintetico()
        };

        // Solo el unsigned: no es un release firmado válido.
        std::fs::write(&unsigned, b"stub").expect("escribir unsigned");
        let err = apk_path_for(&p, "release").unwrap_err();
        assert!(err.contains("app-release.apk"), "mensaje: {err}");

        std::fs::write(&signed, b"stub").expect("escribir signed");
        assert_eq!(
            apk_path_for(&p, "release").expect("elegir apk firmado"),
            signed
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Sin ningún APK en disco, `apk_path_for` devuelve un error con la ruta
    /// esperada (el caller ya no puede usar una ruta convencional).
    #[test]
    fn apk_path_for_sin_apk_es_error_con_rutas() {
        let p = demo_sintetico(); // /w/demo9 no existe en disco
        let err = apk_path_for(&p, "release").unwrap_err();
        assert!(err.contains("no se encontró el APK"), "mensaje: {err}");
        assert!(err.contains("app-release.apk"), "mensaje: {err}");

        let err = apk_path_for(&p, "debug").unwrap_err();
        assert!(err.contains("no se encontró el APK"), "mensaje: {err}");
        assert!(err.contains("app-debug.apk"), "mensaje: {err}");
    }
}
