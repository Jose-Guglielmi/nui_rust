//! Flujo de pairing inalámbrico (QR + código) para la CLI `uidectl`.
//!
//! Este módulo es **privado** para la crate: expone la generación de
//! credenciales, la construcción del payload Wi-Fi (formato `WIFI:T:ADB;...`)
//! y los dos orquestadores de pairing:
//!
//! * [`run_qr`]: muestra un QR que el teléfono escanea desde
//!   *Depuración inalámbrica → Vincular mediante código QR*.
//! * [`run_code`]: modo fallback sin QR, el usuario ingresa el código de
//!   6 dígitos que muestra el teléfono.
//!
//! Detalles del protocolo (AOSP):
//! * El payload debe ser exactamente `WIFI:T:ADB;S:<service>;P:<password>;;`
//!   (el tipo `ADB` va en MAYÚSCULAS, es case-sensitive).
//! * `S` es el nombre de instancia mDNS que publica el teléfono al abrir el
//!   diálogo de pairing (`_adb-tls-pairing._tcp`); correlacionamos por
//!   `instance == S`, nunca tomamos "el primero que aparezca".
//! * `P` es el secreto SPAKE2 (12 caracteres alfanuméricos).
//! * Cada intento **consume** el servidor de pairing del teléfono: si falla,
//!   hay que regenerar credenciales y QR (nunca reintentar a ciegas).
//!
//! Nota de seguridad: la contraseña de pairing NUNCA se imprime por pantalla;
//! solo viaja dentro del QR y como argumento de `adb pair`.

use std::io::{self, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::adb::{Adb, DeviceInfo, MdnsService};
use crate::qr::{self, QrStyle};

/// Intervalo de sondeo del servicio mDNS de pairing.
const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Intervalo de sondeo de `adb devices` mientras esperamos el device.
const DEVICE_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Prefijo de instancia que usamos para nuestras credenciales QR.
const SERVICE_PREFIX: &str = "studio-";
/// Tipo de servicio mDNS que publica el teléfono en modo pairing.
const PAIRING_TYPE: &str = "_adb-tls-pairing._tcp";
/// Prefijo de instancia que publica el teléfono en modo "código de emparejamiento".
const CODE_INSTANCE_PREFIX: &str = "adb-";

/// Credenciales de pairing: nombre de servicio (correlación mDNS) y contraseña.
pub struct Credentials {
    /// Nombre de instancia que correlacionamos en mDNS (`studio-` + 10 alnum).
    pub service: String,
    /// Secreto SPAKE2 (12 alnum). **Nunca se imprime por pantalla.**
    pub password: String,
}

/// Determina si un byte es alfanumérico `[A-Za-z0-9]`.
fn is_alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// Alfabeto alfanumérico usado por `alnum_string` (62 caracteres).
const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Offset inicial de FNV-1a 64-bit.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
/// Prima de FNV-1a 64-bit.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Mezcla los bytes de la semilla en un estado u64 inicial vía FNV-1a 64-bit.
///
/// El mixing garantiza que semillas distintas (aunque compartan bytes válidos)
/// produzcan estados iniciales distintos, evitando salidas idénticas.
fn fnv1a_seed(seed: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET;
    for &b in seed {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Generador splitmix64: cada llamada avanza el estado y devuelve un u64
/// bien distribuido. Terminación garantizada, sin rejection sampling.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Genera una cadena alfanumérica de longitud exacta `len` a partir de `seed`.
///
/// Función **pura y determinista**: la semilla se mezcla con FNV-1a 64-bit y
/// alimenta un PRNG splitmix64; cada carácter se elige con `z % 62` sobre el
/// alfabeto `[A-Za-z0-9]`. Sin rejection sampling: la terminación está
/// garantizada para cualquier semilla (incluidas semillas de un solo byte).
pub fn alnum_string(len: usize, seed: &[u8]) -> String {
    let mut rng = SplitMix64::new(fnv1a_seed(seed));
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        let z = rng.next();
        out.push(ALPHABET[(z % 62) as usize]);
    }
    // Seguridad: solo salen caracteres del alfabeto válido.
    debug_assert!(out.iter().all(|&b| is_alnum(b)));
    String::from_utf8(out).unwrap_or_default()
}

/// Fuente de bytes aleatorios de calidad suficiente para un secreto de pairing:
/// `/dev/urandom` en plataformas unix; ante cualquier error cae a una semilla
/// derivada de `SystemTime` (nanosegundos) + pid. Nunca entra en panic.
fn random_seed(min_len: usize) -> Vec<u8> {
    // Lectura acotada: NUNCA usar std::fs::read sobre /dev/urandom (archivo infinito).
    #[cfg(unix)]
    {
        if let Some(bytes) = read_urandom(min_len.max(64)) {
            return bytes;
        }
    }
    #[cfg(windows)]
    {
        let mut bytes = vec![0; min_len.max(64)];
        if getrandom::fill(&mut bytes).is_ok() {
            return bytes;
        }
    }
    // Fallback: nanosegundos del reloj mezclados con el pid del proceso.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    let mixed = now ^ (pid.rotate_left(64)) ^ (now.wrapping_mul(0x517C_C1B7_2722_0A95));
    mixed.to_le_bytes().to_vec()
}

/// Lee exactamente `len` bytes de `/dev/urandom` (unix). Devuelve `None`
/// ante cualquier error para que el caller use el fallback determinista.
#[cfg(unix)]
fn read_urandom(len: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open("/dev/urandom").ok()?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Genera credenciales de pairing frescas: `service = "studio-" + 10 alnum`,
/// `password = 12 alnum`.
///
/// La aleatoriedad proviene de `/dev/urandom` (unix) con fallback
/// `SystemTime + pid`; esta función no entra en panic bajo ninguna condición.
pub fn gen_credentials() -> Credentials {
    let seed = random_seed(32);
    let service = format!("{}{}", SERVICE_PREFIX, alnum_string(10, &seed));
    let password = alnum_string(12, &seed[10..]);
    Credentials { service, password }
}

/// Construye el payload Wi-Fi para el QR de pairing de ADB.
///
/// Formato exacto (case-sensitive): `WIFI:T:ADB;S:<service>;P:<password>;;`
pub fn qr_payload(creds: &Credentials) -> String {
    format!("WIFI:T:ADB;S:{};P:{};;", creds.service, creds.password)
}

/// Busca entre los servicios mDNS el servidor de pairing que corresponde a
/// nuestras credenciales: `instance == instance` **y**
/// `service_type == "_adb-tls-pairing._tcp"`. Devuelve la `addr` del match.
pub fn find_pairing_service(services: &[MdnsService], instance: &str) -> Option<String> {
    services
        .iter()
        .find(|s| s.instance == instance && s.service_type == PAIRING_TYPE)
        .map(|s| s.addr.clone())
}

/// Modo código: busca **cualquier** `_adb-tls-pairing._tcp` cuya instancia
/// empiece con `adb-` (lo que excluye nuestras instancias `studio-`).
/// Devuelve la `addr` del match.
pub fn find_code_pairing_service(services: &[MdnsService]) -> Option<String> {
    services
        .iter()
        .find(|s| {
            s.service_type == PAIRING_TYPE
                && s.instance.starts_with(CODE_INSTANCE_PREFIX)
                && !s.instance.starts_with(SERVICE_PREFIX)
        })
        .map(|s| s.addr.clone())
}

/// Espera (sondeando cada 1 s) a que aparezca el servidor de pairing con la
/// instancia esperada. Imprime un contador de espera en pantalla.
fn wait_for_pairing_service<F>(
    mut discover: F,
    timeout: Duration,
    match_desc: &str,
) -> Result<String, String>
where
    F: FnMut() -> Option<String>,
{
    let start = Instant::now();
    loop {
        if let Some(addr) = discover() {
            return Ok(addr);
        }
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            return Err(format!(
                "tiempo agotado ({:.0}s) esperando el servicio de pairing ({}).\n\
                 Verificá que el teléfono y esta máquina estén en la MISMA red Wi-Fi;\n\
                 redes con \"AP isolation\" bloquean el descubrimiento mDNS.\n\
                 Alternativas: reintentá con `nui pair` (QR), usá el modo --code,\n\
                 o conectá por USB y habilitá la depuración inalámbrica desde ahí.",
                timeout.as_secs_f64(),
                match_desc
            ));
        }
        println!("esperando escaneo… {}s", elapsed.as_secs());
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Espera hasta el `timeout` a que `adb devices` muestre un dispositivo con
/// `state == "device"` (el host auto-conecta vía `_adb-tls-connect._tcp`
/// después de un pairing exitoso). Devuelve el serial conectado.
fn wait_for_device(adb: &Adb, timeout: Duration) -> Result<String, String> {
    let start = Instant::now();
    loop {
        let devices: Vec<DeviceInfo> = adb.devices()?;
        if let Some(d) = devices.iter().find(|d| d.state == "device") {
            return Ok(d.serial.clone());
        }
        if start.elapsed() >= timeout {
            return Err(format!(
                "el pairing pudo haber éxito pero el dispositivo no apareció como \
                 `device` en `adb devices` dentro de {:.0}s.\n\
                 Revisá la pantalla del teléfono (puede pedir confirmar la huella) \
                 o reintentá con `nui pair`.",
                timeout.as_secs_f64()
            ));
        }
        std::thread::sleep(DEVICE_POLL_INTERVAL);
    }
}

/// Flujo de pairing por QR:
///
/// 1. Genera credenciales, construye el payload y renderiza el QR en terminal.
/// 2. Sondea `adb mdns services` cada 1 s, correlacionando por instancia.
/// 3. Ejecuta `adb pair <addr> <password>`. Si falla, NO reintenta: el
///    servidor de pairing del teléfono ya se consumió y hay que regenerar.
/// 4. Espera a que el device aparezca con `state == "device"`.
///
/// La contraseña nunca se imprime; solo viaja dentro del QR.
pub fn run_qr(adb: &Adb, style: QrStyle, timeout: Duration) -> Result<(), String> {
    let creds = gen_credentials();
    let payload = qr_payload(&creds);

    println!("\n=== Pairing inalámbrico por QR ===");
    println!("En el teléfono: Opciones de desarrollador → Depuración inalámbrica →");
    println!("\"Vincular mediante código QR\". Asegurate de estar en la misma red Wi-Fi.\n");
    println!("{}", qr::render_terminal(&payload, style)?);

    // 2. Poll de mDNS correlacionando por instancia (nunca "el primero").
    let service = creds.service.clone();
    let addr = wait_for_pairing_service(
        || find_pairing_service(&adb.mdns_services().ok()?, &service),
        timeout,
        &format!("instancia `{}`", creds.service),
    )?;

    // 3. Un solo intento: cada intento consume el pairing server del teléfono.
    if let Err(e) = adb.pair(&addr, &creds.password) {
        return Err(format!(
            "el pairing falló ({e}); el intento consume el servidor de pairing del \
             teléfono, así que regenerá credenciales y QR ejecutando `nui pair` \
             nuevamente."
        ));
    }

    // 4. Esperar a que el host auto-conecte y el device esté disponible.
    let serial = wait_for_device(adb, timeout)?;
    println!("Dispositivo emparejado y conectado: {serial}");
    Ok(())
}

/// Lee el código de 6 dígitos desde stdin (con flush del prompt).
fn prompt_code() -> Result<String, String> {
    print!("código de 6 dígitos: ");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("error leyendo stdin: {e}"))?;
    Ok(line.trim().to_string())
}

/// Flujo de pairing por código (fallback sin QR):
///
/// 1. Pide al usuario abrir *Vincular mediante código de emparejamiento*.
/// 2. Sondea mDNS esperando cualquier instancia `adb-<guid>` de tipo
///    `_adb-tls-pairing._tcp`.
/// 3. Pide SOLO el código de 6 dígitos por stdin.
/// 4. Ejecuta `adb pair <addr> <código>` y espera el device conectado.
pub fn run_code(adb: &Adb, timeout: Duration) -> Result<(), String> {
    println!("\n=== Pairing inalámbrico por código ===");
    println!("En el teléfono: Opciones de desarrollador → Depuración inalámbrica →");
    println!("abri \"Vincular mediante código de emparejamiento\" y dejá la pantalla abierta.\n");

    // 2. Poll hasta ver el servicio de pairing que publica el teléfono.
    let addr = wait_for_pairing_service(
        || find_code_pairing_service(&adb.mdns_services().ok()?),
        timeout,
        "instancia `adb-<guid>`",
    )?;

    // 3. Solo el código de 6 dígitos por stdin.
    let code = prompt_code()?;
    if code.is_empty() {
        return Err("no se ingresó ningún código.".into());
    }

    // 4. Un solo intento de pairing + espera del device.
    if let Err(e) = adb.pair(&addr, &code) {
        return Err(format!(
            "el pairing falló ({e}); el intento consume el servidor de pairing del \
             teléfono: abrí de nuevo \"Vincular mediante código de emparejamiento\" \
             y reintentá con `nui pair --code`."
        ));
    }

    let serial = wait_for_device(adb, timeout)?;
    println!("Dispositivo emparejado y conectado: {serial}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El alfabeto solo contiene [A-Za-z0-9] y la longitud es exacta.
    #[test]
    fn alnum_charset_y_longitud() {
        for len in [0usize, 1, 5, 12, 64] {
            let s = alnum_string(len, b"semilla-de-prueba");
            assert_eq!(s.len(), len);
            assert!(s.bytes().all(is_alnum), "byte inválido en: {s}");
        }
    }

    /// Misma semilla → misma salida (determinismo puro).
    #[test]
    fn alnum_determinismo() {
        let a = alnum_string(24, b"seed-fija");
        let b = alnum_string(24, b"seed-fija");
        assert_eq!(a, b);
    }

    /// Semillas distintas → salidas distintas (distribución básica).
    #[test]
    fn alnum_seeds_distintas() {
        assert_ne!(alnum_string(16, b"seed-A"), alnum_string(16, b"seed-B"));
        // Semillas de longitud distinta también divergen (mixing por FNV-1a).
        assert_ne!(alnum_string(16, b"x"), alnum_string(16, b"xx"));
    }

    /// Caso antes-colgante: con el viejo rejection sampling, una semilla cuyo
    /// único byte no caía en el rango válido colgaba para siempre. Ahora el
    /// PRNG garantiza terminación y longitud exacta.
    #[test]
    fn alnum_semilla_de_un_byte_termina() {
        let s = alnum_string(16, b"x");
        assert_eq!(s.len(), 16);
        assert!(s.bytes().all(is_alnum));
    }

    /// Distribución básica: con semillas de bytes variados no debe salir
    /// siempre el mismo carácter (el viejo mapeo por-byte lo permitía).
    #[test]
    fn alnum_distribucion_no_degenera() {
        for seed in [b"\x00".as_slice(), b"\xff\xff\xff", b"a", b"\x01\x02"] {
            let s = alnum_string(64, seed);
            let first = s.as_bytes()[0];
            assert!(
                s.bytes().any(|b| b != first),
                "salida degenerada (todo '{first}') con semilla {seed:?}: {s}"
            );
        }
    }

    /// Payload exacto según el formato Wi-Fi de AOSP.
    #[test]
    fn qr_payload_exacto() {
        let creds = Credentials {
            service: "s".into(),
            password: "p".into(),
        };
        assert_eq!(qr_payload(&creds), "WIFI:T:ADB;S:s;P:p;;");
    }

    /// Servicio mDNS de utilidad para tests.
    fn svc(instance: &str, service_type: &str, addr: &str) -> MdnsService {
        MdnsService {
            instance: instance.to_string(),
            service_type: service_type.to_string(),
            addr: addr.to_string(),
        }
    }

    #[test]
    fn find_pairing_match_y_no_match() {
        let services = vec![
            svc("studio-ABC123", PAIRING_TYPE, "192.168.1.10:5555"),
            svc("adb-XYZ", PAIRING_TYPE, "192.168.1.20:9999"),
        ];
        // Match por instancia exacta.
        assert_eq!(
            find_pairing_service(&services, "studio-ABC123"),
            Some("192.168.1.10:5555".to_string())
        );
        // Instancia inexistente.
        assert_eq!(find_pairing_service(&services, "studio-NOPE"), None);
        // Lista vacía.
        assert_eq!(find_pairing_service(&[], "studio-ABC123"), None);
    }

    #[test]
    fn find_pairing_type_incorrecto() {
        let services = vec![svc(
            "studio-ABC123",
            "_adb-tls-connect._tcp",
            "192.168.1.10:5555",
        )];
        // Misma instancia pero tipo de servicio incorrecto → no match.
        assert_eq!(find_pairing_service(&services, "studio-ABC123"), None);
    }

    #[test]
    fn find_code_pairing() {
        let services = vec![
            svc("adb-XYZ", PAIRING_TYPE, "192.168.1.20:9999"),
            svc("studio-X", PAIRING_TYPE, "192.168.1.10:5555"),
        ];
        // Instancia adb-* → Some.
        assert_eq!(
            find_code_pairing_service(&services),
            Some("192.168.1.20:9999".to_string())
        );
        // Solo nuestra instancia studio-* → None.
        let solo = vec![svc("studio-X", PAIRING_TYPE, "192.168.1.10:5555")];
        assert_eq!(find_code_pairing_service(&solo), None);
        // Tipo incorrecto → None.
        let mal_tipo = vec![svc("adb-XYZ", "_adb-tls-connect._tcp", "1.2.3.4:1")];
        assert_eq!(find_code_pairing_service(&mal_tipo), None);
    }
}
