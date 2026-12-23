//! Consumidor real de `nui new`: genera una app con las plantillas vigentes y
//! la compila/prueba como crate independiente.
//!
//! Comando reproducible (tarda porque compila dependencias; por eso `ignored`):
//!
//! ```text
//! cargo test -p uidectl --test consumer_generated -- --ignored
//! ```
//!
//! El destino vive en un directorio temporal NUEVO cuya ruta contiene
//! espacios. `--engine`/`--ui` apuntan a los crates del repo y los comandos
//! de `cargo` usan el `target/` compartido del workspace para reutilizar
//! artefactos.
//!
//! # Requisitos y límites
//!
//! * **Sin timeout**: el test no impone límite de tiempo; si `nui` o `cargo`
//!   se cuelgan (por ejemplo, esperando red o un lock), el test cuelga y hay
//!   que cancelarlo a mano.
//! * **Offline**: todas las invocaciones de `cargo` llevan `--offline`, así que
//!   requiere la caché local de crates ya poblada (`~/.cargo`); sin red no
//!   puede resolver dependencias nuevas.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// Raíz del checkout desde el directorio de este paquete (`tools/uidectl`).
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolver la raíz del repo")
}

/// Binario `nui` compilado por Cargo para esta suite de integración.
fn nui_bin() -> &'static str {
    env!("CARGO_BIN_EXE_nui")
}

/// `cargo` del entorno de test (o el del PATH como respaldo).
fn cargo_bin() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string())
}

/// Ejecuta un comando y devuelve un error con stdout/stderr si falla.
fn run(mut command: Command, label: &str) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|e| format!("{label}: no se pudo ejecutar: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{label} falló con {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

/// Borra el directorio temporal al salir, incluidos los caminos de error y
/// panic (limpieza best-effort: el `let _` ignora fallos de borrado).
struct TempDirCleanup(PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Genera la app en una ruta temporal nueva con espacios y la compila.
fn generate_check_and_test() -> Result<(), String> {
    let repo = repo_root();
    let engine = repo.join("engine");
    let ui = repo.join("ui");
    let target_dir = repo.join("target");

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("reloj del sistema: {e}"))?
        .as_nanos();
    let base =
        std::env::temp_dir().join(format!("nui consumer r01 {} {unique}", std::process::id()));
    // `create_dir` (no `create_dir_all`) falla si la ruta ya existe: el nombre
    // lleva pid + nanosegundos para garantizar que es un directorio NUEVO.
    fs::create_dir(&base).map_err(|e| format!("crear '{}': {e}", base.display()))?;
    let _cleanup = TempDirCleanup(base.clone());
    let dest = base.join("smoke r01");

    // El guard `_cleanup` se libera al salir, también en los caminos de error
    // y en panic.
    (|| {
        let mut new_cmd = Command::new(nui_bin());
        new_cmd
            .current_dir(&base)
            .arg("new")
            // `new` recibe un nombre relativo al CWD (no una ruta); el
            // directorio resultante conserva el espacio.
            .arg("smoke r01")
            .arg("--name")
            .arg("smoke_r01")
            .arg("--engine")
            .arg(&engine)
            .arg("--ui")
            .arg(&ui);
        run(new_cmd, "nui new")?;

        if !dest.join("Cargo.toml").is_file() {
            return Err(format!(
                "nui new no generó '{}'",
                dest.join("Cargo.toml").display()
            ));
        }

        for args in [["build"], ["check"], ["test"]] {
            let mut cargo = Command::new(cargo_bin());
            cargo
                .current_dir(&dest)
                .env("CARGO_TARGET_DIR", &target_dir)
                .env("CARGO_TERM_COLOR", "never")
                .arg("--offline")
                .args(args);
            run(cargo, &format!("cargo {}", args[0]))?;
        }
        Ok(())
    })()
}

#[test]
#[ignore = "genera una app y ejecuta cargo build/check/test reales; usar --ignored"]
fn app_generada_compila_y_pasa_sus_tests_en_ruta_con_espacios() {
    generate_check_and_test().expect("el proyecto generado debe compilar y pasar sus tests");
}
