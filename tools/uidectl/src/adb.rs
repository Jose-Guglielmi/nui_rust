//! Wrapper del binario `adb` para la CLI `uidectl`.
//!
//! Módulo privado del crate bin-only. Solo `std`, sin dependencias externas.
//!
//! Convenciones clave:
//! - El serial (incluido el wireless, con `.` y `_`) SIEMPRE se pasa como un
//!   único argumento (`-s <serial>`), nunca concatenado.
//! - `cmd` captura stdout/stderr (stdin null); `cmd_inherit` hereda stdio para
//!   comandos "en vivo" (logcat -f, install).
//! - Nunca hay panics: todas las rutas de usuario devuelven `Result`.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

/// Un dispositivo visible en `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Serial del dispositivo (wireless puede contener `.`, `_` y espacios
    /// internos; el formato TAB lo preserva completo).
    pub serial: String,
    /// Estado: device/offline/bootloader/unauthorized/authorizing/recovery/
    /// sideload/host/connecting/detached/rescue, o `no permissions`.
    pub state: String,
    /// Modelo si se anunció (`model:...` en la salida con `-l`).
    pub model: Option<String>,
    /// `true` si el serial empieza con `emulator-`.
    pub is_emulator: bool,
}

/// Un servicio mDNS descubierto por `adb mdns services`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsService {
    /// Nombre de instancia (puede contener caracteres raros como `@`, `/`).
    pub instance: String,
    /// Tipo de servicio: `_adb._tcp`, `_adb-tls-pairing._tcp` o
    /// `_adb-tls-connect._tcp`.
    pub service_type: String,
    /// Dirección `ip:port`.
    pub addr: String,
}

/// Manejador del binario `adb`, opcionalmente fijado a un dispositivo (`-s`).
pub struct Adb {
    path: PathBuf,
    serial: Option<String>,
}

impl Adb {
    /// Crea un cliente sin dispositivo objetivo (aplica al único conectado).
    pub fn new(path: PathBuf) -> Self {
        Self { path, serial: None }
    }

    /// Crea un cliente fijado a un dispositivo por serial.
    pub fn with_serial(path: PathBuf, serial: impl Into<String>) -> Self {
        Self {
            path,
            serial: Some(serial.into()),
        }
    }

    /// Ruta del binario `adb` con el que se creó este cliente.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serial fijado a este cliente, si lo hay.
    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    /// Construye los argumentos efectivos, incluido el serial independiente.
    pub fn command_args(&self, args: &[&str]) -> Vec<String> {
        let mut result = Vec::with_capacity(args.len() + usize::from(self.serial.is_some()) * 2);
        if let Some(serial) = &self.serial {
            result.push("-s".to_string());
            result.push(serial.clone());
        }
        result.extend(args.iter().map(|arg| (*arg).to_string()));
        result
    }

    /// Ejecuta `adb [args...]` capturando stdout/stderr (stdin null).
    /// No interpreta el código de salida: decide el llamador.
    pub fn cmd(&self, args: &[&str]) -> Output {
        let mut command = Command::new(&self.path);
        command
            .args(self.command_args(args))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match command.output() {
            Ok(output) => output,
            // Si el spawn falla, devolvemos un Output sintético con éxito=false
            // para no paniquear; `devices`/`shell` etc. lo traducen a error.
            Err(_) => Output {
                status: exit_failure_stub(),
                stdout: Vec::new(),
                stderr: Vec::new(),
            },
        }
    }

    /// Ejecuta `adb [args...]` heredando stdio (para comandos en vivo:
    /// `logcat -f`, `install` con progreso). Devuelve `true` si exit 0.
    pub fn cmd_inherit(&self, args: &[&str]) -> bool {
        let mut command = Command::new(&self.path);
        command
            .args(self.command_args(args))
            .stdin(Stdio::inherit());
        match command.status() {
            Ok(status) => status.success(),
            Err(_) => false,
        }
    }

    /// Lista dispositivos (`adb devices -l`). Error accionable si el binario
    /// no existe o sale con código distinto de 0.
    pub fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        let out = self.cmd(&["devices", "-l"]);
        if !out.status.success() {
            return Err(format!(
                "adb devices falló ({}): {}",
                describe_exit(&out.status),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(parse_devices(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Lista servicios mDNS descubiertos (`adb mdns services`).
    pub fn mdns_services(&self) -> Result<Vec<MdnsService>, String> {
        let out = self.cmd(&["mdns", "services"]);
        if !out.status.success() {
            return Err(format!(
                "adb mdns services falló ({}): {}",
                describe_exit(&out.status),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(parse_mdns(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Empareja con un dispositivo wireless: `adb pair <ip:port> <código>`.
    /// Siempre 3 argumentos (la forma de 2 args emite un prompt que rompe
    /// parsers). Desde platform-tools 34.0.5, fallo = exit 1.
    pub fn pair(&self, addr: &str, code: &str) -> Result<(), String> {
        let out = self.cmd(&["pair", addr, code]);
        if out.status.success() {
            return Ok(());
        }
        Err(format!(
            "adb pair falló ({}): {}",
            describe_exit(&out.status),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }

    /// Conecta a un dispositivo wireless: `adb connect <ip:port>`.
    pub fn connect(&self, addr: &str) -> Result<(), String> {
        let out = self.cmd(&["connect", addr]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        if out.status.success() && connected(&stdout) {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = format!("{} {}", stdout.trim(), stderr.trim());
        Err(format!("adb no pudo conectar a {addr}: {}", detail.trim()))
    }

    /// Instala un APK con `install -r` heredando stdio (progreso visible).
    pub fn install_apk(&self, apk: &Path) -> Result<(), String> {
        let apk_str = apk.to_string_lossy().into_owned();
        if !apk.is_file() {
            return Err(format!("el APK no existe o no es archivo: {apk_str}"));
        }
        if self.cmd_inherit(&["install", "-r", &apk_str]) {
            Ok(())
        } else {
            Err(format!(
                "adb install falló: {apk_str} (revisa la salida de arriba)"
            ))
        }
    }

    /// Copia un archivo al dispositivo con `adb push`, capturando el
    /// diagnóstico para que el caller pueda aplicar un fallback.
    pub fn push_file(&self, local: &Path, remote: &str) -> Result<String, String> {
        let local = local.to_string_lossy().into_owned();
        if !Path::new(&local).is_file() {
            return Err(format!(
                "el archivo local no existe o no es archivo: {local}"
            ));
        }
        let out = self.cmd(&["push", &local, remote]);
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        } else {
            Err(format!(
                "adb push falló: {local} -> {remote} ({}): {}",
                describe_exit(&out.status),
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    /// Ejecuta un comando shell en el dispositivo y devuelve stdout (trim).
    pub fn shell(&self, command: &str) -> Result<String, String> {
        let out = self.cmd(&["shell", command]);
        if !out.status.success() {
            return Err(format!(
                "adb shell \"{command}\" falló ({}): {}",
                describe_exit(&out.status),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// Lee una propiedad del sistema (`shell getprop <prop>`), recortada.
    pub fn getprop(&self, prop: &str) -> Result<String, String> {
        let value = self.shell(&format!("getprop {prop}"))?;
        Ok(value.trim().to_owned())
    }

    /// Espera el dispositivo (`wait-for-device`) y luego hace polling de
    /// `sys.boot_completed` cada 200 ms hasta `timeout`.
    pub fn wait_for_boot(&self, timeout: Duration) -> Result<(), String> {
        let start = Instant::now();
        // wait-for-device bloquea sin timeout propio; hacemos polling manual
        // de `get-state` para respetar el timeout total.
        loop {
            let state = self.cmd(&["get-state"]);
            if state.status.success() {
                break;
            }
            if start.elapsed() >= timeout {
                return Err(format!(
                    "timeout ({timeout:?}) esperando el dispositivo: {}",
                    String::from_utf8_lossy(&state.stderr).trim()
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        loop {
            match self.getprop("sys.boot_completed") {
                Ok(v) if v == "1" => return Ok(()),
                _ => {}
            }
            if start.elapsed() >= timeout {
                return Err(format!(
                    "timeout ({timeout:?}) esperando sys.boot_completed=1"
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// Describe el estado de salida de forma legible en español.
fn describe_exit(status: &std::process::ExitStatus) -> String {
    #[cfg(unix)]
    if let Some(sig) = std::os::unix::process::ExitStatusExt::signal(status) {
        return format!("terminado por señal {sig}");
    }
    match status.code() {
        Some(code) => format!("exit {code}"),
        None => "exit desconocido".to_owned(),
    }
}

/// `ExitStatus` sintético FALLIDO para cuando el spawn falla (p. ej. binario
/// inexistente). Std no ofrece constructor portable, así que usamos el
/// `ExitStatusExt::from_raw` de cada plataforma con un código distinto de 0.
fn exit_failure_stub() -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        // Status de espera no-cero (equivale a fallo): el byte bajo marca señal.
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(0x0100)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1)
    }
}

/// Estados que `adb devices` puede emitir como un token separado.
const ADB_STATES: &[&str] = &[
    "device",
    "offline",
    "unauthorized",
    "authorizing",
    "recovery",
    "bootloader",
    "sideload",
    "host",
    "connecting",
    "detached",
    "rescue",
];

/// Parsea la salida de `adb devices [-l]`.
///
/// Soporta:
/// - TAB:    `<serial completo>\t<estado> [product:... model:... transport_id:N]`
/// - espacios: `<serial completo> <estado> [product:... model:... transport_id:N]`
/// - largo:  `<serial padded 22> <estado> usb:X product:... model:... transport_id:N`
/// - corto:  `<serial>\t<estado>`
///
/// El serial puede contener espacios internos (p. ej.
/// `adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp`). Con TAB se toma TODO
/// el texto a la izquierda del primer TAB. Sin TAB se busca el token de estado
/// ADB conocido y se conserva el prefijo original hasta ese token (trim solo
/// exterior). Si no se identifica estado, se usan los tokens legacy.
///
/// Ignora la cabecera `List of devices attached` y líneas vacías/*daemon*.
pub fn parse_devices(raw: &str) -> Vec<DeviceInfo> {
    let mut devices = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("List of devices") || line.contains("* daemon") {
            continue;
        }

        // Fastpath TAB: separa serial/estado sin ambigüedad.
        if let Some((serial, rest)) = line.split_once('\t') {
            let serial = serial.trim();
            if serial.is_empty() {
                continue;
            }
            let Some((state, model)) = parse_state_and_model(rest) else {
                continue;
            };
            if state.contains(':') {
                continue;
            }
            devices.push(make_device(serial, &state, model));
            continue;
        }

        // Sin TAB: localizar un estado ADB conocido ANTES de los metadatos.
        // `device:r8q` no coincide porque se compara el token completo.
        if let Some((serial_end, state_end, state)) = find_state(line) {
            let serial = line[..serial_end].trim();
            if serial.is_empty() {
                continue;
            }
            let model = scan_model(line[state_end..].split_whitespace());
            devices.push(make_device(serial, state, model));
            continue;
        }

        // Fallback legacy para estados desconocidos/no identificados.
        let mut tokens = line.split_whitespace();
        let Some(serial) = tokens.next() else {
            continue;
        };
        let state = match tokens.next() {
            Some(s) => s,
            // Solo serial sin estado: línea incompleta, ignorar.
            None => continue,
        };
        // Descartar líneas raras cuyo segundo token contiene ':'.
        if state.contains(':') {
            continue;
        }
        let model = scan_model(tokens);
        devices.push(make_device(serial, state, model));
    }
    devices
}

/// Estado (y modelo) a partir del lado derecho de una línea con TAB.
///
/// Conserva el estado legacy de un token, salvo la frase especial
/// `no permissions`.
fn parse_state_and_model(rest: &str) -> Option<(String, Option<String>)> {
    let mut tokens = rest.split_whitespace().peekable();
    let first = tokens.next()?;
    let state = if first == "no" && tokens.peek().copied() == Some("permissions") {
        tokens.next();
        "no permissions".to_string()
    } else {
        first.to_string()
    };
    let model = scan_model(tokens);
    Some((state, model))
}

/// Busca el primer token de estado ADB conocido y devuelve el byte de inicio
/// del serial, el byte de fin del estado y el estado.
///
/// Reconoce la frase especial `no permissions` como estado compuesto.
fn find_state(line: &str) -> Option<(usize, usize, &str)> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let token_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let token = &line[token_start..i];
        if ADB_STATES.contains(&token) {
            return Some((token_start, i, token));
        }
        if token == "no" {
            let mut next = i;
            while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            let next_start = next;
            while next < bytes.len() && !bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if &line[next_start..next] == "permissions" {
                return Some((token_start, next, "no permissions"));
            }
        }
    }
    None
}

/// Construye el `DeviceInfo` con la identidad de serial ya resuelta.
fn make_device(serial: &str, state: &str, model: Option<String>) -> DeviceInfo {
    DeviceInfo {
        serial: serial.to_owned(),
        state: state.to_owned(),
        model,
        is_emulator: is_serial_emulator(serial),
    }
}

/// Extrae el último `model:` de los tokens de metadatos.
fn scan_model<'a>(tokens: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut model = None;
    for token in tokens {
        if let Some(rest) = token.strip_prefix("model:") {
            model = Some(rest.to_owned());
        }
    }
    model
}

/// Parsea la salida de `adb mdns services`:
/// cabecera `List of discovered mdns services` + líneas
/// `instance  type  ip:port` con separación variable. Se quedan los 3
/// ÚLTIMOS tokens de cada línea; se ignoran líneas con menos de 3 tokens.
pub fn parse_mdns(raw: &str) -> Vec<MdnsService> {
    let mut services = Vec::new();
    for line in raw.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let n = tokens.len();
        let service_type = tokens[n - 2];
        // Filtrar cabecera y basura: el service_type debe ser un tipo mDNS adb.
        if !service_type.starts_with("_adb") {
            continue;
        }
        services.push(MdnsService {
            instance: tokens[n - 3].to_owned(),
            service_type: service_type.to_owned(),
            addr: tokens[n - 1].to_owned(),
        });
    }
    services
}

/// Resuelve el `android:name` de una activity del manifest a la clase Java
/// completa, según las 3 reglas del manifest:
/// 1. Empieza con '.' → `application_id + name` (concatenar CON el punto).
/// 2. Contiene '.' → nombre absoluto, tal cual.
/// 3. Nombre simple (sin '.') → `application_id.name`.
pub fn resolve_activity(android_name: &str, application_id: &str) -> String {
    if android_name.starts_with('.') {
        format!("{application_id}{android_name}")
    } else if android_name.contains('.') {
        android_name.to_owned()
    } else {
        format!("{application_id}.{android_name}")
    }
}

/// `true` si el serial corresponde a un emulador (`emulator-5554`, etc.).
pub fn is_serial_emulator(serial: &str) -> bool {
    serial.starts_with("emulator-")
}

/// ¿`adb connect` conectó? Termina con código 0 aunque no pueda: el resultado
/// solo está en el texto.
fn connected(stdout: &str) -> bool {
    stdout
        .lines()
        .map(str::trim)
        .any(|line| line.starts_with("connected to ") || line.starts_with("already connected to "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_se_decide_por_el_texto() {
        assert!(connected("connected to 192.168.1.10:5555\n"));
        assert!(connected("already connected to 192.168.1.10:5555\r\n"));
        for failure in [
            "",
            "cannot resolve host 'x' and port 5555: Host desconocido. (11001)",
            "failed to connect to '192.168.1.10:5555': Connection refused",
            "failed to authenticate to 192.168.1.10:5555",
        ] {
            assert!(!connected(failure), "{failure}");
        }
    }

    #[test]
    fn parse_devices_formato_largo_con_padding() {
        // Salida real con padding de 22 chars en el serial.
        let raw = "List of devices attached\n\
                   R58M1234567           device usb:1-1 product:raven model:Pixel_6_Pro device:raven transport_id:1\n\
                   emulator-5554         device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:2\n";
        let devs = parse_devices(raw);
        assert_eq!(devs.len(), 2);

        assert_eq!(devs[0].serial, "R58M1234567");
        assert_eq!(devs[0].state, "device");
        assert_eq!(devs[0].model.as_deref(), Some("Pixel_6_Pro"));
        assert!(!devs[0].is_emulator);

        assert_eq!(devs[1].serial, "emulator-5554");
        assert_eq!(devs[1].state, "device");
        assert!(devs[1].is_emulator);
    }

    #[test]
    fn parse_devices_formato_tab_y_unauthorized() {
        let raw = "List of devices attached\nABC123\tunauthorized\nXYZ\tdevice\n";
        let devs = parse_devices(raw);
        assert_eq!(devs.len(), 2);
        assert_eq!(devs[0].serial, "ABC123");
        assert_eq!(devs[0].state, "unauthorized");
        assert_eq!(devs[0].model, None);
        assert_eq!(devs[1].serial, "XYZ");
        assert_eq!(devs[1].state, "device");
    }

    #[test]
    fn parse_devices_serial_wireless_con_puntos() {
        let raw = "studio-ABCDEF123456._adb-tls-connect._tcp\tdevice\n";
        let devs = parse_devices(raw);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].serial, "studio-ABCDEF123456._adb-tls-connect._tcp");
        assert_eq!(devs[0].state, "device");
        assert!(!devs[0].is_emulator);
    }

    #[test]
    fn parse_devices_serial_con_espacio_interno_y_tab() {
        let serial = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let raw = format!(
            "List of devices attached\n{serial}\tdevice product:r8qxxx \
             model:SM_G781B device:r8q transport_id:33\n"
        );
        let devs = parse_devices(&raw);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].serial, serial);
        assert_eq!(devs[0].state, "device");
        assert_eq!(devs[0].model.as_deref(), Some("SM_G781B"));
        assert!(!devs[0].is_emulator);
    }

    #[test]
    fn parse_devices_serial_con_espacio_interno_unauthorized() {
        let serial = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let raw = format!(
            "{serial}\tunauthorized product:r8qxxx model:SM_G781B \
             device:r8q transport_id:33\n"
        );
        let devs = parse_devices(&raw);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].serial, serial);
        assert_eq!(devs[0].state, "unauthorized");
        assert_eq!(devs[0].model.as_deref(), Some("SM_G781B"));
        assert!(!devs[0].is_emulator);
    }

    #[test]
    fn parse_devices_serial_con_espacio_sin_tab() {
        let serial = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let raw = format!(
            "List of devices attached\n{serial} device product:r8qxxx \
             model:SM_G781B device:r8q transport_id:33\n"
        );
        let devs = parse_devices(&raw);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].serial, serial);
        assert_eq!(devs[0].state, "device");
        assert_eq!(devs[0].model.as_deref(), Some("SM_G781B"));
        assert!(!devs[0].is_emulator);
    }

    #[test]
    fn parse_devices_serial_con_espacio_y_padding_multiple_sin_tab() {
        let serial = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let raw = format!(
            "{serial}           device product:r8qxxx model:SM_G781B \
             device:r8q transport_id:33\n"
        );
        let devs = parse_devices(&raw);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].serial, serial);
        assert_eq!(devs[0].state, "device");
        assert_eq!(devs[0].model.as_deref(), Some("SM_G781B"));
    }

    #[test]
    fn parse_devices_offline_sin_tab_serial_espaciado() {
        let serial = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let raw = format!(
            "{serial} offline product:r8qxxx model:SM_G781B \
             device:r8q transport_id:33\n"
        );
        let devs = parse_devices(&raw);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].serial, serial);
        assert_eq!(devs[0].state, "offline");
        assert_eq!(devs[0].model.as_deref(), Some("SM_G781B"));
    }

    #[test]
    fn parse_devices_unauthorized_sin_tab_serial_espaciado() {
        let serial = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let raw = format!(
            "{serial} unauthorized product:r8qxxx model:SM_G781B \
             device:r8q transport_id:33\n"
        );
        let devs = parse_devices(&raw);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].serial, serial);
        assert_eq!(devs[0].state, "unauthorized");
        assert_eq!(devs[0].model.as_deref(), Some("SM_G781B"));
    }

    #[test]
    fn parse_devices_no_permissions_sin_tab_serial_espaciado() {
        let serial = "adb-RFCW11FKGLN-n369WX (2)._adb-tls-connect._tcp";
        let raw = format!("{serial} no permissions (missing udev rules?)\n");
        let devs = parse_devices(&raw);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].serial, serial);
        assert_eq!(devs[0].state, "no permissions");
        assert_eq!(devs[0].model, None);
    }

    #[test]
    fn parse_mdns_salida_real_con_header() {
        // Salida literal documentada en AOSP docs/dev/adb_wifi.md (instancias
        // con caracteres raros) + una línea incompleta que debe ignorarse.
        let raw = "List of discovered mdns services\n\
                   studio-g@<xeYnap/   _adb-tls-connect._tcp   192.168.1.11:37654\n\
                   adb-AB12CD34EF56-Ab3dEf   _adb._tcp   192.168.1.12:5555\n\
                   pair-g@<Z9kQ/   _adb-tls-pairing._tcp   192.168.1.11:40001\n\
                   mi-cast._adb\n";
        let svcs = parse_mdns(raw);
        assert_eq!(svcs.len(), 3);

        assert_eq!(svcs[0].instance, "studio-g@<xeYnap/");
        assert_eq!(svcs[0].service_type, "_adb-tls-connect._tcp");
        assert_eq!(svcs[0].addr, "192.168.1.11:37654");

        assert_eq!(svcs[1].instance, "adb-AB12CD34EF56-Ab3dEf");
        assert_eq!(svcs[1].service_type, "_adb._tcp");
        assert_eq!(svcs[1].addr, "192.168.1.12:5555");

        assert_eq!(svcs[2].instance, "pair-g@<Z9kQ/");
        assert_eq!(svcs[2].service_type, "_adb-tls-pairing._tcp");
        assert_eq!(svcs[2].addr, "192.168.1.11:40001");
    }

    #[test]
    fn resolve_activity_tres_reglas() {
        // Relativa con punto inicial: concatenar sin el punto.
        assert_eq!(
            resolve_activity(".MainActivity", "com.x"),
            "com.x.MainActivity"
        );
        // Absoluta: tal cual.
        assert_eq!(
            resolve_activity("android.app.NativeActivity", "com.x"),
            "android.app.NativeActivity"
        );
        // Nombre simple: app + . + nombre.
        assert_eq!(resolve_activity("Main", "com.x"), "com.x.Main");
    }

    #[test]
    fn is_serial_emulator_casos() {
        assert!(is_serial_emulator("emulator-5554"));
        assert!(!is_serial_emulator("R58M1234567"));
        assert!(!is_serial_emulator("studio-ABC._adb-tls-connect._tcp"));
    }
}
