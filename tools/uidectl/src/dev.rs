//! `nui dev` — recompila y reinicia al guardar, con snapshot de estado debug.
//!
//! - `-mac`: compila el binario desktop con `cargo build` y ejecuta el
//!   ejecutable directo, poseyendo el proceso hijo exacto para reiniciarlo.
//! - `-android`: instala/lanza una vez y aplica cambios compatibles de
//!   `view!` por TCP reverse; los demás cambios conservan build/install/launch.
//!
//! Los rebuilds debug envían `SAVE` antes de reemplazar la app para conservar
//! señales marcadas o autocapturadas y la pila de navegación.
//!
//! La vigilancia de archivos está en [`crate::watch`]: decide qué archivos
//! cuentan y cuándo su contenido es definitivo. Vigila el proyecto y, si se
//! pide, sus dependencias `path` de `cargo metadata`. No sigue directorios
//! symlink ni crea grupos de procesos.
//! Los cambios no compatibles con el hot reload de `view!` reinician la app;
//! los valores locales no serializables se pierden, pero el snapshot debug y
//! los archivos persistentes sobreviven.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::adb::Adb;
use crate::deploy::{self, Target};
use crate::env;
use crate::hot_reload::{self, HotPlan, Reply, Running};
use crate::metadata;
use crate::project;
use crate::watch::{
    Answer, Reader, Tree, WatchFilter, WatchStep, normalize_watch_path, watch, watch_filtered,
};
#[cfg(unix)]
use std::sync::atomic::AtomicI32;
#[cfg(any(unix, windows))]
use std::sync::atomic::{AtomicBool, Ordering};

/// Límite para que una instancia relanzada complete el handshake hot v2.
const HOT_READY_TIMEOUT: Duration = Duration::from_secs(15);
/// Tiempo máximo de espera por respuesta a cada intento de readiness.
const HOT_READY_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(2);
/// Espera de una respuesta normal de la app.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// Espera de la respuesta a una imagen, que se decodifica sin optimizar.
const ASSET_REPLY_TIMEOUT: Duration = Duration::from_secs(15);
/// Pausa inicial entre intentos de readiness.
const HOT_READY_RETRY_INITIAL: Duration = Duration::from_millis(100);
/// Pausa máxima entre intentos de readiness.
const HOT_READY_RETRY_MAX: Duration = Duration::from_secs(1);

#[cfg(any(unix, windows))]
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_interrupt(_: i32) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
unsafe extern "C" {
    fn signal(signal: i32, handler: Option<extern "C" fn(i32)>) -> Option<extern "C" fn(i32)>;
}

/// ¿Se pidió terminar con Ctrl+C?
pub(crate) fn interrupted() -> bool {
    #[cfg(any(unix, windows))]
    {
        INTERRUPTED.load(Ordering::Relaxed)
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

#[cfg(windows)]
pub(crate) fn install_interrupt_handler() {
    use windows_sys::Win32::System::Console::*;
    unsafe extern "system" fn handle(event: u32) -> i32 {
        if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
            INTERRUPTED.store(true, Ordering::Relaxed);
            return 1;
        }
        0
    }
    INTERRUPTED.store(false, Ordering::Relaxed);
    // El handler solo marca el pedido. El bucle libera la app y el estado.
    if unsafe { SetConsoleCtrlHandler(Some(handle), 1) } == 0 {
        eprintln!("Ctrl+C: {}", std::io::Error::last_os_error());
    }
}

#[cfg(unix)]
pub(crate) fn install_interrupt_handler() {
    INTERRUPTED.store(false, Ordering::Relaxed);
    // The handler only sets an atomic flag; cleanup remains in ordinary Rust.
    unsafe {
        let _ = signal(2, Some(handle_interrupt));
        let _ = signal(15, Some(handle_interrupt));
    }
}

/// App abierta en primer plano y señal que la cerró. Los usa el manejador.
#[cfg(unix)]
static FOREGROUND_APP: AtomicI32 = AtomicI32::new(0);
#[cfg(unix)]
static FOREGROUND_SIGNAL: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

/// Pasa la señal a la app. Solo usa átomos y `kill`, seguros en un manejador.
#[cfg(unix)]
extern "C" fn forward_signal(received: i32) {
    FOREGROUND_SIGNAL.store(received, Ordering::SeqCst);
    let app = FOREGROUND_APP.load(Ordering::SeqCst);
    if app > 0 {
        unsafe {
            kill(app, received);
        }
    }
}

/// Abre `command` y espera a que termine, sin dejar la app huérfana.
///
/// Con Ctrl+C la terminal avisa a los dos procesos, pero otro programa puede
/// terminar solo a `nui`. La señal se reenvía y `nui` termina por esa misma
/// señal, así que quien lo llamó ve el mismo resultado que sin manejador.
#[cfg(unix)]
pub(crate) fn run_foreground(command: &mut Command) -> std::io::Result<std::process::ExitStatus> {
    FOREGROUND_APP.store(0, Ordering::SeqCst);
    FOREGROUND_SIGNAL.store(0, Ordering::SeqCst);
    let set = |handler: Option<extern "C" fn(i32)>| unsafe {
        let _ = signal(2, handler);
        let _ = signal(15, handler);
    };
    set(Some(forward_signal));
    let result = command.spawn().and_then(|mut app| {
        FOREGROUND_APP.store(app.id() as i32, Ordering::SeqCst);
        // Una señal pudo llegar antes de conocer el pid de la app.
        let early = FOREGROUND_SIGNAL.load(Ordering::SeqCst);
        if early > 0 {
            forward_signal(early);
        }
        app.wait()
    });
    FOREGROUND_APP.store(0, Ordering::SeqCst);
    set(None);
    let received = FOREGROUND_SIGNAL.load(Ordering::SeqCst);
    if received > 0 {
        unsafe {
            kill(std::process::id() as i32, received);
        }
    }
    result
}

#[cfg(not(unix))]
pub(crate) fn run_foreground(command: &mut Command) -> std::io::Result<std::process::ExitStatus> {
    command.status()
}

/// Plataforma de `nui dev`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevPlatform {
    /// Binario de escritorio nativo (macOS o Windows).
    Mac,
    /// Build/install/launch Android.
    Android,
}

/// Ejecuta el loop de desarrollo para la plataforma indicada.
pub fn run(
    platform: DevPlatform,
    spec: &str,
    release: bool,
    watch_deps: bool,
    target: &Target,
) -> Result<(), String> {
    if !watch_deps {
        println!("[nui] dependencias locales no vigiladas (usá --watch-deps)");
    }
    match platform {
        DevPlatform::Mac => run_mac(spec, release, watch_deps),
        DevPlatform::Android => run_android(spec, release, watch_deps, target),
    }
}

fn ui_view_mismatch(meta: &metadata::PackageMetadata) -> Option<String> {
    let ui_view = meta.ui_view.as_ref()?;
    if ui_view.is_path {
        let actual = source_hash(&ui_view.manifest_dir.join("src"))
            ^ source_hash(&ui_view.manifest_dir.parent()?.join("ui-macros/src")).rotate_left(1);
        let expected = u64::from_str_radix(env!("NUI_COMPILED_UI_HASH"), 16).ok()?;
        (actual != expected).then(|| {
            format!(
                "[nui] nui desactualizado respecto de {}: reinstalá con `cargo install --path {}/tools/uidectl`",
                ui_view.manifest_dir.display(),
                project::workspace_root().display()
            )
        })
    } else {
        (!version_requirement_matches(
            &ui_view.version,
            env!("NUI_COMPILED_UI_VERSION"),
        ))
        .then(|| {
            format!(
                "[nui] nui desactualizado respecto de ui-view {} (nui {}); reinstalá nui con `cargo install --path {}/tools/uidectl`",
                ui_view.version,
                env!("NUI_COMPILED_UI_VERSION"),
                project::workspace_root().display()
            )
        })
    }
}

fn version_requirement_matches(required: &str, compiled: &str) -> bool {
    required.trim_start_matches(['^', '~', '=']) == compiled
}

fn source_hash(dir: &Path) -> u64 {
    fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(&path, files);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(dir, &mut files);
    files.sort();
    let mut hash = 0xcbf29ce484222325u64;
    for path in files {
        if let Ok(bytes) = fs::read(&path) {
            for byte in path
                .strip_prefix(dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .bytes()
                .chain([0])
                .chain(bytes)
            {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        }
    }
    hash
}

fn rust_only_change(changed: &[PathBuf], project_dir: &Path) -> bool {
    !changed.is_empty()
        && changed.iter().all(|path| {
            path.starts_with(project_dir)
                && path.extension().is_some_and(|extension| extension == "rs")
        })
}

fn run_status(program: &Path, args: &[String], cwd: Option<&Path>) -> Result<(), String> {
    let mut command = Command::new(program);
    #[cfg(windows)]
    if program.ends_with("apksigner.bat")
        && let Some(java) = env::find_java_home()
    {
        command.env("JAVA_HOME", java);
    }
    command.args(args);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let status = command
        .status()
        .map_err(|error| format!("{}: {error}", program.display()))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("{} terminó con {status}", program.display()))
}

fn zipalign_args(method: u16, alignment: u64, input: &Path, output: &Path) -> Vec<String> {
    let mut args = Vec::new();
    if method == 0 && alignment >= 16384 {
        args.extend(["-P".into(), "16".into()]);
    } else if method == 0 && alignment >= 4096 {
        args.push("-p".into());
    }
    args.extend([
        "-f".into(),
        "4".into(),
        input.display().to_string(),
        output.display().to_string(),
    ]);
    args
}

fn zipalign_supports_page_alignment(tool: &Path) -> bool {
    let Ok(output) = Command::new(tool).arg("-h").output() else {
        return false;
    };
    let help = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    zipalign_help_supports_page_alignment(&help)
}

fn zipalign_help_supports_page_alignment(help: &str) -> bool {
    help.split_whitespace().any(|token| {
        let token = token.trim_start_matches(['[', '(']);
        token == "-P" || token.starts_with("-P<")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZipalignStrategy {
    PreserveNativePageAlignment,
    AlignFourKiB,
    FallbackToGradle,
}

fn zipalign_strategy(supports_page_alignment: bool, page_size: Option<u64>) -> ZipalignStrategy {
    if supports_page_alignment {
        ZipalignStrategy::PreserveNativePageAlignment
    } else if page_size == Some(4096) {
        ZipalignStrategy::AlignFourKiB
    } else {
        ZipalignStrategy::FallbackToGradle
    }
}

fn page_size_for_serial(
    serial: &str,
    cache: &mut BTreeMap<String, Option<u64>>,
    query: impl FnOnce() -> Option<u64>,
) -> Option<u64> {
    if let Some(page_size) = cache.get(serial) {
        return *page_size;
    }
    let page_size = query();
    cache.insert(serial.to_owned(), page_size);
    page_size
}

fn device_page_size(adb: &Adb, cache: &mut BTreeMap<String, Option<u64>>) -> Option<u64> {
    let serial = adb.serial().unwrap_or("default");
    page_size_for_serial(serial, cache, || {
        adb.shell("getconf PAGE_SIZE")
            .ok()
            .and_then(|value| value.parse().ok())
    })
}

fn build_tools_version_key(path: &Path) -> (Vec<u64>, bool, String) {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let mut stable = true;
    let components = name
        .split('.')
        .map(|component| {
            let digits = component
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>();
            stable &= digits.len() == component.len();
            digits.parse().unwrap_or(0)
        })
        .collect();
    (components, stable, name.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NativeZipEntry {
    method: u16,
    data_offset: u64,
}

fn zip_entry_alignment(offset: u64) -> u64 {
    [
        16384, 8192, 4096, 2048, 1024, 512, 256, 128, 64, 32, 16, 8, 4,
    ]
    .into_iter()
    .find(|alignment| offset.is_multiple_of(*alignment))
    .unwrap_or(1)
}

fn native_zip_entry(apk: &Path, name: &str) -> Result<NativeZipEntry, String> {
    let bytes = fs::read(apk).map_err(|error| format!("leer APK: {error}"))?;
    let eocd = bytes
        .windows(4)
        .rposition(|window| window == b"PK\x05\x06")
        .ok_or("APK sin directorio ZIP")?;
    let count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let mut cursor = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]) as usize;
    for _ in 0..count {
        if bytes.get(cursor..cursor + 4) != Some(b"PK\x01\x02") {
            return Err("directorio central ZIP inválido".into());
        }
        let method = u16::from_le_bytes([bytes[cursor + 10], bytes[cursor + 11]]);
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let local_offset = u32::from_le_bytes([
            bytes[cursor + 42],
            bytes[cursor + 43],
            bytes[cursor + 44],
            bytes[cursor + 45],
        ]) as usize;
        let entry_name = std::str::from_utf8(&bytes[cursor + 46..cursor + 46 + name_len])
            .map_err(|_| "nombre de entrada ZIP inválido")?;
        if entry_name == name {
            let local_name_len =
                u16::from_le_bytes([bytes[local_offset + 26], bytes[local_offset + 27]]) as usize;
            let local_extra_len =
                u16::from_le_bytes([bytes[local_offset + 28], bytes[local_offset + 29]]) as usize;
            return Ok(NativeZipEntry {
                method,
                data_offset: (local_offset + 30 + local_name_len + local_extra_len) as u64,
            });
        }
        cursor += 46 + name_len + extra_len + comment_len;
    }
    Err(format!("no existe {name} en APK debug"))
}

// El JDK ya es obligatorio para Android. jar u preserva el resto del APK
// y el sufijo 0 evita comprimir la biblioteca cuando debe mapearse directo.
#[cfg(windows)]
fn update_with_jar(method: u16, apk: &Path, entry: &str, cwd: &Path) -> Result<(), String> {
    let jar = env::find_java_home()
        .ok_or("falta el JDK")?
        .join("bin/jar.exe");
    let flags = match method {
        0 => "uf0",
        8 => "uf",
        _ => return Err("compresión no soportada".into()),
    };
    run_status(
        &jar,
        &[flags.into(), apk.display().to_string(), entry.into()],
        Some(cwd),
    )?;
    if native_zip_entry(apk, entry)?.method != method {
        return Err("jar cambió el método ZIP".to_string());
    }
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "requiere un JDK local"]
fn jar_actualiza_bibliotecas_android() {
    let jar = env::find_java_home().expect("JDK").join("bin/jar.exe");
    let dir = std::env::temp_dir().join(format!("nui jar {}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let entry = "lib/arm64-v8a/libapp.so";
    fs::create_dir_all(dir.join("lib/arm64-v8a")).unwrap();
    fs::write(dir.join("classes.dex"), "dex").unwrap();
    for (method, flags) in [(0, "cf0"), (8, "cf")] {
        let apk = dir.join(format!("test{method}.apk"));
        fs::write(dir.join(entry), "viejo").unwrap();
        run_status(
            &jar,
            &[
                flags.into(),
                apk.display().to_string(),
                "classes.dex".into(),
                entry.into(),
            ],
            Some(&dir),
        )
        .unwrap();
        fs::write(dir.join(entry), "nuevo").unwrap();
        update_with_jar(method, &apk, entry, &dir).unwrap();
        fs::remove_file(dir.join(entry)).unwrap();
        fs::remove_file(dir.join("classes.dex")).unwrap();
        run_status(&jar, &["xf".into(), apk.display().to_string()], Some(&dir)).unwrap();
        assert_eq!(fs::read(dir.join(entry)).unwrap(), b"nuevo");
        assert_eq!(fs::read(dir.join("classes.dex")).unwrap(), b"dex");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(any(test, not(windows)))]
fn zip_update_args(method: u16, apk: &Path, entry: &str) -> Result<Vec<String>, String> {
    let compression = match method {
        0 => "-0",
        8 => "-Z",
        other => return Err(format!("método ZIP no soportado para .so: {other}")),
    };
    let mut args = vec!["-q".into(), "-u".into(), compression.into()];
    if method == 8 {
        args.push("deflate".into());
    }
    args.push(apk.display().to_string());
    args.push(entry.to_string());
    Ok(args)
}

fn apksigner_args(keystore: &Path, input: &Path, output: &Path) -> Vec<String> {
    vec![
        "sign".into(),
        "--ks".into(),
        keystore.display().to_string(),
        "--ks-key-alias".into(),
        "androiddebugkey".into(),
        "--ks-pass".into(),
        "pass:android".into(),
        "--key-pass".into(),
        "pass:android".into(),
        "--out".into(),
        output.display().to_string(),
        input.display().to_string(),
    ]
}

fn zipalign_gradle_fallback_reason(
    zipalign: &Path,
    entry_name: &str,
    page_size: Option<u64>,
) -> String {
    let device_page_size = match page_size {
        Some(16384) => "el dispositivo usa páginas de 16 KiB (PAGE_SIZE=16384)".to_owned(),
        Some(size) => format!("el dispositivo informa PAGE_SIZE={size}"),
        None => "no se pudo consultar PAGE_SIZE".to_owned(),
    };
    format!(
        "{} no admite -P 16; {device_page_size} y se necesita conservar la alineación de 16 KiB de {entry_name}. Instalá build-tools ≥35 con `sdkmanager \"build-tools;35.0.0\"`",
        zipalign.display()
    )
}

const FAST_DEBUG_APK_REMOTE: &str = "/data/local/tmp/nui-dev-debug.apk";

/// Instala el APK debug midiendo transferencia e instalación por separado.
/// `adb install -r` queda como fallback si `push` o `pm install` no funcionan.
fn install_debug_apk(adb: &Adb, apk: &Path) -> Result<(), String> {
    let transfer_started = Instant::now();
    let pushed = adb.push_file(apk, FAST_DEBUG_APK_REMOTE);
    let transfer_elapsed = transfer_started.elapsed();
    eprintln!(
        "[nui] Android transferencia adb push: {:.2}s",
        transfer_elapsed.as_secs_f64()
    );
    if let Err(push_error) = pushed {
        eprintln!("[nui] Android push no disponible; fallback a adb install: {push_error}");
        let remote = shell_single_quote(FAST_DEBUG_APK_REMOTE);
        let _ = adb.shell(&format!("rm -f {remote}"));
        let fallback_started = Instant::now();
        adb.install_apk(apk).map_err(|install_error| {
            format!("{push_error}; también falló el fallback adb install: {install_error}")
        })?;
        eprintln!(
            "[nui] Android adb install fallback (transferencia + instalación): {:.2}s",
            fallback_started.elapsed().as_secs_f64()
        );
        return Ok(());
    }

    let remote = shell_single_quote(FAST_DEBUG_APK_REMOTE);
    let install_started = Instant::now();
    let package_install = adb.shell(&format!("pm install -r {remote}"));
    let install_elapsed = install_started.elapsed();
    let _ = adb.shell(&format!("rm -f {remote}"));
    match package_install {
        Ok(output) if output.lines().any(|line| line.trim() == "Success") => {
            eprintln!(
                "[nui] Android install pm install: {:.2}s",
                install_elapsed.as_secs_f64()
            );
            Ok(())
        }
        Ok(output) => {
            let error = format!("pm install no confirmó Success: {}", output.trim());
            eprintln!("[nui] Android pm install falló; fallback a adb install: {error}");
            install_debug_apk_fallback(adb, apk, install_elapsed, &error)
        }
        Err(error) => {
            eprintln!("[nui] Android pm install falló; fallback a adb install: {error}");
            install_debug_apk_fallback(adb, apk, install_elapsed, &error)
        }
    }
}

fn install_debug_apk_fallback(
    adb: &Adb,
    apk: &Path,
    failed_pm_elapsed: Duration,
    pm_error: &str,
) -> Result<(), String> {
    let fallback_started = Instant::now();
    adb.install_apk(apk).map_err(|install_error| {
        format!("{pm_error}; también falló el fallback adb install: {install_error}")
    })?;
    eprintln!(
        "[nui] Android adb install fallback (transferencia + instalación): {:.2}s (incluye pm fallido {:.2}s)",
        fallback_started.elapsed().as_secs_f64(),
        failed_pm_elapsed.as_secs_f64()
    );
    Ok(())
}

/// Por qué no se completó la actualización rápida de Android.
#[derive(Debug, PartialEq)]
enum FastFailure {
    /// Cargo rechazó los fuentes. Gradle ejecutaría el mismo comando.
    Compile(String),
    /// El APK no se pudo rehacer sin Gradle.
    Package(String),
}

impl<T: Into<String>> From<T> for FastFailure {
    fn from(reason: T) -> Self {
        Self::Package(reason.into())
    }
}

fn fast_android_update(
    project: &project::DemoProject,
    env: &env::Env,
    adb: &Adb,
    release: bool,
    page_sizes: &mut BTreeMap<String, Option<u64>>,
    logged_4k_alignment: &mut BTreeSet<String>,
) -> Result<(), FastFailure> {
    if release {
        return Err("el empaquetado rápido solo está habilitado para debug".into());
    }
    let sdk = env.sdk.as_deref().ok_or("Android SDK no encontrado")?;
    let build_tools = sdk.join("build-tools");
    let tools = fs::read_dir(&build_tools)
        .map_err(|error| format!("no se pudo listar {}: {error}", build_tools.display()))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .max_by_key(|path| build_tools_version_key(path))
        .ok_or("no hay build-tools instalados")?;
    let zipalign = tools.join(if cfg!(windows) {
        "zipalign.exe"
    } else {
        "zipalign"
    });
    let apksigner = tools.join(if cfg!(windows) {
        "apksigner.bat"
    } else {
        "apksigner"
    });
    for tool in [&zipalign, &apksigner] {
        if !tool.is_file() {
            return Err(format!("falta {}", tool.display()).into());
        }
    }
    let home = env::home().ok_or("no se encontró HOME")?;
    let keystore = home.join(".android/debug.keystore");
    if !keystore.is_file() {
        return Err(format!("falta {}", keystore.display()).into());
    }
    let apk = project.apk_path("debug");
    if !apk.is_file() {
        return Err(format!("no existe APK debug previo: {}", apk.display()).into());
    }
    let entry_name = format!("lib/{}/lib{}.so", project.abi, project.lib_name);
    let original_entry = native_zip_entry(&apk, &entry_name)?;
    if original_entry.method != 0 && original_entry.method != 8 {
        return Err(format!(
            "método ZIP {} no soportado para {entry_name}",
            original_entry.method
        )
        .into());
    }
    let native_alignment = zip_entry_alignment(original_entry.data_offset);
    let mut requested_alignment = native_alignment;
    if original_entry.method == 0 && native_alignment >= 16384 {
        let supports_page_alignment = zipalign_supports_page_alignment(&zipalign);
        let page_size = if supports_page_alignment {
            None
        } else {
            Some(device_page_size(adb, page_sizes))
        }
        .flatten();
        match zipalign_strategy(supports_page_alignment, page_size) {
            ZipalignStrategy::PreserveNativePageAlignment => {}
            ZipalignStrategy::AlignFourKiB => {
                requested_alignment = 4096;
                let serial = adb.serial().unwrap_or("default");
                if logged_4k_alignment.insert(serial.to_owned()) {
                    eprintln!(
                        "[nui] zipalign sin -P: alineación 4 KiB (dispositivo con páginas de 4 KiB)"
                    );
                }
            }
            ZipalignStrategy::FallbackToGradle => {
                return Err(
                    zipalign_gradle_fallback_reason(&zipalign, &entry_name, page_size).into(),
                );
            }
        }
    }

    let cargo_args = crate::build::cargo_ndk_args(project, false);
    let overrides = crate::build::android_cargo_env_overrides(env, false);
    let cargo_started = Instant::now();
    let output = Command::new("cargo")
        .args(&cargo_args)
        .current_dir(&project.dir)
        .envs(overrides.iter().map(|(key, value)| (key, value)))
        .output()
        .map_err(|error| format!("cargo ndk: {error}"))?;
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        let combined = hot_reload::cargo_output(
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        );
        return Err(FastFailure::Compile(hot_reload::relevant_cargo_errors(
            &combined,
        )));
    }
    project.validate_artifacts()?;
    eprintln!(
        "[nui] Android cargo ndk: {:.2}s",
        cargo_started.elapsed().as_secs_f64()
    );

    let temp = std::env::temp_dir().join(format!(
        "nui-fast-{}-{}",
        std::process::id(),
        cargo_started.elapsed().as_nanos()
    ));
    fs::create_dir_all(&temp).map_err(|error| format!("temp: {error}"))?;
    let result = (|| {
        let package_started = Instant::now();
        let unsigned = temp.join("app-unsigned.apk");
        let aligned = temp.join("app-aligned.apk");
        let signed = temp.join("app-signed.apk");
        fs::copy(&apk, &unsigned).map_err(|error| format!("copiar APK: {error}"))?;
        let lib = temp.join(format!("lib/{}/lib{}.so", project.abi, project.lib_name));
        fs::create_dir_all(lib.parent().ok_or("ruta lib inválida")?)
            .map_err(|error| format!("crear ruta lib: {error}"))?;
        fs::copy(&project.so_path, &lib).map_err(|error| format!("copiar .so al APK: {error}"))?;
        #[cfg(windows)]
        update_with_jar(original_entry.method, &unsigned, &entry_name, &temp)?;
        #[cfg(not(windows))]
        run_status(
            Path::new("zip"),
            &zip_update_args(original_entry.method, &unsigned, &entry_name)?,
            Some(&temp),
        )?;
        // Capture output so a failed zipalign does not leak partial diagnostics
        // before the clean Gradle fallback.
        let aligned_output = Command::new(&zipalign)
            .args(zipalign_args(
                original_entry.method,
                requested_alignment,
                &unsigned,
                &aligned,
            ))
            .output()
            .map_err(|error| format!("{}: {error}", zipalign.display()))?;
        if !aligned_output.status.success() {
            return Err(format!(
                "{} terminó con {} al alinear el APK",
                zipalign.display(),
                aligned_output.status
            )
            .into());
        }
        fs::remove_file(&unsigned).map_err(|error| format!("limpiar APK temporal: {error}"))?;
        run_status(
            &apksigner,
            &apksigner_args(&keystore, &aligned, &signed),
            None,
        )?;
        let signed_size = fs::metadata(&signed)
            .map_err(|error| format!("leer tamaño de APK firmado: {error}"))?
            .len();
        eprintln!(
            "[nui] Android empaquetado/firmado: {:.2}s (APK {:.1} MiB)",
            package_started.elapsed().as_secs_f64(),
            signed_size as f64 / (1024.0 * 1024.0)
        );
        install_debug_apk(adb, &signed)?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&temp);
    result
}

/// Watch + rebuild + restart del binario desktop.
fn run_mac(spec: &str, release: bool, watch_deps: bool) -> Result<(), String> {
    if !env::is_mac() && !cfg!(windows) {
        return Err("`nui dev -mac` solo está disponible en macOS; en otra \
             plataforma compilá y ejecutá el binario manualmente."
            .to_string());
    }
    let project = project::load_crate(spec).map_err(|e| {
        format!(
            "{e}\nHint: `nui dev` sin spec usa el CWD (`.`), que debe \
             contener Cargo.toml. También podés indicar un nombre o ruta."
        )
    })?;
    let meta = metadata::query(&project.cargo_manifest)
        .map_err(|e| format!("no se pudo resolver metadata para `nui dev`: {e}"))?;
    let hot_reload_enabled = ui_view_mismatch(&meta).is_none();
    if let Some(warning) = ui_view_mismatch(&meta) {
        eprintln!("{warning}");
    }
    let bin = crate::desktop::desktop_bin(&project)?.to_string();
    let roots = watch_roots(&project.dir, &meta.path_dependencies, watch_deps);
    let mut child = ChildGuard::default();
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("no se pudo abrir socket hot reload: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let connection: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
    accept_connections(listener, Arc::clone(&connection));
    let session = new_dev_session();
    let mut generation = 0_u64;
    let mut baseline = 0_u64;
    let mut ready_generation = None;
    let state_file = meta.target_directory.join("nui").join("hot-state");
    let _hot_state = HotStateGuard(state_file.clone());
    let project_root = normalize_watch_path(&project.dir);
    let mut running = BTreeMap::new();
    let mut applied = BTreeMap::new();
    let mut assets = SentAssets::default();
    let mut overlay = false;
    // Al terminar `nui` desde otro programa (un editor, por ejemplo) solo recibe
    // la señal `nui`: tiene que cerrar la app y borrar su estado temporal.
    #[cfg(any(unix, windows))]
    install_interrupt_handler();
    watch(&roots, &meta.target_directory, |step| match step {
        WatchStep::Poll => {
            child.try_reap();
            Ok(Answer::Done)
        }
        WatchStep::Build {
            changed,
            detected_at,
            settled,
            reverted,
            files,
            linked,
            reader,
        } => {
            let mut reason = if release {
                "--release deshabilita hot reload".to_string()
            } else if !hot_reload_enabled {
                "hot reload deshabilitado por versión incompatible".to_string()
            } else {
                "build inicial".to_string()
            };
            if !release && hot_reload_enabled && detected_at.is_some() {
                // Sin proceso no hay a quién enviarle nada: esperar su conexión
                // solo demoraría la recompilación.
                let plan = if child.child.is_some() {
                    hot_reload::plan_observed(
                        &changed,
                        files,
                        Running {
                            sources: &running,
                            applied: &applied,
                            linked,
                            workspace: &meta.workspace_root,
                            project_root: &project_root,
                        },
                    )
                } else {
                    HotPlan::Rebuild("la app no está en ejecución".into())
                };
                if reverted && !overlay && plan == HotPlan::Send(Vec::new()) {
                    return Ok(Answer::Done);
                }
                match apply_plan(
                    plan,
                    settled,
                    &running,
                    &mut applied,
                    &mut assets,
                    &meta.workspace_root,
                    &project_root,
                    &connection,
                    &session,
                    generation,
                    &mut baseline,
                    &mut ready_generation,
                ) {
                    HotCycle::Hot(reason) => {
                        overlay = false;
                        log_cycle("hot", detected_at, &reason);
                        return Ok(Answer::Done);
                    }
                    HotCycle::Later => return Ok(Answer::Later),
                    HotCycle::Waiting => {
                        overlay = true;
                        return Ok(Answer::Kept {
                            failed_build: false,
                        });
                    }
                    HotCycle::Rebuild(rebuild_reason) => reason = rebuild_reason,
                }
            } else if !settled {
                return Ok(Answer::Later);
            }
            let restart_started = Instant::now();
            if !release {
                request_hot_state_save(
                    &connection,
                    &session,
                    generation,
                    baseline,
                    Some(&state_file),
                    || {
                        sensitive_scan_on_disk(
                            &roots,
                            &meta.target_directory,
                            &project.dir,
                            &meta.workspace_root,
                            &running,
                        )
                    },
                );
            }
            let compiled = match reader.fresh() {
                Ok(compiled) => compiled,
                Err(error) => {
                    eprintln!("dev: {error}; se conserva la app en ejecución");
                    return Ok(Answer::Kept { failed_build: true });
                }
            };
            // Windows bloquea el .exe mientras está abierto.
            #[cfg(windows)]
            child.stop();
            match build_mac(&project, &bin, &meta.target_directory, release) {
                Ok(executable) => {
                    let next_generation = generation.wrapping_add(1);
                    if let Err(e) = child.restart_hot(
                        &executable,
                        &project.dir,
                        &addr.to_string(),
                        &session,
                        next_generation,
                        &state_file,
                    ) {
                        eprintln!("dev: no se pudo reiniciar la app: {e}");
                        Ok(Answer::Kept { failed_build: true })
                    } else {
                        generation = next_generation;
                        baseline = 0;
                        ready_generation = None;
                        eprintln!(
                            "[nui] desktop rebuild + spawn: {:.2}s",
                            restart_started.elapsed().as_secs_f64()
                        );
                        log_cycle("rebuild", detected_at, &reason);
                        running = running_sources(&compiled, &project.dir);
                        applied = hot_reload::view_irs(&running, &meta.workspace_root);
                        assets = SentAssets::default();
                        overlay = false;
                        let profile = if release { "release" } else { "debug" };
                        let dep_info = format!("{bin}.d");
                        Ok(Answer::Built {
                            compiled,
                            dep_info: Some(meta.target_directory.join(profile).join(dep_info)),
                        })
                    }
                }
                Err(e) => {
                    if cfg!(windows) {
                        eprintln!("dev: compilación fallida, esperando el siguiente cambio: {e}");
                        return Ok(Answer::Kept { failed_build: true });
                    }
                    show_hot_error(&connection, &e, &session, generation, baseline);
                    overlay = true;
                    eprintln!(
                        "dev: compilación fallida; se conserva la instancia \
                         anterior si seguía viva: {e}"
                    );
                    Ok(Answer::Kept { failed_build: true })
                }
            }
        }
    })?;
    Ok(())
}

/// Watch + rebuild + install/relaunch Android.
fn run_android(spec: &str, release: bool, watch_deps: bool, target: &Target) -> Result<(), String> {
    let project = project::load(spec).map_err(|e| {
        format!(
            "{e}\nHint: `nui dev -android` sin spec usa el CWD (`.`), que debe \
             contener Cargo.toml y scaffold Android. También podés indicar un \
             nombre o ruta."
        )
    })?;
    let meta = metadata::query(&project.cargo_manifest)
        .map_err(|e| format!("no se pudo resolver metadata para `nui dev -android`: {e}"))?;
    let hot_reload_enabled = ui_view_mismatch(&meta).is_none();
    if let Some(warning) = ui_view_mismatch(&meta) {
        eprintln!("{warning}");
    }
    let roots = watch_roots(&project.dir, &meta.path_dependencies, watch_deps);
    let env = env::detect();
    let adb_path = env
        .adb
        .clone()
        .ok_or_else(|| "adb no encontrado — instalá platform-tools (`nui setup`)".to_string())?;
    let base = Adb::new(adb_path);
    let adb = deploy::select_target(&base, target)?;
    let _clear_hot_addr = HotAddrGuard { adb: &adb };
    let state_path = reverse_state_path(&project.dir, adb.serial().unwrap_or("default"));
    let previous_port = fs::read_to_string(&state_path)
        .ok()
        .and_then(|state| parse_reverse_port(&state));
    if let Some(port) = previous_port {
        let _ = run_adb(&adb, &adb_reverse_remove_args(port));
    }
    let _ = fs::remove_file(&state_path);
    // Siempre un puerto nuevo: reutilizar el anterior choca en el dispositivo
    // ("cannot bind listener: Address already in use") mientras el socket de
    // la sesión vieja sigue cerrándose.
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("no se pudo abrir socket hot reload: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let connection: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
    accept_connections(listener, Arc::clone(&connection));
    let session = new_dev_session();
    let mut generation = 0_u64;
    let mut baseline = 0_u64;
    let mut ready_generation = None;
    let _hot_state = HotStateGuard(PathBuf::new());
    let _reverse = if release {
        None
    } else {
        run_adb(&adb, &adb_reverse_args(port))
            .map_err(|e| format!("no se pudo configurar adb reverse: {e}"))?;
        if let Some(parent) = state_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("no se pudo crear estado adb reverse: {e}"))?;
        }
        if let Err(error) = fs::write(&state_path, port.to_string()) {
            let _ = run_adb(&adb, &adb_reverse_remove_args(port));
            return Err(format!("no se pudo guardar estado adb reverse: {error}"));
        }
        let guard = ReverseGuard {
            adb: &adb,
            port,
            state_path: &state_path,
        };
        let hot_addr = format!("127.0.0.1:{port}");
        run_adb(&adb, &adb_setprop_args(&hot_addr))
            .map_err(|e| format!("no se pudo configurar debug.nui.hot_addr: {e}"))?;
        run_adb(
            &adb,
            &adb_setprop_value_args("debug.nui.hot_session", &session),
        )
        .map_err(|e| format!("no se pudo configurar sesión hot: {e}"))?;
        run_adb(
            &adb,
            &adb_setprop_value_args("debug.nui.hot_generation", "0"),
        )
        .map_err(|e| format!("no se pudo configurar generación hot: {e}"))?;
        run_adb(
            &adb,
            &adb_setprop_value_args("debug.nui.hot_app_id", &project.application_id),
        )
        .map_err(|e| format!("no se pudo configurar app id hot: {e}"))?;
        let trace_state = std::env::var_os("NUI_TRACE_STATE").as_deref() == Some(OsStr::new("1"));
        run_adb(
            &adb,
            &adb_setprop_value_args("debug.nui.hot_trace", if trace_state { "1" } else { "0" }),
        )
        .map_err(|e| format!("no se pudo configurar traza de estado hot: {e}"))?;
        Some(guard)
    };
    let debug_manifest = project
        .dir
        .join("android/app/src/debug/AndroidManifest.xml");
    if !release && !debug_manifest.is_file() {
        eprintln!(
            "dev: falta {}; agregá <uses-permission \
             android:name=\"android.permission.INTERNET\" /> para hot reload; \
             se continuará con rebuild + reinstall.",
            debug_manifest.display()
        );
    }
    let project_root = normalize_watch_path(&project.dir);
    let dep_info = android_dep_info(
        &meta.target_directory,
        &project.abi,
        &project.lib_name,
        release,
    );
    let mut running = BTreeMap::new();
    let mut applied = BTreeMap::new();
    let mut assets = SentAssets::default();
    let mut overlay = false;
    let mut page_sizes = BTreeMap::new();
    let mut logged_4k_alignment = BTreeSet::new();
    #[cfg(any(unix, windows))]
    install_interrupt_handler();

    watch_filtered(
        &roots,
        &meta.target_directory,
        WatchFilter::AndroidInputs,
        &mut |step| match step {
            WatchStep::Poll => Ok(Answer::Done),
            WatchStep::Build {
                changed,
                detected_at,
                settled,
                reverted,
                files,
                linked,
                reader,
            } => {
                let mut reason = if release {
                    "--release deshabilita hot reload".to_string()
                } else if !hot_reload_enabled {
                    "hot reload deshabilitado por versión incompatible".to_string()
                } else {
                    "build inicial".to_string()
                };
                let mut hot_state_saved = false;
                if !release && hot_reload_enabled && detected_at.is_some() {
                    let plan = hot_reload::plan_observed(
                        &changed,
                        files,
                        Running {
                            sources: &running,
                            applied: &applied,
                            linked,
                            workspace: &meta.workspace_root,
                            project_root: &project_root,
                        },
                    );
                    if reverted && !overlay && plan == HotPlan::Send(Vec::new()) {
                        return Ok(Answer::Done);
                    }
                    match apply_plan(
                        plan,
                        settled,
                        &running,
                        &mut applied,
                        &mut assets,
                        &meta.workspace_root,
                        &project_root,
                        &connection,
                        &session,
                        generation,
                        &mut baseline,
                        &mut ready_generation,
                    ) {
                        HotCycle::Hot(reason) => {
                            overlay = false;
                            log_cycle("hot", detected_at, &reason);
                            return Ok(Answer::Done);
                        }
                        HotCycle::Later => return Ok(Answer::Later),
                        HotCycle::Waiting => {
                            overlay = true;
                            return Ok(Answer::Kept {
                                failed_build: false,
                            });
                        }
                        HotCycle::Rebuild(rebuild_reason) => reason = rebuild_reason,
                    }
                } else if !settled {
                    return Ok(Answer::Later);
                }
                if rust_only_change(&changed, &project.dir) {
                    if !release {
                        request_hot_state_save(
                            &connection,
                            &session,
                            generation,
                            baseline,
                            None,
                            || {
                                sensitive_scan_on_disk(
                                    &roots,
                                    &meta.target_directory,
                                    &project.dir,
                                    &meta.workspace_root,
                                    &running,
                                )
                            },
                        );
                        hot_state_saved = true;
                    }
                    let compiled = match reader.fresh() {
                        Ok(compiled) => compiled,
                        Err(error) => {
                            eprintln!("dev: {error}; se conserva la app en ejecución");
                            return Ok(Answer::Kept { failed_build: true });
                        }
                    };
                    match fast_android_update(
                        &project,
                        &env,
                        &adb,
                        release,
                        &mut page_sizes,
                        &mut logged_4k_alignment,
                    ) {
                        Ok(()) => {
                            send_hot_status(
                                &connection,
                                hot_reload::CLEAR_MESSAGE,
                                &session,
                                generation,
                                baseline,
                            );
                            let start_started = Instant::now();
                            let stop = force_stop_command(&project.application_id)?;
                            adb.shell(&stop).map_err(|e| {
                                format!("dev: force-stop falló; se detiene el watch: {e}")
                            })?;
                            generation = generation.wrapping_add(1);
                            baseline = 0;
                            ready_generation = None;
                            run_adb(
                                &adb,
                                &adb_setprop_value_args(
                                    "debug.nui.hot_generation",
                                    &generation.to_string(),
                                ),
                            )
                            .map_err(|e| format!("no se pudo actualizar generación hot: {e}"))?;
                            deploy::launch(&adb, &project).map_err(|e| {
                                format!("dev: launch falló; se detiene el watch: {e}")
                            })?;
                            eprintln!(
                                "[nui] Android force-stop + start: {:.2}s",
                                start_started.elapsed().as_secs_f64()
                            );
                            running = running_sources(&compiled, &project.dir);
                            applied = hot_reload::view_irs(&running, &meta.workspace_root);
                            assets = SentAssets::default();
                            overlay = false;
                            log_cycle("rebuild", detected_at, &reason);
                            return Ok(Answer::Built {
                                compiled,
                                dep_info: dep_info.clone(),
                            });
                        }
                        // Repetir la compilación con Gradle daría el mismo
                        // error o, si el archivo se corrigió mientras tanto,
                        // reiniciaría la app por un cambio aplicable en caliente.
                        Err(FastFailure::Compile(error)) => {
                            show_hot_error(&connection, &error, &session, generation, baseline);
                            overlay = true;
                            eprintln!(
                                "dev: compilación Android fallida; se conserva la app en ejecución"
                            );
                            return Ok(Answer::Kept { failed_build: true });
                        }
                        Err(FastFailure::Package(reason)) => {
                            show_hot_error(&connection, &reason, &session, generation, baseline);
                            eprintln!("[nui] fallback a gradle: {reason}");
                        }
                    }
                }
                if !release && !hot_state_saved {
                    request_hot_state_save(
                        &connection,
                        &session,
                        generation,
                        baseline,
                        None,
                        || {
                            sensitive_scan_on_disk(
                                &roots,
                                &meta.target_directory,
                                &project.dir,
                                &meta.workspace_root,
                                &running,
                            )
                        },
                    );
                }
                let compiled = match reader.fresh() {
                    Ok(compiled) => compiled,
                    Err(error) => {
                        eprintln!("dev: {error}; se conserva la app en ejecución");
                        return Ok(Answer::Kept { failed_build: true });
                    }
                };
                let outcome = match crate::build::build_with_daemon(&project, &env, release, true) {
                    Ok(outcome) => outcome,
                    Err(e) => {
                        show_hot_error(&connection, &e, &session, generation, baseline);
                        overlay = true;
                        eprintln!(
                            "dev: compilación Android fallida; se conserva la \
                         instancia instalada si seguía viva: {e}"
                        );
                        return Ok(Answer::Kept { failed_build: true });
                    }
                };

                let install_started = Instant::now();
                deploy::install_built(&adb, &project, &outcome.apk)
                    .map_err(|e| format!("dev: instalación falló; se detiene el watch: {e}"))?;
                eprintln!(
                    "[nui] Android adb install (transferencia + instalación): {:.2}s",
                    install_started.elapsed().as_secs_f64()
                );
                let start_started = Instant::now();
                let stop = force_stop_command(&project.application_id)?;
                adb.shell(&stop)
                    .map_err(|e| format!("dev: force-stop falló; se detiene el watch: {e}"))?;
                generation = generation.wrapping_add(1);
                baseline = 0;
                ready_generation = None;
                run_adb(
                    &adb,
                    &adb_setprop_value_args("debug.nui.hot_generation", &generation.to_string()),
                )
                .map_err(|e| format!("no se pudo actualizar generación hot: {e}"))?;
                deploy::launch(&adb, &project)
                    .map_err(|e| format!("dev: launch falló; se detiene el watch: {e}"))?;
                eprintln!(
                    "[nui] Android force-stop + start: {:.2}s",
                    start_started.elapsed().as_secs_f64()
                );
                send_hot_status(
                    &connection,
                    hot_reload::CLEAR_MESSAGE,
                    &session,
                    generation,
                    baseline,
                );
                running = running_sources(&compiled, &project.dir);
                applied = hot_reload::view_irs(&running, &meta.workspace_root);
                assets = SentAssets::default();
                overlay = false;
                log_cycle("rebuild", detected_at, &reason);
                Ok(Answer::Built {
                    compiled,
                    dep_info: dep_info.clone(),
                })
            }
        },
    )?;
    Ok(())
}

/// Lista de dependencias que Cargo deja junto a la biblioteca nativa.
fn android_dep_info(target: &Path, abi: &str, lib: &str, release: bool) -> Option<PathBuf> {
    let triple = match abi {
        "arm64-v8a" => "aarch64-linux-android",
        "armeabi-v7a" => "armv7-linux-androideabi",
        "x86_64" => "x86_64-linux-android",
        "x86" => "i686-linux-android",
        _ => return None,
    };
    let profile = if release { "release" } else { "debug" };
    Some(
        target
            .join(triple)
            .join(profile)
            .join(format!("lib{lib}.d")),
    )
}

fn running_sources(tree: &Tree, project_dir: &Path) -> BTreeMap<PathBuf, String> {
    let project_root = normalize_watch_path(project_dir);
    tree.files
        .keys()
        .filter(|path| path.starts_with(&project_root) && is_rust(path))
        .filter_map(|path| Some((path.clone(), tree.text(path)?.to_owned())))
        .collect()
}

fn is_rust(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("rs"))
}

/// Fuentes `.rs` del proyecto que no se pueden interpretar como texto UTF-8 o
/// que no se pudieron leer.
fn unreadable_sources(tree: &Tree, project_dir: &Path) -> Vec<PathBuf> {
    let project_root = normalize_watch_path(project_dir);
    tree.files
        .keys()
        .filter(|path| tree.text(path).is_none())
        .chain(tree.unreadable.keys())
        .filter(|path| path.starts_with(&project_root) && is_rust(path))
        .cloned()
        .collect()
}

/// Análisis de los editores sensibles de los fuentes que están ahora en disco.
///
/// Relee todo: nunca reutiliza lo que ya observó la vigilancia. `previous` son
/// los fuentes que ejecuta el proceso vivo. Si no se puede leer una carpeta o
/// algo que no sea un `.rs` del proyecto, el resultado abarca todas las vistas:
/// un fallo nunca equivale a «no hay campos sensibles».
fn sensitive_scan_on_disk(
    roots: &[PathBuf],
    target_directory: &Path,
    project_dir: &Path,
    workspace: &Path,
    previous: &BTreeMap<PathBuf, String>,
) -> hot_reload::SensitiveScan {
    let tree = match Reader::new(roots, target_directory, WatchFilter::All).fresh() {
        Ok(tree) => tree,
        Err(error) => {
            return hot_reload::SensitiveScan::total(format!(
                "no se pudieron leer los fuentes del proyecto: {error}"
            ));
        }
    };
    let unreadable = unreadable_sources(&tree, project_dir);
    if let Some((path, error)) = tree
        .unreadable
        .iter()
        .find(|(path, _)| !unreadable.contains(path))
    {
        return hot_reload::SensitiveScan::total(format!(
            "no se pudo leer {}: {error}",
            path.display()
        ));
    }
    hot_reload::sensitive_scan(
        &running_sources(&tree, project_dir),
        previous,
        &unreadable,
        workspace,
    )
}

fn accept_connections(listener: TcpListener, slot: Arc<Mutex<Option<TcpStream>>>) {
    thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(REPLY_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(REPLY_TIMEOUT));
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(stream);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50))
                }
                Err(_) => break,
            }
        }
    });
}

#[derive(Debug, PartialEq, Eq)]
enum HotReadyAttempt {
    Ready(u64),
    Retry(String),
    Failed(String),
}

/// Confirma que el runtime de esta generación ya procesa frames de UI.
/// El ACK se produce desde `on_frame`, no solo al aceptar el socket TCP.
fn probe_hot_ready(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    session: &str,
    generation: u64,
    baseline: u64,
    nonce: u64,
) -> HotReadyAttempt {
    let mut guard = match connection.lock() {
        Ok(guard) => guard,
        Err(_) => return HotReadyAttempt::Failed("lock de transporte envenenado".into()),
    };
    let Some(stream) = guard.as_mut() else {
        return HotReadyAttempt::Retry("sin conexión de la app".into());
    };
    let frame = hot_reload::encode_protocol_message(
        session,
        generation,
        baseline,
        format!("READY {nonce}\n").as_bytes(),
    );
    if let Err(error) = stream.write_all(&frame) {
        *guard = None;
        return HotReadyAttempt::Retry(format!("falló el envío del handshake: {error}"));
    }

    let deadline = Instant::now() + HOT_READY_ATTEMPT_TIMEOUT;
    let mut reader = match stream.try_clone() {
        Ok(stream) => BufReader::new(stream),
        Err(error) => {
            *guard = None;
            return HotReadyAttempt::Retry(format!(
                "no se pudo leer el handshake de la app: {error}"
            ));
        }
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            *guard = None;
            return HotReadyAttempt::Retry("timeout esperando ACK READY".into());
        }
        if let Err(error) = reader.get_ref().set_read_timeout(Some(remaining)) {
            *guard = None;
            return HotReadyAttempt::Retry(format!(
                "no se pudo configurar la espera del handshake: {error}"
            ));
        }
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => {
                *guard = None;
                return HotReadyAttempt::Retry("respuesta vacía durante el arranque".into());
            }
            Err(error) => {
                *guard = None;
                return HotReadyAttempt::Retry(format!(
                    "sin ACK READY durante el arranque: {error}"
                ));
            }
            Ok(_) => {}
        }

        let response = match hot_reload::parse_protocol_reply(&line) {
            Ok(response) => response,
            Err(error) => {
                *guard = None;
                return HotReadyAttempt::Retry(format!(
                    "respuesta sin sobre de protocolo hot v2 durante el arranque: {error}"
                ));
            }
        };
        if response.session != session || response.generation != generation {
            // Puede quedar una respuesta de una conexión anterior en vuelo.
            continue;
        }
        if let Some(reason) = response.payload.strip_prefix("PROTOCOL_ERROR ") {
            *guard = None;
            return HotReadyAttempt::Failed(format!("protocolo hot incompatible: {reason}"));
        }
        if response.payload.starts_with("STALE ") {
            *guard = None;
            return HotReadyAttempt::Retry(format!(
                "la instancia todavía informa identidad anterior: {}",
                response.payload
            ));
        }
        if let Some(reply_nonce) = response.payload.strip_prefix("READY ") {
            match reply_nonce.parse::<u64>() {
                Ok(reply_nonce) if reply_nonce == nonce => {
                    let _ = stream.set_read_timeout(Some(REPLY_TIMEOUT));
                    return HotReadyAttempt::Ready(response.baseline);
                }
                Ok(_) => continue,
                Err(_) => {
                    *guard = None;
                    return HotReadyAttempt::Retry(format!(
                        "ACK READY inválido: {}",
                        response.payload
                    ));
                }
            }
        }
        // Ignora ACKs tardíos de peticiones anteriores; el nonce correlaciona
        // el handshake vigente sin cambiar el sobre v2.
    }
}

fn wait_for_hot_ready_with(
    timeout: Duration,
    mut probe: impl FnMut(u64) -> HotReadyAttempt,
    mut sleep: impl FnMut(Duration),
) -> Result<u64, String> {
    let started = Instant::now();
    let mut nonce = 0_u64;
    let mut delay = HOT_READY_RETRY_INITIAL;
    loop {
        nonce = nonce.wrapping_add(1);
        let reason = match probe(nonce) {
            HotReadyAttempt::Ready(baseline) => return Ok(baseline),
            HotReadyAttempt::Retry(reason) => reason,
            HotReadyAttempt::Failed(reason) => return Err(reason),
        };
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(format!(
                "se agotó el tiempo de espera del handshake hot v2: {}",
                reason
            ));
        }
        let pause = delay.min(remaining);
        sleep(pause);
        delay = delay.saturating_mul(2).min(HOT_READY_RETRY_MAX);
    }
}

fn wait_for_hot_ready(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    session: &str,
    generation: u64,
    baseline: u64,
) -> Result<u64, String> {
    wait_for_hot_ready_with(
        HOT_READY_TIMEOUT,
        |nonce| probe_hot_ready(connection, session, generation, baseline, nonce),
        thread::sleep,
    )
}

#[allow(clippy::too_many_arguments)]
fn ensure_hot_ready(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    running: &BTreeMap<PathBuf, String>,
    applied: &mut hot_reload::AppliedViews,
    workspace: &Path,
    session: &str,
    generation: u64,
    baseline: &mut u64,
    ready_generation: &mut Option<u64>,
) -> Result<(), String> {
    if *ready_generation == Some(generation) {
        return Ok(());
    }
    let app_baseline = wait_for_hot_ready(connection, session, generation, *baseline)?;
    if app_baseline != *baseline {
        synchronize_hot_baseline(
            connection,
            running,
            applied,
            workspace,
            session,
            generation,
            baseline,
            app_baseline,
        )?;
    }
    *ready_generation = Some(generation);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn synchronize_hot_baseline(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    running: &BTreeMap<PathBuf, String>,
    applied: &mut hot_reload::AppliedViews,
    workspace: &Path,
    session: &str,
    generation: u64,
    baseline: &mut u64,
    app_baseline: u64,
) -> Result<(), String> {
    reset_hot_baseline(connection, session, generation, app_baseline)?;
    *baseline = 0;
    let full_views = full_view_messages(running, applied, workspace)?;
    send_hot_messages(
        connection,
        &full_views,
        applied,
        session,
        generation,
        baseline,
    )
    .map_err(|error| {
        format!(
            "no se pudo resincronizar el baseline después del handshake: {}",
            error.into_reason()
        )
    })
}

fn send_hot_messages(
    slot: &Arc<Mutex<Option<TcpStream>>>,
    messages: &[hot_reload::HotMessage],
    applied: &mut hot_reload::AppliedViews,
    session: &str,
    generation: u64,
    baseline: &mut u64,
) -> Result<(), HotSendError> {
    let mut guard = slot
        .lock()
        .map_err(|_| HotSendError::Failed("lock de transporte envenenado".into()))?;
    let Some(stream) = guard.as_mut() else {
        return Err(HotSendError::Failed("sin conexión de la app".into()));
    };
    for message in messages {
        let mut reader = match stream.try_clone() {
            Ok(s) => BufReader::new(s),
            Err(error) => {
                return Err(HotSendError::Failed(format!(
                    "no se pudo leer respuesta de la app: {error}"
                )));
            }
        };
        let frame = match message {
            hot_reload::HotMessage::View { bytes, .. }
            | hot_reload::HotMessage::Asset { bytes, .. } => bytes,
        };
        let frame = hot_reload::encode_protocol_message(session, generation, *baseline, frame);
        if let Err(error) = stream.write_all(&frame) {
            *guard = None;
            return Err(HotSendError::Failed(format!(
                "falló el envío a la app: {error}"
            )));
        }
        // La app decodifica la imagen antes de responder.
        let is_asset = matches!(message, hot_reload::HotMessage::Asset { .. });
        if is_asset {
            let _ = stream.set_read_timeout(Some(ASSET_REPLY_TIMEOUT));
        }
        let mut line = String::new();
        let answered = reader.read_line(&mut line);
        if is_asset {
            let _ = stream.set_read_timeout(Some(REPLY_TIMEOUT));
        }
        if let Err(error) = answered {
            *guard = None;
            return Err(HotSendError::Failed(format!(
                "sin respuesta de la app: {error}"
            )));
        }
        let response = hot_reload::parse_protocol_reply(&line).map_err(HotSendError::Failed)?;
        if response.session != session || response.generation != generation {
            return Err(HotSendError::Failed(format!(
                "respuesta obsoleta de hot reload: sesión/generación esperadas \
                 {session}/{generation}, recibidas {}/{}",
                response.session, response.generation
            )));
        }
        if let Some(reason) = response.payload.strip_prefix("PROTOCOL_ERROR ") {
            return Err(HotSendError::Failed(format!(
                "protocolo hot incompatible: {reason}"
            )));
        }
        if response.payload == "BASELINE" {
            return Err(HotSendError::BaselineMismatch(response.baseline));
        }
        if response.payload.starts_with("STALE ") {
            return Err(HotSendError::Failed(format!(
                "la app descartó un mensaje obsoleto: {}",
                response.payload
            )));
        }
        match message {
            hot_reload::HotMessage::View {
                view_id,
                path,
                ordinal,
                ir,
                ..
            } => match hot_reload::parse_reply(&response.payload) {
                Ok(Reply::Ok {
                    changed,
                    added,
                    removed,
                    reordered,
                    ..
                }) => {
                    let expected = baseline.wrapping_add(1);
                    if response.baseline != expected {
                        return Err(HotSendError::Failed(format!(
                            "baseline de app inesperado: uidectl esperaba {expected}, \
                             recibió {}",
                            response.baseline
                        )));
                    }
                    *baseline = response.baseline;
                    applied.insert(view_id.clone(), ir.clone());
                    println!(
                        "[nui] hot reload: {path} vista #{ordinal} \
                         (cambios={changed} agregados={added} quitados={removed} \
                         reordenados={reordered})"
                    );
                }
                Ok(Reply::Rebuild { reason, .. }) => {
                    if response.baseline != *baseline {
                        return Err(HotSendError::Failed(format!(
                            "baseline cambió durante REBUILD: uidectl {baseline}, \
                             app {}",
                            response.baseline
                        )));
                    }
                    return Err(HotSendError::Rebuild(reason));
                }
                Err(error) => {
                    *guard = None;
                    return Err(HotSendError::Failed(format!(
                        "respuesta inválida de la app: {error}"
                    )));
                }
            },
            hot_reload::HotMessage::Asset { path, sha256, .. } => {
                if response.baseline != *baseline {
                    return Err(HotSendError::Failed(format!(
                        "baseline cambió durante asset: uidectl {baseline}, app {}",
                        response.baseline
                    )));
                }
                match hot_reload::parse_asset_reply(&response.payload) {
                    Ok(hot_reload::AssetReply::Ok {
                        sha256: received_hash,
                        updated,
                    }) if received_hash == *sha256 => {
                        println!(
                            "[nui] hot asset: {path} (imágenes actualizadas={updated}, \
                             sha256={sha256}){}",
                            if updated == 0 {
                                "; no hay ninguna montada, la verán las que se monten"
                            } else {
                                ""
                            }
                        );
                    }
                    Ok(hot_reload::AssetReply::Ok { .. }) => {
                        return Err(HotSendError::Failed(format!(
                            "hash de respuesta incorrecto para el asset {path}"
                        )));
                    }
                    Ok(hot_reload::AssetReply::Rejected(reason)) => {
                        return Err(HotSendError::Rejected(format!(
                            "{path} no se pudo mostrar ({reason}); la app conserva la \
                             imagen anterior"
                        )));
                    }
                    Err(error) => {
                        *guard = None;
                        return Err(HotSendError::Failed(format!(
                            "respuesta de asset inválida: {error}"
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
enum HotSendError {
    BaselineMismatch(u64),
    Rebuild(String),
    /// La app no aceptó un asset: conserva el anterior.
    Rejected(String),
    Failed(String),
}

impl HotSendError {
    fn into_reason(self) -> String {
        match self {
            Self::BaselineMismatch(baseline) => {
                format!("la app informó baseline {baseline}; no se pudo resincronizar")
            }
            Self::Rebuild(reason) | Self::Rejected(reason) | Self::Failed(reason) => reason,
        }
    }
}

fn send_hot_status(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    bytes: &[u8],
    session: &str,
    generation: u64,
    baseline: u64,
) {
    let Ok(mut guard) = connection.lock() else {
        return;
    };
    let Some(stream) = guard.as_mut() else { return };
    let frame = hot_reload::encode_protocol_message(session, generation, baseline, bytes);
    if let Err(error) = stream.write_all(&frame) {
        eprintln!("[nui-hot] error: no se pudo enviar el estado a la app: {error}");
        *guard = None;
    }
}

fn show_hot_error(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    message: &str,
    session: &str,
    generation: u64,
    baseline: u64,
) {
    println!("[nui-hot] error: {message}");
    send_hot_status(
        connection,
        &hot_reload::encode_error_message(message),
        session,
        generation,
        baseline,
    );
}

enum HotCycle {
    Hot(String),
    /// Se mostró un error: la app sigue como estaba hasta la próxima edición.
    Waiting,
    /// Puede ser un guardado a medias: volver a decidir cuando se quede quieto.
    Later,
    Rebuild(String),
}

enum HotReadySendResult {
    Hot,
    Rebuild(String),
    Rejected(String),
    Failed(String),
}

/// Imágenes reemplazadas en caliente desde la última compilación.
///
/// Las recuerda el proceso de la app: si la conexión es otra puede ser un
/// proceso nuevo, que volvió a las compiladas, y se envían de nuevo.
#[derive(Default)]
struct SentAssets {
    peer: Option<SocketAddr>,
    paths: BTreeSet<PathBuf>,
}

fn connected_peer(connection: &Arc<Mutex<Option<TcpStream>>>) -> Option<SocketAddr> {
    connection
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .and_then(|stream| stream.peer_addr().ok())
}

fn send_after_hot_ready(
    generation: u64,
    readiness: Result<(), String>,
    send: impl FnOnce() -> Result<(), HotSendError>,
) -> HotReadySendResult {
    if let Err(error) = readiness {
        return HotReadySendResult::Rebuild(format!(
            "no se pudo confirmar la instancia hot v2 de la generación {generation}: {error}"
        ));
    }
    match send() {
        Ok(()) => HotReadySendResult::Hot,
        Err(HotSendError::Rebuild(reason)) => HotReadySendResult::Rebuild(reason),
        Err(HotSendError::Rejected(reason)) => HotReadySendResult::Rejected(reason),
        Err(error) => HotReadySendResult::Failed(error.into_reason()),
    }
}

fn log_cycle(kind: &str, detected_at: Option<Instant>, reason: &str) {
    if let Some(detected_at) = detected_at {
        eprintln!(
            "[nui] ciclo {kind} {} ms ({})",
            detected_at.elapsed().as_millis(),
            reason.replace(['\r', '\n'], " ")
        );
    }
}

/// Lleva un plan a la app, con el mismo protocolo en ambas plataformas. El ciclo
/// se mide al recibir Reply::Ok o al completar el apply.
///
/// Con `settled` en falso solo se aplica lo que no ofrece dudas: errores y
/// recompilaciones esperan a que el guardado termine.
#[allow(clippy::too_many_arguments)]
fn apply_plan(
    plan: HotPlan,
    settled: bool,
    running: &BTreeMap<PathBuf, String>,
    applied: &mut hot_reload::AppliedViews,
    assets: &mut SentAssets,
    workspace: &Path,
    project_root: &Path,
    connection: &Arc<Mutex<Option<TcpStream>>>,
    session: &str,
    generation: u64,
    baseline: &mut u64,
    ready_generation: &mut Option<u64>,
) -> HotCycle {
    let mut messages = match plan {
        HotPlan::Send(messages) => messages,
        _ if !settled => return HotCycle::Later,
        HotPlan::ShowError {
            path,
            line,
            column,
            message,
        } => {
            let diagnostic = format!("[nui] error en view! {path}:{line}:{column}: {message}");
            show_hot_error(connection, &diagnostic, session, generation, *baseline);
            return HotCycle::Waiting;
        }
        HotPlan::Unreadable(reason) => {
            show_hot_error(connection, &reason, session, generation, *baseline);
            return HotCycle::Waiting;
        }
        HotPlan::Rebuild(reason) => {
            println!("[nui-hot] rebuild: {reason}");
            return HotCycle::Rebuild(reason);
        }
    };
    if messages.is_empty() {
        send_hot_status(
            connection,
            hot_reload::CLEAR_MESSAGE,
            session,
            generation,
            *baseline,
        );
        return HotCycle::Hot("sin cambios de vista".into());
    }

    let sent: Vec<_> = messages
        .iter()
        .filter_map(|message| match message {
            hot_reload::HotMessage::Asset { path, .. } => Some(project_root.join(path)),
            hot_reload::HotMessage::View { .. } => None,
        })
        .collect();
    if !assets.paths.is_empty() && assets.peer != connected_peer(connection) {
        *ready_generation = None;
        messages.extend(
            assets
                .paths
                .iter()
                .filter(|path| !sent.contains(path))
                .filter_map(|path| hot_reload::asset_message(project_root, path).ok()),
        );
    }
    let readiness = ensure_hot_ready(
        connection,
        running,
        applied,
        workspace,
        session,
        generation,
        baseline,
        ready_generation,
    );
    let result = send_after_hot_ready(generation, readiness, || {
        send_hot_messages_with_resync(
            connection, &messages, running, applied, workspace, session, generation, baseline,
        )
    });
    match result {
        HotReadySendResult::Hot => {
            assets.paths.extend(sent);
            assets.peer = connected_peer(connection);
            send_hot_status(
                connection,
                hot_reload::CLEAR_MESSAGE,
                session,
                generation,
                *baseline,
            );
            HotCycle::Hot("handshake hot v2 y Reply::Ok de la app".into())
        }
        _ if !settled => HotCycle::Later,
        HotReadySendResult::Rejected(reason) => {
            show_hot_error(connection, &reason, session, generation, *baseline);
            HotCycle::Waiting
        }
        HotReadySendResult::Rebuild(reason) => {
            println!("[nui-hot] rebuild: {reason}");
            HotCycle::Rebuild(reason)
        }
        HotReadySendResult::Failed(reason) => {
            show_hot_error(connection, &reason, session, generation, *baseline);
            HotCycle::Rebuild(reason)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn send_hot_messages_with_resync(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    messages: &[hot_reload::HotMessage],
    running: &BTreeMap<PathBuf, String>,
    applied: &mut hot_reload::AppliedViews,
    workspace: &Path,
    session: &str,
    generation: u64,
    baseline: &mut u64,
) -> Result<(), HotSendError> {
    match send_hot_messages(connection, messages, applied, session, generation, baseline) {
        Ok(()) => Ok(()),
        Err(
            error
            @ (HotSendError::Failed(_) | HotSendError::Rebuild(_) | HotSendError::Rejected(_)),
        ) => Err(error),
        Err(HotSendError::BaselineMismatch(app_baseline)) => {
            let mut desired = applied.clone();
            for message in messages {
                if let hot_reload::HotMessage::View { view_id, ir, .. } = message {
                    desired.insert(view_id.clone(), ir.clone());
                }
            }
            let full_views =
                full_view_messages(running, &desired, workspace).map_err(HotSendError::Failed)?;
            reset_hot_baseline(connection, session, generation, app_baseline)
                .map_err(HotSendError::Failed)?;
            *baseline = 0;
            send_hot_messages(
                connection,
                &full_views,
                applied,
                session,
                generation,
                baseline,
            )?;
            let assets = messages
                .iter()
                .filter(|message| matches!(message, hot_reload::HotMessage::Asset { .. }))
                .cloned()
                .collect::<Vec<_>>();
            send_hot_messages(connection, &assets, applied, session, generation, baseline)
        }
    }
}

fn reset_hot_baseline(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    session: &str,
    generation: u64,
    app_baseline: u64,
) -> Result<(), String> {
    let mut guard = connection
        .lock()
        .map_err(|_| "lock de transporte envenenado durante resincronización".to_string())?;
    let Some(stream) = guard.as_mut() else {
        return Err("sin conexión de la app durante resincronización".into());
    };
    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|error| format!("no se pudo clonar socket hot: {error}"))?,
    );
    let frame =
        hot_reload::encode_protocol_message(session, generation, app_baseline, b"RESET 0\n");
    if let Err(error) = stream.write_all(&frame) {
        *guard = None;
        return Err(format!("falló el reset de baseline: {error}"));
    }
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|error| format!("sin ACK de reset de baseline: {error}"))?;
    let response = hot_reload::parse_protocol_reply(&line)?;
    if response.session != session || response.generation != generation {
        return Err("ACK de reset pertenece a otra sesión/generación".into());
    }
    if response.payload != "RESET_OK" || response.baseline != 0 {
        return Err(format!(
            "la app rechazó reset de baseline: {} (baseline {})",
            response.payload, response.baseline
        ));
    }
    Ok(())
}

fn full_view_messages(
    running: &BTreeMap<PathBuf, String>,
    desired: &hot_reload::AppliedViews,
    workspace: &Path,
) -> Result<Vec<hot_reload::HotMessage>, String> {
    let mut messages = Vec::with_capacity(desired.len());
    for (source_path, source) in running {
        let relative = source_path
            .strip_prefix(workspace)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| source_path.display().to_string());
        for site in hot_reload::find_views(source)? {
            let id = hot_reload::view_id(&relative, &site);
            let Some(ir) = desired.get(&id) else {
                continue;
            };
            messages.push(hot_reload::HotMessage::View {
                view_id: id.clone(),
                path: relative.clone(),
                source_path: source_path.clone(),
                ordinal: site.ordinal,
                ir: ir.clone(),
                bytes: hot_reload::encode_view_message(&id, ir),
            });
        }
    }
    if messages.len() != desired.len() {
        return Err(format!(
            "baseline contiene {} identidades estructurales ausentes en las fuentes vigentes",
            desired.len() - messages.len()
        ));
    }
    Ok(messages)
}

fn adb_reverse_args(port: u16) -> Vec<String> {
    let forward = format!("tcp:{port}");
    vec!["reverse".into(), forward.clone(), forward]
}

fn adb_reverse_remove_args(port: u16) -> Vec<String> {
    vec!["reverse".into(), "--remove".into(), format!("tcp:{port}")]
}

fn adb_setprop_args(addr: &str) -> Vec<String> {
    // `adb shell` une los argumentos en una línea para el shell remoto: un
    // argumento vacío desaparece y `setprop` falla por falta de valor. El
    // vacío se envía como `''` para que el shell remoto lo reciba.
    let value = if addr.is_empty() {
        "''".to_string()
    } else {
        addr.to_string()
    };
    vec![
        "shell".into(),
        "setprop".into(),
        "debug.nui.hot_addr".into(),
        value,
    ]
}

fn adb_setprop_value_args(name: &str, value: &str) -> Vec<String> {
    vec!["shell".into(), "setprop".into(), name.into(), value.into()]
}

fn new_dev_session() -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{nanos}", std::process::id())
}

struct HotStateGuard(PathBuf);

impl Drop for HotStateGuard {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

/// Pide al runtime guardar antes de reemplazar/reinstalar el proceso.
/// Clientes antiguos ignoran SAVE; la espera queda acotada a un segundo.
///
/// `sensitive` calcula las identidades protegidas según los fuentes en disco:
/// el proceso que guarda todavía ejecuta los anteriores.
fn request_hot_state_save(
    connection: &Arc<Mutex<Option<TcpStream>>>,
    session: &str,
    generation: u64,
    baseline: u64,
    state_file: Option<&Path>,
    sensitive: impl FnOnce() -> hot_reload::SensitiveScan,
) {
    let scan = sensitive();
    report_unverified_scan(&scan);
    let stream = connection
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .and_then(|stream| stream.try_clone().ok());
    let Some(mut stream) = stream else {
        discard_unverified_snapshot(&scan, state_file);
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let save = hot_reload::encode_save_message(&scan);
    let frame = hot_reload::encode_protocol_message(session, generation, baseline, &save);
    if stream.write_all(&frame).is_err() {
        discard_unverified_snapshot(&scan, state_file);
        return;
    }
    let mut response = String::new();
    let _ = BufReader::new(stream).read_line(&mut response);
    let failure = match hot_reload::parse_protocol_reply(&response) {
        Ok(reply)
            if reply.session == session
                && reply.generation == generation
                && reply.baseline == baseline
                && reply.payload.starts_with("SAVED ") =>
        {
            None
        }
        Ok(reply) if reply.payload.starts_with("PROTOCOL_ERROR ") => {
            Some(format!("protocolo hot incompatible: {}", reply.payload))
        }
        Ok(reply) => Some(format!(
            "ACK SAVE inesperado (sesión/generación/baseline {}/{}/{}, payload {})",
            reply.session, reply.generation, reply.baseline, reply.payload
        )),
        Err(error) => Some(format!("respuesta ausente o sin sobre hot v2: {error}")),
    };
    if let Some(failure) = failure {
        eprintln!(
            "[nui] snapshot de estado hot no confirmado antes del rebuild; \
             se continúa igualmente ({failure})"
        );
        discard_unverified_snapshot(&scan, state_file);
    }
}

/// Explica qué estado se excluye del snapshot cuando los fuentes no permiten
/// decidir qué campos son sensibles. No incluye valores ni cuerpos de archivo.
fn report_unverified_scan(scan: &hot_reload::SensitiveScan) {
    if scan.is_complete() {
        return;
    }
    eprintln!(
        "[nui] no se pudo verificar qué campos son sensibles; el estado de esas vistas \
         no se guarda por seguridad hasta que los fuentes compilen:"
    );
    for reason in scan.reasons.iter().take(5) {
        eprintln!("[nui]   - {reason}");
    }
    if scan.reasons.len() > 5 {
        eprintln!("[nui]   - y {} motivos más", scan.reasons.len() - 5);
    }
}

/// Si no hubo un SAVE confirmado y el análisis quedó incompleto, el snapshot
/// que ya está en disco puede contener un valor recién declarado sensible: se
/// descarta entero. En Android el archivo vive en el dispositivo y no se toca.
fn discard_unverified_snapshot(scan: &hot_reload::SensitiveScan, state_file: Option<&Path>) {
    if scan.is_complete() {
        return;
    }
    let Some(path) = state_file else { return };
    match fs::remove_file(path) {
        Ok(()) => eprintln!(
            "[nui] se descartó el snapshot de estado anterior: no se pudo confirmar \
             su exclusión de campos sensibles"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("[nui] no se pudo descartar el snapshot anterior: {error}"),
    }
}

fn sanitized_serial(serial: &str) -> String {
    let sanitized: String = serial
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "device".to_string()
    } else {
        sanitized
    }
}

fn reverse_state_path(project_dir: &Path, serial: &str) -> PathBuf {
    project_dir
        .join("target")
        .join("nui")
        .join(format!("hot_reverse-{}", sanitized_serial(serial)))
}

fn parse_reverse_port(state: &str) -> Option<u16> {
    let port = state.trim().parse::<u16>().ok()?;
    (port != 0).then_some(port)
}

fn run_adb(adb: &Adb, args: &[String]) -> Result<(), String> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let output = adb.cmd(&args);
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

struct ReverseGuard<'a> {
    adb: &'a Adb,
    port: u16,
    state_path: &'a Path,
}

impl Drop for ReverseGuard<'_> {
    fn drop(&mut self) {
        let _ = run_adb(self.adb, &adb_reverse_remove_args(self.port));
        let _ = fs::remove_file(self.state_path);
    }
}

struct HotAddrGuard<'a> {
    adb: &'a Adb,
}

impl Drop for HotAddrGuard<'_> {
    fn drop(&mut self) {
        let _ = run_adb(self.adb, &adb_setprop_args(""));
        let _ = run_adb(
            self.adb,
            &adb_setprop_value_args("debug.nui.hot_trace", "0"),
        );
    }
}

/// Compila el binario desktop con `cargo build` (sin `cargo run`) y devuelve
/// la ruta del ejecutable propio a lanzar.
fn build_mac(
    project: &project::CrateProject,
    bin: &str,
    target_directory: &Path,
    release: bool,
) -> Result<PathBuf, String> {
    println!(
        "▶ nui dev: cargo build --manifest-path {} -p {} --bin {}{}",
        project.cargo_manifest.display(),
        project.package,
        bin,
        if release { " --release" } else { "" }
    );

    let mut command = Command::new("cargo");
    command
        .arg("build")
        .arg("--manifest-path")
        .arg(&project.cargo_manifest)
        .arg("-p")
        .arg(&project.package)
        .arg("--bin")
        .arg(bin)
        .current_dir(&project.dir);
    if release {
        command.arg("--release");
    }

    let output = command
        .output()
        .map_err(|e| format!("no se pudo ejecutar cargo build: {e}"))?;
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        let combined = hot_reload::cargo_output(
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        );
        return Err(hot_reload::relevant_cargo_errors(&combined));
    }

    let profile = if release { "release" } else { "debug" };
    let executable = target_directory
        .join(profile)
        .join(format!("{bin}{}", std::env::consts::EXE_SUFFIX));
    if !executable.is_file() {
        return Err(format!(
            "cargo build terminó pero no se encontró el ejecutable '{}'",
            executable.display()
        ));
    }

    // Lanzar desde Contents/MacOS/<bin> hace que el Dock muestre el icono.
    // Si el bundle falla, se conserva el lanzamiento directo anterior.
    if cfg!(windows) {
        return Ok(executable);
    }
    match crate::desktop::bundle_macos(project, &executable, profile) {
        Ok(app) => {
            println!("▶ app macOS: {}", app.display());
            Ok(app.join("Contents/MacOS").join(bin))
        }
        Err(error) => {
            eprintln!(
                "dev: no se pudo armar el bundle .app; se ejecuta el binario \
                 directo: {error}"
            );
            Ok(executable)
        }
    }
}

/// Hijo exacto del binario desktop; Drop lo mata y reapea si sigue vivo.
#[derive(Default)]
struct ChildGuard {
    child: Option<Child>,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl ChildGuard {
    fn restart_hot(
        &mut self,
        executable: &Path,
        cwd: &Path,
        addr: &str,
        session: &str,
        generation: u64,
        state_file: &Path,
    ) -> Result<(), String> {
        self.stop();
        let child = Command::new(executable)
            .current_dir(cwd)
            .env("NUI_HOT_RELOAD_ADDR", addr)
            .env("NUI_DEV_SESSION", session)
            .env("NUI_DEV_GENERATION", generation.to_string())
            .env("NUI_HOT_STATE_FILE", state_file)
            .spawn()
            .map_err(|e| format!("no se pudo ejecutar '{}': {e}", executable.display()))?;
        #[cfg(windows)]
        {
            self.job = crate::win::job(&child)
                .map_err(|err| eprintln!("Job Object: {err}"))
                .ok();
        }
        self.child = Some(child);
        Ok(())
    }

    /// Reapea un hijo que terminó solo; no toca procesos ajenos.
    fn try_reap(&mut self) {
        let status = match self.child.as_mut() {
            Some(child) => child.try_wait(),
            None => return,
        };
        match status {
            Ok(Some(status)) => {
                self.child = None;
                if !status.success() {
                    eprintln!(
                        "dev: la app terminó ({status:?}); esperando cambios \
                         para reiniciar."
                    );
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("dev: no se pudo consultar la app: {e}"),
        }
    }

    /// Mata y reapea SOLO el hijo exacto propio.
    fn stop(&mut self) {
        #[cfg(windows)]
        drop(self.job.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Directorios a vigilar: proyecto + dependencias `path`.
fn watch_roots(
    project_dir: &Path,
    path_dependencies: &[PathBuf],
    watch_deps: bool,
) -> Vec<PathBuf> {
    let mut roots = vec![project_dir.to_path_buf()];
    if !watch_deps {
        return roots;
    }
    for dependency in path_dependencies {
        if !roots
            .iter()
            .any(|root| root.as_path() == dependency.as_path())
        {
            roots.push(dependency.clone());
        }
    }
    roots
}

/// Comando `am force-stop` con el applicationId citado para el shell Android.
pub(crate) fn force_stop_command(application_id: &str) -> Result<String, String> {
    if application_id.is_empty() {
        return Err("applicationId vacío; no se puede hacer force-stop.".to_string());
    }
    if application_id.chars().any(|ch| ch.is_control()) {
        return Err(
            "applicationId con caracteres de control; no se puede hacer \
             force-stop."
                .to_string(),
        );
    }
    Ok(format!(
        "am force-stop {}",
        shell_single_quote(application_id)
    ))
}

/// Cita para el shell POSIX del dispositivo.
fn shell_single_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
#[path = "dev/apply_tests.rs"]
mod apply_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adb::Adb;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::watch::{
        FileStamp, Snapshot, changes, debounce_ready, enters_android, is_android_generated_dir,
        is_android_input_file, is_skipped_dir_name,
    };

    fn tree(files: &Snapshot) -> Tree {
        Tree {
            files: files.clone(),
            ..Tree::default()
        }
    }

    fn running_sources(files: &Snapshot, project_dir: &Path) -> BTreeMap<PathBuf, String> {
        super::running_sources(&tree(files), project_dir)
    }

    fn snapshot(roots: &[PathBuf], target_directory: &Path) -> Result<Snapshot, String> {
        snapshot_filtered(roots, target_directory, WatchFilter::All)
    }

    fn snapshot_filtered(
        roots: &[PathBuf],
        target_directory: &Path,
        filter: WatchFilter,
    ) -> Result<Snapshot, String> {
        Reader::new(roots, target_directory, filter)
            .fresh()
            .map(|tree| tree.files)
    }

    fn changed_file_paths(before: &Snapshot, after: &Snapshot) -> Vec<PathBuf> {
        changes(&tree(before), &tree(after), false)
            .into_iter()
            .collect()
    }

    fn snapshot_changed(before: &Snapshot, after: &Snapshot) -> bool {
        !changed_file_paths(before, after).is_empty()
    }

    fn pending_after_build(before: &Snapshot, after: &Snapshot) -> bool {
        snapshot_changed(before, after)
    }

    #[allow(clippy::too_many_arguments)]
    fn try_hot_reload(
        changed: &[PathBuf],
        running: &BTreeMap<PathBuf, String>,
        applied: &mut hot_reload::AppliedViews,
        workspace: &Path,
        project_root: &Path,
        connection: &Arc<Mutex<Option<TcpStream>>>,
        session: &str,
        generation: u64,
        baseline: &mut u64,
        ready_generation: &mut Option<u64>,
    ) -> HotCycle {
        let files =
            tree(&snapshot(&[project_root.to_path_buf()], &project_root.join("target")).unwrap());
        let plan = hot_reload::plan_observed(
            changed,
            &files,
            Running {
                sources: running,
                applied,
                linked: None,
                workspace,
                project_root,
            },
        );
        apply_plan(
            plan,
            true,
            running,
            applied,
            &mut SentAssets::default(),
            workspace,
            project_root,
            connection,
            session,
            generation,
            baseline,
            ready_generation,
        )
    }

    #[test]
    fn save_precede_rebuild_and_timeout_is_limited_to_one_second() {
        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("bind TCP local: {error}"),
        };
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut line = String::new();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "NUI 2 test 1 0\n");
            line.clear();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "SAVE\n");
            socket
                .write_all(hot_reload::encode_protocol_reply("test", 1, 0, "SAVED 2").as_bytes())
                .unwrap();
        });
        let slot = Arc::new(Mutex::new(Some(TcpStream::connect(addr).unwrap())));
        request_hot_state_save(
            &slot,
            "test",
            1,
            0,
            None,
            hot_reload::SensitiveScan::default,
        );
        server.join().unwrap();

        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("bind TCP local: {error}"),
        };
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (_socket, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(1200));
        });
        let slot = Arc::new(Mutex::new(Some(TcpStream::connect(addr).unwrap())));
        let start = Instant::now();
        request_hot_state_save(
            &slot,
            "test",
            1,
            0,
            None,
            hot_reload::SensitiveScan::default,
        );
        assert!(start.elapsed() < Duration::from_millis(1150));
        server.join().unwrap();
    }

    fn broken_scan() -> hot_reload::SensitiveScan {
        let mut scan = hot_reload::SensitiveScan::default();
        scan.unresolved.push("src/ui.rs:".to_owned());
        scan.reasons
            .push("src/ui.rs: el archivo Rust no se pudo interpretar".to_owned());
        scan
    }

    /// P058: un análisis fallido viaja como alcance explícito, nunca como `SAVE`.
    #[test]
    fn p058_save_con_analisis_fallido_envia_el_alcance() {
        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("bind TCP local: {error}"),
        };
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            let mut command = String::new();
            reader.read_line(&mut command).unwrap();
            let len: usize = command
                .trim()
                .strip_prefix("SAVE ")
                .unwrap()
                .parse()
                .unwrap();
            let mut payload = vec![0; len];
            std::io::Read::read_exact(&mut reader, &mut payload).unwrap();
            socket
                .write_all(hot_reload::encode_protocol_reply("test", 1, 0, "SAVED 1").as_bytes())
                .unwrap();
            String::from_utf8(payload).unwrap()
        });
        let state = std::env::temp_dir().join(format!("p058-estado-{}", std::process::id()));
        fs::write(&state, "contenido anterior").unwrap();
        let slot = Arc::new(Mutex::new(Some(TcpStream::connect(addr).unwrap())));
        request_hot_state_save(&slot, "test", 1, 0, Some(&state), broken_scan);
        assert_eq!(server.join().unwrap(), "*src/ui.rs:");
        assert!(
            state.exists(),
            "con SAVED confirmado el runtime ya limpió el archivo"
        );
        let _ = fs::remove_file(&state);
    }

    /// P058: sin SAVE confirmado y con el análisis incompleto, el snapshot
    /// anterior no puede quedar en disco.
    #[test]
    fn p058_sin_confirmacion_y_analisis_incompleto_descarta_el_snapshot() {
        let state = std::env::temp_dir().join(format!("p058-descarte-{}", std::process::id()));
        // Sin conexión.
        fs::write(&state, "valor anterior").unwrap();
        let slot = Arc::new(Mutex::new(None));
        request_hot_state_save(&slot, "test", 1, 0, Some(&state), broken_scan);
        assert!(!state.exists());
        // Con análisis completo el archivo no se toca.
        fs::write(&state, "valor anterior").unwrap();
        request_hot_state_save(
            &slot,
            "test",
            1,
            0,
            Some(&state),
            hot_reload::SensitiveScan::default,
        );
        assert!(state.exists());
        // Conexión que no responde.
        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                let _ = fs::remove_file(&state);
                return;
            }
            Err(error) => panic!("bind TCP local: {error}"),
        };
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (_socket, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(1300));
        });
        let slot = Arc::new(Mutex::new(Some(TcpStream::connect(addr).unwrap())));
        request_hot_state_save(&slot, "test", 1, 0, Some(&state), broken_scan);
        assert!(!state.exists());
        server.join().unwrap();
        let _ = fs::remove_file(&state);
    }

    #[test]
    fn p058_el_analisis_de_disco_falla_cerrado() {
        let missing = std::env::temp_dir().join("p058-no-existe-xyz");
        let scan = sensitive_scan_on_disk(
            &[missing.clone()],
            &missing.join("target"),
            &missing,
            &missing,
            &BTreeMap::new(),
        );
        assert_eq!(scan.unresolved, [""]);
        assert_ne!(hot_reload::encode_save_message(&scan), b"SAVE\n");
        // Un archivo que no es UTF-8 deja sin verificar a ese archivo.
        let dir = std::env::temp_dir().join(format!("p058-bin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/ui.rs"), [0xff, 0xfe, 0x00]).unwrap();
        fs::write(dir.join("src/ok.rs"), "fn x() {}").unwrap();
        let scan = sensitive_scan_on_disk(
            std::slice::from_ref(&dir),
            &dir.join("target"),
            &dir,
            &dir,
            &BTreeMap::new(),
        );
        assert_eq!(scan.unresolved.len(), 1);
        assert!(
            scan.unresolved[0].ends_with("src/ui.rs:"),
            "{:?}",
            scan.unresolved
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn carrera_de_arranque_reintenta_sin_conexion_y_respuesta_vacia_hasta_aplicar_hot() {
        let mut attempts = Vec::new();
        let readiness = wait_for_hot_ready_with(
            Duration::from_secs(1),
            |nonce| {
                attempts.push(nonce);
                match nonce {
                    1 => HotReadyAttempt::Retry("sin conexión tras relanzar".into()),
                    2 => HotReadyAttempt::Retry("respuesta vacía durante el arranque".into()),
                    _ => HotReadyAttempt::Ready(0),
                }
            },
            |_| {},
        );
        assert_eq!(readiness, Ok(0));
        assert_eq!(attempts, [1, 2, 3]);

        let mut applied = false;
        let cycle = send_after_hot_ready(2, readiness.map(|_| ()), || {
            applied = true;
            Ok(())
        });
        assert!(matches!(cycle, HotReadySendResult::Hot));
        assert!(applied, "el diff solo se envía después del handshake READY");
    }

    #[test]
    fn handshake_tcp_reintenta_cierre_y_sobre_vacio_tras_reinicio() {
        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("bind TCP local: {error}"),
        };
        let addr = listener.local_addr().unwrap();
        let app = thread::spawn(move || {
            for nonce in 1..=3 {
                let mut socket = TcpStream::connect(addr).expect("conectar cliente hot simulado");
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                let (envelope, command, _) = read_test_hot_request(&mut reader);
                assert_eq!(envelope, "NUI 2 test 3 0");
                assert_eq!(command, format!("READY {nonce}"));
                match nonce {
                    1 => {}
                    2 => socket.write_all(b"\n").unwrap(),
                    _ => socket
                        .write_all(
                            hot_reload::encode_protocol_reply(
                                "test",
                                3,
                                0,
                                &format!("READY {nonce}"),
                            )
                            .as_bytes(),
                        )
                        .unwrap(),
                }
            }
        });

        let slot = Arc::new(Mutex::new(None));
        for nonce in 1..=3 {
            let (stream, _) = listener.accept().expect("aceptar cliente hot simulado");
            *slot.lock().unwrap() = Some(stream);
            let attempt = probe_hot_ready(&slot, "test", 3, 0, nonce);
            match nonce {
                1 => assert!(matches!(
                    attempt,
                    HotReadyAttempt::Retry(ref reason) if reason.contains("respuesta vacía")
                )),
                2 => assert!(matches!(
                    attempt,
                    HotReadyAttempt::Retry(ref reason) if reason.contains("sin sobre")
                )),
                _ => assert_eq!(attempt, HotReadyAttempt::Ready(0)),
            }
        }
        app.join().unwrap();

        let cycle = send_after_hot_ready(3, Ok(()), || Ok(()));
        assert!(matches!(cycle, HotReadySendResult::Hot));
    }

    #[test]
    fn rebuild_conecta_tarde_y_aplica_el_diff_pendiente_como_hot() {
        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("bind TCP local: {error}"),
        };
        let addr = listener.local_addr().unwrap();
        let connection = Arc::new(Mutex::new(None));
        accept_connections(listener, Arc::clone(&connection));

        let app = thread::spawn(move || {
            for attempt in 0..3 {
                let mut socket = TcpStream::connect(addr).expect("conectar app simulada");
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                let (envelope, command, _) = read_test_hot_request(&mut reader);
                assert!(envelope.starts_with("NUI 2 test 1 "));
                let nonce = command
                    .strip_prefix("READY ")
                    .expect("el watcher debe esperar readiness")
                    .parse::<u64>()
                    .unwrap();
                match attempt {
                    0 => {}
                    1 => socket.write_all(b"\n").unwrap(),
                    _ => {
                        socket
                            .write_all(
                                hot_reload::encode_protocol_reply(
                                    "test",
                                    1,
                                    0,
                                    &format!("READY {nonce}"),
                                )
                                .as_bytes(),
                            )
                            .unwrap();
                        let (envelope, command, view_id) = read_test_hot_request(&mut reader);
                        assert_eq!(envelope, "NUI 2 test 1 0");
                        assert!(command.starts_with("VIEW "));
                        let view_id = view_id.expect("VIEW incluye identidad");
                        socket
                            .write_all(
                                hot_reload::encode_protocol_reply(
                                    "test",
                                    1,
                                    1,
                                    &format!("OK {view_id} 1 0 0 0"),
                                )
                                .as_bytes(),
                            )
                            .unwrap();
                        let (envelope, command, _) = read_test_hot_request(&mut reader);
                        assert_eq!(envelope, "NUI 2 test 1 1");
                        assert_eq!(command, "CLEAR");
                    }
                }
            }
        });

        let temp = TempTree::new("hot-ready-race");
        let root = temp.path.clone();
        let source_path = temp.write(
            "src/main.rs",
            r#"fn ui() { ui::view!(Column { key: "root", padding: 2 }) }"#,
        );
        let source_path = normalize_watch_path(&source_path);
        let compiled = r#"fn ui() { ui::view!(Column { key: "root", padding: 1 }) }"#;
        let running = BTreeMap::from([(source_path.clone(), compiled.to_owned())]);
        let mut applied = hot_reload::view_irs(&running, &root);
        let mut baseline = 0;
        let mut ready_generation = None;

        let cycle = try_hot_reload(
            std::slice::from_ref(&source_path),
            &running,
            &mut applied,
            &root,
            &root,
            &connection,
            "test",
            1,
            &mut baseline,
            &mut ready_generation,
        );
        assert!(matches!(cycle, HotCycle::Hot(_)));
        assert_eq!(baseline, 1);
        assert_eq!(ready_generation, Some(1));
        app.join().unwrap();
    }

    #[test]
    fn agotamiento_de_readiness_es_rebuild_explicito_y_no_envia_el_diff() {
        let readiness = wait_for_hot_ready_with(
            Duration::ZERO,
            |_| HotReadyAttempt::Retry("respuesta vacía durante el arranque".into()),
            |_| {},
        );
        let mut applied = false;
        let cycle = send_after_hot_ready(4, readiness.map(|_| ()), || {
            applied = true;
            Ok(())
        });
        let HotReadySendResult::Rebuild(reason) = cycle else {
            panic!("el timeout de readiness debe producir rebuild");
        };
        assert!(reason.contains("generación 4"));
        assert!(reason.contains("agotó el tiempo"));
        assert!(reason.contains("respuesta vacía"));
        assert!(!applied, "no se envía el diff sin handshake");
    }

    #[test]
    fn dev_session_is_nonempty_and_distinct() {
        let first = new_dev_session();
        thread::sleep(Duration::from_nanos(1));
        let second = new_dev_session();
        assert!(!first.is_empty());
        assert_ne!(first, second);
    }

    #[test]
    fn protocolo_tcp_simulado_ok_y_rebuild() {
        for (payload, baseline_after, expected) in [
            ("OK src/a.rs:1:1 2 1 0 0", 1, true),
            ("REBUILD src/a.rs:1:1 incompatibilidad", 0, false),
        ] {
            let listener = match TcpListener::bind(("127.0.0.1", 0)) {
                Ok(listener) => listener,
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
                Err(error) => panic!("bind TCP local: {error}"),
            };
            let addr = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                assert_eq!(header, "NUI 2 test 1 0\n");
                header.clear();
                reader.read_line(&mut header).unwrap();
                assert!(header.starts_with("VIEW src/a.rs:1:1 "));
                let len: usize = header.split_whitespace().nth(2).unwrap().parse().unwrap();
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                socket
                    .write_all(
                        hot_reload::encode_protocol_reply("test", 1, baseline_after, payload)
                            .as_bytes(),
                    )
                    .unwrap();
            });
            let stream = TcpStream::connect(addr).unwrap();
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let slot = Arc::new(Mutex::new(Some(stream)));
            let message = hot_reload::HotMessage::View {
                view_id: "src/a.rs:1:1".into(),
                path: "src/a.rs".into(),
                source_path: PathBuf::from("/tmp/src/a.rs"),
                ordinal: 0,
                ir: "ir".into(),
                bytes: hot_reload::encode_view_message("src/a.rs:1:1", "ir"),
            };
            let mut applied = BTreeMap::new();
            let mut baseline = 0;
            assert_eq!(
                send_hot_messages(&slot, &[message], &mut applied, "test", 1, &mut baseline)
                    .is_ok(),
                expected
            );
            assert_eq!(applied.contains_key("src/a.rs:1:1"), expected);
            assert_eq!(baseline, baseline_after);
            server.join().unwrap();
        }
    }

    #[test]
    fn baseline_distinto_dispara_reset_y_reenvio_de_toda_la_ir() {
        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("bind TCP local: {error}"),
        };
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());

            let (envelope, command, id) = read_test_hot_request(&mut reader);
            let id = id.expect("VIEW inicial incluye ID");
            assert_eq!(envelope, "NUI 2 test 1 0");
            assert!(command.starts_with("VIEW "));
            socket
                .write_all(hot_reload::encode_protocol_reply("test", 1, 4, "BASELINE").as_bytes())
                .unwrap();

            let (envelope, command, _) = read_test_hot_request(&mut reader);
            assert_eq!(envelope, "NUI 2 test 1 4");
            assert_eq!(command, "RESET 0");
            socket
                .write_all(hot_reload::encode_protocol_reply("test", 1, 0, "RESET_OK").as_bytes())
                .unwrap();

            let (envelope, command, resent_id) = read_test_hot_request(&mut reader);
            assert_eq!(envelope, "NUI 2 test 1 0");
            assert!(command.starts_with("VIEW "));
            assert_eq!(resent_id.as_deref(), Some(id.as_str()));
            socket
                .write_all(
                    hot_reload::encode_protocol_reply("test", 1, 1, &format!("OK {id} 1 0 0 0"))
                        .as_bytes(),
                )
                .unwrap();
        });

        let workspace = PathBuf::from("/tmp/nui-resync-test");
        let source_path = workspace.join("src/main.rs");
        let before = r#"fn ui() { ui::view!(Column { key: "root", padding: 1 }) }"#;
        let after = before.replace("padding: 1", "padding: 2");
        let running = BTreeMap::from([(source_path.clone(), before.to_owned())]);
        let mut applied = hot_reload::view_irs(&running, &workspace);
        let HotPlan::Send(messages) =
            hot_reload::plan_changes(&[(source_path.clone(), after)], &running, &workspace)
        else {
            panic!("la edición de prop debe producir una trama hot");
        };
        let slot = Arc::new(Mutex::new(Some(TcpStream::connect(addr).unwrap())));
        slot.lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut baseline = 0;
        send_hot_messages_with_resync(
            &slot,
            &messages,
            &running,
            &mut applied,
            &workspace,
            "test",
            1,
            &mut baseline,
        )
        .unwrap();
        assert_eq!(baseline, 1);
        assert_eq!(applied.len(), 1);
        server.join().unwrap();
    }

    fn read_test_hot_request(
        reader: &mut BufReader<TcpStream>,
    ) -> (String, String, Option<String>) {
        let mut envelope = String::new();
        reader.read_line(&mut envelope).unwrap();
        let mut command = String::new();
        reader.read_line(&mut command).unwrap();
        let mut id = None;
        if command.starts_with("VIEW ") {
            let fields = command.split_whitespace().collect::<Vec<_>>();
            id = fields.get(1).map(|field| (*field).to_owned());
            let len = fields[2].parse::<usize>().unwrap();
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
        }
        (
            envelope.trim_end().to_owned(),
            command.trim_end().to_owned(),
            id,
        )
    }

    /// Árbol temporal propio por test; Drop limpia solo esta ruta única.
    struct TempTree {
        path: PathBuf,
    }

    impl TempTree {
        fn new(label: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("nui-dev-{label}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("crear árbol temporal");
            Self { path }
        }

        fn write(&self, relative: &str, contents: &str) -> PathBuf {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("crear padre temporal");
            }
            std::fs::write(&path, contents).expect("escribir archivo temporal");
            path
        }
    }

    #[cfg(unix)]
    fn fake_adb(temp: &TempTree, fail_push: bool, fail_pm: bool) -> (Adb, PathBuf) {
        use std::os::unix::fs::PermissionsExt;

        let log = temp.path.join("adb-args.log");
        let script = format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             if [ \"$1\" = \"-s\" ]; then shift 2; fi\n\
             if [ \"$1\" = \"push\" ]; then\n\
               {}\n\
               echo '1 file pushed'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = \"shell\" ]; then\n\
               case \"$2\" in\n\
                 \"pm install -r '/data/local/tmp/nui-dev-debug.apk'\")\n\
                   {}\n\
                   echo 'Success'\n\
                   exit 0;;\n\
                 \"rm -f '/data/local/tmp/nui-dev-debug.apk'\") exit 0;;\n\
               esac\n\
             fi\n\
             if [ \"$1\" = \"install\" ]; then exit 0; fi\n\
             exit 2\n",
            shell_single_quote(&log.display().to_string()),
            if fail_push {
                "echo 'push failed' >&2; exit 1"
            } else {
                ":"
            },
            if fail_pm {
                "echo 'Failure [test]' >&2; exit 1"
            } else {
                ":"
            }
        );
        let path = temp.write("fake-adb", &script);
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        (Adb::with_serial(path, "wireless-serial"), log)
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn stamp(seconds: u64) -> FileStamp {
        FileStamp {
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(seconds),
            len: seconds,
            content_hash: seconds,
            contents: Arc::from([]),
        }
    }

    #[test]
    fn filtros_excluyen_artefactos_y_build_android() {
        for name in ["target", ".git", ".gradle", "jniLibs"] {
            assert!(
                is_skipped_dir_name(OsStr::new(name), false),
                "debe excluir {name}"
            );
        }
        assert!(!is_skipped_dir_name(OsStr::new("build"), false));
        assert!(is_skipped_dir_name(OsStr::new("build"), true));
        for name in ["target", ".gradle", ".cxx", "build", "jniLibs"] {
            assert!(
                is_android_generated_dir(OsStr::new(name)),
                "Android debe excluir {name}"
            );
        }
        assert!(!is_skipped_dir_name(OsStr::new("src"), true));
        assert!(enters_android(OsStr::new("android"), false));
        assert!(!enters_android(OsStr::new("src"), false));
        assert!(enters_android(OsStr::new("src"), true));
    }

    #[test]
    fn watch_android_filtra_artefactos_y_solo_incluye_inputs_reales() {
        let temp = TempTree::new("android-watch-filter");
        let root = temp.path.clone();
        let target_directory = temp.path.join("out");
        let manifest = temp.write("Cargo.toml", "[package]\nname='app'\n");
        let rust = temp.write("src/ui.rs", "fn ui() {}\n");
        let asset = temp.write("assets/icon.png", "asset");
        let before = snapshot_filtered(
            std::slice::from_ref(&root),
            &target_directory,
            WatchFilter::AndroidInputs,
        )
        .expect("snapshot antes del build");
        for path in [
            "android/app/src/main/jniLibs/arm64-v8a/libapp.so",
            "android/app/build/generated/source.rs",
            "android/.gradle/cache/source.rs",
            "android/app/.cxx/debug/source.rs",
            "target/nui/icons/generated.png",
            "android/local.properties",
            "Cargo.lock",
        ] {
            temp.write(path, "generated");
        }

        let after = snapshot_filtered(&[root], &target_directory, WatchFilter::AndroidInputs)
            .expect("snapshot Android filtrado");
        assert!(after.contains_key(&normalize_watch_path(&manifest)));
        assert!(after.contains_key(&normalize_watch_path(&rust)));
        assert!(after.contains_key(&normalize_watch_path(&asset)));
        assert_eq!(after.len(), 3, "no deben entrar artefactos del pipeline");
        assert!(
            !pending_after_build(&before, &after),
            "los artefactos del build no deben encolar otro ciclo"
        );
    }

    #[test]
    fn filtro_android_reconoce_solo_fuentes_y_assets() {
        assert!(is_android_input_file(Path::new("/p/src/ui.rs")));
        assert!(is_android_input_file(Path::new("/p/Cargo.toml")));
        assert!(is_android_input_file(Path::new("/p/assets/icon.png")));
        assert!(!is_android_input_file(Path::new("/p/Cargo.lock")));
        assert!(!is_android_input_file(Path::new(
            "/p/android/local.properties"
        )));
    }

    #[test]
    fn snapshot_detecta_altas_bajas_y_cambios() {
        let mut before = Snapshot::new();
        before.insert(PathBuf::from("/p/src/main.rs"), stamp(1));
        let same = before.clone();
        assert!(!snapshot_changed(&before, &same));

        let mut changed = before.clone();
        changed.insert(PathBuf::from("/p/src/lib.rs"), stamp(2));
        assert!(snapshot_changed(&before, &changed));

        let mut modified = before.clone();
        modified.insert(PathBuf::from("/p/src/main.rs"), stamp(3));
        assert!(snapshot_changed(&before, &modified));
    }

    #[test]
    fn baseline_del_build_usa_snapshot_inicial_y_encola_edicion_concurrente() {
        let temp = TempTree::new("compiled-source-snapshot");
        let root = temp.path.clone();
        let target_directory = root.join("target");
        let source_path = temp.write("src/ui.rs", "fn view() { let color = \"old\"; }\n");
        let source_path = normalize_watch_path(&source_path);

        for filter in [WatchFilter::All, WatchFilter::AndroidInputs] {
            temp.write("src/ui.rs", "fn view() { let color = \"compiled\"; }\n");
            let compiled_snapshot =
                snapshot_filtered(std::slice::from_ref(&root), &target_directory, filter)
                    .expect("snapshot tomado al iniciar build");
            let running = running_sources(&compiled_snapshot, &root);
            assert!(running[&source_path].contains("\"compiled\""));

            temp.write(
                "src/ui.rs",
                "fn view() { let color = \"edited-during-build\"; }\n",
            );
            let current_snapshot =
                snapshot_filtered(std::slice::from_ref(&root), &target_directory, filter)
                    .expect("snapshot posterior al build");
            assert!(
                pending_after_build(&compiled_snapshot, &current_snapshot),
                "la edición concurrente debe programar otro ciclo"
            );
            let changed = changed_file_paths(&compiled_snapshot, &current_snapshot);
            assert_eq!(changed.as_slice(), std::slice::from_ref(&source_path));
            assert!(
                running_sources(&compiled_snapshot, &root)[&source_path].contains("\"compiled\""),
                "el baseline del binario debe seguir siendo el contenido al iniciar build"
            );
        }
    }

    #[test]
    fn watcher_detecta_guardado_rapido_de_mismo_tamano_por_hash() {
        let temp = TempTree::new("watch-same-size");
        let path = temp.write("src/main.rs", "let x = 1;\n");
        let before = snapshot(std::slice::from_ref(&temp.path), &temp.path.join("target"))
            .expect("snapshot inicial");
        std::fs::write(&path, "let y = 2;\n").expect("guardar contenido del mismo tamaño");
        let after = snapshot(std::slice::from_ref(&temp.path), &temp.path.join("target"))
            .expect("snapshot posterior");
        let before_stamp = before.get(&normalize_watch_path(&path)).unwrap();
        let after_stamp = after.get(&normalize_watch_path(&path)).unwrap();
        assert_eq!(before_stamp.len, after_stamp.len);
        assert_ne!(before_stamp.content_hash, after_stamp.content_hash);
        assert!(snapshot_changed(&before, &after));
        assert_eq!(
            changed_file_paths(&before, &after),
            [normalize_watch_path(&path)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn watcher_coalesce_cambios_durante_build_en_un_solo_ciclo_siguiente() {
        let temp = TempTree::new("watch-burst-during-build");
        let root = temp.path.clone();
        let first = temp.write("src/a.rs", "fn a() {}\n");
        let second = temp.write("src/b.rs", "fn b() {}\n");
        let target = temp.path.join("target");
        INTERRUPTED.store(false, Ordering::Relaxed);
        let mut builds = 0;
        let mut observed = Vec::new();
        watch(&[root], &target, |step| match step {
            WatchStep::Poll => Ok(()),
            WatchStep::Build { changed, .. } => {
                builds += 1;
                if builds == 1 {
                    std::fs::write(&first, "fn a() { let x = 1; }\n").unwrap();
                    std::fs::write(&first, "fn a() { let x = 2; }\n").unwrap();
                    std::fs::write(&second, "fn b() { let y = 3; }\n").unwrap();
                } else {
                    observed = changed;
                    INTERRUPTED.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
        })
        .unwrap();
        INTERRUPTED.store(false, Ordering::Relaxed);
        assert_eq!(builds, 2, "la ráfaga debe producir solo un ciclo pendiente");
        assert_eq!(
            observed.into_iter().collect::<BTreeSet<_>>(),
            BTreeSet::from([normalize_watch_path(&first), normalize_watch_path(&second)])
        );
    }

    #[test]
    fn pending_after_build_encola_solo_si_cambio() {
        let mut before = Snapshot::new();
        before.insert(PathBuf::from("/p/src/main.rs"), stamp(1));
        assert!(!pending_after_build(&before, &before));

        let mut after = before.clone();
        after.insert(PathBuf::from("/p/src/lib.rs"), stamp(2));
        assert!(pending_after_build(&before, &after));
    }

    #[test]
    fn snapshot_excluye_target_directory_custom_out() {
        let temp = TempTree::new("target-out");
        let root = temp.path.join("proyecto");
        let main = temp.write("proyecto/src/main.rs", "fn main() {}");
        let cargo = temp.write("proyecto/Cargo.toml", "[package]\nname=\"x\"\n");
        let generated = temp.write("proyecto/out/generated.rs", "artefacto");
        let out = root.join("out");

        let snap = snapshot(&[root], &out).expect("snapshot");

        assert!(
            snap.contains_key(&normalize_watch_path(&main)),
            "debe vigilar src/main.rs"
        );
        assert!(
            snap.contains_key(&normalize_watch_path(&cargo)),
            "debe vigilar Cargo.toml"
        );
        assert!(
            !snap.contains_key(&normalize_watch_path(&generated)),
            "debe podar target_directory custom 'out'"
        );
    }

    #[test]
    fn snapshot_root_llamado_target_conserva_sus_archivos() {
        let temp = TempTree::new("root-target");
        let root = temp.path.join("target");
        let main = temp.write("target/src/main.rs", "fn main() {}");
        let child_target = temp.write("target/target/ignored.rs", "artefacto");
        let target_directory = root.join("target");

        let snap = snapshot(&[root], &target_directory).expect("snapshot");

        assert!(
            snap.contains_key(&normalize_watch_path(&main)),
            "el root vigilado no debe excluirse por llamarse target"
        );
        assert!(
            !snap.contains_key(&normalize_watch_path(&child_target)),
            "el target_directory hijo sí se excluye"
        );
    }

    #[test]
    fn debounce_usa_el_tiempo_inyectado() {
        assert!(!debounce_ready(
            Duration::from_millis(499),
            Duration::from_millis(500)
        ));
        assert!(debounce_ready(
            Duration::from_millis(500),
            Duration::from_millis(500)
        ));
        assert!(debounce_ready(
            Duration::from_millis(900),
            Duration::from_millis(500)
        ));
    }

    #[test]
    fn watch_roots_agrega_deps_y_deduplica() {
        let project = PathBuf::from("/proyecto");
        let engine = PathBuf::from("/lib/engine");
        let roots = watch_roots(
            &project,
            &[engine.clone(), project.clone(), engine.clone()],
            true,
        );
        assert_eq!(roots, vec![project, engine]);
    }

    #[test]
    fn watch_roots_solo_app_salvo_opt_in() {
        let project = PathBuf::from("/proyecto");
        let dep = PathBuf::from("/motor/ui-view");
        assert_eq!(
            watch_roots(&project, std::slice::from_ref(&dep), false),
            vec![project.clone()]
        );
        assert_eq!(
            watch_roots(&project, std::slice::from_ref(&dep), true),
            vec![project, dep]
        );
    }

    #[test]
    fn hot_reload_hash_compara_igual_y_distinto() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let expected = u64::from_str_radix(env!("NUI_COMPILED_UI_HASH"), 16).unwrap();
        let actual = source_hash(&root.join("ui-view/src"))
            ^ source_hash(&root.join("ui-macros/src")).rotate_left(1);
        assert_eq!(actual, expected);
        assert_ne!(
            source_hash(&root.join("ui-view/src")),
            source_hash(&root.join("ui-macros/src"))
        );
    }

    #[test]
    fn version_de_ui_view_compara_igual_y_distinto() {
        assert!(version_requirement_matches("^0.1.0", "0.1.0"));
        assert!(!version_requirement_matches("^0.2.0", "0.1.0"));
    }

    #[test]
    fn fast_path_acepta_solo_rust_del_proyecto() {
        let root = Path::new("/app");
        assert!(rust_only_change(&[root.join("src/main.rs")], root));
        assert!(!rust_only_change(&[root.join("Cargo.toml")], root));
        assert!(!rust_only_change(
            &[Path::new("/engine/src/lib.rs").to_path_buf()],
            root
        ));
        assert!(!rust_only_change(&[], root));
    }

    #[test]
    fn fast_path_construye_argumentos_de_alineado_y_firma_debug() {
        let input = Path::new("/tmp/in.apk");
        let output = Path::new("/tmp/out.apk");
        assert_eq!(
            zipalign_args(0, 16384, input, output),
            vec!["-P", "16", "-f", "4", "/tmp/in.apk", "/tmp/out.apk"]
        );
        assert_eq!(
            zipalign_args(0, 4096, input, output),
            vec!["-p", "-f", "4", "/tmp/in.apk", "/tmp/out.apk"]
        );
        assert_eq!(
            zipalign_args(8, 1, input, output),
            vec!["-f", "4", "/tmp/in.apk", "/tmp/out.apk"]
        );
        assert_eq!(
            zip_update_args(0, input, "lib/arm64-v8a/libapp.so").unwrap(),
            vec!["-q", "-u", "-0", "/tmp/in.apk", "lib/arm64-v8a/libapp.so"]
        );
        assert_eq!(
            zip_update_args(8, input, "lib/arm64-v8a/libapp.so").unwrap(),
            vec![
                "-q",
                "-u",
                "-Z",
                "deflate",
                "/tmp/in.apk",
                "lib/arm64-v8a/libapp.so"
            ]
        );
        assert!(zip_update_args(12, input, "lib.so").is_err());
        assert_eq!(zip_entry_alignment(16384), 16384);
        assert_eq!(zip_entry_alignment(4096), 4096);
        assert_eq!(zip_entry_alignment(4097), 1);
        assert_eq!(
            apksigner_args(
                Path::new("/home/test/.android/debug.keystore"),
                input,
                output
            ),
            vec![
                "sign",
                "--ks",
                "/home/test/.android/debug.keystore",
                "--ks-key-alias",
                "androiddebugkey",
                "--ks-pass",
                "pass:android",
                "--key-pass",
                "pass:android",
                "--out",
                "/tmp/out.apk",
                "/tmp/in.apk",
            ]
        );
    }

    #[test]
    fn zipalign_detecta_page_alignment_sin_confundirlo_con_el_flag_legacy() {
        assert!(zipalign_help_supports_page_alignment(
            "Usage: zipalign [-f] [-P <pagesize_kb>] 4 input.apk output.apk"
        ));
        assert!(!zipalign_help_supports_page_alignment(
            "Usage: zipalign [-f] [-p] 4 input.apk output.apk"
        ));
    }

    #[test]
    fn zipalign_decide_por_soporte_y_page_size_del_dispositivo() {
        for (supports_page_alignment, page_size, expected) in [
            (
                true,
                Some(4096),
                ZipalignStrategy::PreserveNativePageAlignment,
            ),
            (
                true,
                Some(16384),
                ZipalignStrategy::PreserveNativePageAlignment,
            ),
            (true, None, ZipalignStrategy::PreserveNativePageAlignment),
            (false, Some(4096), ZipalignStrategy::AlignFourKiB),
            (false, Some(16384), ZipalignStrategy::FallbackToGradle),
            (false, Some(8192), ZipalignStrategy::FallbackToGradle),
            (false, None, ZipalignStrategy::FallbackToGradle),
        ] {
            assert_eq!(
                zipalign_strategy(supports_page_alignment, page_size),
                expected,
                "supports_page_alignment={supports_page_alignment}, page_size={page_size:?}"
            );
        }
    }

    #[test]
    fn page_size_cachea_resultados_y_fallos_por_serial() {
        let mut cache = BTreeMap::new();
        let mut queries = 0;
        assert_eq!(
            page_size_for_serial("wifi", &mut cache, || {
                queries += 1;
                Some(4096)
            }),
            Some(4096)
        );
        assert_eq!(
            page_size_for_serial("wifi", &mut cache, || {
                queries += 1;
                Some(16384)
            }),
            Some(4096)
        );
        assert_eq!(
            page_size_for_serial("emulator", &mut cache, || {
                queries += 1;
                None
            }),
            None
        );
        assert_eq!(
            page_size_for_serial("emulator", &mut cache, || {
                queries += 1;
                Some(4096)
            }),
            None
        );
        assert_eq!(queries, 2);
    }

    #[test]
    fn build_tools_selecciona_version_mayor_numerica_y_estable() {
        assert!(
            build_tools_version_key(Path::new("/sdk/build-tools/35.0.0"))
                > build_tools_version_key(Path::new("/sdk/build-tools/34.0.0"))
        );
        assert!(
            build_tools_version_key(Path::new("/sdk/build-tools/10.0.0"))
                > build_tools_version_key(Path::new("/sdk/build-tools/9.0.0"))
        );
        assert!(
            build_tools_version_key(Path::new("/sdk/build-tools/35.0.0"))
                > build_tools_version_key(Path::new("/sdk/build-tools/35.0.0-rc1"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn fast_debug_install_pushea_apk_y_mide_instalacion_por_separado() {
        let temp = TempTree::new("debug-install-ok");
        let apk = temp.write("app signed.apk", "apk");
        let (adb, log) = fake_adb(&temp, false, false);

        install_debug_apk(&adb, &apk).unwrap();

        let commands = fs::read_to_string(log).unwrap();
        assert!(commands.contains(&format!(
            "-s wireless-serial push {} {}",
            apk.display(),
            FAST_DEBUG_APK_REMOTE
        )));
        assert!(commands.contains("shell pm install -r '/data/local/tmp/nui-dev-debug.apk'"));
        assert!(commands.contains("shell rm -f '/data/local/tmp/nui-dev-debug.apk'"));
        assert!(
            !commands
                .lines()
                .any(|line| line.starts_with("-s wireless-serial install -r "))
        );
    }

    #[cfg(unix)]
    #[test]
    fn fast_debug_install_fallback_a_adb_install_si_falla_push_o_pm() {
        for (label, fail_push, fail_pm) in [("push", true, false), ("pm", false, true)] {
            let temp = TempTree::new(&format!("debug-install-{label}-fallback"));
            let apk = temp.write("app.apk", "apk");
            let (adb, log) = fake_adb(&temp, fail_push, fail_pm);

            install_debug_apk(&adb, &apk).unwrap();

            let commands = fs::read_to_string(log).unwrap();
            assert!(commands.contains(&format!(
                "-s wireless-serial push {} {}",
                apk.display(),
                FAST_DEBUG_APK_REMOTE
            )));
            assert!(commands.lines().any(|line| {
                line.starts_with("-s wireless-serial install -r ")
                    && line.ends_with(apk.to_string_lossy().as_ref())
            }));
            if fail_pm {
                assert!(
                    commands.contains("shell pm install -r '/data/local/tmp/nui-dev-debug.apk'")
                );
            } else {
                assert!(!commands.contains("pm install"));
            }
        }
    }

    #[test]
    fn force_stop_cita_application_id() {
        assert_eq!(
            force_stop_command("com.example.app").expect("válido"),
            "am force-stop 'com.example.app'"
        );
        assert_eq!(
            force_stop_command("com.exa'mple").expect("válido"),
            "am force-stop 'com.exa'\\''mple'"
        );
        assert!(force_stop_command("").is_err());
        assert!(force_stop_command("com.evil\nid").is_err());
    }

    #[test]
    fn argumentos_adb_hot_reload_conservan_serial_seleccionado() {
        let reverse = adb_reverse_args(43123);
        let adb = Adb::with_serial(PathBuf::from("adb"), "serial._tcp");
        assert_eq!(
            adb.command_args(&reverse.iter().map(String::as_str).collect::<Vec<_>>()),
            ["-s", "serial._tcp", "reverse", "tcp:43123", "tcp:43123"]
        );
        assert_eq!(
            adb_setprop_args("127.0.0.1:43123"),
            ["shell", "setprop", "debug.nui.hot_addr", "127.0.0.1:43123"]
        );
        assert_eq!(
            adb.command_args(
                &adb_setprop_args("")
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
            ),
            [
                "-s",
                "serial._tcp",
                "shell",
                "setprop",
                "debug.nui.hot_addr",
                "''"
            ]
        );
        assert_eq!(
            adb_setprop_value_args("debug.nui.hot_trace", "1"),
            ["shell", "setprop", "debug.nui.hot_trace", "1"]
        );
        assert_eq!(
            adb_reverse_remove_args(43123),
            ["reverse", "--remove", "tcp:43123"]
        );
    }

    #[test]
    fn serial_para_estado_reverse_se_sanea_sin_perder_caracteres_seguros() {
        assert_eq!(sanitized_serial("emulator-5554"), "emulator-5554");
        assert_eq!(sanitized_serial("studio._adb/tcp:9"), "studio__adb_tcp_9");
        assert_eq!(sanitized_serial(""), "device");
    }

    #[test]
    fn puerto_reverse_parsea_solo_u16_no_cero() {
        assert_eq!(parse_reverse_port("43123\n"), Some(43123));
        assert_eq!(parse_reverse_port("0"), None);
        assert_eq!(parse_reverse_port("-1"), None);
        assert_eq!(parse_reverse_port("65536"), None);
        assert_eq!(parse_reverse_port("basura"), None);
    }
}
