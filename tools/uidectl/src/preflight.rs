//! Comprobaciones previas: herramientas del equipo y ubicación del motor.
//!
//! Su trabajo es fallar antes de compilar, con una explicación y el comando
//! que lo arregla. Solo mira archivos y variables de entorno: no ejecuta
//! procesos y no afirma que falte algo si no lo puede saber.

use std::path::{Path, PathBuf};

use crate::doctor::{Check, Status};
use crate::env::{self, Env};
use crate::scaffold::{Dependency, Snapshot};

/// Target de Rust para Android.
const RUST_ANDROID_TARGET: &str = "aarch64-linux-android";

/// Variables con las que `cargo-ndk` encuentra un NDK por su cuenta.
const NDK_VARIABLES: &[&str] = &[
    "ANDROID_NDK_HOME",
    "ANDROID_NDK_ROOT",
    "ANDROID_NDK_PATH",
    "NDK_HOME",
];

/// Herramienta ausente y para qué hace falta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    /// Nombre corto.
    pub name: &'static str,
    /// Para qué se usa.
    pub purpose: &'static str,
}

/// Cargo tiene que estar en el `PATH` para cualquier operación.
pub fn rust() -> Result<(), String> {
    if env::which(cargo_bin()).is_some() {
        return Ok(());
    }
    Err(
        "no se encontró `cargo`: Rust no está instalado o esta terminal no lo tiene en el PATH.\n\
         Solución: instalá Rust desde https://rustup.rs y abrí una terminal nueva."
            .to_string(),
    )
}

/// Las rutas `engine`/`ui` de `Cargo.toml` tienen que existir.
///
/// Cubre los tres casos habituales: se movió la app, se movió el motor o la
/// app se clonó en otra computadora.
pub fn engine(root: &Path) -> Result<(), String> {
    let snapshot = Snapshot::load(root);
    let Some(cargo) = &snapshot.cargo else {
        return Ok(());
    };
    let missing: Vec<String> = [("engine", &cargo.engine), ("ui", &cargo.ui)]
        .into_iter()
        .filter_map(|(name, dependency)| match dependency {
            Some(Dependency::Path(raw))
                if !snapshot.root.join(raw).join("Cargo.toml").is_file() =>
            {
                Some(format!("  {name}: {raw}"))
            }
            _ => None,
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "no se encuentra el motor NUI donde lo busca Cargo.toml:\n{}\n\
         Suele pasar al mover la app o el motor, o al clonar la app en otra computadora.\n{}",
        missing.join("\n"),
        relink_hint(&snapshot.root)
    ))
}

/// La carpeta Java del motor declarada en Gradle tiene que existir.
pub fn engine_java(root: &Path) -> Result<(), String> {
    let snapshot = Snapshot::load(root);
    let Some(missing) = snapshot.missing_engine_java() else {
        return Ok(());
    };
    Err(format!(
        "android/app/build.gradle.kts busca las clases Java del motor en una carpeta que no \
         existe:\n  {missing}\n\
         Con esa ruta el APK se generaría incompleto y la app se cerraría al abrir.\n{}",
        relink_hint(&snapshot.root)
    ))
}

/// Comando que corrige las rutas, con `--project` si hace falta.
fn relink_hint(root: &Path) -> String {
    let here = std::env::current_dir()
        .and_then(crate::paths::canonicalize)
        .is_ok_and(|cwd| cwd == root);
    let project = if here {
        String::new()
    } else {
        format!(
            " --project {}",
            crate::new_project::shell_quote(&root.display().to_string())
        )
    };
    format!(
        "Solución: `nui sync engine{project} --apply` usa el motor de esta `nui`. Si está en \
         otra carpeta, agregá --engine <ruta>."
    )
}

/// Herramientas que faltan para compilar Android `root`.
pub fn missing_android_tools(env: &Env, root: Option<&Path>) -> Vec<Missing> {
    let mut missing = Vec::new();
    let local_properties = root.is_some_and(|root| root.join("android/local.properties").is_file());
    if env.sdk.is_none() && !local_properties {
        missing.push(Missing {
            name: "Android SDK",
            purpose: "empaquetar la app",
        });
    }
    let ndk_elsewhere = NDK_VARIABLES
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    if env.ndk.is_none() && !ndk_elsewhere {
        missing.push(Missing {
            name: "Android NDK",
            purpose: "compilar Rust para Android",
        });
    }
    if env.java_home.is_none() && !java_in_path() {
        missing.push(Missing {
            name: "JDK 17",
            purpose: "ejecutar Gradle",
        });
    }
    if !cargo_ndk() {
        missing.push(Missing {
            name: "cargo-ndk",
            purpose: "compilar Rust para Android",
        });
    }
    if rust_android_target() == Some(false) {
        missing.push(Missing {
            name: "target de Rust aarch64-linux-android",
            purpose: "compilar Rust para Android",
        });
    }
    missing
}

/// Error con todo lo que falta para Android, o `Ok` si está completo.
pub fn android_tools(env: &Env, root: &Path) -> Result<(), String> {
    let missing = missing_android_tools(env, Some(root));
    if missing.is_empty() {
        return Ok(());
    }
    let list: Vec<String> = missing
        .iter()
        .map(|tool| format!("  - {} (para {})", tool.name, tool.purpose))
        .collect();
    Err(format!(
        "falta instalar herramientas para compilar Android:\n{}\n\
         Solución: `nui setup` las instala y pregunta antes de cada una (`nui setup --dry-run` \
         solo las muestra).\n\
         Para trabajar en esta computadora no hacen falta: `nui dev`.",
        list.join("\n")
    ))
}

/// Estado del equipo para `nui doctor`. Lo que falta de Android es un aviso:
/// no impide desarrollar para escritorio.
pub fn environment(env: &Env) -> Vec<Check> {
    let mut checks = vec![match rust() {
        Ok(()) => tool("Rust", Status::Ok, "cargo disponible".to_string(), None),
        Err(_) => tool(
            "Rust",
            Status::Blocking,
            "no se encontró cargo en el PATH".to_string(),
            Some("Instalá Rust desde https://rustup.rs y abrí una terminal nueva."),
        ),
    }];
    let missing = missing_android_tools(env, None);
    if missing.is_empty() {
        checks.push(tool(
            "Android",
            Status::Ok,
            "SDK, NDK, JDK y cargo-ndk disponibles".to_string(),
            None,
        ));
    } else {
        let names: Vec<&str> = missing.iter().map(|tool| tool.name).collect();
        checks.push(tool(
            "Android",
            Status::Warning,
            format!("falta: {}", names.join(", ")),
            Some("Solo hace falta para Android: `nui setup`. El escritorio funciona sin esto."),
        ));
    }
    checks
}

fn tool(name: &str, status: Status, detail: String, hint: Option<&str>) -> Check {
    Check {
        name: name.to_string(),
        status,
        detail,
        hint: hint.map(str::to_string),
    }
}

fn cargo_bin() -> &'static str {
    if env::is_windows() {
        "cargo.exe"
    } else {
        "cargo"
    }
}

/// `java` en el `PATH`. En macOS `/usr/bin/java` siempre existe y solo muestra
/// un aviso si no hay un JDK, así que no cuenta.
fn java_in_path() -> bool {
    env::which(if env::is_windows() {
        "java.exe"
    } else {
        "java"
    })
    .is_some_and(|path| !(env::is_mac() && path.starts_with("/usr/bin")))
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home().map(|home| home.join(".cargo")))
}

/// Cargo busca sus subcomandos en el `PATH` y en `$CARGO_HOME/bin`.
fn cargo_ndk() -> bool {
    let name = if env::is_windows() {
        "cargo-ndk.exe"
    } else {
        "cargo-ndk"
    };
    env::which(name).is_some()
        || cargo_home().is_some_and(|home| home.join("bin").join(name).is_file())
}

/// ¿Algún toolchain de rustup tiene el target Android? `None` si Rust no viene
/// de rustup y no se puede saber.
fn rust_android_target() -> Option<bool> {
    let rustup = std::env::var_os("RUSTUP_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home().map(|home| home.join(".rustup")))?;
    let toolchains = std::fs::read_dir(rustup.join("toolchains")).ok()?;
    Some(toolchains.flatten().any(|toolchain| {
        toolchain
            .path()
            .join("lib/rustlib")
            .join(RUST_ANDROID_TARGET)
            .is_dir()
    }))
}
