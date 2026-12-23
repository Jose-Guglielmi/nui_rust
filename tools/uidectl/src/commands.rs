//! Ejecución de la sintaxis corta ([`crate::cli`]).
//!
//! No compila ni instala por su cuenta: prepara (herramientas, dispositivo,
//! clave de firma) y llama a las mismas funciones que los comandos clásicos.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::time::Instant;

use crate::cli::{Action, Artifact};
use crate::dev::DevPlatform;
use crate::new_project::{self, CreatedProject, NewOptions};
use crate::sync::SyncMode;
use crate::{
    Command, adb, build, clean, deploy, desktop, env, help, load_demo, metadata, output, preflight,
    project, project_path, relink, resolve_project, run_command, signing,
};

/// Ejecuta la acción ya interpretada.
pub fn execute(action: Action) -> Result<(), String> {
    match action {
        Action::Help(topic) => {
            print_help(topic.as_deref());
            Ok(())
        }
        Action::Version => {
            println!("nui {}", env!("CARGO_PKG_VERSION"));
            output::detail(format!("motor: {}", project::workspace_root().display()));
            Ok(())
        }
        Action::Classic {
            command,
            careful: false,
            ..
        } => run_command(command),
        Action::Classic {
            command,
            create_key,
            ..
        } => run_command(prepare(command, create_key)?),
        Action::Build {
            artifact,
            project,
            release,
            create_key,
        } => cmd_build_artifact(artifact, &project, release, create_key),
        Action::Init {
            name,
            app_id,
            engine,
            ui,
        } => {
            #[cfg(unix)]
            crate::dev::install_interrupt_handler();
            let created = new_project::init(&NewOptions {
                path: ".".to_string(),
                name,
                app_id,
                engine,
                ui,
            })?;
            print_created(&created, None);
            Ok(())
        }
        Action::Clean {
            project,
            dry_run,
            yes,
        } => cmd_clean(&project, dry_run, yes),
        Action::SyncEngine {
            project,
            engine,
            ui,
            mode,
        } => cmd_sync_engine(&project, engine.as_deref(), ui.as_deref(), mode),
    }
}

/// Ayuda general o de un comando.
pub fn print_help(topic: Option<&str>) {
    match topic {
        None => print!("{}", help::OVERVIEW),
        Some("all") => print!("{}", crate::help_text()),
        Some(name) => match help::topic(name) {
            Some(page) => print!("{page}"),
            None => {
                eprintln!("No hay una página de ayuda para '{name}'.\n");
                print!("{}", help::OVERVIEW);
            }
        },
    }
}

/// Resumen de `nui new` y `nui init`. `folder` es la carpeta creada.
pub fn print_created(created: &CreatedProject, folder: Option<&str>) {
    println!("NUI\n");
    println!("✓ Proyecto creado");
    println!("✓ Aplicación Rust configurada");
    println!("✓ Android configurado");
    println!("✓ Escritorio configurado");
    if !created.kept.is_empty() {
        println!("\nSe conservaron tus archivos: {}", created.kept.join(", "));
        if created.kept.contains(&".gitignore") {
            println!("Revisá que .gitignore excluya /target/ y /android/app/build/.");
        }
    }
    println!("\nPara comenzar:\n");
    if let Some(folder) = folder {
        println!("  cd {}", quote_if_needed(folder));
    }
    println!("  nui dev");
    output::detail(format!(
        "\nCarpeta: {}\nCargo.toml: {}\nPaquete: {}\nIdentificador Android: {}\nBiblioteca: {}\nMotor: {}",
        created.dir.display(),
        created.cargo_manifest.display(),
        created.name,
        created.app_id,
        created.lib_name,
        created.engine.display()
    ));
}

/// Comillas solo si el shell las necesita.
fn quote_if_needed(name: &str) -> String {
    let plain = !name.starts_with('-')
        && name
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.'));
    if plain {
        name.to_string()
    } else if name.starts_with('-') {
        new_project::shell_quote(&format!("./{name}"))
    } else {
        new_project::shell_quote(name)
    }
}

/// Completa un comando Android de la sintaxis corta: herramientas, clave de
/// firma y dispositivo, en ese orden y antes de compilar.
fn prepare(mut command: Command, create_key: bool) -> Result<Command, String> {
    let (project, release, target, needs_device) = match &mut command {
        Command::Install {
            platform: DevPlatform::Android,
            project,
            debug,
            apk_only,
            target,
            ..
        } => (project, !*debug, target, !*apk_only),
        Command::Dev {
            platform: DevPlatform::Android,
            project,
            release,
            target,
            ..
        } => (project, *release, target, true),
        _ => return Ok(command),
    };
    let root = resolve_project(project)?;
    let env = android_ready(Path::new(&root))?;
    if release {
        authorize_key(Path::new(&root), create_key)?;
    }
    if needs_device {
        let adb_path = crate::adb_path_or_err(&env)?;
        let chosen = deploy::select_careful(&adb::Adb::new(adb_path), &target.to_target()?)?;
        target.serial = chosen.serial().map(str::to_string);
        target.emulator = false;
        target.device = false;
    }
    *project = root;
    Ok(command)
}

/// Comprueba que la app tenga Android y que no falte ninguna herramienta.
fn android_ready(root: &Path) -> Result<env::Env, String> {
    if !root.join("android").is_dir() {
        return Err(format!(
            "'{}' no tiene una carpeta `android/`: es una app solo de escritorio.\n\
             Para abrirla usá `nui dev` o `nui run`.",
            root.display()
        ));
    }
    let env = env::detect_static();
    preflight::android_tools(&env, root)?;
    Ok(env)
}

/// En release sin una clave configurada pide permiso antes de crear una.
fn authorize_key(root: &Path, create_key: bool) -> Result<(), String> {
    if create_key || !signing::would_create_default_key(&root.join("Cargo.toml"))? {
        return Ok(());
    }
    const WHY: &str = "Falta una clave para firmar la app en release.";
    if interactive()
        && confirm(&format!(
            "{WHY}\nPuedo crear una local en ~/.nui (sirve para probar). Guardá una copia: sin la \
             misma clave no se puede actualizar una app ya distribuida.\n¿Crear la clave? [s/N]: "
        ))?
    {
        return Ok(());
    }
    Err(format!(
        "{WHY} No se creó ninguna.\n\
         - Para usar la tuya: definí NUI_KEYSTORE, NUI_KEY_ALIAS, NUI_KEYSTORE_PASSWORD y \
         NUI_KEY_PASSWORD.\n\
         - Para crear una local en ~/.nui: repetí el comando con --create-key."
    ))
}

fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Pregunta de sí o no; por defecto, no.
fn confirm(question: &str) -> Result<bool, String> {
    print!("{question}");
    io::stdout()
        .flush()
        .map_err(|e| format!("no se pudo mostrar la pregunta: {e}"))?;
    let mut answer = String::new();
    io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|e| format!("no se pudo leer la respuesta: {e}"))?;
    Ok(is_yes(&answer))
}

fn is_yes(answer: &str) -> bool {
    matches!(
        answer.trim().to_lowercase().as_str(),
        "s" | "si" | "sí" | "y" | "yes"
    )
}

/// `nui build apk|aab|mac`: genera solo ese artefacto y lo describe.
fn cmd_build_artifact(
    artifact: Artifact,
    project: &str,
    release: bool,
    create_key: bool,
) -> Result<(), String> {
    let root = resolve_project(project)?;
    let started = Instant::now();
    let (title, path, signature) = match artifact {
        Artifact::Mac => {
            if !env::is_mac() {
                return Err("`nui build mac` necesita macOS.".to_string());
            }
            let krate = project::load_crate(&root)?;
            let app = desktop::build_app(&krate, release)?;
            let signature = match (release, std::env::var("NUI_MAC_SIGN_IDENTITY")) {
                (false, _) => "sin firma de distribución (debug)".to_string(),
                (true, Ok(identity)) => format!("firmada con {identity}"),
                (true, Err(_)) => {
                    "local (ad-hoc); para distribuir definí NUI_MAC_SIGN_IDENTITY".to_string()
                }
            };
            ("Aplicación macOS lista", app, signature)
        }
        Artifact::Apk | Artifact::Aab => {
            android_ready(Path::new(&root))?;
            if release {
                authorize_key(Path::new(&root), create_key)?;
            }
            let demo = load_demo(&root)?;
            let env = env::detect_static();
            let (title, outputs) = if artifact == Artifact::Apk {
                ("APK listo para instalar", build::Outputs::Apk)
            } else {
                ("AAB listo para subir a la tienda", build::Outputs::Aab)
            };
            let (apk, aab) = build::build_outputs(&demo, &env, release, false, outputs)?;
            let path = apk
                .or(aab)
                .ok_or("Gradle terminó sin generar el archivo pedido.")?;
            let signature = match (signing::package_is_signed(&path), release) {
                (Ok(true), true) => "firmado con la clave release".to_string(),
                (Ok(true), false) => "firmado con la clave de depuración".to_string(),
                (Ok(false), _) => "SIN FIRMAR: no se puede instalar ni publicar".to_string(),
                (Err(error), _) => format!("no se pudo comprobar ({error})"),
            };
            (title, path, signature)
        }
    };
    println!("\n✓ {title}");
    println!("  Archivo:   {}", path.display());
    println!("  Tamaño:    {}", output::size(clean::size_of(&path)));
    println!("  Perfil:    {}", build::build_type_for(release));
    println!("  Firma:     {signature}");
    println!("  Duración:  {}", output::duration(started.elapsed()));
    Ok(())
}

/// `nui clean`: muestra el alcance, confirma y borra.
fn cmd_clean(project: &str, dry_run: bool, yes: bool) -> Result<(), String> {
    let root = project_path::resolve(project)?;
    if !root.join("Cargo.toml").is_file() {
        return Err(format!(
            "no hay una aplicación en '{}'. Ejecutá `nui clean` en la carpeta de la app o indicá \
             --project <ruta>.",
            root.display()
        ));
    }
    preflight::rust()?;
    preflight::engine(&root)?;
    let metadata = metadata::query(&root.join("Cargo.toml"))?;
    let plan = clean::plan(&clean::facts(&root, &metadata)?)?;
    print!("{}", clean::render(&plan, output::verbose()));
    if plan.items.is_empty() {
        return Ok(());
    }
    if dry_run {
        println!("\nNo se borró nada (--dry-run). Para borrar: `nui clean`");
        return Ok(());
    }
    if !yes {
        if !interactive() {
            return Err(
                "no se borró nada: sin una terminal no se puede confirmar. Agregá --yes para \
                 autorizar el borrado."
                    .to_string(),
            );
        }
        if !confirm("\n¿Borrar? [s/N]: ")? {
            println!("No se borró nada.");
            return Ok(());
        }
    }
    let outcome = plan.remove();
    println!(
        "\n✓ Se liberaron {} ({} archivos)",
        output::size(outcome.freed),
        outcome.files
    );
    if !outcome.kept.is_empty() {
        println!(
            "Se conservaron {} archivos dentro de esas carpetas (claves, bases de datos o enlaces):",
            outcome.kept.len()
        );
        for path in &outcome.kept {
            println!("  {}", path.display());
        }
    }
    if outcome.errors.is_empty() {
        return Ok(());
    }
    Err(format!(
        "no se pudieron borrar {} archivos:\n  {}",
        outcome.errors.len(),
        outcome.errors.join("\n  ")
    ))
}

/// `nui sync engine`: 2 si `--check` encuentra cambios, 3 si hay conflictos.
fn cmd_sync_engine(
    project: &str,
    engine: Option<&str>,
    ui: Option<&str>,
    mode: SyncMode,
) -> Result<(), String> {
    let root = project_path::resolve(project)?;
    let report = relink::run(&root, engine, ui, mode)?;
    print!("{}", relink::render(&report));
    output::detail(format!(
        "motor: {}\ncomponentes: {}",
        report.engine.display(),
        report.ui.display()
    ));
    if !report.conflicts.is_empty() {
        std::process::exit(3);
    }
    if mode == SyncMode::Check && !report.changes.is_empty() {
        std::process::exit(2);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_confirmacion_es_no_salvo_un_si_explicito() {
        for yes in ["s", "S\n", "si", "sí\n", "y", "YES"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "\n", "n", "no", "sip", "1", "s s"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }

    #[test]
    fn cd_se_cita_solo_si_hace_falta() {
        assert_eq!(quote_if_needed("tienda"), "tienda");
        assert_eq!(quote_if_needed("mi-app_2"), "mi-app_2");
        assert_eq!(quote_if_needed("añejo"), "añejo");
        assert_eq!(quote_if_needed("mi tienda"), "'mi tienda'");
        assert_eq!(quote_if_needed("a$(id)"), "'a$(id)'");
        assert_eq!(quote_if_needed("-h"), "'./-h'");
    }
}
