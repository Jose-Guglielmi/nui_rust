//! `uidectl` — CLI de desarrollo para el motor UI: doctor del entorno,
//! setup interactivo de Android, pairing wireless (QR/código), generación de
//! proyectos independientes (`new`), build/deploy de proyectos Android (por
//! nombre del workspace o por ruta), ejecución desktop (`install -mac`) y watch
//! de desarrollo (`dev`).
//!
//! Este `main.rs` SOLO hace tres cosas:
//!
//! 1. Parsear `std::env::args()` en un [`Command`] tipado (función pura
//!    [`parse`], 100 % cubierta por tests inline, sin tocar el entorno). La
//!    sintaxis corta (`nui dev`, `nui run`, `nui build apk`…) la traduce antes
//!    [`cli::interpret`].
//! 2. Despachar el comando ([`main`] → [`commands::execute`] → [`run_command`]).
//! 3. Traducir errores (`Result<_, String>`) a `error: …` + exit 1.
//!
//! Toda la lógica real vive en los módulos del crate (`env`, `adb`,
//! `deploy`, `build`, `desktop`, `dev`, `doctor`, `icons`, `setup`, `signing`,
//! `pairing`, `qr`, `project`, `metadata`, `new_project`).
//!
//! Convenciones:
//! - Solo `std` + los módulos del crate (sin dependencias nuevas).
//! - `env::detect()` se llama UNA vez por comando y se pasa por referencia.
//! - Nunca `unwrap`/`expect` en rutas de usuario: todo error es accionable
//!   y en español.

use std::path::{Component, Path, PathBuf};
use std::process::exit;
use std::time::Duration;

mod adb;
mod build;
mod clean;
mod cli;
mod commands;
mod deploy;
mod desktop;
mod dev;
mod doctor;
mod env;
#[cfg(target_os = "macos")]
mod fs_events;
mod help;
#[cfg_attr(not(test), allow(dead_code))] // se cablea en la tanda 3b
mod hot_reload;
mod icons;
mod metadata;
mod new_project;
mod output;
mod pairing;
mod paths;
mod preflight;
mod project;
mod project_path;
mod qr;
mod relink;
mod scaffold;
mod setup;
mod signing;
mod sync;
mod watch;
#[cfg(windows)]
mod win;

/// Spec implícita cuando `build`/`install`/`logcat` no reciben proyecto: el
/// directorio de invocación.
const CWD_SPEC: &str = project_path::CWD_SPEC;

// ============================================================================
// Definición y parseo de la CLI (puro, testeado sin entorno)
// ============================================================================

/// Flags de selección de target compartidos por `install -android` y `dev`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetFlags {
    /// `--serial <S>`: gana sobre las demás flags.
    pub serial: Option<String>,
    /// `--emulator`.
    pub emulator: bool,
    /// `--device`.
    pub device: bool,
}

impl TargetFlags {
    /// Convierte las flags en un [`deploy::Target`].
    ///
    /// Reglas: `--emulator` + `--device` juntos es un error; `--serial` gana
    /// sobre las demás; sin flags → [`deploy::Target::Auto`].
    pub fn to_target(&self) -> Result<deploy::Target, String> {
        if self.emulator && self.device {
            return Err("flags contradictorias: usá --emulator O --device, no ambas.".to_string());
        }
        if let Some(serial) = &self.serial {
            return Ok(deploy::Target::Serial(serial.clone()));
        }
        if self.emulator {
            return Ok(deploy::Target::Emulator);
        }
        if self.device {
            return Ok(deploy::Target::Physical);
        }
        Ok(deploy::Target::Auto)
    }
}

/// Subcomando ya parseado y validado (tipado fuerte).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `nui doctor [--project <ruta>]`
    Doctor {
        /// proyecto objetivo (default: CWD)
        project: String,
    },
    /// `nui sync android [--project <ruta>] [--check|--apply]`
    Sync {
        /// proyecto objetivo (default: CWD)
        project: String,
        /// plan (default), check o apply
        mode: sync::SyncMode,
    },
    /// `uidectl setup [--dry-run] [--yes] [--with-avd]`
    Setup {
        /// ejecutar sin instalar nada, solo mostrar los comandos
        dry_run: bool,
        /// asumir sí en todas las preguntas interactivas
        yes: bool,
        /// crear también el AVD de emulador si falta
        with_avd: bool,
    },
    /// `uidectl devices`
    Devices,
    /// `uidectl pair [--code] [--light-bg] [--ascii] [--timeout <seg>]`
    Pair {
        /// emparejar escaneando el código QR desde el navegador
        code: bool,
        /// terminal de fondo claro: QR oscuro-sobre-claro normal; el default
        /// asume fondo OSCURO y renderiza invertido (tarjeta blanca escaneable)
        light_bg: bool,
        /// mostrar el código en formato ASCII en terminal
        ascii: bool,
        /// tiempo máximo de espera en segundos
        timeout: u32,
    },
    /// `uidectl connect <ip:port>`
    Connect {
        /// dirección ip:puerto a conectar
        addr: String,
    },
    /// `uidectl disconnect <ip:port>`
    Disconnect {
        /// dirección ip:puerto a desconectar
        addr: String,
    },
    /// `nui build [demo|ruta] [--release]`
    Build {
        /// nombre del demo, ruta a un crate, o `.` para el CWD
        demo: String,
        /// compilar en modo release
        release: bool,
    },
    /// `nui build -mac [demo|ruta] [--release]`
    BuildMac {
        /// nombre del demo, ruta a un crate, o `.` para el CWD
        demo: String,
        /// compilar en modo release
        release: bool,
    },
    /// `nui install (-android | -mac) [demo|ruta] [--debug] [--apk]
    /// [--serial <S>] [--emulator] [--device] [-- <args...>]`
    Install {
        /// plataforma elegida (`-android` o `-mac`)
        platform: dev::DevPlatform,
        /// nombre del demo, ruta a un crate, o `.` para el CWD
        project: String,
        /// compilar en debug (default: release)
        debug: bool,
        /// solo generar el APK (válido únicamente con `-android`)
        apk_only: bool,
        /// flags de dispositivo destino Android
        target: TargetFlags,
        /// argumentos del programa, SIEMPRE después del separador `--` (`-mac`)
        args: Vec<String>,
    },
    /// `nui logcat [demo|ruta] [--serial <S>]`
    Logcat {
        /// nombre del demo, ruta a un crate, o `.` para el CWD
        demo: String,
        /// serial explícito del dispositivo
        serial: Option<String>,
    },
    /// `uidectl emu [--avd <nombre>]`
    Emu {
        /// nombre del AVD a arrancar (si no, el primero disponible)
        avd: Option<String>,
    },
    /// `nui dev (-mac | -android) [demo|ruta] [--release] [flags Android]`
    Dev {
        /// plataforma de desarrollo elegida
        platform: dev::DevPlatform,
        /// nombre de demo, ruta a un crate, o `.` para el CWD
        project: String,
        /// compilar en modo release
        release: bool,
        /// Vigilar también las dependencias Cargo locales.
        watch_deps: bool,
        /// flags de target Android (rechazadas en -mac)
        target: TargetFlags,
    },
    /// `nui new <nombre> [--name <paquete>] [--app-id <id>]
    /// [--engine <ruta>] [--ui <ruta>]`
    New {
        /// nombre de proyecto de UN componente (se crea bajo el CWD)
        project: String,
        /// nombre del paquete Cargo (default: el nombre del proyecto)
        name: Option<String>,
        /// applicationId Android (default: `com.uidemo.<slug>`)
        app_id: Option<String>,
        /// ruta al crate `engine` (default: el del checkout compile-time)
        engine: Option<String>,
        /// ruta al crate `ui` (default: el del checkout compile-time)
        ui: Option<String>,
    },
    /// `uidectl help`
    Help,
}

/// Valor de una opción con argumento (`--serial X`, `--avd X`, `--timeout X`).
///
/// Acepta las dos formas: `--opt valor` y `--opt=valor`.
fn take_option_value(
    flag: &str,
    inline: Option<&str>,
    rest: &[String],
    next: &mut usize,
) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v.to_string());
    }
    match rest.get(*next) {
        Some(v) => {
            *next += 1;
            Ok(v.clone())
        }
        None => Err(format!(
            "la opción {flag} requiere un valor (p. ej. `{flag} <valor>`)"
        )),
    }
}

/// Parsea los argumentos de la CLI (SIN el nombre del programa).
///
/// Función pura: no lee el entorno ni el filesystem, así que los tests
/// inline la cubren al 100 % sin efectos secundarios.
///
/// Errores: subcomando desconocido, flag desconocida, flag repetida,
/// falta de valor en una opción, spec explícita vacía/múltiple o falta de un
/// argumento obligatorio (`<ip:port>`, `<nombre>` de `new`) — todos con
/// mensaje accionable en español. En `build`/`install`/`logcat`, omitir el
/// proyecto usa el CWD (`.`).
pub fn parse(args: &[String]) -> Result<Command, String> {
    let Some(sub) = args.first() else {
        return Ok(Command::Help);
    };
    let rest = &args[1..];

    // `run` volvió con otro significado y lo resuelve `cli::interpret`; acá
    // solo queda el nombre viejo que no volvió.
    if sub == "run" || sub == "run-mac" {
        return Err(format!(
            "el subcomando `{sub}` fue eliminado. Usá `nui install -android` / \
             `nui install -mac`, o `nui run mac` / `nui run android` en debug."
        ));
    }

    // Valores por defecto compartidos.
    let mut dry_run = false;
    let mut yes = false;
    let mut with_avd = false;
    let mut release = false;
    let mut watch_deps = false;
    let mut debug = false;
    let mut apk_only = false;
    let mut code = false;
    let mut light_bg = false;
    let mut ascii = false;
    let mut timeout: u32 = 120; // default del subcomando `pair`
    let mut target = TargetFlags::default();
    let mut avd: Option<String> = None;
    let mut new_name: Option<String> = None;
    let mut new_app_id: Option<String> = None;
    let mut new_engine: Option<String> = None;
    let mut new_ui: Option<String> = None;
    let mut dev_platform: Option<dev::DevPlatform> = None;
    let mut install_platform: Option<dev::DevPlatform> = None;
    let mut build_platform: Option<dev::DevPlatform> = None;
    let mut project_flag: Option<String> = None;
    let mut check = false;
    let mut apply = false;
    // Flags que existen para otros subcomandos: en `new` no aplican.
    let mut flags_generales: Vec<String> = Vec::new();
    let mut posicionales: Vec<String> = Vec::new();
    // Posicionales vistos ANTES de `--` (el resto son argumentos del programa
    // en `install -mac`). El bucle corta al ver `--`, así que este contador solo
    // incluye los de la parte de flags.
    let mut posicionales_antes_separador = 0usize;

    let mut i = 0usize;
    while i < rest.len() {
        let arg = rest[i].as_str();
        i += 1;

        // Separador "todo lo demás es posicional" (convención estándar).
        // Se procesa ANTES de `-h`: `new -- -h` conserva `-h` como ruta.
        if arg == "--" {
            while i < rest.len() {
                posicionales.push(rest[i].clone());
                i += 1;
            }
            break;
        }

        // `nui new -h` muestra ayuda como `--help`, pero solo antes de
        // cualquier posicional. Tras `--` sigue siendo una ruta literal.
        // No se cambia el comportamiento general de otros subcomandos.
        if sub == "new" && arg == "-h" && posicionales_antes_separador == 0 {
            return Ok(Command::Help);
        }

        // Flags EXACTAS de `build` para elegir plataforma (`-mac` agrega el
        // bundle .app; sin flag se conserva el build Android histórico).
        if sub == "build" {
            if arg == "-h" {
                return Ok(Command::Help);
            }
            let platform = match arg {
                "-mac" | "--mac" => Some(dev::DevPlatform::Mac),
                "-android" | "--android" => Some(dev::DevPlatform::Android),
                _ => None,
            };
            if let Some(platform) = platform {
                if build_platform.is_some() {
                    return Err("`build` acepta una sola plataforma: usá -mac O \
                         -android, no ambas/repetidas."
                        .to_string());
                }
                build_platform = Some(platform);
                continue;
            }
        }

        // Flags EXACTAS de `dev` (no se agregan al parser general). Las
        // formas con `--` se interceptan antes del parser de flags largas.
        if sub == "dev" {
            if arg == "-h" {
                return Ok(Command::Help);
            }
            let platform = match arg {
                "-mac" | "--mac" => Some(dev::DevPlatform::Mac),
                "-android" | "--android" => Some(dev::DevPlatform::Android),
                _ => None,
            };
            if let Some(platform) = platform {
                if dev_platform.is_some() {
                    return Err("`dev` acepta una sola plataforma: usá -mac O \
                         -android, no ambas/repetidas."
                        .to_string());
                }
                dev_platform = Some(platform);
                continue;
            }
        }

        // Flags EXACTAS de `install` (mismas plataformas que `dev`).
        if sub == "install" {
            if arg == "-h" {
                return Ok(Command::Help);
            }
            let platform = match arg {
                "-mac" | "--mac" => Some(dev::DevPlatform::Mac),
                "-android" | "--android" => Some(dev::DevPlatform::Android),
                _ => None,
            };
            if let Some(platform) = platform {
                if install_platform.is_some() {
                    return Err("`install` acepta una sola plataforma: usá -android O \
                         -mac, no ambas/repetidas."
                        .to_string());
                }
                install_platform = Some(platform);
                continue;
            }
        }

        // `--flag=valor` → nombre + valor inline.
        let (nombre, inline) = match arg.strip_prefix("--") {
            Some(n) => match n.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (n, None),
            },
            None => {
                posicionales.push(arg.to_string());
                posicionales_antes_separador += 1;
                continue;
            }
        };

        match nombre {
            "dry-run" => {
                dry_run = true;
                flags_generales.push("--dry-run".to_string());
            }
            "yes" | "y" => {
                yes = true;
                flags_generales.push("--yes".to_string());
            }
            "with-avd" => {
                with_avd = true;
                flags_generales.push("--with-avd".to_string());
            }
            "release" => {
                release = true;
                flags_generales.push("--release".to_string());
            }
            "watch-deps" => {
                watch_deps = true;
            }
            "debug" => {
                debug = true;
                flags_generales.push("--debug".to_string());
            }
            "apk" => {
                apk_only = true;
                flags_generales.push("--apk".to_string());
            }
            "code" => {
                code = true;
                flags_generales.push("--code".to_string());
            }
            "light-bg" => {
                light_bg = true;
                flags_generales.push("--light-bg".to_string());
            }
            "ascii" => {
                ascii = true;
                flags_generales.push("--ascii".to_string());
            }
            "timeout" => {
                flags_generales.push("--timeout".to_string());
                let v = take_option_value("--timeout", inline, rest, &mut i)?;
                timeout = v.parse::<u32>().map_err(|_| {
                    format!(
                        "--timeout espera un número de segundos, no '{v}' \
                         (p. ej. `--timeout 90`)"
                    )
                })?;
            }
            "serial" | "s" => {
                flags_generales.push("--serial".to_string());
                if target.serial.is_some() {
                    return Err("--serial indicado más de una vez.".to_string());
                }
                let v = take_option_value("--serial", inline, rest, &mut i)?;
                if v.is_empty() {
                    return Err("--serial no acepta un valor vacío.".to_string());
                }
                target.serial = Some(v);
            }
            "emulator" | "emulator-only" => {
                target.emulator = true;
                flags_generales.push("--emulator".to_string());
            }
            "device" | "usb" => {
                target.device = true;
                flags_generales.push("--device".to_string());
            }
            "avd" => {
                flags_generales.push("--avd".to_string());
                if avd.is_some() {
                    return Err("--avd indicado más de una vez.".to_string());
                }
                let v = take_option_value("--avd", inline, rest, &mut i)?;
                if v.is_empty() {
                    return Err("--avd no acepta un valor vacío.".to_string());
                }
                avd = Some(v);
            }
            "name" => {
                if new_name.is_some() {
                    return Err("--name indicado más de una vez.".to_string());
                }
                let v = take_option_value("--name", inline, rest, &mut i)?;
                if v.is_empty() {
                    return Err("--name no acepta un valor vacío.".to_string());
                }
                new_name = Some(v);
            }
            "app-id" => {
                if new_app_id.is_some() {
                    return Err("--app-id indicado más de una vez.".to_string());
                }
                let v = take_option_value("--app-id", inline, rest, &mut i)?;
                if v.is_empty() {
                    return Err("--app-id no acepta un valor vacío.".to_string());
                }
                new_app_id = Some(v);
            }
            "engine" => {
                if new_engine.is_some() {
                    return Err("--engine indicado más de una vez.".to_string());
                }
                let v = take_option_value("--engine", inline, rest, &mut i)?;
                if v.is_empty() {
                    return Err("--engine no acepta un valor vacío.".to_string());
                }
                new_engine = Some(v);
            }
            "ui" => {
                if new_ui.is_some() {
                    return Err("--ui indicado más de una vez.".to_string());
                }
                let v = take_option_value("--ui", inline, rest, &mut i)?;
                if v.is_empty() {
                    return Err("--ui no acepta un valor vacío.".to_string());
                }
                new_ui = Some(v);
            }
            "project" => {
                flags_generales.push("--project".to_string());
                if project_flag.is_some() {
                    return Err("--project indicado más de una vez.".to_string());
                }
                let v = take_option_value("--project", inline, rest, &mut i)?;
                if v.is_empty() {
                    return Err("--project no acepta una ruta vacía.".to_string());
                }
                project_flag = Some(v);
            }
            "check" => {
                check = true;
                flags_generales.push("--check".to_string());
            }
            "apply" => {
                apply = true;
                flags_generales.push("--apply".to_string());
            }
            "help" => return Ok(Command::Help),
            otra => {
                return Err(format!(
                    "flag desconocida: --{otra}. Ejecutá `nui help` para \
                     ver los subcomandos y sus opciones."
                ));
            }
        }
    }

    if sub == "--help" || sub == "-h" {
        return Ok(Command::Help);
    }

    if check && apply {
        return Err(
            "`--check` y `--apply` son incompatibles: --check solo verifica \
             (sin escribir) y --apply migra. Elegí uno."
                .to_string(),
        );
    }

    // `--project` solo tiene sentido en comandos que operan sobre un
    // proyecto; los globales (setup/devices/pair/connect/disconnect/emu/new)
    // lo rechazan en vez de ignorarlo.
    let acepta_project = matches!(
        sub.as_str(),
        "doctor" | "sync" | "build" | "install" | "logcat" | "dev"
    );
    if project_flag.is_some() && !acepta_project {
        return Err(format!(
            "opción inaplicable para `{sub}`: --project. Ese subcomando no \
             opera sobre un proyecto o recibe el nombre como posicional."
        ));
    }
    if (check || apply) && sub != "sync" {
        return Err(format!(
            "opción(es) inaplicable(s) para `{sub}`: --check/--apply solo \
             valen para `nui sync android`."
        ));
    }

    // `--name`/`--app-id`/`--engine`/`--ui` nacen para `new`: en cualquier
    // otro subcomando son opciones inaplicables, no flags ignoradas.
    if sub != "new" {
        let mut inaplicables = Vec::new();
        if new_name.is_some() {
            inaplicables.push("--name");
        }
        if new_app_id.is_some() {
            inaplicables.push("--app-id");
        }
        if new_engine.is_some() {
            inaplicables.push("--engine");
        }
        if new_ui.is_some() {
            inaplicables.push("--ui");
        }
        if !inaplicables.is_empty() {
            return Err(format!(
                "opción(es) inaplicable(s) para `{sub}`: {}. Solo valen para \
                 `nui new <nombre>`.",
                inaplicables.join(", ")
            ));
        }
    }

    // Cada subcomando tiene un conjunto cerrado de flags generales. Una flag
    // reconocida por el parser pero inaplicable (p. ej. `build --dry-run`) es
    // un error, no se acepta en silencio.
    let permitidas: Option<&[&str]> = match sub.as_str() {
        "doctor" => Some(&["--project"]),
        "sync" => Some(&["--project", "--check", "--apply"]),
        "setup" => Some(&["--dry-run", "--yes", "--with-avd"]),
        "devices" | "connect" | "disconnect" | "new" | "help" => Some(&[]),
        "pair" => Some(&["--code", "--light-bg", "--ascii", "--timeout"]),
        "build" => Some(&["--release", "--project"]),
        "install" => Some(&[
            "--debug",
            "--apk",
            "--serial",
            "--emulator",
            "--device",
            "--project",
        ]),
        "dev" => Some(&[
            "--release",
            "--serial",
            "--emulator",
            "--device",
            "--project",
        ]),
        "logcat" => Some(&["--serial", "--project"]),
        "emu" => Some(&["--avd"]),
        _ => None,
    };
    let flag_inaplicable = permitidas.and_then(|permitidas| {
        flags_generales
            .iter()
            .find(|flag| !permitidas.contains(&flag.as_str()))
    });
    if let Some(flag) = flag_inaplicable {
        return Err(format!(
            "opción inaplicable para `{sub}`: {flag}. Ejecutá `nui help` \
             para ver las opciones válidas de cada subcomando."
        ));
    }

    match sub.as_str() {
        "doctor" => {
            if let Some(flag) = flags_generales
                .iter()
                .find(|flag| flag.as_str() != "--project")
            {
                return Err(format!(
                    "opción inaplicable para `doctor`: {flag}. `doctor` solo \
                     acepta --project <ruta>."
                ));
            }
            if !posicionales.is_empty() {
                return Err(format!(
                    "`doctor` no acepta posicionales ({}); usá `nui doctor \
                     [--project <ruta>]`.",
                    posicionales.join(" ")
                ));
            }
            Ok(Command::Doctor {
                project: project_flag.unwrap_or_else(|| CWD_SPEC.to_string()),
            })
        }
        "sync" => {
            if let Some(flag) = flags_generales
                .iter()
                .find(|flag| !matches!(flag.as_str(), "--project" | "--check" | "--apply"))
            {
                return Err(format!(
                    "opción inaplicable para `sync`: {flag}. `sync android` \
                     solo acepta --project, --check y --apply."
                ));
            }
            let target_ok = posicionales.len() == 1 && posicionales[0] == "android";
            if !target_ok {
                return Err(
                    "`sync` requiere la plataforma `android`: `nui sync android \
                     [--project <ruta>] [--check|--apply]`."
                        .to_string(),
                );
            }
            let mode = if apply {
                sync::SyncMode::Apply
            } else if check {
                sync::SyncMode::Check
            } else {
                sync::SyncMode::Plan
            };
            Ok(Command::Sync {
                project: project_flag.unwrap_or_else(|| CWD_SPEC.to_string()),
                mode,
            })
        }
        "setup" => Ok(Command::Setup {
            dry_run,
            yes,
            with_avd,
        }),
        "devices" => Ok(Command::Devices),
        "pair" => Ok(Command::Pair {
            code,
            light_bg,
            ascii,
            timeout,
        }),
        "connect" | "disconnect" => {
            let addr = posicionales
                .first()
                .ok_or_else(|| format!("falta <ip:port>: usá `nui {} 192.168.1.10:5555`.", sub))?;
            if sub == "connect" {
                Ok(Command::Connect { addr: addr.clone() })
            } else {
                Ok(Command::Disconnect { addr: addr.clone() })
            }
        }
        "build" => {
            let demo = proyecto_unificado(
                &posicionales,
                posicionales_antes_separador,
                "build",
                project_flag.as_deref(),
            )?;
            match build_platform {
                Some(dev::DevPlatform::Mac) => Ok(Command::BuildMac { demo, release }),
                _ => Ok(Command::Build { demo, release }),
            }
        }
        "install" => {
            let platform = install_platform.ok_or_else(|| {
                "falta plataforma para `install`: usá `nui install -android` o \
                 `nui install -mac`."
                    .to_string()
            })?;
            if platform == dev::DevPlatform::Mac {
                if apk_only {
                    return Err(
                        "`install -mac` no acepta --apk: --apk solo vale con -android.".to_string(),
                    );
                }
                if target.serial.is_some() || target.emulator || target.device {
                    return Err("`install -mac` no acepta --serial, --emulator ni \
                         --device; esas flags son solo para `install -android`."
                        .to_string());
                }
            }
            let (project, args) = proyecto_y_args(
                &posicionales,
                posicionales_antes_separador,
                "install",
                project_flag.as_deref(),
            )?;
            if platform == dev::DevPlatform::Android && !args.is_empty() {
                return Err("`install -android` no acepta argumentos tras `--`; \
                     solo `install -mac` los pasa al programa."
                    .to_string());
            }
            Ok(Command::Install {
                platform,
                project,
                debug,
                apk_only,
                target,
                args,
            })
        }
        "logcat" => {
            let demo = proyecto_unificado(
                &posicionales,
                posicionales_antes_separador,
                "logcat",
                project_flag.as_deref(),
            )?;
            Ok(Command::Logcat {
                demo,
                serial: target.serial,
            })
        }
        "emu" => Ok(Command::Emu { avd }),
        "dev" => {
            if let Some(flag) = flags_generales.iter().find(|flag| {
                !matches!(
                    flag.as_str(),
                    "--release"
                        | "--watch-deps"
                        | "--serial"
                        | "--emulator"
                        | "--device"
                        | "--project"
                )
            }) {
                return Err(format!(
                    "opción inaplicable para `dev`: {flag}. `dev` solo acepta \
                     -mac/-android, --release, --watch-deps, --project y flags de target \
                     Android."
                ));
            }
            let platform = dev_platform.ok_or_else(|| {
                "falta plataforma para `dev`: usá `nui dev -mac` o \
                 `nui dev -android`."
                    .to_string()
            })?;
            if platform == dev::DevPlatform::Mac
                && (target.serial.is_some() || target.emulator || target.device)
            {
                return Err("`dev -mac` no acepta --serial, --emulator ni --device; \
                     esas flags son solo para `dev -android`."
                    .to_string());
            }
            if posicionales.len() > 1 {
                return Err("`dev` acepta un solo [demo|ruta]; omitilo para usar el \
                     CWD (`.`)."
                    .to_string());
            }
            let project = proyecto_unificado(
                &posicionales,
                posicionales_antes_separador,
                "dev",
                project_flag.as_deref(),
            )?;
            Ok(Command::Dev {
                platform,
                project,
                release,
                watch_deps,
                target,
            })
        }
        "new" => {
            if !flags_generales.is_empty() {
                return Err(format!(
                    "opción(es) inaplicable(s) para `new`: {}. `new` solo \
                     acepta <nombre>, --name, --app-id, --engine y --ui.",
                    flags_generales.join(", ")
                ));
            }
            if posicionales.len() != 1 {
                return Err("`new` requiere exactamente un <nombre> de proyecto: \
                     `nui new mi-app [--name <paquete>] [--app-id <id>]`."
                    .to_string());
            }
            let project = posicionales[0].clone();
            validate_new_project_name(&project)?;
            Ok(Command::New {
                project,
                name: new_name,
                app_id: new_app_id,
                engine: new_engine,
                ui: new_ui,
            })
        }
        "help" => Ok(Command::Help),
        otra => Err(format!(
            "subcomando desconocido: '{otra}'. Ejecutá `nui help` para \
             ver la lista de subcomandos."
        )),
    }
}

/// Hint común del `<nombre>` de `new`.
const NEW_NAME_HINT: &str = "Ejecutá `nui new mi-app` en la carpeta deseada.";

/// Valida que el posicional de `new` sea UN nombre de proyecto simple, no
/// una ruta. No toca el filesystem ni el CWD, así que es testeable en puro.
fn validate_new_project_name(name: &str) -> Result<(), String> {
    let hint = NEW_NAME_HINT;
    if name.is_empty() {
        return Err(format!(
            "el nombre del proyecto de `new` está vacío. {hint}"
        ));
    }
    if name != name.trim() || name.trim().is_empty() {
        return Err(format!(
            "el nombre del proyecto no puede empezar/terminar con espacios ni \
             ser solo espacios. {hint}"
        ));
    }
    if name == "." || name == ".." {
        return Err(format!("'{name}' no es un nombre de proyecto. {hint}"));
    }
    if name.chars().any(|ch| ch.is_control()) {
        return Err(format!(
            "el nombre del proyecto contiene caracteres de control (incluido \
             NUL). {hint}"
        ));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(format!(
            "'{name}' parece una ruta; `new` acepta un solo nombre de \
             proyecto, no una ruta con separadores. {hint}"
        ));
    }
    if name.contains('~') {
        return Err(format!(
            "'{name}' contiene `~`; no se expande el home. {hint}"
        ));
    }
    if Path::new(name).is_absolute() {
        return Err(format!(
            "'{name}' es una ruta absoluta; `new` acepta un solo nombre. \
             {hint}"
        ));
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(format!(
            "'{name}' no es un nombre de proyecto de un solo componente. \
             {hint}"
        )),
    }
}

/// Une el CWD real con el nombre de proyecto YA validado.
fn new_project_dir(cwd: &Path, name: &str) -> Result<PathBuf, String> {
    validate_new_project_name(name)?;
    Ok(cwd.join(name))
}

/// Resuelve el `[demo|ruta]` opcional: sin posición usa el CWD; explícito
/// vacío es error; varios posicionales ANTES de `--` son error accionable.
///
/// Los posicionales después de `--` conservan la semántica legacy (el primero
/// puede actuar como spec y el resto se ignora en estos subcomandos).
fn proyecto_o_cwd(
    posicionales: &[String],
    antes_separador: usize,
    sub: &str,
) -> Result<String, String> {
    if antes_separador > 1 {
        return Err(format!(
            "`{sub}` acepta un solo [demo|ruta] antes de `--`; omitilo para \
             usar el CWD (`.`) o indicá un nombre/ruta."
        ));
    }
    match posicionales.first() {
        Some(d) if !d.is_empty() => Ok(d.clone()),
        Some(_) => Err(format!(
            "el [demo|ruta] de `{sub}` no puede estar vacío; omitilo para \
             usar el CWD (`.`) o indicá un nombre/ruta."
        )),
        None => Ok(CWD_SPEC.to_string()),
    }
}

/// Combina el posicional `[demo|ruta]` con `--project`.
///
/// Rechaza el conflicto posicional + `--project` (aunque el posicional sea
/// `.`) y, si solo hay flag, la usa tal cual. La normalización a ruta canónica
/// ocurre una vez en el dispatch ([`resolve_project`]).
fn proyecto_unificado(
    posicionales: &[String],
    antes_separador: usize,
    sub: &str,
    project_flag: Option<&str>,
) -> Result<String, String> {
    if project_flag.is_some() && !posicionales.is_empty() {
        return Err(format!(
            "`{sub}` recibió un posicional y --project al mismo tiempo; elegí \
             uno. --project <ruta> reemplaza al [demo|ruta]."
        ));
    }
    let positional = proyecto_o_cwd(posicionales, antes_separador, sub)?;
    Ok(match project_flag {
        Some(flag) => flag.to_string(),
        None => positional,
    })
}

/// Resuelve `[demo|ruta]` + `-- <args...>` para `install`.
///
/// A diferencia de [`proyecto_unificado`], distingue los posicionales ANTES del
/// separador (proyecto) de los posteriores (argumentos del programa en `-mac`).
/// Sin posicional antes de `--` el proyecto es el CWD, aunque haya argumentos.
fn proyecto_y_args(
    posicionales: &[String],
    antes_separador: usize,
    sub: &str,
    project_flag: Option<&str>,
) -> Result<(String, Vec<String>), String> {
    if project_flag.is_some() && antes_separador > 0 {
        return Err(format!(
            "`{sub}` recibió un posicional y --project al mismo tiempo; elegí \
             uno. --project <ruta> reemplaza al [demo|ruta]."
        ));
    }
    if antes_separador > 1 {
        return Err(format!(
            "`{sub}` acepta un solo [demo|ruta] antes de `--`; omitilo para \
             usar el CWD (`.`) o indicá un nombre/ruta."
        ));
    }
    let project = match (project_flag, antes_separador) {
        (Some(flag), _) => flag.to_string(),
        (None, 0) => CWD_SPEC.to_string(),
        (None, _) => {
            let project = posicionales[0].clone();
            if project.is_empty() {
                return Err(format!(
                    "el [demo|ruta] de `{sub}` no puede estar vacío; omitilo \
                     para usar el CWD (`.`) o indicá un nombre/ruta."
                ));
            }
            project
        }
    };
    let args = posicionales.iter().skip(antes_separador).cloned().collect();
    Ok((project, args))
}

// ============================================================================
// Help (español, con todos los subcomandos y ejemplos)
// ============================================================================

/// Referencia completa de la sintaxis clásica (`nui help all`).
fn help_text() -> String {
    String::from(
        "nui — referencia completa de la sintaxis clásica\n\
         \n\
         \x20   La forma corta (`nui dev`, `nui run`, `nui build apk`…) está en `nui help`.\n\
         \n\
         USO\n\
         \x20   nui <subcomando> [opciones]\n\
         \n\
         SUBCOMANDOS\n\
         \x20   doctor [--project <ruta>]\n\
         \x20                                   Diagnóstico estático del crate/scaffold Android (solo lee\n\
         \x20                                   archivos; no ejecuta Cargo/Gradle/ADB/rustup/red).\n\
         \x20   sync android [--project <ruta>] [--check | --apply]\n\
         \x20                                   Migra el scaffold Android. Sin --apply solo muestra el plan;\n\
         \x20                                   --check no escribe y sale 2 si hay drift; --apply solo hace\n\
         \x20                                   cambios seguros (hasCode=true, ActionMode, source set Java,\n\
         \x20                                   marcador .nui/scaffold.toml). No compila ni instala.\n\
         \x20   setup [--dry-run] [--yes] [--with-avd]\n\
         \x20                                   Instala lo que falta (rustup target, cargo-ndk, JDK 17,\n\
         \x20                                   cmdline-tools, licencias, paquetes del SDK; --with-avd añade\n\
         \x20                                   system image + AVD de pruebas ~1.2 GB).\n\
         \x20   devices                         Lista dispositivos adb: serial | estado | tipo | modelo.\n\
         \x20   pair [--code] [--light-bg] [--ascii] [--timeout <seg>]\n\
         \x20                                   Pairing wireless por QR (default) o por código (--code).\n\
         \x20                                   --light-bg / --ascii cambian el estilo del QR; --timeout en\n\
         \x20                                   segundos (default 120). Default optimizado para terminal de\n\
         \x20                                   fondo oscuro (QR invertido, tarjeta blanca escaneable).\n\
         \x20   connect <ip:port>               Conecta un dispositivo wireless ya emparejado.\n\
         \x20   disconnect <ip:port>            Desconecta un dispositivo wireless.\n\
         \x20   build [demo|ruta] [-mac|-android] [--release]\n\
         \x20                                   Sin plataforma compila Android y produce el APK (no\n\
         \x20                                   lo instala). -mac compila el binario y arma\n\
         \x20                                   <target>/<perfil>/<Nombre>.app con el icono, sin firmar.\n\
         \x20   install (-android | -mac) [demo|ruta] [--debug] [--apk]\n\
         \x20           [--serial <S>] [--emulator] [--device] [-- <args...>]\n\
         \x20                                   Exactamente una plataforma. Release por defecto; --debug\n\
         \x20                                   compila debug. -android compila (cargo-ndk + Gradle;\n\
         \x20                                   release firmado), instala y abre la actividad principal.\n\
         \x20                                   --apk (solo -android) genera el APK firmado e imprime\n\
         \x20                                   su ruta, sin dispositivo ni instalación.\n\
         \x20                                   -mac compila, arma el .app y ejecuta la app; todo lo\n\
         \x20                                   que va tras `--` se pasa al programa.\n\
         \x20                                   `nui run` hace lo mismo en debug. `run-mac` ya no existe.\n\
         \x20   logcat [demo|ruta] [--serial <S>]\n\
         \x20                                   Vuelca logcat filtrado (FATAL/AndroidRuntime/ANR/lib<lib_name>).\n\
         \x20   emu [--avd <nombre>]            Arranca un emulador y espera el boot (default: primer AVD).\n\
         \x20   dev (-mac | -android) [demo|ruta] [--release] [flags Android]\n\
         \x20                                   Aplica los cambios al guardar. Sin proyecto usa el CWD.\n\
         \x20                                   -mac compila/empaqueta y ejecuta desde el .app; -android reutiliza\n\
         \x20                                   build/install/launch y el target elegido UNA vez.\n\
         \x20                                   Los cambios de `view!` y las imágenes se aplican sin reiniciar;\n\
         \x20                                   otro código Rust recompila y vuelve a abrir la app.\n\
         \x20   nui new <nombre> [--name <paquete>] [--app-id <id>] [--engine <ruta>] [--ui <ruta>]\n\
         \x20                                   Crea <nombre> como proyecto Cargo independiente EN EL CWD\n\
         \x20                                   (scaffold Android hasCode=true + ActionModeNativeActivity,\n\
         \x20                                   source set Java del engine y bindings a engine/ui).\n\
         \x20                                   <nombre> es UN componente: no acepta /, \\, ~, ., ..,\n\
         \x20                                   NUL ni rutas absolutas. Usá --name si el nombre no es un\n\
         \x20                                   paquete Cargo válido (p. ej. una carpeta con espacios).\n\
         \x20                                   El destino debe no existir o estar vacío. Defaults: paquete =\n\
         \x20                                   <nombre>, app-id = com.uidemo.<slug>, engine/ui del checkout.\n\
         \x20                                   Nombres reservados: engine, ui, winit. `new -h`/`--help`\n\
         \x20                                   muestran ayuda; tras `--`, -h es un nombre literal.\n\
         \x20                                   NO instala SDK/NDK/JDK ni compila nada.\n\
         \x20   help                            Muestra esta ayuda.\n\
         \n\
         PROYECTO POR DEFECTO\n\
         \x20   doctor/sync/build/install/logcat/dev aceptan --project <ruta>\n\
         \x20   (relativa o absoluta) o un [demo|ruta] posicional. Sin ninguno usan el\n\
         \x20   CWD (`.`). No combines posicional y --project: es un error.\n\
         \x20   El CWD debe contener Cargo.toml; para Android, además el scaffold.\n\
         \x20   También se aceptan un nombre del workspace o una ruta externa.\n\
         \x20   setup/devices/pair/connect/disconnect/emu no operan sobre proyecto y\n\
         \x20   rechazan --project.\n\
         \n\
         SELECCIÓN DE TARGET (install -android / dev -android)\n\
         \x20   Sin flags → automático (dispositivos usables con state=device).\n\
         \x20   Con varios candidatos y terminal TTY, muestra una lista numerada y pide\n\
         \x20   UNA opción 1..N. EOF/entrada vacía cancelan; no hay default ni reintento.\n\
         \x20   Sin TTY no lee stdin: devuelve el error con la lista (scripts no bloquean).\n\
         \x20   --serial evita el prompt y gana sobre las demás; --emulator y --device\n\
         \x20   son excluyentes.\n\
         \n\
         ICONOS DE APP\n\
         \x20   Se configuran en el Cargo.toml del proyecto:\n\
         \x20     [package.metadata.nui.icon]\n\
         \x20     source = \"assets/icon.png\"        # obligatorio\n\
         \x20     background = \"#2350B4\"            # opcional\n\
         \x20     foreground = \"assets/icon-fg.png\" # opcional\n\
         \x20     monochrome = \"assets/icon-mono.png\" # opcional\n\
         \x20   Sin sección no hay icono. Android recibe -Pnui.icon.res; -mac arma\n\
         \x20   Resources/AppIcon.icns dentro del .app.\n\
         \n\
         PUBLICACIÓN RELEASE\n\
         \x20   nui build --release genera APK + AAB Android firmados.\n\
         \x20   Android usa ~/.nui por defecto o NUI_KEYSTORE / metadata del proyecto;\n\
         \x20   las contraseñas custom solo se leen de NUI_KEYSTORE_PASSWORD y\n\
         \x20   NUI_KEY_PASSWORD. No las guardes en Cargo.toml.\n\
         \x20   nui build -mac --release firma el .app ad-hoc; Developer ID usa\n\
         \x20   NUI_MAC_SIGN_IDENTITY. Notarización se realiza por separado.\n\
         \n\
         EJEMPLOS\n\
         \x20   nui doctor\n\
         \x20   nui doctor --project /ruta/a/mi-app\n\
         \x20   nui sync android\n\
         \x20   nui sync android --check\n\
         \x20   nui sync android --project /ruta/a/mi-app --apply\n\
         \x20   nui setup --with-avd\n\
         \x20   nui pair --timeout 90\n\
         \x20   nui emu\n\
         \x20   nui build\n\
         \x20   nui build --release\n\
         \x20   nui build -mac\n\
         \x20   nui build -mac --release\n\
         \x20   nui install -android\n\
         \x20   nui install -android --debug\n\
         \x20   nui install -android --apk\n\
         \x20   nui install -mac\n\
         \x20   nui dev -mac\n\
         \x20   nui dev -android --release\n\
         \x20   nui dev -android --watch-deps\n\
         \x20   nui dev -android --serial R58M1234567\n\
         \x20   nui install -android demo19 --emulator\n\
         \x20   nui install -android demo19 --serial R58M1234567\n\
         \x20   nui logcat demo19\n\
         \x20   nui install -mac demo19\n\
         \x20   nui install -mac /ruta/a/mi-crate -- --perfil pruebas\n\
         \x20   cd ~/proyectos && nui new mi-app\n\
         \x20   nui new \"mi app\" --name mi-app --app-id com.ejemplo.miapp\n\
         \x20   nui new mi-app --engine /ruta/engine --ui /ruta/ui\n",
    )
}

// ============================================================================
// Helpers de ejecución
// ============================================================================

/// Resuelve el binario `adb` desde el entorno detectado, con error accionable
/// si no existe. Un solo mensaje para todos los subcomandos que lo necesitan.
fn adb_path_or_err(env: &env::Env) -> Result<std::path::PathBuf, String> {
    env.adb
        .clone()
        .ok_or_else(|| "adb no encontrado — instalá platform-tools (nui setup)".to_string())
}

/// Carga un proyecto Android por nombre o ruta, con hint accionable.
///
/// Sin argumento el parser entrega `.`: se usa el CWD, que debe contener
/// `Cargo.toml` (y scaffold Android para estos subcomandos). No hay fallback
/// silencioso a un demo del workspace.
fn load_demo(spec: &str) -> Result<project::DemoProject, String> {
    project::load(spec).map_err(|e| {
        format!(
            "{e}\nHint: sin argumento se usa el CWD (`.`); debe contener \
             Cargo.toml y, para Android, el scaffold. También podés indicar \
             demo19, una ruta a un crate o --project <ruta>."
        )
    })
}

/// Normaliza una spec de proyecto a ruta absoluta UTF-8 una sola vez.
///
/// La usan todos los comandos que operan sobre proyecto, tanto con posicional
/// como con `--project`.
fn resolve_project(spec: &str) -> Result<String, String> {
    let root = project_path::resolve_utf8(spec).map_err(|e| {
        format!(
            "{e}\nHint: indicá --project <ruta> (relativa o absoluta) o un \
             [demo|ruta]; sin argumento se usa el CWD (`.`)."
        )
    })?;
    if !Path::new(&root).join("Cargo.toml").is_file() {
        return Err(format!(
            "no hay una aplicación en '{root}': falta Cargo.toml.\n\
             Entrá en la carpeta de la app o indicá --project <ruta>. Para crear una: \
             `nui new mi-app` o, en esta carpeta, `nui init`."
        ));
    }
    preflight::rust()?;
    preflight::engine(Path::new(&root))?;
    Ok(root)
}

// ============================================================================
// Dispatch de cada subcomando
// ============================================================================

/// `nui doctor [--project]`: diagnóstico estático; sale con 1 si hay checks
/// bloqueantes. No ejecuta Cargo, Gradle, ADB ni rustup.
fn cmd_doctor(project: &str) -> Result<(), String> {
    let root = project_path::resolve(project)?;
    println!("Herramientas\n");
    let mut checks = preflight::environment(&env::detect_static());
    println!("{}", doctor::render_checks(&checks));
    println!("Proyecto\n");
    let project = doctor::diagnose(&root);
    println!("{}", doctor::render(&project));
    checks.extend(project);
    if doctor::has_blocking(&checks) {
        exit(1);
    }
    Ok(())
}

/// `nui sync android [--project] [--check|--apply]`.
///
/// Exit codes: 0 sin drift/aplicado, 2 drift en --check, 3 conflicto
/// (personalizado), 4 versión desconocida. Los errores de args/IO/validación
/// se devuelven como `Err` (exit 1).
fn cmd_sync(project: &str, mode: sync::SyncMode) -> Result<(), String> {
    let root = project_path::resolve(project)?;
    let report = match sync::run(&root, mode) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("error: {}", error.message());
            exit(error.exit_code());
        }
    };
    print!("{}", sync::render(&report, mode));
    match report.status {
        sync::SyncStatus::Custom => exit(3),
        sync::SyncStatus::Migratable if mode == sync::SyncMode::Check => exit(2),
        _ => {}
    }
    Ok(())
}

/// `uidectl setup`: construye el plan y lo ejecuta con confirmación por item.
fn cmd_setup(env: &env::Env, opts: setup::SetupOptions) -> Result<(), String> {
    let plan = setup::build_plan(env, &opts);
    if plan.is_empty() {
        println!("nada que instalar ✓");
        exit(0);
    }
    let resultados = setup::execute(&plan, &opts)?;
    println!("\n=== Resumen del setup ===");
    let mut fallos = 0usize;
    for ((nombre, instalado), item) in resultados.iter().zip(&plan) {
        if *instalado && item.steps.is_empty() {
            println!("• {nombre} (manual)");
        } else if *instalado && opts.dry_run {
            println!("• {nombre} (simulado)");
        } else if *instalado {
            println!("✔ {nombre}");
        } else {
            println!("✘ {nombre} (omitido)");
            fallos += 1;
        }
    }
    if fallos > 0 {
        exit(1);
    }
    Ok(())
}

/// `uidectl devices`: tabla serial | estado | tipo | modelo + info del entorno.
fn cmd_devices(env: &env::Env) -> Result<(), String> {
    let adb_path = adb_path_or_err(env)?;
    let adb = adb::Adb::new(adb_path);
    let devices = adb.devices()?;

    println!("{:<40} {:<14} {:<10} MODELO", "SERIAL", "ESTADO", "TIPO");
    for d in &devices {
        let tipo = if d.is_emulator { "emulador" } else { "físico" };
        println!(
            "{:<40} {:<14} {:<10} {}",
            d.serial,
            d.state,
            tipo,
            d.model.as_deref().unwrap_or("-")
        );
    }
    println!("\nTotal: {} dispositivo(s)", devices.len());

    match &env.platform_tools_version {
        Some(v) => println!("platform-tools: {v}"),
        None => println!("platform-tools: versión desconocida"),
    }
    if env.avds.is_empty() {
        println!("AVDs: (ninguno — creá uno con `nui setup --with-avd`)");
    } else {
        println!("AVDs: {}", env.avds.join(", "));
    }
    Ok(())
}

/// `uidectl pair`: pairing wireless por QR o por código.
fn cmd_pair(
    env: &env::Env,
    code: bool,
    light_bg: bool,
    ascii: bool,
    timeout_seg: u32,
) -> Result<(), String> {
    let adb_path = adb_path_or_err(env)?;
    let adb = adb::Adb::new(adb_path);
    // Default: fondo oscuro → QR invertido (tarjeta blanca escaneable).
    // --light-bg: fondo claro → QR oscuro-sobre-claro normal (HalfBlocks).
    // --ascii gana sobre --light-bg.
    let style = if ascii {
        qr::QrStyle::Ascii
    } else if light_bg {
        qr::QrStyle::HalfBlocks
    } else {
        qr::QrStyle::Invert
    };
    let timeout = Duration::from_secs(u64::from(timeout_seg));
    if code {
        pairing::run_code(&adb, timeout)
    } else {
        pairing::run_qr(&adb, style, timeout)
    }
}

/// `uidectl connect <ip:port>`.
fn cmd_connect(env: &env::Env, addr: &str) -> Result<(), String> {
    let adb_path = adb_path_or_err(env)?;
    let adb = adb::Adb::new(adb_path);
    adb.connect(addr)?;
    println!("conectado a {addr}");
    Ok(())
}

/// `uidectl disconnect <ip:port>`.
fn cmd_disconnect(env: &env::Env, addr: &str) -> Result<(), String> {
    let adb_path = adb_path_or_err(env)?;
    let adb = adb::Adb::new(adb_path);
    let out = adb.cmd(&["disconnect", addr]);
    if !out.status.success() {
        return Err(format!(
            "adb disconnect falló para {addr}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    println!("desconectado {addr}");
    Ok(())
}

/// `nui build [demo|ruta] [--release]`: sin spec usa `.` (CWD).
fn cmd_build(env: &env::Env, demo: &str, release: bool) -> Result<(), String> {
    let spec = resolve_project(demo)?;
    preflight::android_tools(env, Path::new(&spec))?;
    let project = load_demo(&spec)?;
    let outcome = build::build(&project, env, release)?;
    print_android_artifacts(&outcome);
    Ok(())
}

fn print_android_artifacts(outcome: &build::BuildOutcome) {
    println!(
        "APK {} listo: {}",
        outcome.build_type,
        outcome.apk.display()
    );
    if let Some(aab) = &outcome.aab {
        println!("AAB release listo: {}", aab.display());
    }
}

/// `nui build -mac [demo|ruta] [--release]`: compila y arma el bundle `.app`
/// bajo `<target>/<perfil>/`; release se firma ad-hoc por defecto.
fn cmd_build_mac(demo: &str, release: bool) -> Result<(), String> {
    if !env::is_mac() {
        return Err(
            "`build -mac` solo está disponible en macOS; en otra plataforma \
             compilá y ejecutá el binario manualmente."
                .to_string(),
        );
    }
    let spec = resolve_project(demo)?;
    let krate = project::load_crate(&spec).map_err(|e| {
        format!(
            "{e}\nHint: sin target se usa el CWD (`.`), que debe contener \
             Cargo.toml. También podés indicar un nombre o ruta."
        )
    })?;
    let app = desktop::build_app(&krate, release)?;
    println!("App macOS lista: {}", app.display());
    Ok(())
}

/// Resuelve el [`adb::Adb`] ya fijado al target elegido (install -android/logcat).
fn resolve_adb_target(env: &env::Env, target: &deploy::Target) -> Result<adb::Adb, String> {
    let adb_path = adb_path_or_err(env)?;
    let base = adb::Adb::new(adb_path);
    deploy::select_target(&base, target)
}

/// `install -android`: con `--apk` solo compila y muestra la ruta; sin `--apk`
/// compila, instala y abre la actividad principal. Sin spec usa `.` (CWD).
fn cmd_install_android(
    env: &env::Env,
    project_spec: &str,
    release: bool,
    apk_only: bool,
    target: &deploy::Target,
) -> Result<(), String> {
    let spec = resolve_project(project_spec)?;
    preflight::android_tools(env, Path::new(&spec))?;
    let project = load_demo(&spec)?;
    if apk_only {
        let outcome = build::build(&project, env, release)?;
        print_android_artifacts(&outcome);
        return Ok(());
    }
    let adb = resolve_adb_target(env, target)?;
    let outcome = build::build(&project, env, release)?;
    print_android_artifacts(&outcome);
    deploy::install_built(&adb, &project, &outcome.apk)?;
    deploy::launch(&adb, &project)?;
    println!("logs: nui logcat {project_spec} — filtra FATAL/AndroidRuntime/ANR");
    Ok(())
}

/// `install -mac [nombre-o-ruta]`: compila, arma el bundle `.app` y ejecuta el
/// binario desde `Contents/MacOS`.
///
/// Sin target el parser entrega `.`: se usa el CWD, que debe contener
/// `Cargo.toml`. No exige scaffold Android y no detecta el entorno Android.
/// El binario se busca vía `cargo metadata`; los argumentos tras `--` se pasan
/// separados al programa (sin shell). Si el bundle falla, se avisa y se ejecuta
/// el binario directo.
fn cmd_install_mac(spec: &str, release: bool, args: &[String]) -> Result<(), String> {
    if !env::is_mac() && !cfg!(windows) {
        return Err(
            "`install -mac` solo está disponible en macOS; en otra plataforma usá \
             `cargo run --manifest-path <crate>/Cargo.toml`."
                .to_string(),
        );
    }
    let spec = resolve_project(spec)?;
    let krate = project::load_crate(&spec).map_err(|e| {
        format!(
            "{e}\nHint: sin target se usa el CWD (`.`), que debe contener \
             Cargo.toml. También podés indicar demo19, una ruta a un crate o \
             --project <ruta>."
        )
    })?;
    desktop::run(&krate, release, args)
}

/// `nui logcat [demo|ruta] [--serial <S>]`: sin spec usa `.` (CWD).
fn cmd_logcat(env: &env::Env, demo: &str, serial: Option<&str>) -> Result<(), String> {
    let spec = resolve_project(demo)?;
    let project = load_demo(&spec)?;
    let adb_path = adb_path_or_err(env)?;
    let adb = match serial {
        Some(s) => adb::Adb::with_serial(adb_path, s),
        None => adb::Adb::new(adb_path),
    };
    deploy::dump_logs(&adb, &project)
}

/// `uidectl emu [--avd <nombre>]`: default = primer AVD del entorno.
fn cmd_emu(env: &env::Env, avd: Option<&str>) -> Result<(), String> {
    let adb_path = adb_path_or_err(env)?;
    let adb = adb::Adb::new(adb_path);
    let emulator_bin = env.emulator.clone().ok_or_else(|| {
        "binario del emulador no encontrado en el SDK — instalalo con \
         `nui setup` (paquete `emulator`)."
            .to_string()
    })?;
    let avd_nombre = match avd {
        Some(a) => a.to_string(),
        None => env.avds.first().cloned().ok_or_else(|| {
            "no hay AVDs configurados — creá uno con `nui setup --with-avd` \
             (o indicá uno con `nui emu --avd <nombre>`)."
                .to_string()
        })?,
    };
    deploy::emu(&adb, &emulator_bin, &avd_nombre)?;
    println!("emulador '{avd_nombre}' con boot completado");
    Ok(())
}

/// `nui new <nombre>`: genera `<CWD>/<nombre>` + scaffold Android.
///
/// No llama a `env::detect()` ni ejecuta Cargo/Gradle: solo valida y escribe
/// archivos (después de tener todas las plantillas listas). El CWD se captura
/// una vez; `new_project::create` sigue recibiendo una ruta interna.
fn cmd_new(
    project: &str,
    name: Option<String>,
    app_id: Option<String>,
    engine: Option<String>,
    ui: Option<String>,
) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|e| {
        format!(
            "no se pudo obtener el directorio actual para crear '{project}': \
             {e}\nEjecutá `nui new mi-app` en la carpeta deseada."
        )
    })?;
    let dir = new_project_dir(&cwd, project)?;
    #[cfg(unix)]
    dev::install_interrupt_handler();
    let path = dir.to_str().ok_or_else(|| {
        format!(
            "la ruta destino '{}' no es UTF-8; no se puede generar el \
             proyecto. Ejecutá `nui new mi-app` en otra carpeta.",
            dir.display()
        )
    })?;
    let opts = new_project::NewOptions {
        path: path.to_string(),
        name,
        app_id,
        engine,
        ui,
    };
    let created = new_project::create(&opts)?;
    commands::print_created(&created, Some(project));
    Ok(())
}

/// Despacha el comando ya parseado contra los módulos del crate.
fn run_command(command: Command) -> Result<(), String> {
    match command {
        Command::Help => {
            commands::print_help(None);
            Ok(())
        }
        // `doctor` es estático: NO detecta el entorno ni ejecuta procesos.
        Command::Doctor { project } => cmd_doctor(&project),
        Command::Sync { project, mode } => cmd_sync(&project, mode),
        Command::Setup {
            dry_run,
            yes,
            with_avd,
        } => {
            let env = env::detect();
            cmd_setup(
                &env,
                setup::SetupOptions {
                    dry_run,
                    yes,
                    with_avd,
                },
            )
        }
        Command::Devices => {
            let env = env::detect();
            cmd_devices(&env)
        }
        Command::Pair {
            code,
            light_bg,
            ascii,
            timeout,
        } => {
            let env = env::detect();
            cmd_pair(&env, code, light_bg, ascii, timeout)
        }
        Command::Connect { addr } => {
            let env = env::detect();
            cmd_connect(&env, &addr)
        }
        Command::Disconnect { addr } => {
            let env = env::detect();
            cmd_disconnect(&env, &addr)
        }
        Command::Build { demo, release } => {
            let env = env::detect();
            cmd_build(&env, &demo, release)
        }
        Command::BuildMac { demo, release } => cmd_build_mac(&demo, release),
        Command::Install {
            platform,
            project,
            debug,
            apk_only,
            target,
            args,
        } => {
            let release = !debug;
            match platform {
                dev::DevPlatform::Mac => cmd_install_mac(&project, release, &args),
                dev::DevPlatform::Android => {
                    let t = target.to_target()?;
                    let env = env::detect();
                    cmd_install_android(&env, &project, release, apk_only, &t)
                }
            }
        }
        Command::Logcat { demo, serial } => {
            let env = env::detect();
            cmd_logcat(&env, &demo, serial.as_deref())
        }
        Command::Emu { avd } => {
            let env = env::detect();
            cmd_emu(&env, avd.as_deref())
        }
        Command::Dev {
            platform,
            project,
            release,
            watch_deps,
            target,
        } => {
            let target = target.to_target()?;
            let project = resolve_project(&project)?;
            if platform == dev::DevPlatform::Android {
                preflight::android_tools(&env::detect_static(), Path::new(&project))?;
            }
            dev::run(platform, &project, release, watch_deps, &target)
        }
        // `new` es puramente filesystem: NO detecta el entorno Android.
        Command::New {
            project,
            name,
            app_id,
            engine,
            ui,
        } => cmd_new(&project, name, app_id, engine, ui),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_project = |name: &str| {
        project_path::resolve(name).is_ok_and(|root| root.join("Cargo.toml").is_file())
    };
    let context = cli::Context {
        desktop_supported: env::is_mac() || cfg!(windows),
        is_project: &is_project,
    };
    let result = cli::interpret(&args, &context).and_then(|request| {
        output::set_verbose(request.verbose);
        if let Some(notice) = &request.notice {
            eprintln!("{notice}");
        }
        commands::execute(request.action)
    });
    if let Err(e) = result {
        eprintln!("error: {e}");
        exit(1);
    }
}

// ============================================================================
// Tests inline: SOLO el parser (puro, sin entorno)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// Helper: construye `Vec<String>` desde literales.
    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn sin_args_devuelve_help() {
        assert_eq!(parse(&[]), Ok(Command::Help));
        assert_eq!(parse(&args(&["help"])), Ok(Command::Help));
        assert_eq!(parse(&args(&["--help"])), Ok(Command::Help));
        assert_eq!(parse(&args(&["-h"])), Ok(Command::Help));
    }

    #[test]
    fn doctor_y_devices_sin_flags() {
        assert_eq!(
            parse(&args(&["doctor"])),
            Ok(Command::Doctor {
                project: CWD_SPEC.to_string(),
            })
        );
        assert_eq!(
            parse(&args(&["doctor", "--project", "/tmp/proyecto"])),
            Ok(Command::Doctor {
                project: "/tmp/proyecto".to_string(),
            })
        );
        assert_eq!(parse(&args(&["devices"])), Ok(Command::Devices));
    }

    #[test]
    fn project_flag_selecciona_proyecto_en_comandos_que_lo_aceptan() {
        assert_eq!(
            parse(&args(&["build", "--project", "/tmp/app"])),
            Ok(Command::Build {
                demo: "/tmp/app".to_string(),
                release: false,
            })
        );
        assert_eq!(
            parse(&args(&["install", "-android", "--project=/tmp/app"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Android,
                project: "/tmp/app".to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
        assert_eq!(
            parse(&args(&["install", "-mac", "--project", "/tmp/app"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: "/tmp/app".to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
        assert_eq!(
            parse(&args(&[
                "logcat",
                "--project",
                "/tmp/app",
                "--serial",
                "R1"
            ])),
            Ok(Command::Logcat {
                demo: "/tmp/app".to_string(),
                serial: Some("R1".to_string()),
            })
        );
        assert_eq!(
            parse(&args(&[
                "install",
                "-mac",
                "--project",
                "/tmp/app",
                "--",
                "--perfil"
            ])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: "/tmp/app".to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: vec!["--perfil".to_string()],
            })
        );
        assert_eq!(
            parse(&args(&["dev", "-android", "--project", "/tmp/app"])),
            Ok(Command::Dev {
                platform: dev::DevPlatform::Android,
                project: "/tmp/app".to_string(),
                release: false,
                watch_deps: false,
                target: TargetFlags::default(),
            })
        );
    }

    #[test]
    fn posicional_y_project_conflictan() {
        for sub in ["build", "logcat"] {
            let err = parse(&args(&[sub, "demo9", "--project", "/tmp/app"]))
                .expect_err("posicional + --project");
            assert!(err.contains("posicional"), "{sub}: {err}");
            assert!(err.contains("--project"), "{sub}: {err}");
        }
        for platform in ["-android", "-mac"] {
            let err = parse(&args(&[
                "install",
                platform,
                "demo9",
                "--project",
                "/tmp/app",
            ]))
            .expect_err("install conflicto");
            assert!(err.contains("posicional"), "{platform}: {err}");
        }
        let err = parse(&args(&[
            "dev",
            "-android",
            "demo9",
            "--project",
            "/tmp/app",
        ]))
        .expect_err("dev conflicto");
        assert!(err.contains("posicional"), "{err}");
    }

    #[test]
    fn project_inaplicable_en_comandos_globales() {
        for sub in [
            "setup",
            "devices",
            "pair",
            "connect",
            "disconnect",
            "emu",
            "new",
        ] {
            let mut argv = vec![sub];
            if sub == "new" {
                argv.push("app");
            }
            argv.extend(["--project", "/tmp/app"]);
            let err = parse(&args(&argv)).expect_err("--project inaplicable");
            assert!(err.contains("inaplicable"), "{sub}: {err}");
            assert!(err.contains("--project"), "{sub}: {err}");
        }
    }

    #[test]
    fn project_sin_valor_o_repetido_es_err() {
        for sub in ["doctor", "build", "sync"] {
            let mut argv = vec![sub];
            if sub == "sync" {
                argv.push("android");
            }
            argv.push("--project");
            let err = parse(&args(&argv)).expect_err("sin valor");
            assert!(err.contains("requiere un valor"), "{sub}: {err}");
        }
        let err =
            parse(&args(&["build", "--project", "a", "--project", "b"])).expect_err("duplicado");
        assert!(err.contains("más de una vez"), "{err}");
    }

    #[test]
    fn sync_parsea_android_y_modos() {
        assert_eq!(
            parse(&args(&["sync", "android"])),
            Ok(Command::Sync {
                project: CWD_SPEC.to_string(),
                mode: sync::SyncMode::Plan,
            })
        );
        assert_eq!(
            parse(&args(&["sync", "android", "--check"])),
            Ok(Command::Sync {
                project: CWD_SPEC.to_string(),
                mode: sync::SyncMode::Check,
            })
        );
        assert_eq!(
            parse(&args(&[
                "sync",
                "android",
                "--project",
                "/tmp/app",
                "--apply"
            ])),
            Ok(Command::Sync {
                project: "/tmp/app".to_string(),
                mode: sync::SyncMode::Apply,
            })
        );
    }

    #[test]
    fn sync_rechaza_plataforma_ausente_desconocida_y_flags() {
        let err = parse(&args(&["sync"])).expect_err("sin plataforma");
        assert!(err.contains("android"), "{err}");
        let err = parse(&args(&["sync", "ios"])).expect_err("plataforma");
        assert!(err.contains("android"), "{err}");
        let err = parse(&args(&["sync", "android", "--release"])).expect_err("flag");
        assert!(err.contains("inaplicable"), "{err}");
        let err = parse(&args(&["sync", "android", "--turbo"])).expect_err("desconocida");
        assert!(err.contains("--turbo"), "{err}");
    }

    #[test]
    fn check_y_apply_son_incompatibles_y_solo_valen_en_sync() {
        let err =
            parse(&args(&["sync", "android", "--check", "--apply"])).expect_err("incompatibles");
        assert!(err.contains("incompatibles"), "{err}");
        for sub in ["doctor", "build", "install"] {
            let err = parse(&args(&[sub, "--check"])).expect_err("fuera de sync");
            assert!(err.contains("inaplicable"), "{sub}: {err}");
            let err = parse(&args(&[sub, "--apply"])).expect_err("fuera de sync");
            assert!(err.contains("inaplicable"), "{sub}: {err}");
        }
    }

    #[test]
    fn help_menciona_project_y_sync() {
        let help = help_text();
        assert!(help.contains("--project <ruta>"), "{help}");
        assert!(help.contains("nui sync android"), "{help}");
        assert!(help.contains("--check"), "{help}");
        assert!(help.contains("--apply"), "{help}");
        assert!(help.contains("hasCode=true"), "{help}");
    }

    #[test]
    fn setup_todas_las_flags() {
        assert_eq!(
            parse(&args(&["setup", "--dry-run", "--yes", "--with-avd"])),
            Ok(Command::Setup {
                dry_run: true,
                yes: true,
                with_avd: true,
            })
        );
        // Sin flags → todos false.
        assert_eq!(
            parse(&args(&["setup"])),
            Ok(Command::Setup {
                dry_run: false,
                yes: false,
                with_avd: false,
            })
        );
    }

    #[test]
    fn install_demo9_release_emulator() {
        assert_eq!(
            parse(&args(&["install", "-android", "demo9", "--emulator"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Android,
                project: "demo9".to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags {
                    serial: None,
                    emulator: true,
                    device: false,
                },
                args: Vec::new(),
            })
        );
    }

    #[test]
    fn pair_code_timeout_90() {
        assert_eq!(
            parse(&args(&["pair", "--code", "--timeout", "90"])),
            Ok(Command::Pair {
                code: true,
                light_bg: false,
                ascii: false,
                timeout: 90,
            })
        );
    }

    #[test]
    fn pair_timeout_default_y_estilos() {
        // Default: QR, fondo oscuro (light_bg = false), 120 s.
        assert_eq!(
            parse(&args(&["pair"])),
            Ok(Command::Pair {
                code: false,
                light_bg: false,
                ascii: false,
                timeout: 120,
            })
        );
        // --light-bg y --ascii juntos: ambos flags activos (--ascii gana en dispatch).
        let cmd = parse(&args(&["pair", "--light-bg", "--ascii"])).expect("parse");
        assert!(matches!(
            cmd,
            Command::Pair {
                light_bg: true,
                ascii: true,
                ..
            }
        ));
        // Forma inline --timeout=45.
        let cmd = parse(&args(&["pair", "--timeout=45"])).expect("parse");
        assert!(matches!(cmd, Command::Pair { timeout: 45, .. }));
    }

    #[test]
    fn pair_timeout_no_numerico_es_err_accionable() {
        let err = parse(&args(&["pair", "--timeout", "abc"])).expect_err("debe fallar");
        assert!(err.contains("--timeout"), "mensaje: {err}");
    }

    #[test]
    fn install_con_serial_gana_sobre_otros() {
        let cmd = parse(&args(&[
            "install",
            "-android",
            "demo9",
            "--emulator",
            "--serial",
            "ABC123",
        ]))
        .expect("parse");
        match cmd {
            Command::Install { target, .. } => {
                assert_eq!(target.serial.as_deref(), Some("ABC123"));
                assert!(target.emulator);
                // --serial gana al resolver.
                assert_eq!(
                    target.to_target().expect("target"),
                    deploy::Target::Serial("ABC123".to_string())
                );
            }
            otro => panic!("esperaba Install, era {otro:?}"),
        }
    }

    #[test]
    fn emulator_y_device_juntos_es_err() {
        let cmd = parse(&args(&[
            "install",
            "-android",
            "demo9",
            "--emulator",
            "--device",
        ]))
        .expect("parse");
        match cmd {
            Command::Install { target, .. } => {
                let err = target.to_target().expect_err("debe fallar");
                assert!(err.contains("excluyentes") || err.contains("contradictorias"));
            }
            otro => panic!("esperaba Install, era {otro:?}"),
        }
    }

    #[test]
    fn install_sin_flags_es_auto() {
        let cmd = parse(&args(&["install", "-android", "demo9"])).expect("parse");
        match cmd {
            Command::Install { target, .. } => {
                assert_eq!(target.to_target().expect("target"), deploy::Target::Auto);
            }
            otro => panic!("esperaba Install, era {otro:?}"),
        }
    }

    #[test]
    fn connect_y_disconnect_con_addr() {
        assert_eq!(
            parse(&args(&["connect", "192.168.1.10:5555"])),
            Ok(Command::Connect {
                addr: "192.168.1.10:5555".to_string(),
            })
        );
        assert_eq!(
            parse(&args(&["disconnect", "192.168.1.10:5555"])),
            Ok(Command::Disconnect {
                addr: "192.168.1.10:5555".to_string(),
            })
        );
    }

    #[test]
    fn connect_sin_addr_es_err_accionable() {
        let err = parse(&args(&["connect"])).expect_err("debe fallar");
        assert!(err.contains("<ip:port>"), "mensaje: {err}");
    }

    #[test]
    fn demo_default_es_cwd_sin_spec() {
        assert_eq!(
            parse(&args(&["build"])),
            Ok(Command::Build {
                demo: CWD_SPEC.to_string(),
                release: false,
            })
        );
        assert_eq!(
            parse(&args(&["install", "-android"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Android,
                project: CWD_SPEC.to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
        assert_eq!(
            parse(&args(&["logcat"])),
            Ok(Command::Logcat {
                demo: CWD_SPEC.to_string(),
                serial: None,
            })
        );
        assert_eq!(
            parse(&args(&["install", "-mac"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: CWD_SPEC.to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
    }

    #[test]
    fn demo_default_preserva_flags() {
        let cmd = parse(&args(&["build", "--release"])).expect("build default");
        assert!(matches!(
            cmd,
            Command::Build {
                demo,
                release: true
            } if demo == CWD_SPEC
        ));

        let cmd = parse(&args(&[
            "install", "-android", "--debug", "--serial", "R1", "--device",
        ]))
        .expect("install default");
        match cmd {
            Command::Install {
                project,
                debug,
                target,
                ..
            } => {
                assert_eq!(project, CWD_SPEC);
                assert!(debug);
                assert_eq!(target.serial.as_deref(), Some("R1"));
                assert!(target.device);
            }
            otro => panic!("esperaba Install, era {otro:?}"),
        }

        let cmd = parse(&args(&["install", "-android"])).expect("install release default");
        match cmd {
            Command::Install {
                project,
                debug,
                target,
                ..
            } => {
                assert_eq!(project, CWD_SPEC);
                assert!(!debug, "release es el default");
                assert_eq!(target, TargetFlags::default());
            }
            otro => panic!("esperaba Install, era {otro:?}"),
        }

        let cmd = parse(&args(&["install", "-android", "--emulator"])).expect("install default");
        match cmd {
            Command::Install {
                project, target, ..
            } => {
                assert_eq!(project, CWD_SPEC);
                assert!(target.emulator);
            }
            otro => panic!("esperaba Install, era {otro:?}"),
        }

        let cmd = parse(&args(&["logcat", "--serial", "R2"])).expect("logcat default");
        match cmd {
            Command::Logcat { demo, serial } => {
                assert_eq!(demo, CWD_SPEC);
                assert_eq!(serial.as_deref(), Some("R2"));
            }
            otro => panic!("esperaba Logcat, era {otro:?}"),
        }
    }

    #[test]
    fn demo_explicito_sigue_soportado() {
        let cmd = parse(&args(&["build", "demo9", "--release"])).expect("build explícito");
        assert!(matches!(
            cmd,
            Command::Build {
                demo,
                release: true
            } if demo == "demo9"
        ));

        let cmd = parse(&args(&["install", "-android", "/ruta/Cargo.toml"])).expect("install ruta");
        assert!(matches!(
            cmd,
            Command::Install {
                project,
                debug: false,
                ..
            } if project == "/ruta/Cargo.toml"
        ));
    }

    #[test]
    fn demo_vacio_y_multiples_antes_de_separador_son_err() {
        for sub in ["build", "logcat"] {
            let err = parse(&args(&[sub, ""])).expect_err("spec vacío");
            assert!(err.contains("vacío"), "{sub}: {err}");

            let err = parse(&args(&[sub, "uno", "dos"])).expect_err("dos specs");
            assert!(err.contains("un solo"), "{sub}: {err}");
            assert!(err.contains("antes de `--`"), "{sub}: {err}");
        }
        let err = parse(&args(&["install", "-android", ""])).expect_err("spec vacío");
        assert!(err.contains("vacío"), "{err}");
        let err = parse(&args(&["install", "-android", "uno", "dos"])).expect_err("dos specs");
        assert!(err.contains("un solo"), "{err}");
        assert!(err.contains("antes de `--`"), "{err}");
    }

    #[test]
    fn help_usa_el_comando_nui_y_new_por_nombre() {
        let help = help_text();
        assert!(help.contains("nui new <nombre>"), "{help}");
        assert!(help.contains("nui new mi-app"), "{help}");
        assert!(help.contains("nui dev -mac"), "{help}");
        assert!(help.contains("nui dev -android"), "{help}");
        assert!(help.contains("lista numerada"), "{help}");
        assert!(help.contains("Sin TTY no lee stdin"), "{help}");
        assert!(help.contains("EOF"), "{help}");
        assert!(!help.contains("uidectl"), "{help}");
        assert!(!help.contains("new ./"), "{help}");
        assert!(!help.contains("new /"), "{help}");
    }

    #[test]
    fn build_mac_es_una_plataforma_explicita() {
        assert_eq!(
            parse(&args(&["build", "-mac", "demo9", "--release"])),
            Ok(Command::BuildMac {
                demo: "demo9".to_string(),
                release: true,
            })
        );
        // Sin plataforma conserva el build Android histórico.
        assert_eq!(
            parse(&args(&["build", "demo9"])),
            Ok(Command::Build {
                demo: "demo9".to_string(),
                release: false,
            })
        );
        let err = parse(&args(&["build", "-mac", "-android"])).expect_err("dos plataformas");
        assert!(err.contains("una sola plataforma"), "{err}");
    }

    #[test]
    fn flag_desconocida_es_err() {
        let err = parse(&args(&["build", "demo9", "--turbo"])).expect_err("debe fallar");
        assert!(err.contains("--turbo"), "mensaje: {err}");
        assert!(err.contains("nui help"), "debe sugerir help: {err}");

        let err = parse(&args(&["subcomando-inexistente"])).expect_err("debe fallar");
        assert!(err.contains("subcomando desconocido"), "mensaje: {err}");
    }

    #[test]
    fn emu_con_y_sin_avd() {
        assert_eq!(
            parse(&args(&["emu", "--avd", "atelier_test"])),
            Ok(Command::Emu {
                avd: Some("atelier_test".to_string()),
            })
        );
        assert_eq!(parse(&args(&["emu"])), Ok(Command::Emu { avd: None }));
    }

    #[test]
    fn logcat_con_serial() {
        assert_eq!(
            parse(&args(&["logcat", "demo9", "--serial", "R58M123"])),
            Ok(Command::Logcat {
                demo: "demo9".to_string(),
                serial: Some("R58M123".to_string()),
            })
        );
    }

    #[test]
    fn opciones_sin_valor_son_err() {
        for caso in [
            vec!["install", "-android", "demo9", "--serial"],
            vec!["emu", "--avd"],
            vec!["pair", "--timeout"],
        ] {
            let err = parse(&args(&caso)).expect_err("debe fallar");
            assert!(err.contains("requiere un valor"), "caso {caso:?}: {err}");
        }
    }

    #[test]
    fn install_debug_y_apk() {
        assert_eq!(
            parse(&args(&["install", "-android", "--debug"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Android,
                project: CWD_SPEC.to_string(),
                debug: true,
                apk_only: false,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
        assert_eq!(
            parse(&args(&["install", "-android", "--apk", "demo9"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Android,
                project: "demo9".to_string(),
                debug: false,
                apk_only: true,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
    }

    #[test]
    fn install_exige_exactamente_una_plataforma() {
        let err = parse(&args(&["install"])).expect_err("sin plataforma");
        assert!(err.contains("-android"), "{err}");
        assert!(err.contains("-mac"), "{err}");
        let err = parse(&args(&["install", "-android", "-mac"])).expect_err("dos plataformas");
        assert!(err.contains("una sola plataforma"), "{err}");
    }

    #[test]
    fn install_mac_rechaza_apk_y_flags_android() {
        for argv in [
            vec!["install", "-mac", "--apk"],
            vec!["install", "-mac", "--serial", "R1"],
            vec!["install", "-mac", "--emulator"],
            vec!["install", "-mac", "--device"],
        ] {
            let err = parse(&args(&argv)).expect_err("flag inaplicable en -mac");
            assert!(err.contains("install -mac"), "{argv:?}: {err}");
        }
    }

    #[test]
    fn install_rechaza_release_explicito() {
        let err = parse(&args(&["install", "-android", "--release"])).expect_err("release");
        assert!(err.contains("inaplicable"), "{err}");
    }

    #[test]
    fn run_y_run_mac_fueron_eliminados_con_sugerencia() {
        for sub in ["run", "run-mac"] {
            let err = parse(&args(&[sub])).expect_err("subcomando eliminado");
            assert!(
                err.contains("Usá `nui install -android` / `nui install -mac`"),
                "{sub}: {err}"
            );
        }
    }

    #[test]
    fn separador_doble_guion() {
        // En `-mac` todo lo que viene después de `--` son args del programa.
        assert_eq!(
            parse(&args(&["install", "-mac", "--", "--release", "hola"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: CWD_SPEC.to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: vec!["--release".to_string(), "hola".to_string()],
            })
        );
        let err = parse(&args(&["install", "-android", "--", "--foo"])).expect_err("args android");
        assert!(err.contains("no acepta argumentos tras `--`"), "{err}");
    }

    #[test]
    fn install_mac_nombre_o_ruta_con_debug() {
        assert_eq!(
            parse(&args(&["install", "-mac", "demo9", "--debug"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: "demo9".to_string(),
                debug: true,
                apk_only: false,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
        assert_eq!(
            parse(&args(&["install", "-mac", "/tmp/mi crate con espacios"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: "/tmp/mi crate con espacios".to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
    }

    #[test]
    fn install_mac_passthrough_despues_de_doble_guion() {
        assert_eq!(
            parse(&args(&[
                "install",
                "-mac",
                "demo9",
                "--",
                "--release",
                "hola mundo",
            ])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: "demo9".to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: vec!["--release".to_string(), "hola mundo".to_string()],
            })
        );
        assert_eq!(
            parse(&args(&[
                "install", "-mac", "demo9", "--debug", "--", "--perfil", "x"
            ])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: "demo9".to_string(),
                debug: true,
                apk_only: false,
                target: TargetFlags::default(),
                args: vec!["--perfil".to_string(), "x".to_string()],
            })
        );
    }

    #[test]
    fn install_mac_sin_target_usa_cwd_con_args_passthrough() {
        assert_eq!(
            parse(&args(&["install", "-mac"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: CWD_SPEC.to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: Vec::new(),
            })
        );
        assert_eq!(
            parse(&args(&["install", "-mac", "--", "--perfil", "x"])),
            Ok(Command::Install {
                platform: dev::DevPlatform::Mac,
                project: CWD_SPEC.to_string(),
                debug: false,
                apk_only: false,
                target: TargetFlags::default(),
                args: vec!["--perfil".to_string(), "x".to_string()],
            })
        );
    }

    #[test]
    fn install_target_vacio_es_err_accionable() {
        let err = parse(&args(&["install", "-mac", ""])).expect_err("target vacío");
        assert!(err.contains("vacío"), "mensaje: {err}");
        assert!(err.contains("CWD"), "mensaje: {err}");
    }

    #[test]
    fn install_args_sin_separador_es_err() {
        let err = parse(&args(&["install", "-mac", "demo9", "arg"])).expect_err("debe fallar");
        assert!(err.contains("un solo"), "mensaje: {err}");
        assert!(err.contains("antes de `--`"), "mensaje: {err}");
    }

    #[test]
    fn dev_plataformas_alias_y_default_cwd() {
        assert_eq!(
            parse(&args(&["dev", "-mac"])),
            Ok(Command::Dev {
                platform: dev::DevPlatform::Mac,
                project: CWD_SPEC.to_string(),
                release: false,
                watch_deps: false,
                target: TargetFlags::default(),
            })
        );
        assert_eq!(
            parse(&args(&["dev", "--mac"])),
            Ok(Command::Dev {
                platform: dev::DevPlatform::Mac,
                project: CWD_SPEC.to_string(),
                release: false,
                watch_deps: false,
                target: TargetFlags::default(),
            })
        );
        assert_eq!(
            parse(&args(&["dev", "--android"])),
            Ok(Command::Dev {
                platform: dev::DevPlatform::Android,
                project: CWD_SPEC.to_string(),
                release: false,
                watch_deps: false,
                target: TargetFlags::default(),
            })
        );
    }

    #[test]
    fn dev_android_release_y_serial() {
        let cmd = parse(&args(&[
            "dev",
            "-android",
            "demo9",
            "--release",
            "--watch-deps",
            "--serial",
            "R1",
            "--device",
        ]))
        .expect("dev android");
        match cmd {
            Command::Dev {
                platform,
                project,
                release,
                watch_deps,
                target,
            } => {
                assert_eq!(platform, dev::DevPlatform::Android);
                assert_eq!(project, "demo9");
                assert!(release);
                assert!(watch_deps);
                assert_eq!(target.serial.as_deref(), Some("R1"));
                assert!(target.device);
            }
            otro => panic!("esperaba Dev, era {otro:?}"),
        }
    }

    #[test]
    fn dev_help_no_exige_plataforma() {
        assert_eq!(parse(&args(&["dev", "-h"])), Ok(Command::Help));
        assert_eq!(parse(&args(&["dev", "--help"])), Ok(Command::Help));
    }

    #[test]
    fn dev_exige_exactamente_una_plataforma() {
        let err = parse(&args(&["dev"])).expect_err("sin plataforma");
        assert!(err.contains("-mac"), "mensaje: {err}");
        assert!(err.contains("-android"), "mensaje: {err}");

        let err = parse(&args(&["dev", "-mac", "-android"])).expect_err("dos plataformas");
        assert!(err.contains("una sola plataforma"), "mensaje: {err}");
    }

    #[test]
    fn dev_spec_explicito_y_errores_de_spec() {
        assert_eq!(
            parse(&args(&["dev", "-mac", "/ruta/Cargo.toml"])),
            Ok(Command::Dev {
                platform: dev::DevPlatform::Mac,
                project: "/ruta/Cargo.toml".to_string(),
                release: false,
                watch_deps: false,
                target: TargetFlags::default(),
            })
        );

        let err = parse(&args(&["dev", "-android", "uno", "dos"])).expect_err("dos specs");
        assert!(err.contains("un solo [demo|ruta]"), "mensaje: {err}");

        let err = parse(&args(&["dev", "-android", ""])).expect_err("spec vacío");
        assert!(err.contains("vacío"), "mensaje: {err}");
    }

    #[test]
    fn dev_mac_rechaza_flags_de_target_android() {
        for flags in [
            vec!["dev", "-mac", "--serial", "R1"],
            vec!["dev", "-mac", "--emulator"],
            vec!["dev", "-mac", "--device"],
        ] {
            let err = parse(&args(&flags)).expect_err("flag Android en mac");
            assert!(err.contains("dev -mac"), "mensaje: {err}");
        }
    }

    #[test]
    fn dev_rechaza_flags_generales_inaplicables() {
        let err = parse(&args(&["dev", "-android", "--dry-run"])).expect_err("flag inaplicable");
        assert!(err.contains("inaplicable"), "mensaje: {err}");
    }

    #[test]
    fn flags_reconocidas_inaplicables_por_subcomando_son_err() {
        for argv in [
            vec!["build", "--dry-run"],
            vec!["build", "--serial", "R1"],
            vec!["build", "--timeout", "5"],
            vec!["build", "--avd", "pixel"],
            vec!["install", "--dry-run"],
            vec!["install", "-android", "--yes"],
            vec!["install", "-mac", "--release"],
            vec!["logcat", "--emulator"],
            vec!["pair", "--serial", "R1"],
            vec!["pair", "--release"],
            vec!["emu", "--serial", "R1"],
            vec!["devices", "--release"],
            vec!["setup", "--release"],
            vec!["connect", "192.168.1.10:5555", "--release"],
            vec!["sync", "android", "--release"],
        ] {
            let err = parse(&args(&argv)).expect_err("flag inaplicable");
            assert!(err.contains("inaplicable"), "{argv:?}: {err}");
        }
    }

    #[test]
    fn flags_validas_siguen_aceptandose_por_subcomando() {
        assert!(matches!(
            parse(&args(&["build", "--release"])),
            Ok(Command::Build { release: true, .. })
        ));
        assert!(matches!(
            parse(&args(&["pair", "--timeout", "45"])),
            Ok(Command::Pair { timeout: 45, .. })
        ));
        assert!(matches!(
            parse(&args(&["emu", "--avd", "pixel"])),
            Ok(Command::Emu { avd: Some(ref avd) }) if avd.as_str() == "pixel"
        ));
        assert!(matches!(
            parse(&args(&["setup", "--dry-run"])),
            Ok(Command::Setup { dry_run: true, .. })
        ));
        assert!(matches!(
            parse(&args(&["logcat", "--serial", "R1"])),
            Ok(Command::Logcat { serial: Some(ref serial), .. }) if serial.as_str() == "R1"
        ));
    }

    #[test]
    fn new_nombre_solo_usa_defaults() {
        assert_eq!(
            parse(&args(&["new", "mi-app"])),
            Ok(Command::New {
                project: "mi-app".to_string(),
                name: None,
                app_id: None,
                engine: None,
                ui: None,
            })
        );
    }

    #[test]
    fn new_todas_las_flags_y_forma_inline() {
        assert_eq!(
            parse(&args(&[
                "new",
                "mi app",
                "--name",
                "mi-app",
                "--app-id",
                "com.ejemplo.miapp",
                "--engine",
                "/src/engine",
                "--ui=/src/ui",
            ])),
            Ok(Command::New {
                project: "mi app".to_string(),
                name: Some("mi-app".to_string()),
                app_id: Some("com.ejemplo.miapp".to_string()),
                engine: Some("/src/engine".to_string()),
                ui: Some("/src/ui".to_string()),
            })
        );
    }

    #[test]
    fn new_rechaza_nombres_que_son_rutas() {
        for name in [
            "",
            ".",
            "..",
            "/tmp/mi-app",
            "../mi-app",
            "carpeta/mi-app",
            "carpeta\\mi-app",
            "~/mi-app",
            "mi-app~",
        ] {
            let err = parse(&args(&["new", name])).expect_err("debe fallar");
            assert!(err.contains("nui new mi-app"), "{name:?}: {err}");
        }
    }

    #[test]
    fn new_project_dir_une_cwd_sin_tocar_el_fs() {
        let cwd = Path::new("/tmp/carpeta");
        assert_eq!(
            new_project_dir(cwd, "mi-app").expect("nombre válido"),
            PathBuf::from("/tmp/carpeta/mi-app")
        );
        assert_eq!(
            new_project_dir(cwd, "mi app").expect("nombre simple con espacio"),
            PathBuf::from("/tmp/carpeta/mi app")
        );
        assert_eq!(
            new_project_dir(cwd, "-h").expect("nombre literal tras --"),
            PathBuf::from("/tmp/carpeta/-h")
        );
    }

    #[test]
    fn new_project_dir_rechaza_traversal_y_control() {
        let cwd = Path::new("/tmp/carpeta");
        for name in [
            "", ".", "..", "/abs", "a/b", "a\\b", "~/home", "a~b", " mi-app", "mi-app ", "mi\0app",
        ] {
            assert!(
                new_project_dir(cwd, name).is_err(),
                "debe rechazar {name:?}"
            );
        }
    }

    #[test]
    fn new_faltan_valores_son_err() {
        for flag in ["--name", "--app-id", "--engine", "--ui"] {
            let err = parse(&args(&["new", "app", flag])).expect_err("debe fallar");
            assert!(err.contains("requiere un valor"), "{flag}: {err}");
        }
    }

    #[test]
    fn new_duplicados_son_err() {
        for (flag, primero, segundo) in [
            ("--name", "a", "b"),
            ("--app-id", "com.a.b", "com.c.d"),
            ("--engine", "/e1", "/e2"),
            ("--ui", "/u1", "/u2"),
        ] {
            let err = parse(&args(&["new", "app", flag, primero, flag, segundo]))
                .expect_err("debe fallar");
            assert!(err.contains("más de una vez"), "{flag}: {err}");
        }
    }

    #[test]
    fn new_flag_desconocida_es_err() {
        let err = parse(&args(&["new", "app", "--turbo"])).expect_err("debe fallar");
        assert!(err.contains("--turbo"), "mensaje: {err}");
        assert!(err.contains("nui help"), "mensaje: {err}");
    }

    #[test]
    fn new_rechaza_flags_de_otros_subcomandos() {
        let err = parse(&args(&["new", "app", "--release"])).expect_err("debe fallar");
        assert!(err.contains("inaplicable"), "mensaje: {err}");
        assert!(err.contains("--release"), "mensaje: {err}");

        let err = parse(&args(&["new", "app", "--dry-run"])).expect_err("debe fallar");
        assert!(err.contains("inaplicable"), "mensaje: {err}");
    }

    #[test]
    fn opciones_de_new_no_aplican_a_otros_subcomandos() {
        for argv in [
            vec!["install", "-android", "demo9", "--name", "app"],
            vec!["build", "demo9", "--app-id", "com.a.b"],
            vec!["install", "-android", "demo9", "--engine", "/e"],
            vec!["install", "-mac", "demo9", "--ui", "/u"],
        ] {
            let err = parse(&args(&argv)).expect_err("debe fallar");
            assert!(err.contains("inaplicable"), "{argv:?}: {err}");
            assert!(err.contains("--"), "{argv:?}: {err}");
        }
    }

    #[test]
    fn new_exige_exactamente_un_nombre() {
        let err = parse(&args(&["new"])).expect_err("debe fallar");
        assert!(err.contains("<nombre>"), "mensaje: {err}");

        let err = parse(&args(&["new", "uno", "dos"])).expect_err("debe fallar");
        assert!(err.contains("<nombre>"), "mensaje: {err}");
    }

    #[test]
    fn new_h_es_help_antes_de_posicionales() {
        assert_eq!(parse(&args(&["new", "-h"])), Ok(Command::Help));
        assert_eq!(
            parse(&args(&["new", "-h", "--name", "app"])),
            Ok(Command::Help)
        );
        assert_eq!(parse(&args(&["new", "--help"])), Ok(Command::Help));
    }

    #[test]
    fn new_doble_guion_h_es_nombre_literal() {
        // Después de `--` el parser conserva `-h` como nombre, no flag.
        assert_eq!(
            parse(&args(&["new", "--", "-h"])),
            Ok(Command::New {
                project: "-h".to_string(),
                name: None,
                app_id: None,
                engine: None,
                ui: None,
            })
        );
        assert_eq!(
            parse(&args(&["new", "--name", "app", "--", "-h"])),
            Ok(Command::New {
                project: "-h".to_string(),
                name: Some("app".to_string()),
                app_id: None,
                engine: None,
                ui: None,
            })
        );
    }
}
