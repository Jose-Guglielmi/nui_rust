//! Sintaxis corta de `nui` sobre el parser clásico.
//!
//! [`interpret`] traduce las formas nuevas (`nui dev`, `nui run android`,
//! `nui build apk`, `nui init`…) a los comandos que ya existían y delega en
//! [`crate::parse`] todo lo demás. El parser clásico no cambia: un comando que
//! ya funcionaba conserva su significado.
//!
//! Es una función pura: lo que depende del equipo (¿es macOS?, ¿ese nombre es
//! un proyecto?) llega en [`Context`].

use crate::dev::DevPlatform;
use crate::{CWD_SPEC, Command, parse, sync};

/// Datos del equipo que cambian la interpretación.
pub struct Context<'a> {
    /// ¿Admite escritorio? Decide la plataforma por defecto.
    pub desktop_supported: bool,
    /// ¿`nombre` ya resuelve a un proyecto Cargo? Evita cambiar el significado
    /// de `nui build apk` si existe un proyecto llamado `apk`.
    pub is_project: &'a dyn Fn(&str) -> bool,
}

/// Artefacto pedido a `nui build`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Artifact {
    /// APK para instalar en un dispositivo.
    Apk,
    /// Android App Bundle para distribuir en una tienda.
    Aab,
    /// Aplicación `.app` de macOS.
    Mac,
}

/// Qué hay que ejecutar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Comando del parser clásico.
    Classic {
        /// Comando ya validado.
        command: Command,
        /// Sintaxis corta: no elige un teléfono físico ni crea claves de firma
        /// sin que se pida.
        careful: bool,
        /// `--create-key`: autoriza a crear la clave de firma local.
        create_key: bool,
    },
    /// `nui build apk|aab|mac`.
    Build {
        /// Artefacto pedido.
        artifact: Artifact,
        /// Proyecto (default: CWD).
        project: String,
        /// Perfil release.
        release: bool,
        /// `--create-key`.
        create_key: bool,
    },
    /// `nui init` y `nui create .`.
    Init {
        /// `--name`.
        name: Option<String>,
        /// `--app-id`.
        app_id: Option<String>,
        /// `--engine`.
        engine: Option<String>,
        /// `--ui`.
        ui: Option<String>,
    },
    /// `nui clean`.
    Clean {
        /// Proyecto (default: CWD).
        project: String,
        /// Solo mostrar.
        dry_run: bool,
        /// Sin confirmación interactiva.
        yes: bool,
    },
    /// `nui sync engine`.
    SyncEngine {
        /// Proyecto (default: CWD).
        project: String,
        /// Nueva ruta de `engine`.
        engine: Option<String>,
        /// Nueva ruta de `ui`.
        ui: Option<String>,
        /// Plan, comprobación o escritura.
        mode: sync::SyncMode,
    },
    /// Ayuda general o de un comando.
    Help(Option<String>),
    /// `nui --version`.
    Version,
}

/// Resultado de interpretar la línea de comandos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Qué ejecutar.
    pub action: Action,
    /// `--verbose`.
    pub verbose: bool,
    /// Aviso para mostrar antes de ejecutar.
    pub notice: Option<String>,
}

/// Opciones cuyo valor va en el argumento siguiente.
const VALUE_OPTIONS: &[&str] = &[
    "--serial",
    "--s",
    "--avd",
    "--timeout",
    "--name",
    "--app-id",
    "--engine",
    "--ui",
    "--project",
];

/// Interpreta los argumentos (sin el nombre del programa).
pub fn interpret(args: &[String], context: &Context<'_>) -> Result<Request, String> {
    let (args, verbose) = take_flag(args, &["--verbose", "-v"]);
    let mut notice = None;
    let action = interpret_action(&args, context, &mut notice)?;
    Ok(Request {
        action,
        verbose,
        notice,
    })
}

fn interpret_action(
    args: &[String],
    context: &Context<'_>,
    notice: &mut Option<String>,
) -> Result<Action, String> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Ok(Action::Help(None));
    };
    match sub {
        "help" | "--help" | "-h" => return Ok(Action::Help(args.get(1).cloned())),
        "--version" | "-V" | "version" => return Ok(Action::Version),
        _ => {}
    }
    if before_separator(args).any(|arg| arg == "--help" || arg == "-h") {
        return Ok(Action::Help(Some(sub.to_string())));
    }
    match sub {
        "init" => parse_init(&args[1..]),
        "create" => parse_create(args),
        "clean" => parse_clean(&args[1..]),
        "dev" => platform_command(args, context),
        "install" => platform_command(args, context),
        "run" => parse_run(args, context),
        "build" => parse_build(args, context, notice),
        "sync" if positionals(&args[1..]).first().map(|(_, v)| v.as_str()) == Some("engine") => {
            parse_sync_engine(&args[1..])
        }
        "new" if args.get(1).map(String::as_str) == Some(".") => Err(
            "`nui new` crea una carpeta nueva y necesita un nombre: `nui new mi-app`.\n\
             Para usar la carpeta actual ejecutá `nui init`."
                .to_string(),
        ),
        _ => classic(args),
    }
}

/// Delega en el parser clásico sin cambiar nada.
fn classic(args: &[String]) -> Result<Action, String> {
    Ok(Action::Classic {
        command: parse(args)?,
        careful: false,
        create_key: false,
    })
}

/// `dev` e `install`: completa la plataforma y traduce la forma sin guion.
fn platform_command(args: &[String], context: &Context<'_>) -> Result<Action, String> {
    let sub = args[0].as_str();
    let (rest, create_key) = take_flag(&args[1..], &["--create-key"]);
    let rest = device_as_serial(&rest, context);
    if has_dash_platform(&rest) {
        if create_key {
            return Err(create_key_only_short(sub));
        }
        return Ok(Action::Classic {
            command: parse(&join(sub, None, &rest))?,
            careful: false,
            create_key: false,
        });
    }
    let (platform, rest) = short_platform(sub, &rest, context)?;
    let command = parse(&join(sub, Some(platform), &rest))?;
    check_create_key(&command, create_key)?;
    Ok(Action::Classic {
        command,
        careful: true,
        create_key,
    })
}

/// `nui run [mac|android] [--release]`: es `install`, pero en debug por
/// defecto. Reutiliza su parser y su ejecución.
fn parse_run(args: &[String], context: &Context<'_>) -> Result<Action, String> {
    let (rest, create_key) = take_flag(&args[1..], &["--create-key"]);
    let (rest, release) = take_flag(&rest, &["--release"]);
    if let Some(flag) = before_separator(&rest).find(|arg| {
        matches!(
            arg.as_str(),
            "--apk" | "--watch-deps" | "--check" | "--apply"
        )
    }) {
        let hint = match flag.as_str() {
            "--apk" => " Para generar un APK usá `nui build apk`.",
            "--watch-deps" => " Para trabajar con recarga usá `nui dev`.",
            _ => "",
        };
        return Err(format!("`nui run` no acepta {flag}.{hint}"));
    }
    let (rest, debug) = take_flag(&rest, &["--debug"]);
    if release && debug {
        return Err("`nui run` recibió --release y --debug; elegí uno.".to_string());
    }
    let rest = device_as_serial(&rest, context);
    let (platform, mut rest) = if has_dash_platform(&rest) {
        (None, rest)
    } else {
        let (platform, rest) = short_platform("run", &rest, context)?;
        (Some(platform), rest)
    };
    if !release {
        rest.insert(0, "--debug".to_string());
    }
    let command = parse(&join("install", platform, &rest))
        .map_err(|error| error.replace("install", "run"))?;
    check_create_key(&command, create_key)?;
    Ok(Action::Classic {
        command,
        careful: true,
        create_key,
    })
}

/// `nui build apk|aab|mac [proyecto] [--release]`; el resto es clásico.
fn parse_build(
    args: &[String],
    context: &Context<'_>,
    notice: &mut Option<String>,
) -> Result<Action, String> {
    let (rest, create_key) = take_flag(&args[1..], &["--create-key"]);
    let found = positionals(&rest);
    let artifact = found.first().and_then(|(index, value)| {
        let artifact = match value.as_str() {
            "apk" | "android" => Artifact::Apk,
            "aab" => Artifact::Aab,
            "mac" => Artifact::Mac,
            _ => return None,
        };
        Some((*index, value.clone(), artifact))
    });
    let classic_form = |create_key: bool| -> Result<Action, String> {
        if create_key {
            return Err(create_key_only_short("build"));
        }
        classic(args)
    };
    let Some((index, word, artifact)) = artifact else {
        return classic_form(create_key);
    };
    if has_dash_platform(&rest) {
        return classic_form(create_key);
    }
    // Un proyecto con ese nombre conserva el significado de siempre.
    if found.len() == 1 && (context.is_project)(&word) {
        *notice = Some(format!(
            "aviso: '{word}' es un proyecto, así que se compila ese proyecto. Para generar \
             el artefacto de la carpeta actual usá `nui build {word} .`"
        ));
        return classic_form(create_key);
    }
    let mut rest = rest;
    rest.remove(index);
    let platform = (artifact == Artifact::Mac).then_some(DevPlatform::Mac);
    let (project, release) = match parse(&join("build", platform, &rest))? {
        Command::Build { demo, release } | Command::BuildMac { demo, release } => (demo, release),
        other => return Err(format!("no se pudo interpretar `nui build`: {other:?}")),
    };
    let release = release || artifact == Artifact::Aab;
    if create_key && (artifact == Artifact::Mac || !release) {
        return Err(
            "--create-key crea la clave de firma Android; solo vale con `nui build aab` o \
             `nui build apk --release`."
                .to_string(),
        );
    }
    Ok(Action::Build {
        artifact,
        project,
        release,
        create_key,
    })
}

/// `nui init [--name] [--app-id] [--engine] [--ui]`.
fn parse_init(rest: &[String]) -> Result<Action, String> {
    if let Some((_, value)) = positionals(rest).first() {
        return Err(format!(
            "`nui init` usa la carpeta actual y no recibe nombre ni ruta ('{value}').\n\
             Para crear una carpeta nueva: `nui new {}`. Para otro nombre de paquete: \
             `nui init --name <paquete>`.",
            if value == "." { "mi-app" } else { value }
        ));
    }
    // Las opciones son las de `new`: se validan con el mismo parser.
    let mut args = vec!["new".to_string(), "app".to_string()];
    args.extend(rest.iter().cloned());
    match parse(&args).map_err(|error| error.replace("`new`", "`init`"))? {
        Command::New {
            name,
            app_id,
            engine,
            ui,
            ..
        } => Ok(Action::Init {
            name,
            app_id,
            engine,
            ui,
        }),
        other => Err(format!("no se pudo interpretar `nui init`: {other:?}")),
    }
}

/// `nui create .` = `nui init`; `nui create <nombre>` = `nui new <nombre>`.
fn parse_create(args: &[String]) -> Result<Action, String> {
    let found = positionals(&args[1..]);
    match found.first() {
        None => Err(
            "`nui create` necesita un nombre o `.`: `nui create mi-app` (carpeta nueva) o \
             `nui create .` (carpeta actual)."
                .to_string(),
        ),
        Some((index, value)) if value == "." => {
            let mut rest = args[1..].to_vec();
            rest.remove(*index);
            parse_init(&rest)
        }
        Some(_) => {
            let mut args = args.to_vec();
            args[0] = "new".to_string();
            classic(&args)
        }
    }
}

/// `nui clean [proyecto] [--dry-run] [--yes]`.
fn parse_clean(rest: &[String]) -> Result<Action, String> {
    let (rest, dry_run) = take_flag(rest, &["--dry-run"]);
    let (rest, yes) = take_flag(&rest, &["--yes", "-y"]);
    if dry_run && yes {
        return Err("`nui clean` recibió --dry-run y --yes; elegí uno.".to_string());
    }
    let (rest, project) = take_value(&rest, "--project")?;
    Ok(Action::Clean {
        project: only_project("clean", &rest, project, "--dry-run, --yes y --project")?,
        dry_run,
        yes,
    })
}

/// `nui sync engine [--engine <ruta>] [--ui <ruta>] [--check|--apply]`.
fn parse_sync_engine(rest: &[String]) -> Result<Action, String> {
    let mut rest = rest.to_vec();
    if let Some((index, _)) = positionals(&rest).first() {
        rest.remove(*index);
    }
    let (rest, check) = take_flag(&rest, &["--check"]);
    let (rest, apply) = take_flag(&rest, &["--apply"]);
    if check && apply {
        return Err("`--check` y `--apply` son incompatibles; elegí uno.".to_string());
    }
    let (rest, engine) = take_value(&rest, "--engine")?;
    let (rest, ui) = take_value(&rest, "--ui")?;
    let (rest, project) = take_value(&rest, "--project")?;
    Ok(Action::SyncEngine {
        project: only_project(
            "sync engine",
            &rest,
            project,
            "--engine, --ui, --project, --check y --apply",
        )?,
        engine,
        ui,
        mode: match (check, apply) {
            (true, _) => sync::SyncMode::Check,
            (_, true) => sync::SyncMode::Apply,
            _ => sync::SyncMode::Plan,
        },
    })
}

/// Proyecto único entre un posicional y `--project`, sin nada más.
fn only_project(
    sub: &str,
    rest: &[String],
    flag: Option<String>,
    options: &str,
) -> Result<String, String> {
    if let Some(unknown) = before_separator(rest).find(|arg| arg.starts_with('-')) {
        return Err(format!(
            "`nui {sub}` no conoce la opción {unknown}. Opciones válidas: {options}."
        ));
    }
    let found = positionals(rest);
    match (found.as_slice(), flag) {
        ([], None) => Ok(CWD_SPEC.to_string()),
        ([], Some(project)) => Ok(project),
        ([(_, project)], None) if !project.is_empty() => Ok(project.clone()),
        ([_], None) => Err(format!("el proyecto de `nui {sub}` no puede estar vacío.")),
        _ => Err(format!(
            "`nui {sub}` acepta un solo proyecto: una ruta o --project <ruta>."
        )),
    }
}

/// Plataforma de la forma corta y argumentos restantes.
///
/// `mac`/`android` solo cuentan como primer posicional. Sin plataforma, una
/// opción de dispositivo implica Android; si no, `dev` y `run` usan el
/// escritorio en macOS.
fn short_platform(
    sub: &str,
    rest: &[String],
    context: &Context<'_>,
) -> Result<(DevPlatform, Vec<String>), String> {
    let found = positionals(rest);
    let word = found.first().and_then(|(index, value)| {
        let platform = match value.as_str() {
            "mac" => DevPlatform::Mac,
            "android" => DevPlatform::Android,
            _ => return None,
        };
        Some((*index, platform))
    });
    if let Some((index, platform)) = word {
        let mut rest = rest.to_vec();
        rest.remove(index);
        return Ok((platform, rest));
    }
    if before_separator(rest).any(|arg| is_device_option(arg)) {
        return Ok((DevPlatform::Android, rest.to_vec()));
    }
    if sub == "install" {
        return Err(
            "falta plataforma para `install`: usá `nui install android` o `nui install mac`."
                .to_string(),
        );
    }
    if !context.desktop_supported {
        return Err(format!(
            "`nui {sub}` abre la ventana de escritorio en macOS y Windows; en este sistema todavía \
             no está verificado.\nPara Android usá `nui {sub} android`. Para probar el \
             escritorio sin recarga: `cargo run`."
        ));
    }
    Ok((DevPlatform::Mac, rest.to_vec()))
}

/// ¿Es una opción que elige un dispositivo Android?
fn is_device_option(arg: &str) -> bool {
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    matches!(
        name,
        "--serial" | "--s" | "--emulator" | "--emulator-only" | "--device" | "--usb"
    )
}

/// `--device <id>` y `--device=<id>` equivalen a `--serial <id>`.
///
/// `--device` sin valor conserva su significado: elegir un teléfono físico. El
/// argumento siguiente se toma como identificador salvo que sea una opción, una
/// plataforma o un proyecto (`nui install -android --device mi-app`).
fn device_as_serial(rest: &[String], context: &Context<'_>) -> Vec<String> {
    let mut out = Vec::with_capacity(rest.len() + 1);
    let mut index = 0;
    while index < rest.len() {
        let arg = &rest[index];
        index += 1;
        if arg == "--" {
            out.push(arg.clone());
            out.extend_from_slice(&rest[index..]);
            break;
        }
        if let Some(value) = arg.strip_prefix("--device=") {
            out.push(format!("--serial={value}"));
            continue;
        }
        if arg == "--device"
            && let Some(value) = rest.get(index)
            && !value.is_empty()
            && !value.starts_with('-')
            && !matches!(value.as_str(), "mac" | "android")
            && !(context.is_project)(value)
        {
            out.push("--serial".to_string());
            out.push(value.clone());
            index += 1;
            continue;
        }
        out.push(arg.clone());
    }
    out
}

/// `--create-key` solo tiene sentido en un build Android release.
fn check_create_key(command: &Command, create_key: bool) -> Result<(), String> {
    let applies = match command {
        Command::Install {
            platform, debug, ..
        } => *platform == DevPlatform::Android && !debug,
        Command::Dev {
            platform, release, ..
        } => *platform == DevPlatform::Android && *release,
        _ => false,
    };
    if create_key && !applies {
        return Err(
            "--create-key crea la clave de firma Android; solo vale con Android y --release."
                .to_string(),
        );
    }
    Ok(())
}

fn create_key_only_short(sub: &str) -> String {
    format!(
        "--create-key no hace falta en esta forma de `nui {sub}`: la sintaxis clásica ya crea \
         la clave local de ~/.nui cuando compila en release."
    )
}

/// Arma `[sub, -plataforma, resto…]` para el parser clásico.
fn join(sub: &str, platform: Option<DevPlatform>, rest: &[String]) -> Vec<String> {
    let mut args = vec![sub.to_string()];
    match platform {
        Some(DevPlatform::Mac) => args.push("-mac".to_string()),
        Some(DevPlatform::Android) => args.push("-android".to_string()),
        None => {}
    }
    args.extend_from_slice(rest);
    args
}

fn has_dash_platform(rest: &[String]) -> bool {
    before_separator(rest)
        .any(|arg| matches!(arg.as_str(), "-mac" | "--mac" | "-android" | "--android"))
}

/// Argumentos anteriores a `--`.
fn before_separator(args: &[String]) -> impl Iterator<Item = &String> {
    args.iter().take_while(|arg| arg.as_str() != "--")
}

/// Posicionales anteriores a `--`, con su índice. Salta los valores de las
/// opciones que llevan uno.
fn positionals(args: &[String]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < args.len() && args[index] != "--" {
        let arg = args[index].as_str();
        if VALUE_OPTIONS.contains(&arg) {
            index += 2;
            continue;
        }
        if !arg.starts_with('-') {
            out.push((index, arg.to_string()));
        }
        index += 1;
    }
    out
}

/// Quita una opción sin valor (en cualquiera de sus formas) antes de `--`.
fn take_flag(args: &[String], names: &[&str]) -> (Vec<String>, bool) {
    let end = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let mut found = false;
    let mut out = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        if index < end && names.contains(&arg.as_str()) {
            found = true;
        } else {
            out.push(arg.clone());
        }
    }
    (out, found)
}

/// Quita `--nombre valor` o `--nombre=valor`. Error si se repite o está vacío.
fn take_value(args: &[String], name: &str) -> Result<(Vec<String>, Option<String>), String> {
    let mut out = Vec::with_capacity(args.len());
    let mut value: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        let inline = arg
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='));
        if arg != name && inline.is_none() {
            out.push(arg.clone());
            continue;
        }
        let next = match inline {
            Some(inline) => inline.to_string(),
            None => {
                let next = args
                    .get(index)
                    .ok_or_else(|| format!("la opción {name} requiere un valor."))?;
                index += 1;
                next.clone()
            }
        };
        if next.is_empty() {
            return Err(format!("{name} no acepta un valor vacío."));
        }
        if value.replace(next).is_some() {
            return Err(format!("{name} indicado más de una vez."));
        }
    }
    Ok((out, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    fn on(desktop_supported: bool, projects: &[&str], line: &str) -> Result<Request, String> {
        let is_project = |name: &str| projects.contains(&name);
        let context = Context {
            desktop_supported,
            is_project: &is_project,
        };
        interpret(&words(line), &context)
    }

    fn mac(line: &str) -> Action {
        on(true, &[], line)
            .unwrap_or_else(|error| panic!("`nui {line}`: {error}"))
            .action
    }

    fn fails(line: &str) -> String {
        match on(true, &[], line) {
            Ok(request) => panic!("`nui {line}` debía fallar: {:?}", request.action),
            Err(error) => error,
        }
    }

    /// La forma corta produce el mismo comando que la clásica.
    fn same(short: &str, old: &str) {
        let expected = parse(&words(old)).unwrap_or_else(|error| panic!("`nui {old}`: {error}"));
        match mac(short) {
            Action::Classic {
                command, careful, ..
            } => {
                assert_eq!(command, expected, "`nui {short}` y `nui {old}`");
                assert!(careful, "`nui {short}` debe pedir permiso antes de actuar");
            }
            other => panic!("`nui {short}`: {other:?}"),
        }
    }

    /// La forma clásica pasa intacta y sin las reglas nuevas.
    fn untouched(line: &str) {
        let expected = parse(&words(line)).unwrap_or_else(|error| panic!("`nui {line}`: {error}"));
        match mac(line) {
            Action::Classic {
                command,
                careful,
                create_key,
            } => {
                assert_eq!(command, expected, "`nui {line}`");
                assert!(!careful && !create_key, "`nui {line}` cambió de reglas");
            }
            other => panic!("`nui {line}`: {other:?}"),
        }
    }

    #[test]
    fn dev_sin_plataforma_es_el_escritorio() {
        same("dev", "dev -mac");
        same("dev mac", "dev -mac");
        same("dev --release", "dev -mac --release");
        same("dev --watch-deps", "dev -mac --watch-deps");
    }

    #[test]
    fn dev_android_y_su_proyecto() {
        same("dev android", "dev -android");
        same("dev android tienda", "dev -android tienda");
        same("dev tienda", "dev -mac tienda");
        same(
            "dev --project tienda android",
            "dev -android --project tienda",
        );
        same("dev --project=tienda", "dev -mac --project=tienda");
    }

    #[test]
    fn device_con_identificador_elige_ese_dispositivo() {
        same(
            "dev android --device emulator-5554",
            "dev -android --serial emulator-5554",
        );
        same(
            "dev --device emulator-5554",
            "dev -android --serial emulator-5554",
        );
        same("dev --device=ABC123", "dev -android --serial=ABC123");
        same(
            "run android --device ABC",
            "install -android --debug --serial ABC",
        );
        same("dev android --emulator", "dev -android --emulator");
    }

    #[test]
    fn device_sin_identificador_conserva_su_significado() {
        same("dev android --device", "dev -android --device");
        same("dev --device android", "dev -android --device");
        same(
            "dev android --device --release",
            "dev -android --device --release",
        );
        let request = on(true, &["tienda"], "install -android --device tienda").expect("válido");
        let expected = parse(&words("install -android --device tienda")).expect("clásico");
        assert!(matches!(request.action, Action::Classic { command, .. } if command == expected));
    }

    #[test]
    fn un_proyecto_llamado_mac_se_indica_como_ruta() {
        same("dev mac mac", "dev -mac mac");
        same("dev ./android", "dev -mac ./android");
        same("dev --project android", "dev -mac --project android");
    }

    #[test]
    fn dev_e_install_clasicos_no_cambian() {
        for line in [
            "dev -mac",
            "dev -android",
            "dev --mac tienda",
            "dev -android --serial X --release",
            "dev -android --emulator --watch-deps",
            "install -android",
            "install -android --debug --project tienda",
            "install -android --apk",
            "install -android --device",
            "install -mac tienda",
        ] {
            untouched(line);
        }
    }

    #[test]
    fn otros_comandos_clasicos_no_cambian() {
        for line in [
            "new tienda",
            "new tienda --name otra --app-id com.ejemplo.otra --engine a --ui b",
            "doctor",
            "doctor --project tienda",
            "devices",
            "sync android --check",
            "sync android --apply",
            "setup --dry-run",
            "emu",
            "logcat",
            "build",
            "build tienda",
            "build --release",
            "build -android tienda --release",
            "build -mac tienda",
        ] {
            untouched(line);
        }
    }

    #[test]
    fn run_es_install_en_debug_salvo_release() {
        same("run", "install -mac --debug");
        same("run mac tienda", "install -mac --debug tienda");
        same("run --release", "install -mac");
        same("run android", "install -android --debug");
        same("run android --release", "install -android");
        same("run -android", "install -android --debug");
        same("run --debug", "install -mac --debug");
    }

    #[test]
    fn run_rechaza_lo_que_no_le_corresponde() {
        assert!(fails("run --apk").contains("nui build apk"));
        assert!(fails("run --watch-deps").contains("nui dev"));
        assert!(fails("run --release --debug").contains("elegí uno"));
        assert!(!fails("run --inventada").contains("install"));
        assert!(fails("run-mac").contains("nui run mac"));
    }

    #[test]
    fn fuera_de_macos_el_escritorio_no_se_elige_solo() {
        for line in ["dev", "run", "dev --release"] {
            let error = on(false, &[], line).expect_err(line);
            assert!(error.contains("android"), "{error}");
            assert!(error.contains("cargo run"), "{error}");
        }
        assert!(on(false, &[], "dev android").is_ok());
        assert!(on(false, &[], "dev --device X").is_ok());
        assert!(
            on(false, &[], "dev -mac").is_ok(),
            "la forma clásica no cambia"
        );
    }

    #[test]
    fn install_corto_exige_plataforma() {
        same("install android", "install -android");
        same("install mac", "install -mac");
        assert!(fails("install").contains("falta plataforma"));
        assert!(fails("install tienda").contains("falta plataforma"));
    }

    fn built(line: &str) -> (Artifact, String, bool, bool) {
        match mac(line) {
            Action::Build {
                artifact,
                project,
                release,
                create_key,
            } => (artifact, project, release, create_key),
            other => panic!("`nui {line}`: {other:?}"),
        }
    }

    #[test]
    fn build_corto_pide_un_solo_artefacto() {
        let here = || ".".to_string();
        assert_eq!(built("build apk"), (Artifact::Apk, here(), false, false));
        assert_eq!(
            built("build android"),
            (Artifact::Apk, here(), false, false)
        );
        assert_eq!(
            built("build apk --release"),
            (Artifact::Apk, here(), true, false)
        );
        assert_eq!(
            built("build --release apk"),
            (Artifact::Apk, here(), true, false)
        );
        assert_eq!(built("build mac"), (Artifact::Mac, here(), false, false));
        assert_eq!(built("build mac tienda").1, "tienda");
        assert_eq!(built("build apk --project tienda").1, "tienda");
    }

    #[test]
    fn el_aab_siempre_es_release() {
        assert!(built("build aab").2);
        assert!(built("build aab --release").2);
        assert!(built("build aab --create-key").3);
    }

    #[test]
    fn un_proyecto_llamado_apk_conserva_el_comando_clasico() {
        let request = on(true, &["apk"], "build apk").expect("válido");
        assert!(matches!(
            request.action,
            Action::Classic { careful: false, .. }
        ));
        let notice = request.notice.expect("tiene que avisar");
        assert!(notice.contains("nui build apk ."), "{notice}");

        let request = on(true, &["apk"], "build apk .").expect("válido");
        assert!(matches!(request.action, Action::Build { .. }));
        assert_eq!(request.notice, None);
        let request = on(true, &["apk"], "build -android apk").expect("válido");
        assert!(matches!(request.action, Action::Classic { .. }));
    }

    #[test]
    fn create_key_solo_donde_firma() {
        assert!(fails("build apk --create-key").contains("--release"));
        assert!(fails("build mac --release --create-key").contains("Android"));
        assert!(fails("run --release --create-key").contains("Android"));
        assert!(fails("run android --create-key").contains("--release"));
        assert!(fails("install -android --create-key").contains("clásica"));
        assert!(fails("build --release --create-key").contains("clásica"));
        assert!(matches!(
            mac("run android --release --create-key"),
            Action::Classic {
                create_key: true,
                ..
            }
        ));
    }

    #[test]
    fn init_usa_la_carpeta_actual() {
        let expected = Action::Init {
            name: Some("tienda".into()),
            app_id: Some("com.ejemplo.tienda".into()),
            engine: None,
            ui: None,
        };
        let options = "--name tienda --app-id com.ejemplo.tienda";
        assert_eq!(mac(&format!("init {options}")), expected);
        assert_eq!(mac(&format!("create . {options}")), expected);
        assert_eq!(mac(&format!("create {options} .")), expected);
        assert!(matches!(mac("init"), Action::Init { name: None, .. }));
    }

    #[test]
    fn init_new_y_create_se_orientan_entre_si() {
        assert!(fails("init tienda").contains("nui new tienda"));
        assert!(fails("init .").contains("nui new mi-app"));
        assert!(fails("new .").contains("nui init"));
        assert!(fails("create").contains("nui create ."));
        let error = fails("init --inventada");
        assert!(
            error.contains("--inventada") && !error.contains("`new`"),
            "{error}"
        );
        assert!(matches!(
            mac("create tienda"),
            Action::Classic { command, careful: false, .. }
                if command == parse(&words("new tienda")).expect("clásico")
        ));
    }

    #[test]
    fn clean_y_sus_opciones() {
        let clean = |project: &str, dry_run, yes| Action::Clean {
            project: project.to_string(),
            dry_run,
            yes,
        };
        assert_eq!(mac("clean"), clean(".", false, false));
        assert_eq!(mac("clean --dry-run"), clean(".", true, false));
        assert_eq!(mac("clean tienda -y"), clean("tienda", false, true));
        assert_eq!(
            mac("clean --yes --project tienda"),
            clean("tienda", false, true)
        );
        assert!(fails("clean --dry-run --yes").contains("elegí uno"));
        assert!(fails("clean a b").contains("un solo proyecto"));
        assert!(fails("clean a --project b").contains("un solo proyecto"));
        assert!(fails("clean --all").contains("--all"));
        assert!(fails("clean --project").contains("requiere un valor"));
        assert!(fails("clean --project a --project b").contains("--project"));
    }

    #[test]
    fn sync_engine_no_interfiere_con_sync_android() {
        let sync = |engine: Option<&str>, mode| Action::SyncEngine {
            project: ".".to_string(),
            engine: engine.map(str::to_string),
            ui: None,
            mode,
        };
        assert_eq!(mac("sync engine"), sync(None, sync::SyncMode::Plan));
        assert_eq!(
            mac("sync engine --check"),
            sync(None, sync::SyncMode::Check)
        );
        assert_eq!(
            mac("sync --apply engine --engine ../motor"),
            sync(Some("../motor"), sync::SyncMode::Apply)
        );
        assert!(fails("sync engine --check --apply").contains("incompatibles"));
        untouched("sync android");
    }

    #[test]
    fn la_ayuda_nunca_ejecuta_el_comando() {
        assert_eq!(mac(""), Action::Help(None));
        assert_eq!(mac("help"), Action::Help(None));
        assert_eq!(mac("help dev"), Action::Help(Some("dev".into())));
        for line in ["dev --help", "dev android -h", "dev -android --help"] {
            assert_eq!(mac(line), Action::Help(Some("dev".into())));
        }
        assert_eq!(
            mac("clean --yes --help"),
            Action::Help(Some("clean".into()))
        );
        assert_eq!(mac("--version"), Action::Version);
        assert_eq!(mac("-V"), Action::Version);
    }

    #[test]
    fn verbose_vale_en_cualquier_posicion() {
        for line in ["--verbose dev", "dev -v", "dev mac --verbose"] {
            let request = on(true, &[], line).expect(line);
            assert!(request.verbose, "{line}");
            assert!(matches!(request.action, Action::Classic { .. }), "{line}");
        }
        assert!(!on(true, &[], "dev").expect("válido").verbose);
    }

    #[test]
    fn lo_desconocido_sigue_siendo_un_error() {
        for line in [
            "inventado",
            "dev --inventada",
            "build apk --inventada",
            "dev a b",
        ] {
            assert!(!fails(line).is_empty());
        }
    }

    #[test]
    fn cada_comando_tiene_su_pagina_de_ayuda() {
        for name in [
            "new", "init", "create", "dev", "run", "build", "install", "clean", "doctor",
            "devices", "sync", "setup", "emu", "logcat", "pair",
        ] {
            let page = crate::help::topic(name).unwrap_or_else(|| panic!("falta `{name}`"));
            assert!(page.starts_with("nui "), "{page}");
            assert!(!page.contains('\u{1b}'), "sin colores: {name}");
        }
        assert_eq!(crate::help::topic("inventado"), None);
        for group in ["COMENZAR", "DESARROLLAR", "COMPILAR", "MANTENIMIENTO"] {
            assert!(crate::help::OVERVIEW.contains(group), "{group}");
        }
        assert!(!crate::help::OVERVIEW.contains('\u{1b}'));
    }
}
