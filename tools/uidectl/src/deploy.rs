//! Despliegue de demos de Android: selección de target, install, launch y logs.
//!
//! Módulo privado de la crate `uidectl`. Orquesta:
//! 1. Elegir el dispositivo o emulador objetivo ([`select_target`]).
//! 2. Instalar un APK ya compilado ([`install_built`]).
//! 3. Lanzar la actividad principal ([`launch`]).
//! 4. Arrancar un emulador y esperar el boot ([`emu`]).
//! 5. Volcar `logcat` filtrado ([`dump_logs`]).
//!
//! Convenciones:
//! - Solo `std`, sin dependencias externas.
//! - Nunca `panic` en rutas de usuario: todo devuelve `Result<_, String>`
//!   con mensajes accionables en español.
//! - El serial de `adb` siempre viaja como argumento independiente (`-s`),
//!   lo gestiona [`crate::adb::Adb`].

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::adb::{Adb, DeviceInfo};
use crate::project::DemoProject;

/// Mensaje exacto cuando no hay ningún dispositivo Android usable.
pub const NO_ANDROID_DEVICES: &str =
    "No hay dispositivos Android disponibles. Conectá uno por USB o usá `nui pair`/`nui emu`.";

/// Destino de despliegue de una demo de Android.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Serial exacto del dispositivo (p. ej. `R58M1234567`, `emulator-5554`
    /// o un serial wireless tipo `studio-xxx._adb-tls-connect._tcp`).
    Serial(String),
    /// Cualquier emulador con estado `device`.
    Emulator,
    /// Cualquier dispositivo físico con estado `device`.
    Physical,
    /// Selección automática: solo vale si hay exactamente un dispositivo
    /// usable (`state == "device"`).
    Auto,
}

/// Resuelve el [`Target`] contra la lista real de dispositivos
/// (`adb devices`) y devuelve un [`Adb`] ya fijado al serial elegido (`-s`).
///
/// Reglas de selección:
/// * `Serial(s)`: ese serial debe aparecer en la lista de dispositivos
///   (cualquier estado; si no aparece → `Err`). No pregunta nunca.
/// * `Emulator`: solo dispositivos con `is_emulator` y `state == "device"`.
/// * `Physical`: solo dispositivos que no son emulador y `state == "device"`.
/// * `Auto`: todos los usables (`state == "device"`).
///
/// Con 0 candidatos se mantiene el error accionable actual. Con 1 candidato se
/// elige sin prompt. Con >1 y TTY (stdin+stdout) se muestra una lista numerada
/// y se pide una única opción 1..=N. Sin TTY no se lee stdin: se devuelve el
/// error legacy con la lista y las flags sugeridas.
///
/// Los locks de stdin/stdout viven solo durante la selección; no se retienen
/// durante build/install/watch.
pub fn select_target(adb: &Adb, target: &Target) -> Result<Adb, String> {
    let devices = adb
        .devices()
        .map_err(|e| format!("no se pudo listar los dispositivos (`adb devices`): {e}"))?;
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let selected = {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut input = stdin.lock();
        let mut output = stdout.lock();
        select_from_io(&devices, target, interactive, &mut input, &mut output)
    };
    check_state(&devices, selected).map(|serial| bind_serial(adb, serial))
}

/// Elige el destino de la sintaxis corta (`nui dev android`).
///
/// Igual que [`select_target`], salvo en automático: usa el emulador solo si es
/// el único dispositivo y nunca elige un teléfono por su cuenta.
pub fn select_careful(adb: &Adb, target: &Target) -> Result<Adb, String> {
    if *target != Target::Auto {
        return select_target(adb, target);
    }
    let devices = adb
        .devices()
        .map_err(|e| format!("no se pudo listar los dispositivos (`adb devices`): {e}"))?;
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let serial = {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut input = stdin.lock();
        let mut output = stdout.lock();
        careful_from_io(&devices, interactive, &mut input, &mut output)?
    };
    Ok(bind_serial(adb, serial))
}

/// Parte pura de [`select_careful`].
fn careful_from_io<R: BufRead, W: Write>(
    devices: &[DeviceInfo],
    interactive: bool,
    input: &mut R,
    output: &mut W,
) -> Result<String, String> {
    let usable: Vec<&DeviceInfo> = devices.iter().filter(|d| d.state == "device").collect();
    match usable.as_slice() {
        [] => {
            let problems = state_problems(devices);
            Err(if problems.is_empty() {
                "no hay ningún dispositivo Android conectado.\n\
                 - Emulador: arrancalo con `nui emu` y repetí el comando.\n\
                 - Teléfono: conectalo por USB con la depuración activada, o usá `nui pair`.\n\
                 Para trabajar en esta computadora: `nui dev`."
                    .to_string()
            } else {
                format!("no hay ningún dispositivo Android listo.\n{problems}")
            })
        }
        [only] if only.is_emulator => Ok(only.serial.clone()),
        _ if interactive => prompt_selection(&usable, input, output),
        [phone] => Err(format!(
            "hay un teléfono conectado, y `nui` no instala en un teléfono sin que lo elijas:\n{}\n\
             Para usarlo agregá --device {}. Para un emulador: `nui emu`.",
            listar_dispositivos(&usable),
            phone.serial
        )),
        _ => Err(format!(
            "hay varios dispositivos conectados; elegí uno con --device <id>:\n{}",
            listar_dispositivos(&usable)
        )),
    }
}

/// Un dispositivo elegido que no está listo falla ahora, no después de
/// compilar. Si no hubo ninguno, se agrega por qué.
fn check_state(devices: &[DeviceInfo], selected: Result<String, String>) -> Result<String, String> {
    match selected {
        Ok(serial) => match devices
            .iter()
            .find(|d| d.serial == serial)
            .and_then(state_problem)
        {
            Some(problem) => Err(problem),
            None => Ok(serial),
        },
        Err(error) => {
            let problems = state_problems(devices);
            if problems.is_empty() || devices.iter().any(|d| d.state == "device") {
                Err(error)
            } else {
                Err(format!("{error}\n{problems}"))
            }
        }
    }
}

/// Explicación de cada dispositivo conectado que no está listo.
fn state_problems(devices: &[DeviceInfo]) -> String {
    devices
        .iter()
        .filter_map(state_problem)
        .collect::<Vec<_>>()
        .join("\n")
}

fn state_problem(device: &DeviceInfo) -> Option<String> {
    let serial = &device.serial;
    match device.state.as_str() {
        "device" => None,
        "unauthorized" => Some(format!(
            "{serial} no autorizó a esta computadora: desbloqueá el teléfono, aceptá «Permitir \
             depuración USB» y repetí el comando."
        )),
        "offline" => Some(format!(
            "{serial} está conectado pero no responde (offline): reconectá el cable o reiniciá el \
             emulador, y repetí el comando."
        )),
        state => Some(format!("{serial} no está listo (estado: {state}).")),
    }
}

/// Fija el serial elegido reutilizando el binario del cliente `adb` recibido.
///
/// No vuelve a resolver `$ANDROID_HOME`/`PATH`: el caller ya resolvió el
/// binario y ese path es el que debe usarse para el dispositivo elegido.
fn bind_serial(adb: &Adb, serial: String) -> Adb {
    Adb::with_serial(adb.path().to_path_buf(), serial)
}

/// Resuelve un [`Target`] contra una lista de dispositivos ya obtenida,
/// usando streams inyectables y un flag `interactive`.
///
/// Es la función pura detrás de [`select_target`]: los tests inyectan
/// `Cursor`/`Vec<u8>` sin tocar stdin/stdout reales.
fn select_from_io<R: BufRead, W: Write>(
    devices: &[DeviceInfo],
    target: &Target,
    interactive: bool,
    input: &mut R,
    output: &mut W,
) -> Result<String, String> {
    match target {
        Target::Serial(serial) => {
            if devices.iter().any(|d| d.serial == *serial) {
                return Ok(serial.clone());
            }
            Err(format!(
                "el serial '{serial}' no aparece en la salida de `adb devices`. \
                 Verificá el serial con `nui devices`."
            ))
        }
        Target::Emulator => {
            let candidatos: Vec<&DeviceInfo> = devices
                .iter()
                .filter(|d| d.is_emulator && d.state == "device")
                .collect();
            if candidatos.is_empty() {
                return Err(
                    "no hay emuladores disponibles (state=device). Arrancá uno con `nui emu <avd>`."
                        .to_string(),
                );
            }
            finish_candidates(
                &candidatos,
                interactive,
                input,
                output,
                format!(
                    "hay varios emuladores disponibles; especificá uno:\n{}\nUsá --serial <serial>.",
                    listar_dispositivos(&candidatos)
                ),
            )
        }
        Target::Physical => {
            let candidatos: Vec<&DeviceInfo> = devices
                .iter()
                .filter(|d| !d.is_emulator && d.state == "device")
                .collect();
            if candidatos.is_empty() {
                return Err(
                    "no hay dispositivos físicos disponibles (state=device). Conectá uno o usá --emulator."
                        .to_string(),
                );
            }
            finish_candidates(
                &candidatos,
                interactive,
                input,
                output,
                format!(
                    "hay varios dispositivos físicos disponibles; especificá uno:\n{}\nUsá --serial <serial>.",
                    listar_dispositivos(&candidatos)
                ),
            )
        }
        Target::Auto => {
            let candidatos: Vec<&DeviceInfo> =
                devices.iter().filter(|d| d.state == "device").collect();
            if candidatos.is_empty() {
                return Err(NO_ANDROID_DEVICES.to_string());
            }
            finish_candidates(
                &candidatos,
                interactive,
                input,
                output,
                format!(
                    "hay varios dispositivos disponibles; especificá uno:\n{}\n\
                     Usá --serial <serial>, --emulator o --device.",
                    listar_dispositivos(&candidatos)
                ),
            )
        }
    }
}

/// Wrapper no-TTY de tests: nunca lee stdin y conserva los errores legacy.
#[cfg(test)]
fn select_from(devices: &[DeviceInfo], target: &Target) -> Result<String, String> {
    let mut input = std::io::Cursor::new(Vec::new());
    let mut output = Vec::new();
    select_from_io(devices, target, false, &mut input, &mut output)
}

/// Con 1 candidato elige sin prompt. Con varios:
/// - no interactivo → error legacy (nunca lee);
/// - interactivo → una única selección 1..=N.
fn finish_candidates<R: BufRead, W: Write>(
    candidates: &[&DeviceInfo],
    interactive: bool,
    input: &mut R,
    output: &mut W,
    multiple_error: String,
) -> Result<String, String> {
    if candidates.len() == 1 {
        return Ok(candidates[0].serial.clone());
    }
    if !interactive {
        return Err(multiple_error);
    }
    prompt_selection(candidates, input, output)
}

/// Muestra la lista numerada y lee UNA opción. No hay default ni reintentos.
fn prompt_selection<R: BufRead, W: Write>(
    candidates: &[&DeviceInfo],
    input: &mut R,
    output: &mut W,
) -> Result<String, String> {
    let total = candidates.len();
    writeln!(output, "Hay varios dispositivos disponibles:")
        .map_err(|e| format!("no se pudo escribir la selección de dispositivo: {e}"))?;
    for (index, device) in candidates.iter().enumerate() {
        writeln!(
            output,
            "  {}. {} [{}] {}",
            index + 1,
            device.serial,
            device.state,
            device.model.as_deref().unwrap_or("(sin modelo)")
        )
        .map_err(|e| format!("no se pudo escribir la selección de dispositivo: {e}"))?;
    }
    write!(output, "Elegí un dispositivo [1-{total}]: ")
        .map_err(|e| format!("no se pudo escribir la selección de dispositivo: {e}"))?;
    output
        .flush()
        .map_err(|e| format!("no se pudo mostrar la selección de dispositivo: {e}"))?;

    let mut line = String::new();
    let read = input
        .read_line(&mut line)
        .map_err(|e| format!("no se pudo leer la selección de dispositivo: {e}"))?;
    if read == 0 {
        return Err(
            "selección cancelada: EOF (Ctrl-D) sin opción. Usá --serial <serial> \
             para evitar el prompt."
                .to_string(),
        );
    }
    let choice = line.trim();
    if choice.is_empty() {
        return Err(
            "selección cancelada: entrada vacía. Usá --serial <serial> para \
             evitar el prompt."
                .to_string(),
        );
    }
    let index = match choice.parse::<usize>() {
        Ok(index) => index,
        Err(_) => {
            return Err(format!(
                "opción inválida '{choice}'; elegí un número entre 1 y {total}."
            ));
        }
    };
    if index == 0 || index > total {
        return Err(format!(
            "opción fuera de rango: {index}; elegí un número entre 1 y {total}."
        ));
    }
    Ok(candidates[index - 1].serial.clone())
}

/// Renderiza una lista de dispositivos para mensajes de error:
/// `  - serial [estado] modelo` (uno por línea).
fn listar_dispositivos(dispositivos: &[&DeviceInfo]) -> String {
    dispositivos
        .iter()
        .map(|d| {
            let modelo = d.model.as_deref().unwrap_or("(sin modelo)");
            format!("  - {} [{}] {}", d.serial, d.state, modelo)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Instala un APK que acaba de compilar el pipeline (debug o release).
///
/// Se compara el ABI del dispositivo (`ro.product.cpu.abi`) con
/// `project.abi`. Si difieren → `Err` accionable (el APK no correría en ese
/// dispositivo); si coinciden → se avisa y se ejecuta `adb install -r <apk>`.
///
/// No valida fuentes ni busca el APK por convención: el caller ya compiló y
/// pasa la ruta exacta, evitando instalar un artefacto obsoleto.
pub fn install_built(adb: &Adb, project: &DemoProject, apk: &Path) -> Result<(), String> {
    let device_abi = adb.getprop("ro.product.cpu.abi")?;
    if device_abi != project.abi {
        return Err(format!(
            "Incompatibilidad de ABI: el APK del proyecto es para '{}' pero el dispositivo reporta '{}'.\
             Generá un APK para '{}' o conectá un dispositivo con ABI '{}'.",
            project.abi, device_abi, device_abi, project.abi
        ));
    }
    println!("ABI del dispositivo: {device_abi} (coincide con el APK)");
    adb.install_apk(apk)
}

/// Construye el comando `am start` con el componente entre comillas simples.
///
/// [`DemoProject::validate_launch_values`] valida `applicationId` y
/// `android:name` ANTES de concatenar; el charset permitido excluye `'`, así
/// que el valor entre comillas simples no puede cerrar la cita. Esto evita que
/// el `sh` del dispositivo expanda `$Inner` en clases legítimas como
/// `Outer$Inner`.
fn launch_command(project: &DemoProject) -> Result<String, String> {
    project.validate_launch_values()?;
    let component = project.launch_component();
    let intent = format!("{}/{}", project.application_id, component);
    Ok(format!("am start -n '{intent}'"))
}

/// Lanza la actividad principal del proyecto: `am start -n '<application_id>/<componente>'`.
///
/// El componente va entre comillas simples y sus valores se validan antes de
/// concatenar. `project.launch_component()` ya resuelve el `android:name` del
/// manifest aplicando las 3 reglas (relativa con punto, absoluta, nombre
/// simple). La salida de `am start` se imprime cuando trae el prefijo
/// `Starting: Intent` (p. ej. `Starting: Intent { act=... }`).
pub fn launch(adb: &Adb, project: &DemoProject) -> Result<(), String> {
    let command = launch_command(project)?;
    let salida = adb.shell(&command)?;
    if salida.contains("Starting: Intent") {
        println!("{salida}");
    }
    Ok(())
}

/// Vuelca `logcat -d` filtrado en Rust (sin depender de `grep`).
///
/// Se imprimen las líneas que contengan alguna de `FATAL`,
/// `AndroidRuntime`, `ANR` o `lib<lib_name>` (búsqueda case-sensitive) y el
/// total de coincidencias.
///
/// Nota: una `NativeActivity` con `android:hasCode="false"` no escribe en
/// logcat (no hay código Java/Kotlin de la app), así que el volcado puede
/// venir vacío aunque todo salga bien. Eso no es un error de esta función.
pub fn dump_logs(adb: &Adb, project: &DemoProject) -> Result<(), String> {
    let salida = adb.shell("logcat -d")?;
    let filtro_lib = format!("lib{}", project.lib_name);
    let palabras = ["FATAL", "AndroidRuntime", "ANR", filtro_lib.as_str()];
    let mut coincidencias: Vec<String> = Vec::new();
    for linea in salida.lines() {
        if palabras.into_iter().any(|palabra| linea.contains(palabra)) {
            coincidencias.push(linea.to_string());
        }
    }
    for linea in &coincidencias {
        println!("{linea}");
    }
    println!("Total de coincidencias: {}", coincidencias.len());
    Ok(())
}

/// Arranca un emulador de Android desenganchado y espera a que termine el boot.
///
/// Ejecuta `<emulator_bin> -avd <avd>` con stdio nulo y **no espera** al
/// proceso: el emulador sigue vivo aunque `uidectl` siga con el deploy o
/// salga. Luego hace polling de `sys.boot_completed` a través de `adb`
/// hasta 120 s ([`crate::adb::Adb::wait_for_boot`]).
pub fn emu(adb: &Adb, emulator_bin: &Path, avd: &str) -> Result<(), String> {
    if !emulator_bin.is_file() {
        return Err(format!(
            "no se encontró el binario del emulador: {}",
            emulator_bin.display()
        ));
    }
    let _proceso = Command::new(emulator_bin)
        .args(["-avd", avd])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("no se pudo arrancar el emulador '{avd}': {e}"))?;
    // Se deja ejecutando desenganchado: no se hace `wait()`, así el emulador
    // sigue vivo aunque `uidectl` siga con el deploy o salga.
    adb.wait_for_boot(Duration::from_secs(120))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn bind_serial_reutiliza_el_path_del_adb_base() {
        let base = Adb::new(PathBuf::from("/tmp/custom/platform-tools/adb"));
        let bound = bind_serial(&base, "R58M1234567".to_string());
        assert_eq!(
            bound.path(),
            std::path::Path::new("/tmp/custom/platform-tools/adb")
        );
    }

    fn demo_para_launch(application_id: &str, activity: &str) -> DemoProject {
        DemoProject {
            name: "demo".to_string(),
            package: "demo".to_string(),
            cargo_manifest: PathBuf::new(),
            lib_target: None,
            lib_is_cdylib: false,
            dir: PathBuf::new(),
            lib_name: "demo".to_string(),
            application_id: application_id.to_string(),
            activity: activity.to_string(),
            abi: "arm64-v8a".to_string(),
            so_path: PathBuf::new(),
            manifest: PathBuf::new(),
        }
    }

    #[test]
    fn launch_command_comilla_clase_anidada_sin_expansion() {
        let project = demo_para_launch("com.example.app", "com.example.Outer$Inner");
        assert_eq!(
            launch_command(&project).expect("comando válido"),
            "am start -n 'com.example.app/com.example.Outer$Inner'"
        );
    }

    #[test]
    fn launch_command_pkg_y_activity_relativa_normal() {
        let project = demo_para_launch("com.example.app", ".MainActivity");
        assert_eq!(
            launch_command(&project).expect("comando válido"),
            "am start -n 'com.example.app/com.example.app.MainActivity'"
        );
    }

    #[test]
    fn launch_command_rechaza_valor_con_comilla() {
        let project = demo_para_launch("com.example.app", "com.example.O'Evil");
        let err = launch_command(&project).expect_err("debe rechazar comillas");
        assert!(err.contains("no permitido"), "mensaje: {err}");
    }

    fn dispositivo(
        serial: &str,
        state: &str,
        model: Option<&str>,
        is_emulator: bool,
    ) -> DeviceInfo {
        DeviceInfo {
            serial: serial.to_string(),
            state: state.to_string(),
            model: model.map(|m| m.to_string()),
            is_emulator,
        }
    }

    #[test]
    fn select_from_auto_un_solo_usable_devuelve_ese_serial() {
        let dispositivos = [dispositivo(
            "emulator-5554",
            "device",
            Some("sdk_gphone64_x86_64"),
            true,
        )];
        assert_eq!(
            select_from(&dispositivos, &Target::Auto),
            Ok("emulator-5554".to_string())
        );
    }

    #[test]
    fn select_from_auto_devuelve_serial_wireless_con_espacio_completo() {
        let serial = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let dispositivos = [dispositivo(serial, "device", Some("SM_G781B"), false)];
        assert_eq!(
            select_from(&dispositivos, &Target::Auto),
            Ok(serial.to_string())
        );
    }

    #[test]
    fn select_from_auto_sin_usuables_devuelve_mensaje_exacto() {
        let dispositivos = [dispositivo("R58M1234567", "unauthorized", None, false)];
        let err = select_from(&dispositivos, &Target::Auto).unwrap_err();
        assert_eq!(err, NO_ANDROID_DEVICES);
    }

    #[test]
    fn select_from_auto_varios_err_lista_y_sugiere_banderas() {
        let dispositivos = [
            dispositivo("R58M1234567", "device", Some("Pixel 6 Pro"), false),
            dispositivo("emulator-5554", "device", Some("sdk"), true),
        ];
        let err = select_from(&dispositivos, &Target::Auto).unwrap_err();
        assert!(err.contains("R58M1234567"), "mensaje: {err}");
        assert!(err.contains("emulator-5554"), "mensaje: {err}");
        assert!(err.contains("device"), "mensaje: {err}");
        assert!(err.contains("--serial"), "mensaje: {err}");
        assert!(err.contains("--emulator"), "mensaje: {err}");
        assert!(err.contains("--device"), "mensaje: {err}");
    }

    #[test]
    fn select_from_emulator_ignora_dispositivos_fisicos() {
        let dispositivos = [
            dispositivo("R58M1234567", "device", Some("Pixel"), false),
            dispositivo("emulator-5554", "device", Some("sdk"), true),
        ];
        assert_eq!(
            select_from(&dispositivos, &Target::Emulator),
            Ok("emulator-5554".to_string())
        );
    }

    #[test]
    fn select_from_emulator_sin_candidatos_devuelve_err() {
        let dispositivos = [dispositivo("R58M1234567", "device", Some("Pixel"), false)];
        let err = select_from(&dispositivos, &Target::Emulator).unwrap_err();
        assert!(err.contains("emulador"), "mensaje: {err}");
    }

    #[test]
    fn select_from_physical_ignora_emuladores() {
        let dispositivos = [
            dispositivo("emulator-5554", "device", Some("sdk"), true),
            dispositivo("R58M1234567", "device", Some("Pixel"), false),
        ];
        assert_eq!(
            select_from(&dispositivos, &Target::Physical),
            Ok("R58M1234567".to_string())
        );
    }

    #[test]
    fn select_from_serial_existe_devuelve_ok_incluso_sin_estado_device() {
        // Serial exige solo existencia; el estado se valida al instalar/lanchar.
        let dispositivos = [dispositivo("R58M1234567", "offline", None, false)];
        assert_eq!(
            select_from(&dispositivos, &Target::Serial("R58M1234567".to_string())),
            Ok("R58M1234567".to_string())
        );
    }

    #[test]
    fn select_from_serial_inexistente_devuelve_err() {
        let dispositivos = [dispositivo("R58M1234567", "device", None, false)];
        let err = select_from(&dispositivos, &Target::Serial("NO-EXISTE".to_string())).unwrap_err();
        assert!(err.contains("NO-EXISTE"), "mensaje: {err}");
    }

    fn tty_select(
        devices: &[DeviceInfo],
        target: &Target,
        input: &str,
    ) -> (Result<String, String>, String, u64) {
        let mut input = std::io::Cursor::new(input.as_bytes().to_vec());
        let mut output = Vec::new();
        let result = select_from_io(devices, target, true, &mut input, &mut output);
        (
            result,
            String::from_utf8(output).expect("stdout de test UTF-8"),
            input.position(),
        )
    }

    fn non_tty_select(
        devices: &[DeviceInfo],
        target: &Target,
        input: &str,
    ) -> (Result<String, String>, String, u64) {
        let mut input = std::io::Cursor::new(input.as_bytes().to_vec());
        let mut output = Vec::new();
        let result = select_from_io(devices, target, false, &mut input, &mut output);
        (
            result,
            String::from_utf8(output).expect("stdout de test UTF-8"),
            input.position(),
        )
    }

    #[test]
    fn select_auto_tty_opciones_1_y_2_conservan_serial_completo() {
        let serial1 = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let serial2 = "adb-OTRO123456-nabcde (3)._adb-tls-connect._tcp";
        let unauthorized = "R58M0000000";
        let dispositivos = [
            dispositivo(serial1, "device", Some("SM_G781B"), false),
            dispositivo(unauthorized, "unauthorized", Some("SM_G781B"), false),
            dispositivo(serial2, "device", Some("SM_G781B"), false),
        ];

        let (result, output, _) = tty_select(&dispositivos, &Target::Auto, "1\n");
        assert_eq!(result, Ok(serial1.to_string()));
        assert!(output.contains(serial1), "output: {output}");
        assert!(output.contains(serial2), "output: {output}");
        assert!(output.contains("SM_G781B"), "output: {output}");
        assert!(!output.contains(unauthorized), "output: {output}");

        let (result, output, _) = tty_select(&dispositivos, &Target::Auto, "2\n");
        assert_eq!(result, Ok(serial2.to_string()));
        assert!(output.contains(serial1), "output: {output}");
        assert!(output.contains(serial2), "output: {output}");
        assert!(!output.contains(unauthorized), "output: {output}");
    }

    #[test]
    fn select_tty_un_candidato_y_serial_explicito_no_leen() {
        let serial1 = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let serial2 = "R58M1234567";
        let dos = [
            dispositivo(serial1, "device", Some("SM_G781B"), false),
            dispositivo(serial2, "device", Some("SM_G781B"), false),
        ];

        let (result, output, position) =
            tty_select(&dos, &Target::Serial(serial2.to_string()), "2\n");
        assert_eq!(result, Ok(serial2.to_string()));
        assert_eq!(position, 0, "serial explícito no debe leer stdin");
        assert!(
            output.is_empty(),
            "serial explícito no debe escribir prompt"
        );

        let uno = [dispositivo(serial1, "device", Some("SM_G781B"), false)];
        let (result, output, position) = tty_select(&uno, &Target::Auto, "1\n");
        assert_eq!(result, Ok(serial1.to_string()));
        assert_eq!(position, 0, "un candidato no debe leer stdin");
        assert!(output.is_empty(), "un candidato no debe escribir prompt");
    }

    #[test]
    fn select_no_tty_multiple_mantiene_error_legacy_y_no_lee() {
        let dispositivos = [
            dispositivo("R58M1234567", "device", Some("Pixel"), false),
            dispositivo("emulator-5554", "device", Some("sdk"), true),
        ];
        let (result, output, position) = non_tty_select(&dispositivos, &Target::Auto, "1\n");
        let err = result.expect_err("sin TTY no debe seleccionar");
        assert!(err.contains("R58M1234567"), "mensaje: {err}");
        assert!(err.contains("emulator-5554"), "mensaje: {err}");
        assert!(err.contains("--serial"), "mensaje: {err}");
        assert_eq!(position, 0, "sin TTY no debe leer stdin");
        assert!(output.is_empty(), "sin TTY no debe escribir prompt");
    }

    #[test]
    fn select_cero_candidatos_no_lee() {
        let (result, output, position) = tty_select(&[], &Target::Auto, "1\n");
        let err = result.expect_err("sin candidatos");
        assert_eq!(err, NO_ANDROID_DEVICES);
        assert_eq!(position, 0, "sin candidatos no debe leer stdin");
        assert!(output.is_empty(), "sin candidatos no debe escribir prompt");
    }

    #[test]
    fn select_eof_y_vacio_cancelan() {
        let dispositivos = [
            dispositivo("R58M1234567", "device", Some("Pixel"), false),
            dispositivo("emulator-5554", "device", Some("sdk"), true),
        ];

        let (result, _, _) = tty_select(&dispositivos, &Target::Auto, "");
        let err = result.expect_err("EOF debe cancelar");
        assert!(err.contains("EOF"), "mensaje: {err}");

        let (result, _, _) = tty_select(&dispositivos, &Target::Auto, "\n");
        let err = result.expect_err("vacío debe cancelar");
        assert!(err.contains("vacía"), "mensaje: {err}");
    }

    #[test]
    fn select_invalidos_muestran_rango_y_no_reintentan() {
        let dispositivos = [
            dispositivo("R58M1234567", "device", Some("Pixel"), false),
            dispositivo("emulator-5554", "device", Some("sdk"), true),
        ];

        for (input, expected) in [
            ("0\n", "fuera de rango"),
            ("3\n", "fuera de rango"),
            ("abc\n", "opción inválida"),
        ] {
            let (result, _, _) = tty_select(&dispositivos, &Target::Auto, input);
            let err = result.expect_err("entrada inválida");
            assert!(err.contains(expected), "input {input:?}: {err}");
            assert!(err.contains("1 y 2"), "input {input:?}: {err}");
        }
    }

    #[test]
    fn select_physical_y_emulator_filtran_solo_candidatos() {
        let dispositivos = [
            dispositivo("P1", "device", Some("SM_G781B"), false),
            dispositivo("P2", "device", Some("SM_G781B"), false),
            dispositivo("emulator-5554", "device", Some("SM_G781B"), true),
            dispositivo("emulator-5556", "device", Some("SM_G781B"), true),
        ];

        let (result, output, _) = tty_select(&dispositivos, &Target::Physical, "2\n");
        assert_eq!(result, Ok("P2".to_string()));
        assert!(output.contains("P1"), "output: {output}");
        assert!(output.contains("P2"), "output: {output}");
        assert!(!output.contains("emulator-5554"), "output: {output}");
        assert!(!output.contains("emulator-5556"), "output: {output}");

        let (result, output, _) = tty_select(&dispositivos, &Target::Emulator, "2\n");
        assert_eq!(result, Ok("emulator-5556".to_string()));
        assert!(output.contains("emulator-5554"), "output: {output}");
        assert!(output.contains("emulator-5556"), "output: {output}");
        assert!(!output.contains("P1"), "output: {output}");
        assert!(!output.contains("P2"), "output: {output}");
    }

    fn careful(list: &[DeviceInfo], answer: Option<&str>) -> (Result<String, String>, String) {
        let mut output = Vec::new();
        let mut input = std::io::Cursor::new(answer.unwrap_or_default().to_string());
        let result = careful_from_io(list, answer.is_some(), &mut input, &mut output);
        (result, String::from_utf8(output).expect("UTF-8"))
    }

    fn connected(serial: &str, state: &str, is_emulator: bool) -> DeviceInfo {
        DeviceInfo {
            serial: serial.to_string(),
            state: state.to_string(),
            model: None,
            is_emulator,
        }
    }

    #[test]
    fn el_unico_emulador_se_elige_solo() {
        let list = [connected("emulator-5554", "device", true)];
        for answer in [None, Some("")] {
            let (chosen, shown) = careful(&list, answer);
            assert_eq!(chosen.as_deref(), Ok("emulator-5554"));
            assert_eq!(shown, "", "no hay nada que preguntar");
        }
    }

    #[test]
    fn un_telefono_nunca_se_elige_solo() {
        let list = [connected("R58M", "device", false)];
        let (chosen, _) = careful(&list, None);
        let error = chosen.expect_err("hay que elegirlo");
        assert!(error.contains("--device R58M"), "{error}");
        assert!(error.contains("nui emu"), "{error}");
        // Con terminal pregunta aunque sea el único.
        let (chosen, shown) = careful(&list, Some("1\n"));
        assert_eq!(chosen.as_deref(), Ok("R58M"));
        assert!(shown.contains("R58M"), "{shown}");
    }

    #[test]
    fn varios_dispositivos_se_listan_sin_elegir() {
        let list = [
            connected("emulator-5554", "device", true),
            connected("R58M", "device", false),
        ];
        let (chosen, _) = careful(&list, None);
        let error = chosen.expect_err("ambiguo");
        for expected in ["emulator-5554", "R58M", "--device <id>"] {
            assert!(error.contains(expected), "{error}");
        }
        assert_eq!(careful(&list, Some("2\n")).0.as_deref(), Ok("R58M"));
    }

    #[test]
    fn dos_emuladores_tambien_son_ambiguos() {
        let list = [
            connected("emulator-5554", "device", true),
            connected("emulator-5556", "device", true),
        ];
        assert!(careful(&list, None).0.is_err());
    }

    #[test]
    fn sin_dispositivos_se_dice_que_hacer() {
        let error = careful(&[], None).0.expect_err("no hay");
        for expected in ["nui emu", "nui pair", "nui dev"] {
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn se_explica_por_que_un_dispositivo_no_esta_listo() {
        let list = [
            connected("R58M", "unauthorized", false),
            connected("emulator-5554", "offline", true),
            connected("RARO", "recovery", false),
        ];
        let error = careful(&list, None).0.expect_err("ninguno está listo");
        assert!(error.contains("Permitir depuración USB"), "{error}");
        assert!(error.contains("offline"), "{error}");
        assert!(error.contains("recovery"), "{error}");
    }

    #[test]
    fn un_emulador_listo_se_usa_aunque_haya_otro_sin_autorizar() {
        let list = [
            connected("R58M", "unauthorized", false),
            connected("emulator-5554", "device", true),
        ];
        assert_eq!(careful(&list, None).0.as_deref(), Ok("emulator-5554"));
    }

    #[test]
    fn el_serial_pedido_se_revisa_antes_de_compilar() {
        let list = [connected("R58M", "unauthorized", false)];
        let error = check_state(&list, Ok("R58M".into())).expect_err("sin autorizar");
        assert!(error.contains("no autorizó"), "{error}");
        let ready = [connected("R58M", "device", false)];
        assert_eq!(
            check_state(&ready, Ok("R58M".into())).as_deref(),
            Ok("R58M")
        );
        let error = check_state(&list, Err("base".into())).expect_err("ninguno");
        assert!(
            error.starts_with("base\n") && error.contains("no autorizó"),
            "{error}"
        );
        assert_eq!(check_state(&ready, Err("base".into())), Err("base".into()));
    }
}
