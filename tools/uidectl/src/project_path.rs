//! Resolución uniforme del proyecto sobre el que operan los comandos.
//!
//! Los comandos que aceptan `--project <ruta>` y los que aceptan un
//! posicional `[demo|ruta]` comparten esta resolución:
//!
//! - sin argumento se usa el directorio de invocación (`.`);
//! - se acepta una ruta absoluta o relativa a un directorio de crate;
//! - se acepta la ruta a su `Cargo.toml` (se usa el directorio padre);
//! - se conserva la compatibilidad con un **nombre** de demo del workspace
//!   (`demo19`), resuelto contra el checkout en compile-time.
//!
//! Esta capa es deliberadamente **estática**: solo usa el filesystem y la raíz
//! del workspace resuelta en compile-time. No ejecuta Cargo, Gradle, ADB ni
//! ningún otro proceso. La identidad Cargo (`cargo metadata`) sigue siendo
//! responsabilidad de [`crate::project`] para los comandos que compilan.
//!
//! La ruta devuelta es canónica, así que se normaliza/valida una sola vez por
//! invocación y los comandos posteriores pueden pasarla como absoluta.

use std::path::{Path, PathBuf};

use crate::project;

/// Spec implícita cuando el comando no recibe proyecto.
pub const CWD_SPEC: &str = ".";

/// Resuelve la spec de proyecto a un directorio absoluto.
///
/// Acepta `.`/`..`, rutas absolutas o relativas y la ruta a un `Cargo.toml`.
/// Un nombre simple que no exista como ruta se busca como demo del workspace
/// para no romper la compatibilidad con `nui build demo19`.
pub fn resolve(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err(
            "indicá un proyecto con --project <ruta> o un [demo|ruta]; sin \
             argumento se usa el CWD (`.`)."
                .to_string(),
        );
    }
    if raw.starts_with('~') {
        return Err(format!(
            "la ruta '{raw}' empieza con `~`; no se expande el home. Usá una \
             ruta absoluta o relativa al CWD."
        ));
    }

    let requested = Path::new(raw);
    match std::fs::symlink_metadata(requested) {
        Ok(meta) if meta.is_dir() => return canonical_dir(requested),
        Ok(meta) if meta.is_file() => {
            if requested.file_name().and_then(|n| n.to_str()) == Some("Cargo.toml") {
                let parent = requested
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                return canonical_dir(parent);
            }
            return Err(format!(
                "la ruta '{}' es un archivo, no un directorio de crate ni un \
                 Cargo.toml.",
                requested.display()
            ));
        }
        Ok(_) => {
            return Err(format!(
                "la ruta '{}' no es un directorio de crate ni un Cargo.toml.",
                requested.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "no se pudo comprobar la ruta '{}': {e}",
                requested.display()
            ));
        }
    }

    if looks_like_path(raw) {
        return Err(format!(
            "la ruta '{}' no existe o no es un directorio. Revisá --project o \
             el [demo|ruta] (también podés omitirlo para usar el CWD).",
            requested.display()
        ));
    }

    // Compatibilidad legacy: nombre de demo del workspace.
    if !is_valid_name(raw) {
        return Err(format!(
            "nombre de proyecto inválido: '{raw}'. Usá una ruta con --project o \
             un nombre de demo del workspace."
        ));
    }
    // Canónica: el error muestra una ruta sin `/../..`.
    let workspace = project::workspace_root();
    let workspace_candidate = crate::paths::canonicalize(workspace)
        .unwrap_or_else(|_| workspace.to_path_buf())
        .join(raw);
    if workspace_candidate.is_dir() {
        return canonical_dir(&workspace_candidate);
    }
    Err(format!(
        "el proyecto '{raw}' no existe: {} no es un directorio (tampoco una \
         ruta existente).",
        workspace_candidate.display()
    ))
}

/// Resuelve una ruta ya validada por el parser y la devuelve como texto UTF-8.
///
/// `Cargo.toml`, Gradle y los argumentos de proceso necesitan UTF-8; una ruta
/// con bytes inválidos se rechaza con un mensaje accionable.
pub fn resolve_utf8(raw: &str) -> Result<String, String> {
    let dir = resolve(raw)?;
    dir.to_str().map(str::to_string).ok_or_else(|| {
        format!(
            "la ruta '{}' contiene bytes que no son UTF-8; indicá otra ruta.",
            dir.display()
        )
    })
}

/// ¿La spec parece una ruta y no un nombre de demo?
fn looks_like_path(raw: &str) -> bool {
    let path = Path::new(raw);
    path.is_absolute() || raw.contains('/') || raw.contains('\\') || raw == "." || raw == ".."
}

/// Sanidad mínima de un nombre de demo (sin separadores ni `.`/`..`).
fn is_valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\\')
}

/// Canonicaliza un directorio para que la ruta no dependa del CWD.
fn canonical_dir(path: &Path) -> Result<PathBuf, String> {
    crate::paths::canonicalize(path)
        .map_err(|e| format!("no se pudo resolver la ruta '{}': {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cwd_y_puntos_resuelven_al_directorio_actual() {
        let actual = std::env::current_dir().expect("cwd");
        let esperado = crate::paths::canonicalize(&actual).expect("canonical cwd");
        assert_eq!(resolve(".").expect("CWD"), esperado);
        assert_eq!(resolve("./").expect("./"), esperado);
    }

    #[test]
    fn ruta_relativa_existente_se_resuelve() {
        // `cargo test` suele ejecutar con cwd = raíz del crate; si no, usamos
        // la ruta relativa del crate dentro del workspace.
        let relative = if Path::new("src").is_dir() {
            Path::new("src")
        } else if Path::new("tools/uidectl/src").is_dir() {
            Path::new("tools/uidectl/src")
        } else {
            return;
        };
        let esperado = crate::paths::canonicalize(relative).expect("src del crate");
        assert_eq!(
            resolve(relative.to_str().expect("UTF-8")).expect("ruta relativa"),
            esperado
        );
    }

    #[test]
    fn ruta_absoluta_y_cargo_toml_se_aceptan() {
        let actual = std::env::current_dir().expect("cwd");
        let absoluto = crate::paths::canonicalize(&actual).expect("canonical");
        assert_eq!(
            resolve(absoluto.to_str().expect("UTF-8")).expect("absoluta"),
            absoluto
        );

        let manifest = absoluto.join("Cargo.toml");
        assert_eq!(
            resolve(manifest.to_str().expect("UTF-8")).expect("Cargo"),
            absoluto
        );
    }

    #[test]
    fn nombre_de_demo_del_workspace_se_conserva() {
        let demo = project::workspace_root().join("demo18");
        if !demo.is_dir() {
            return; // repo parcial sin demos: el test no miente.
        }
        let esperado = crate::paths::canonicalize(demo).expect("canonical demo18");
        assert_eq!(resolve("demo18").expect("demo18"), esperado);
    }

    #[test]
    fn ruta_inexistente_es_err_accionable() {
        let err = resolve("/ruta/que/no/existe/uidectl").expect_err("no existe");
        assert!(err.contains("no existe"), "mensaje: {err}");
        assert!(err.contains("--project"), "mensaje: {err}");
    }

    #[test]
    fn nombre_inexistente_es_err_accionable() {
        let err = resolve("demo-que-no-existe-uidectl").expect_err("no existe");
        assert!(err.contains("no existe"), "mensaje: {err}");
    }

    #[test]
    fn vacio_y_tilde_son_err() {
        for raw in ["", "   ", "~/proyecto"] {
            let err = resolve(raw).expect_err("debe fallar");
            assert!(
                err.contains("vacío") || err.contains("home") || err.contains("ruta"),
                "{raw:?}: {err}"
            );
        }
    }

    #[test]
    fn archivo_que_no_es_cargo_toml_es_err() {
        let actual = std::env::current_dir().expect("cwd");
        let manifest = actual.join("Cargo.toml");
        assert_eq!(
            resolve(manifest.to_str().expect("UTF-8")).expect("Cargo.toml"),
            crate::paths::canonicalize(&actual).expect("canonical")
        );

        let no_manifest = actual.join("src/main.rs");
        let err = resolve(no_manifest.to_str().expect("UTF-8")).expect_err("archivo");
        assert!(err.contains("archivo"), "mensaje: {err}");
    }
}
