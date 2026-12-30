//! Ejecución y empaquetado del binario desktop de un crate
//! (`install -mac`, `dev -mac` y `build -mac`).
//!
//! Solo usa `std`: compila con `cargo build --manifest-path <crate>/Cargo.toml`
//! (argumentos separados, sin shell) y arma un bundle `.app` mínimo en
//! `<target>/<perfil>/<Nombre>.app`. El binario se copia/hardlinkea dentro de
//! `Contents/MacOS/`; nunca se usa un symlink. Los bundles release se firman
//! ad-hoc por defecto o con Developer ID vía `NUI_MAC_SIGN_IDENTITY`.
//!
//! Si el bundle falla en `install -mac`/`dev -mac`, se avisa y se lanza el
//! binario directo como antes. `build -mac` sí propaga el error.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::project::CrateProject;

/// Elige el binario desktop del crate.
///
/// Reglas:
/// - sin binarios → error honesto (no hay nada que ejecutar);
/// - un único binario → ese;
/// - varios → el que se llame igual que el paquete, si existe (los demos
///   siguen esa convención); si no, error pidiendo desambiguar con cargo.
pub(crate) fn desktop_bin(project: &CrateProject) -> Result<&str, String> {
    if project.bins.is_empty() {
        return Err(format!(
            "el crate '{}' no expone ningún binario desktop (targets bin).",
            project.package
        ));
    }
    if project.bins.len() == 1 {
        return Ok(&project.bins[0]);
    }
    if project.bins.iter().any(|b| b == &project.package) {
        return Ok(&project.package);
    }
    Err(format!(
        "el crate '{}' tiene varios binarios ({}); indicá uno explícitamente \
         con `cargo build --manifest-path {} --bin <nombre>`.",
        project.package,
        project.bins.join(", "),
        project.cargo_manifest.display()
    ))
}

/// Plan puro de argumentos para `cargo build` (sin el binario `cargo`).
///
/// Incluye `--manifest-path` y `-p <paquete>` para no depender del CWD ni de
/// que el crate sea el único del workspace.
pub(crate) fn cargo_build_args(
    project: &CrateProject,
    release: bool,
) -> Result<Vec<String>, String> {
    let bin = desktop_bin(project)?;
    let mut args = vec![
        "build".to_string(),
        "--manifest-path".to_string(),
        project.cargo_manifest.to_string_lossy().into_owned(),
        "-p".to_string(),
        project.package.clone(),
        "--bin".to_string(),
        bin.to_string(),
    ];
    if release {
        args.push("--release".to_string());
    }
    Ok(args)
}

/// Nombre del perfil de Cargo para una compilación.
fn profile_name(release: bool) -> &'static str {
    if release { "release" } else { "debug" }
}

/// Compila el binario desktop y devuelve la ruta del ejecutable real.
fn build_executable(project: &CrateProject, release: bool) -> Result<PathBuf, String> {
    let args = cargo_build_args(project, release)?;
    let display = format!("cargo {}", args.join(" "));
    println!(
        "▶ compilando {} ({})…",
        project.package,
        profile_name(release)
    );
    crate::output::detail(format!("  {display}"));

    let status = Command::new("cargo")
        .args(&args)
        .current_dir(&project.dir)
        .status()
        .map_err(|e| format!("no se pudo ejecutar '{display}': {e}"))?;
    if !status.success() {
        let code = status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "desconocido".to_string());
        return Err(format!("falló: {display} (exit {code})"));
    }

    let bin = desktop_bin(project)?;
    let metadata = crate::metadata::query(&project.cargo_manifest)
        .map_err(|e| format!("no se pudo resolver el target_directory de Cargo: {e}"))?;
    let executable = metadata
        .target_directory
        .join(profile_name(release))
        .join(format!("{bin}{}", std::env::consts::EXE_SUFFIX));
    if !executable.is_file() {
        return Err(format!(
            "cargo build terminó pero no se encontró el ejecutable '{}'",
            executable.display()
        ));
    }
    Ok(executable)
}

/// Compila y arma el bundle `.app`; devuelve la ruta del `.app`.
pub(crate) fn build_app(project: &CrateProject, release: bool) -> Result<PathBuf, String> {
    let executable = build_executable(project, release)?;
    bundle_macos(project, &executable, profile_name(release))
}

/// Arma `<target>/<perfil>/<Nombre>.app` con el binario, `Info.plist` y, si el
/// proyecto declara icono, `Resources/AppIcon.icns`. Los bundles release se
/// firman ad-hoc por defecto o con la identidad de `NUI_MAC_SIGN_IDENTITY`.
///
/// Reemplaza un `.app` propio previo. El binario se copia o se hardlinkea,
/// nunca se enlaza simbólicamente.
pub(crate) fn bundle_macos(
    project: &CrateProject,
    bin_path: &Path,
    profile: &str,
) -> Result<PathBuf, String> {
    bundle_macos_with_signer(project, bin_path, profile, |app_dir| {
        let identity = mac_sign_identity_from_env()?;
        sign_bundle(app_dir, &identity, run_codesign)
    })
}

/// Variante inyectable para testear el bundle release sin invocar `codesign`
/// ni requerir Xcode o una identidad real.
fn bundle_macos_with_signer<F>(
    project: &CrateProject,
    bin_path: &Path,
    profile: &str,
    mut sign: F,
) -> Result<PathBuf, String>
where
    F: FnMut(&Path) -> Result<(), String>,
{
    let executable = bin_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "no se pudo derivar el nombre del ejecutable de '{}'",
                bin_path.display()
            )
        })?;
    let profile_dir = bin_path.parent().ok_or_else(|| {
        format!(
            "el ejecutable '{}' no tiene un directorio de perfil",
            bin_path.display()
        )
    })?;
    if profile_dir.file_name().and_then(|name| name.to_str()) != Some(profile) {
        return Err(format!(
            "el ejecutable '{}' no está bajo el perfil '{}'",
            bin_path.display(),
            profile
        ));
    }

    let app_dir = profile_dir.join(format!("{}.app", project.package));
    if app_dir.exists() {
        if fs::symlink_metadata(&app_dir)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(format!(
                "el bundle '{}' es un symlink; no se reemplaza.",
                app_dir.display()
            ));
        }
        fs::remove_dir_all(&app_dir).map_err(|e| {
            format!(
                "no se pudo reemplazar el bundle anterior '{}': {e}",
                app_dir.display()
            )
        })?;
    }

    let contents = app_dir.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    for directory in [&macos, &resources] {
        fs::create_dir_all(directory).map_err(|e| {
            format!(
                "no se pudo crear el directorio del bundle '{}': {e}",
                directory.display()
            )
        })?;
    }

    let destination = macos.join(executable);
    if fs::hard_link(bin_path, &destination).is_err() {
        fs::copy(bin_path, &destination).map_err(|e| {
            format!(
                "no se pudo copiar el binario '{}' al bundle: {e}",
                bin_path.display()
            )
        })?;
    }

    let icon = match crate::icons::generate_for_project(&project.dir, &project.cargo_manifest)? {
        Some(icons) => {
            let destination = resources.join("AppIcon.icns");
            fs::copy(&icons.macos_icns, &destination).map_err(|e| {
                format!(
                    "no se pudo copiar AppIcon.icns al bundle '{}': {e}",
                    destination.display()
                )
            })?;
            Some("AppIcon.icns")
        }
        None => None,
    };

    let identifier = bundle_identifier(project);
    let plist = info_plist(&project.package, executable, &identifier, icon);
    let plist_path = contents.join("Info.plist");
    fs::write(&plist_path, plist)
        .map_err(|e| format!("no se pudo escribir '{}': {e}", plist_path.display()))?;

    if profile == "release" {
        sign(&app_dir)?;
    }

    Ok(app_dir)
}

fn mac_sign_identity_from_env() -> Result<String, String> {
    match std::env::var("NUI_MAC_SIGN_IDENTITY") {
        Ok(identity) => resolve_mac_sign_identity(Some(&identity)),
        Err(std::env::VarError::NotPresent) => resolve_mac_sign_identity(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err("NUI_MAC_SIGN_IDENTITY debe contener texto UTF-8 válido.".to_string())
        }
    }
}

fn resolve_mac_sign_identity(identity: Option<&str>) -> Result<String, String> {
    match identity {
        Some(identity) if identity.trim().is_empty() => Err(
            "NUI_MAC_SIGN_IDENTITY está definida pero vacía; usá una identidad \
                 Developer ID válida o quitá la variable para firmar ad-hoc."
                .to_string(),
        ),
        Some(identity) => Ok(identity.to_string()),
        None => Ok("-".to_string()),
    }
}

fn codesign_args(app_dir: &Path, identity: &str) -> Vec<String> {
    let mut args = vec![
        "--force".to_string(),
        "--deep".to_string(),
        "--sign".to_string(),
        identity.to_string(),
    ];
    // Developer ID necesita hardened runtime y timestamp para que el bundle
    // sea apto para distribución/notarización. codesign puede consultar el
    // servicio de timestamp; el envío a notarytool queda fuera de `nui`.
    if identity != "-" {
        args.push("--options".to_string());
        args.push("runtime".to_string());
        args.push("--timestamp".to_string());
    }
    args.push(app_dir.to_string_lossy().into_owned());
    args
}

fn sign_bundle<F>(app_dir: &Path, identity: &str, run: F) -> Result<(), String>
where
    F: FnOnce(&Path, &[String]) -> Result<(), String>,
{
    let args = codesign_args(app_dir, identity);
    run(app_dir, &args)
}

fn run_codesign(app_dir: &Path, args: &[String]) -> Result<(), String> {
    let status = Command::new("codesign")
        .args(args)
        .status()
        .map_err(|error| {
            format!(
                "no se pudo ejecutar codesign para {}: {error}",
                app_dir.display()
            )
        })?;
    if !status.success() {
        let code = status
            .code()
            .map(|code| code.to_string())
            .unwrap_or_else(|| "desconocido".to_string());
        return Err(format!(
            "codesign falló para {} (exit {code}); revisá que la identidad exista \
             y que el bundle sea firmable.",
            app_dir.display()
        ));
    }
    Ok(())
}

/// `CFBundleIdentifier`: `applicationId` del scaffold Android si existe; si
/// no, `com.nui.<paquete>` con caracteres no admitidos reemplazados.
fn bundle_identifier(project: &CrateProject) -> String {
    let gradle = project.dir.join("android/app/build.gradle.kts");
    if let Ok(text) = fs::read_to_string(gradle)
        && let Some(id) = crate::project::parse_gradle_string_field(&text, "applicationId")
        && !id.is_empty()
    {
        return id;
    }
    let package: String = project
        .package
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!("com.nui.{package}")
}

/// `Info.plist` mínimo del bundle (XML plist 1.0).
fn info_plist(name: &str, executable: &str, identifier: &str, icon: Option<&str>) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    push_plist_string(&mut out, "CFBundleName", name);
    push_plist_string(&mut out, "CFBundleIdentifier", identifier);
    push_plist_string(&mut out, "CFBundleExecutable", executable);
    push_plist_string(&mut out, "CFBundlePackageType", "APPL");
    if let Some(icon) = icon {
        push_plist_string(&mut out, "CFBundleIconFile", icon);
    }
    out.push_str("  <key>NSHighResolutionCapable</key>\n  <true/>\n</dict>\n</plist>\n");
    out
}

/// Agrega una clave string al plist, escapando XML.
fn push_plist_string(out: &mut String, key: &str, value: &str) {
    out.push_str("  <key>");
    out.push_str(&escape_xml(key));
    out.push_str("</key>\n  <string>");
    out.push_str(&escape_xml(value));
    out.push_str("</string>\n");
}

/// Escapa texto para XML/plist.
fn escape_xml(value: &str) -> String {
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

/// Compila el binario desktop, arma el bundle y lo ejecuta.
///
/// Si el bundle falla, avisa y lanza el ejecutable directo (comportamiento
/// anterior). Los argumentos del programa se pasan separados, sin shell.
pub fn run(project: &CrateProject, release: bool, program_args: &[String]) -> Result<(), String> {
    let executable = build_executable(project, release)?;
    let profile = profile_name(release);
    let launch = if cfg!(windows) {
        executable
    } else {
        match bundle_macos(project, &executable, profile) {
            Ok(app) => {
                crate::output::detail(format!("▶ app macOS: {}", app.display()));
                let name = executable.file_name().ok_or_else(|| {
                    format!(
                        "no se pudo derivar el nombre del ejecutable de '{}'",
                        executable.display()
                    )
                })?;
                app.join("Contents/MacOS").join(name)
            }
            Err(error) => {
                eprintln!(
                    "⚠ no se pudo armar el bundle .app; se ejecuta el binario \
                 directo: {error}"
                );
                executable
            }
        }
    };

    let mut app = Command::new(&launch);
    app.args(program_args).current_dir(&project.dir);
    let status = crate::dev::run_foreground(&mut app)
        .map_err(|e| format!("no se pudo ejecutar '{}': {e}", launch.display()))?;

    if !status.success() {
        let code = status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "desconocido".to_string());
        return Err(format!("falló: {} (exit {code})", launch.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crate_sin_android() -> CrateProject {
        CrateProject {
            name: "mi crate".to_string(),
            package: "paquete-distinto".to_string(),
            dir: PathBuf::from("/tmp/mi crate con espacios"),
            cargo_manifest: PathBuf::from("/tmp/mi crate con espacios/Cargo.toml"),
            lib_target: None,
            lib_is_cdylib: false,
            bins: vec!["paquete-distinto".to_string()],
        }
    }

    #[test]
    fn plan_desktop_no_exige_android_y_usa_manifest() {
        let args = cargo_build_args(&crate_sin_android(), false).expect("plan");
        assert_eq!(
            args,
            vec![
                "build",
                "--manifest-path",
                "/tmp/mi crate con espacios/Cargo.toml",
                "-p",
                "paquete-distinto",
                "--bin",
                "paquete-distinto",
            ]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn plan_release_agrega_el_perfil() {
        let args = cargo_build_args(&crate_sin_android(), true).expect("plan");
        assert_eq!(args.last().map(String::as_str), Some("--release"));
        assert_eq!(profile_name(false), "debug");
        assert_eq!(profile_name(true), "release");
    }

    #[test]
    fn sin_binarios_es_error_honesto() {
        let project = CrateProject {
            bins: Vec::new(),
            ..crate_sin_android()
        };
        let err = cargo_build_args(&project, false).unwrap_err();
        assert!(err.contains("no expone ningún binario"), "mensaje: {err}");
    }

    #[test]
    fn varios_binarios_prefiere_el_del_paquete_o_falla() {
        let project = CrateProject {
            bins: vec!["otro".to_string(), "paquete-distinto".to_string()],
            ..crate_sin_android()
        };
        let args = cargo_build_args(&project, false).expect("elige el del paquete");
        let bin_pos = args
            .iter()
            .position(|arg| arg == "--bin")
            .expect("plan incluye --bin");
        assert_eq!(args[bin_pos + 1], "paquete-distinto");

        let ambiguo = CrateProject {
            bins: vec!["a".to_string(), "b".to_string()],
            ..crate_sin_android()
        };
        let err = cargo_build_args(&ambiguo, false).unwrap_err();
        assert!(err.contains("varios binarios"), "mensaje: {err}");
    }

    #[test]
    fn bundle_identifier_usa_fallback_sin_android() {
        let project = crate_sin_android();
        assert_eq!(bundle_identifier(&project), "com.nui.paquete-distinto");
    }

    #[test]
    fn info_plist_escapa_y_solo_incluye_icono_si_existe() {
        let sin_icono = info_plist("A&B", "app", "com.nui.app", None);
        assert!(sin_icono.contains("A&amp;B"), "{sin_icono}");
        assert!(!sin_icono.contains("CFBundleIconFile"), "{sin_icono}");
        assert!(sin_icono.contains("NSHighResolutionCapable"), "{sin_icono}");

        let con_icono = info_plist("App", "app", "com.nui.app", Some("AppIcon.icns"));
        assert!(con_icono.contains("CFBundleIconFile"), "{con_icono}");
        assert!(con_icono.contains("AppIcon.icns"), "{con_icono}");
    }

    #[test]
    fn codesign_usa_ad_hoc_por_default_y_runtime_para_developer_id() {
        let app = Path::new("/tmp/My App.app");
        assert_eq!(resolve_mac_sign_identity(None).expect("default"), "-");
        assert_eq!(
            resolve_mac_sign_identity(Some("Developer ID Application: Example"))
                .expect("Developer ID"),
            "Developer ID Application: Example"
        );
        assert!(resolve_mac_sign_identity(Some(" ")).is_err());
        assert_eq!(
            codesign_args(app, "-"),
            vec!["--force", "--deep", "--sign", "-", "/tmp/My App.app"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            codesign_args(app, "Developer ID Application: Example"),
            vec![
                "--force",
                "--deep",
                "--sign",
                "Developer ID Application: Example",
                "--options",
                "runtime",
                "--timestamp",
                "/tmp/My App.app",
            ]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn bundle_release_usa_runner_inyectable_sin_codesign_real() {
        let base =
            std::env::temp_dir().join(format!("uidectl-desktop-sign-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let profile = base.join("release");
        fs::create_dir_all(&profile).expect("crear perfil");
        let binary = profile.join("mi-app");
        fs::write(&binary, b"binary").expect("crear binario");
        let manifest = base.join("Cargo.toml");
        fs::write(&manifest, "[package]\nname = \"paquete-distinto\"\n").expect("crear manifest");
        let project = CrateProject {
            dir: base.clone(),
            cargo_manifest: manifest,
            ..crate_sin_android()
        };

        let calls = std::cell::Cell::new(0);
        let app = bundle_macos_with_signer(&project, &binary, "release", |app_dir| {
            calls.set(calls.get() + 1);
            assert!(app_dir.join("Contents/Info.plist").is_file());
            Ok(())
        })
        .expect("bundle release");
        assert_eq!(calls.get(), 1);
        assert!(app.is_dir());
        let _ = fs::remove_dir_all(&base);
    }
}
