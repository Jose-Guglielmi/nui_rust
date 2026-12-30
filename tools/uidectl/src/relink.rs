//! `nui sync engine`: corrige dónde busca la app al motor.
//!
//! Hace falta al mover la app, mover el motor o clonar la app en otra
//! computadora. Cambia solo tres valores: la ruta de `engine` y la de `ui` en
//! `Cargo.toml`, y el `srcDir` Java del motor en `build.gradle.kts`. El resto
//! de cada archivo queda igual byte a byte.
//!
//! Sin `--apply` no escribe. Después de calcular el texto nuevo lo vuelve a
//! leer con el mismo parser que usa `nui`: si el resultado no es exactamente el
//! buscado, informa un conflicto y no escribe nada.

use std::path::{Path, PathBuf};

use crate::new_project;
use crate::scaffold::{self, Dependency, Snapshot};
use crate::sync::{self, SyncMode};

/// Un valor que cambia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Archivo relativo al proyecto.
    pub file: &'static str,
    /// Qué ruta es.
    pub what: &'static str,
    /// Valor actual.
    pub from: String,
    /// Valor nuevo.
    pub to: String,
}

/// Resultado de calcular o aplicar los cambios.
#[derive(Debug)]
pub struct Report {
    /// Motor elegido.
    pub engine: PathBuf,
    /// Biblioteca de componentes elegida.
    pub ui: PathBuf,
    /// Cambios propuestos o aplicados.
    pub changes: Vec<Change>,
    /// Motivos por los que no se escribió nada.
    pub conflicts: Vec<String>,
    /// ¿Se escribieron los cambios?
    pub applied: bool,
}

const CARGO: &str = "Cargo.toml";
const GRADLE: &str = "android/app/build.gradle.kts";

/// Calcula las rutas nuevas y, con [`SyncMode::Apply`], las escribe.
///
/// Sin rutas explícitas conserva el motor actual si sigue en su lugar; si no,
/// usa el de esta `nui`. Con solo `engine`, `ui` es su carpeta hermana.
pub fn run(
    root: &Path,
    engine: Option<&str>,
    ui: Option<&str>,
    mode: SyncMode,
) -> Result<Report, String> {
    let snapshot = Snapshot::load(root);
    let root = snapshot.root.clone();
    let (Some(cargo), Some(cargo_text)) = (&snapshot.cargo, &snapshot.cargo_text) else {
        return Err(format!(
            "no hay un Cargo.toml en '{}'. Ejecutá el comando en la carpeta de la app o indicá \
             --project <ruta>.",
            root.display()
        ));
    };

    let current = |dependency: &Option<Dependency>| match dependency {
        Some(Dependency::Path(raw)) => {
            let dir = root.join(raw);
            dir.join("Cargo.toml")
                .is_file()
                .then(|| dir.to_string_lossy().into_owned())
        }
        _ => None,
    };
    let engine_dir = match engine {
        Some(raw) => new_project::resolve_dependency("--engine", Some(raw), "engine")?,
        None => new_project::resolve_dependency(
            "--engine",
            current(&cargo.engine).as_deref(),
            "engine",
        )?,
    };
    let ui_dir = match (ui, engine) {
        (Some(raw), _) => new_project::resolve_dependency("--ui", Some(raw), "ui")?,
        (None, Some(_)) => {
            let sibling = engine_dir.with_file_name("ui");
            let sibling = sibling.to_string_lossy();
            new_project::resolve_dependency("--ui", Some(&sibling), "ui").map_err(|error| {
                format!(
                    "{error}\nNo hay una carpeta `ui` junto al motor: indicá también --ui <ruta>."
                )
            })?
        }
        (None, None) => {
            new_project::resolve_dependency("--ui", current(&cargo.ui).as_deref(), "ui")?
        }
    };

    let mut changes = Vec::new();
    let mut conflicts = Vec::new();
    let mut new_cargo = cargo_text.clone();
    for (name, dependency, dir) in [
        ("engine", &cargo.engine, &engine_dir),
        ("ui", &cargo.ui, &ui_dir),
    ] {
        let raw = match dependency {
            Some(Dependency::Path(raw)) => raw,
            // Sin `ui` la app usa solo el motor: es válido.
            None if name == "ui" => continue,
            None => {
                conflicts.push(format!("Cargo.toml no declara la dependencia `{name}`."));
                continue;
            }
            Some(Dependency::Unresolvable(raw)) => {
                conflicts.push(format!(
                    "`{name}` no es una dependencia por ruta (`{raw}`); no se reemplaza."
                ));
                continue;
            }
        };
        let to = utf8(&scaffold::portable_path(dir, &root))?;
        if *raw == to {
            continue;
        }
        match replace_dependency_path(&new_cargo, name, &to) {
            Some(text) => {
                new_cargo = text;
                changes.push(Change {
                    file: CARGO,
                    what: name,
                    from: raw.clone(),
                    to,
                });
            }
            None => conflicts.push(format!(
                "no se pudo cambiar la ruta de `{name}` en Cargo.toml sin tocar otra cosa; \
                 escribila a mano: {to}"
            )),
        }
    }

    let mut new_gradle = None;
    if let Some(gradle_text) = &snapshot.gradle_text {
        let java = engine_dir.join(scaffold::ENGINE_JAVA_SUBDIR);
        let to = utf8(&scaffold::portable_path(&java, &root.join("android")))?;
        match engine_java_dir(gradle_text, &snapshot, cargo) {
            Some(from) if from != to => match replace_gradle_dir(gradle_text, &from, &to) {
                Some(text) => {
                    new_gradle = Some(text);
                    changes.push(Change {
                        file: GRADLE,
                        what: "clases Java del motor",
                        from,
                        to,
                    });
                }
                None => conflicts.push(format!(
                    "no se pudo cambiar el `java.srcDir` del motor en build.gradle.kts sin \
                     tocar otra cosa; escribilo a mano: {to}"
                )),
            },
            _ => {}
        }
    }

    let mut applied = false;
    if mode == SyncMode::Apply && conflicts.is_empty() && !changes.is_empty() {
        let mut files = Vec::new();
        if changes.iter().any(|change| change.file == CARGO) {
            files.push((CARGO, new_cargo.as_str()));
        }
        if let Some(text) = &new_gradle {
            files.push((GRADLE, text.as_str()));
        }
        sync::replace_files(&root, &files).map_err(|error| error.message().to_string())?;
        applied = true;
    }
    Ok(Report {
        engine: engine_dir,
        ui: ui_dir,
        changes,
        conflicts,
        applied,
    })
}

/// Texto para consola.
pub fn render(report: &Report) -> String {
    let mut out = String::new();
    if !report.conflicts.is_empty() {
        out.push_str("No se escribió nada. Hay que resolver a mano:\n");
        for conflict in &report.conflicts {
            out.push_str(&format!("  - {conflict}\n"));
        }
        return out;
    }
    if report.changes.is_empty() {
        return "Las rutas del motor ya son correctas.\n".to_string();
    }
    out.push_str(if report.applied {
        "Rutas del motor corregidas:\n"
    } else {
        "Rutas del motor por corregir:\n"
    });
    for change in &report.changes {
        out.push_str(&format!(
            "  {} ({})\n    antes: {}\n    ahora: {}\n",
            change.what, change.file, change.from, change.to
        ));
    }
    if !report.applied {
        out.push_str("Para escribirlas: `nui sync engine --apply`\n");
    }
    out
}

fn utf8(path: &Path) -> Result<String, String> {
    path.to_str().map(str::to_string).ok_or_else(|| {
        format!(
            "la ruta '{}' tiene bytes que no son UTF-8; Cargo y Gradle no la pueden usar.",
            path.display()
        )
    })
}

/// `srcDir` que corresponde al motor: el que coincide con el motor actual o,
/// si ya no existe, el que termina en `android/java`.
fn engine_java_dir(
    gradle: &str,
    snapshot: &Snapshot,
    cargo: &scaffold::CargoInfo,
) -> Option<String> {
    let android = snapshot.root.join("android");
    let current = match &cargo.engine {
        Some(Dependency::Path(raw)) => {
            crate::paths::canonicalize(snapshot.root.join(raw).join(scaffold::ENGINE_JAVA_SUBDIR))
                .ok()
        }
        _ => None,
    };
    let dirs = scaffold::main_java_src_dirs(gradle);
    dirs.iter()
        .find(|raw| {
            current.is_some() && crate::paths::canonicalize(android.join(raw)).ok() == current
        })
        .cloned()
        .or_else(|| snapshot.missing_engine_java())
}

/// Reemplaza la ruta de `[dependencies] <name>` y comprueba el resultado.
fn replace_dependency_path(text: &str, name: &str, to: &str) -> Option<String> {
    let mut section = String::new();
    let mut out = String::with_capacity(text.len() + to.len());
    let mut replaced = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed.to_string();
        }
        let key = trimmed
            .split_once('=')
            .map(|(key, _)| key.trim().trim_matches(['"', '\'']));
        let inline = key == Some(name) && section.trim_end().ends_with("dependencies]");
        let table = key == Some("path")
            && (section.ends_with(&format!("dependencies.{name}]"))
                || section.ends_with(&format!("dependencies.\"{name}\"]")));
        if !replaced && (inline || table) {
            // En la tabla inline la clave `path` va después de `<name> =`.
            let from = if inline { line.find('=')? + 1 } else { 0 };
            if let Some(new_line) = replace_path_literal(line, from, to) {
                out.push_str(&new_line);
                replaced = true;
                continue;
            }
        }
        out.push_str(line);
    }
    let info = scaffold::parse_cargo(&out);
    let result = if name == "engine" {
        info.engine
    } else {
        info.ui
    };
    (replaced && result == Some(Dependency::Path(to.to_string()))).then_some(out)
}

/// Cambia el literal de `path = "…"` en `line`, a partir de `from`.
fn replace_path_literal(line: &str, from: usize, to: &str) -> Option<String> {
    let mut search = from;
    loop {
        let at = search + line[search..].find("path")?;
        search = at + "path".len();
        let boundary = !line[..at]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'));
        let rest = line[search..].trim_start();
        let Some(value) = rest.strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        let quote = value.chars().next()?;
        if !boundary || !matches!(quote, '"' | '\'') {
            continue;
        }
        let start = line.len() - value.len();
        let end = start + 1 + closing_quote(&value[1..], quote)? + 1;
        return Some(format!(
            "{}\"{}\"{}",
            &line[..start],
            new_project::escape_toml_basic(to),
            &line[end..]
        ));
    }
}

/// Posición de la comilla de cierre; `\` solo escapa en cadenas con `"`.
fn closing_quote(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' && quote == '"' {
            escaped = true;
        } else if ch == quote {
            return Some(index);
        }
    }
    None
}

/// Reemplaza la única cadena `"from"` de Gradle y comprueba el resultado.
fn replace_gradle_dir(text: &str, from: &str, to: &str) -> Option<String> {
    let old = format!("\"{}\"", new_project::escape_gradle_string(from));
    if text.matches(&old).count() != 1 {
        return None;
    }
    let new = format!("\"{}\"", new_project::escape_gradle_string(to));
    let out = text.replacen(&old, &new, 1);
    let dirs = scaffold::main_java_src_dirs(&out);
    (dirs.iter().any(|dir| dir == to) && !dirs.iter().any(|dir| dir == from)).then_some(out)
}
