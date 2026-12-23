//! Sondas R03.4 — persistencia: hilo de guardado, coalescencia, errores,
//! IO real, corrupción, escritura atómica y vida del handle.
//!
//! Caracterización del comportamiento ACTUAL (sin fixes). Todas las sondas
//! están `#[ignore]` y usan SOLO API pública de `engine::state` /
//! `engine::fs_atomic`.
//!
//! ALMACENAMIENTO: cada sonda que toca disco crea un directorio ÚNICO bajo
//! `std::env::temp_dir()` (pid + nanos) con un guard que restaura permisos y
//! borra el árbol. Nunca se usa `storage_dir()` ni `$HOME`.
//!
//! Limitaciones:
//! * `persistence::MemBackend` y `storage::storage_dir_under` son privados de
//!   la crate `engine`; acá se replica un backend de memoria mínimo.
//! * No hay inyección de fallo intermedio dentro de `write_atomic`; el fallo
//!   observable se simula con un directorio sin permiso de escritura (antes
//!   del rename).

use std::collections::hash_map::DefaultHasher;
use std::ffi::OsStr;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use engine::error::PersistError;
use engine::fs_atomic::{read_file, write_atomic};
use engine::state::persistence::{ErrorHook, FallibleCodec, persist_fallible};
use engine::state::{PersistCodec, StateRuntime, Store, persist};

/// Estado de prueba: texto plano (el formato del codec es la identidad).
#[derive(Clone, PartialEq, Debug)]
struct Texto(String);

/// Backend de memoria: último valor, número de saves y orden de valores.
struct MemBackend {
    slot: Arc<Mutex<Option<String>>>,
    saves: Arc<AtomicUsize>,
    order: Arc<Mutex<Vec<String>>>,
}

impl MemBackend {
    fn empty() -> Self {
        Self {
            slot: Arc::new(Mutex::new(None)),
            saves: Arc::new(AtomicUsize::new(0)),
            order: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn codec(&self) -> PersistCodec<Texto> {
        let load_slot = Arc::clone(&self.slot);
        let save_slot = Arc::clone(&self.slot);
        let saves = Arc::clone(&self.saves);
        let order = Arc::clone(&self.order);
        PersistCodec {
            load: Box::new(move || load_slot.lock().unwrap().clone().map(Texto)),
            save: Box::new(move |value: &Texto| {
                saves.fetch_add(1, Ordering::SeqCst);
                order.lock().unwrap().push(value.0.clone());
                *save_slot.lock().unwrap() = Some(value.0.clone());
            }),
        }
    }

    fn save_count(&self) -> usize {
        self.saves.load(Ordering::SeqCst)
    }

    fn save_order(&self) -> Vec<String> {
        self.order.lock().unwrap().clone()
    }
}

/// Hook de error que acumula los `Display` de cada fallo.
fn record_errors() -> (ErrorHook, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let hook: ErrorHook = Arc::new(move |error: &PersistError| {
        sink.lock().unwrap().push(error.to_string());
    });
    (hook, seen)
}

/// Directorio temporal único bajo `temp_dir()` con limpieza garantizada.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "ui_rust_r03_persistence_{tag}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("crear directorio temporal de la sonda");
        Self(dir)
    }

    fn entry(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    #[cfg(unix)]
    fn set_mode(&self, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&self.0, fs::Permissions::from_mode(mode))
            .expect("chmod del directorio temporal de la sonda");
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Temporales hermanos `<nombre>.tmp.*` que quedaron cerca de `path`.
fn tmp_leftovers(path: &Path) -> Vec<PathBuf> {
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let Some(name) = path.file_name() else {
        return Vec::new();
    };
    let prefix = format!("{}.tmp.", name.to_string_lossy());
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|candidate| {
            candidate
                .file_name()
                .is_some_and(|file_name| file_name.to_string_lossy().starts_with(&prefix))
        })
        .collect()
}

/// Hash estable dentro del proceso para comparar el archivo antes/después.
fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Variable de entorno que identifica al subproceso que ejecuta un escenario
/// aislado (la suscripción retenida en el registro global no debe contaminar
/// las demás sondas).
const HIJO_ENV: &str = "R03_PERSIST_HIJO";

/// `true` si este proceso es el hijo del escenario pedido.
fn es_hijo(escenario: &str) -> bool {
    std::env::var_os(HIJO_ENV).as_deref() == Some(OsStr::new(escenario))
}

/// Imprime y fuerza el flush de stdout: la marca del hijo debe ser visible
/// aunque el proceso muera después por el watchdog.
fn anunciar(linea: &str) {
    println!("{linea}");
    let _ = std::io::stdout().flush();
}

/// Ejecuta el hijo con watchdog de `limite`. Devuelve
/// `(colgado, exito, stdout)`; al vencer mata el proceso y `colgado = true`.
fn ejecutar_con_watchdog(nombre: &str, escenario: &str, limite: Duration) -> (bool, bool, String) {
    let exe = std::env::current_exe().expect("current_exe del binario de test");
    let mut child = Command::new(exe)
        .args([
            "--exact",
            nombre,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HIJO_ENV, escenario)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn del hijo R03 P7");

    let mut stdout = child.stdout.take().expect("stdout pipeado");
    let lector = thread::spawn(move || {
        let mut salida = String::new();
        let _ = stdout.read_to_string(&mut salida);
        salida
    });

    let comienzo = Instant::now();
    let mut colgado = false;
    let mut exito = false;
    loop {
        match child.try_wait().expect("try_wait del hijo R03 P7") {
            Some(estado) => {
                exito = estado.success();
                break;
            }
            None => {
                if comienzo.elapsed() >= limite {
                    let _ = child.kill();
                    let _ = child.wait();
                    colgado = true;
                    break;
                }
                // Único uso permitido del sleep: timeout del watchdog.
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    let salida = lector.join().unwrap_or_default();
    (colgado, exito, salida)
}

/// Extrae el valor de un campo `clave=valor` (sin espacios) de la salida.
fn extraer_campo<'a>(salida: &'a str, clave: &str) -> Option<&'a str> {
    let inicio = salida.find(clave)? + clave.len();
    let resto = &salida[inicio..];
    let fin = resto.find(char::is_whitespace).unwrap_or(resto.len());
    Some(&resto[..fin])
}

/// Comprueba que el `chmod 0o555` realmente impide crear archivos. Bajo
/// root/ACL puede no impedirlo; en ese caso las sondas P4/P6 se omiten sin
/// aseverar. El archivo de prueba se borra si la escritura sí se permitió.
#[cfg(unix)]
fn escritura_denegada(dir: &Path) -> bool {
    let prueba = dir.join(".r03_probe_escritura");
    match fs::write(&prueba, b"probe") {
        Ok(()) => {
            let _ = fs::remove_file(&prueba);
            false
        }
        Err(_) => true,
    }
}

/// P1 — el `save` corre en el hilo que drena (no en otro worker): con `save`
/// bloqueado, `drain` no retorna; con `save` lento (50 ms), `drain` tarda ese
/// coste.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_p1_drain_runs_save_inline() {
    let runtime = StateRuntime::new();
    let store = Store::new(Texto(String::from("inicial")));
    let saved = Arc::new(Mutex::new(None::<String>));

    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let saved_save = Arc::clone(&saved);
    let release_save = Arc::clone(&release_rx);

    let codec = PersistCodec::<Texto> {
        load: Box::new(|| None),
        save: Box::new(move |value: &Texto| {
            *saved_save.lock().unwrap() = Some(value.0.clone());
            let _ = started_tx.send(());
            let _ = release_save.lock().unwrap().recv();
        }),
    };
    let mut handle = persist(&store, codec);

    assert!(store.dispatch(|state| state.0 = String::from("bloqueado")));
    let drain_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_in = Arc::clone(&drain_done);
    let drain_thread = thread::spawn(move || {
        let applied = runtime.drain();
        done_in.store(true, Ordering::SeqCst);
        applied
    });

    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el save debe empezar dentro del drain");
    assert!(
        !drain_done.load(Ordering::SeqCst),
        "el drain NO puede retornar mientras el save está bloqueado"
    );
    assert!(
        !drain_thread.is_finished(),
        "el hilo que drena sigue bloqueado dentro de save"
    );

    let _ = release_tx.send(());
    let applied = drain_thread.join().expect("el hilo de drain no paniquea");
    assert!(applied, "el drain entregó la notificación");
    assert!(drain_done.load(Ordering::SeqCst));
    assert_eq!(saved.lock().unwrap().as_deref(), Some("bloqueado"));
    let _ = handle.detach();

    // Coste simulado: save de 50 ms → el drain (mismo hilo) dura al menos eso.
    let runtime_lento = StateRuntime::new();
    let store_lento = Store::new(Texto(String::from("inicial")));
    let saved_lento = Arc::new(Mutex::new(None::<String>));
    let saved_lento_save = Arc::clone(&saved_lento);
    let codec_lento = PersistCodec::<Texto> {
        load: Box::new(|| None),
        save: Box::new(move |value: &Texto| {
            thread::sleep(Duration::from_millis(50));
            *saved_lento_save.lock().unwrap() = Some(value.0.clone());
        }),
    };
    let mut handle_lento = persist(&store_lento, codec_lento);
    assert!(store_lento.dispatch(|state| state.0 = String::from("lento")));
    let inicio = Instant::now();
    let applied_lento = runtime_lento.drain();
    let elapsed = inicio.elapsed();
    assert!(applied_lento);
    assert!(
        elapsed >= Duration::from_millis(40),
        "el drain incluye el coste del save (medido: {elapsed:?})"
    );
    assert_eq!(saved_lento.lock().unwrap().as_deref(), Some("lento"));
    let _ = handle_lento.detach();

    println!(
        "R03-SONDA P1 drain_retorna_con_save_bloqueado=false \
         saved_bloqueado=bloqueado drain_ms_save_lento={} save_en_hilo_drain=true",
        elapsed.as_millis()
    );
}

/// P2 — coalescencia: 100 cambios antes de drenar producen UN save (último
/// valor); 100 cambios con drain intercalado producen 100 saves en orden.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_p2_burst_and_interleaved() {
    let runtime = StateRuntime::new();

    let store_rafaga = Store::new(Texto(String::from("inicial")));
    let backend_rafaga = MemBackend::empty();
    let mut handle_rafaga = persist(&store_rafaga, backend_rafaga.codec());
    for index in 0..100 {
        assert!(store_rafaga.dispatch(|state| state.0 = format!("v{index}")));
    }
    assert!(
        runtime.drain(),
        "la ráfaga deja una notificación consolidada"
    );
    let saves_rafaga = backend_rafaga.save_count();
    let orden_rafaga = backend_rafaga.save_order();
    assert_eq!(
        saves_rafaga, 1,
        "sin debounce externo: coalescencia del hub"
    );
    assert_eq!(orden_rafaga.len(), 1);
    assert_eq!(orden_rafaga[0].as_str(), "v99", "gana el último valor");
    let _ = handle_rafaga.detach();

    let store_intercalado = Store::new(Texto(String::from("inicial")));
    let backend_intercalado = MemBackend::empty();
    let mut handle_intercalado = persist(&store_intercalado, backend_intercalado.codec());
    for index in 0..100 {
        assert!(store_intercalado.dispatch(|state| state.0 = format!("w{index}")));
        assert!(runtime.drain(), "cada cambio con su drain");
    }
    let saves_intercalado = backend_intercalado.save_count();
    let orden_intercalado = backend_intercalado.save_order();
    assert_eq!(saves_intercalado, 100);
    assert_eq!(orden_intercalado.len(), 100);
    for (index, value) in orden_intercalado.iter().enumerate() {
        assert_eq!(value, &format!("w{index}"), "orden de saves");
    }
    let _ = handle_intercalado.detach();

    println!(
        "R03-SONDA P2 saves_rafaga={saves_rafaga} ultimo_rafaga={} \
         saves_intercalado={saves_intercalado} ultimo_intercalado={}",
        orden_rafaga[0], orden_intercalado[99]
    );
}

/// P3 — `save` falla: el hook se invoca, el auto-guardado sigue activo y el
/// error NO vuelve por `dispatch` (solo por el hook).
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_p3_fallible_save_error() {
    let runtime = StateRuntime::new();
    let store = Store::new(Texto(String::from("inicial")));
    let (hook, errors) = record_errors();
    let slot = Arc::new(Mutex::new(None::<String>));
    let attempts = Arc::new(AtomicUsize::new(0));
    let failures_left = Arc::new(AtomicUsize::new(1));

    let save_slot = Arc::clone(&slot);
    let save_attempts = Arc::clone(&attempts);
    let save_failures = Arc::clone(&failures_left);
    let codec = FallibleCodec::<Texto> {
        load: Box::new(|| Ok(None)),
        save: Box::new(move |value: &Texto| {
            save_attempts.fetch_add(1, Ordering::SeqCst);
            if save_failures.load(Ordering::SeqCst) > 0 {
                save_failures.fetch_sub(1, Ordering::SeqCst);
                return Err(PersistError::from(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "sin permisos",
                ))
                .with_path("estado.json"));
            }
            *save_slot.lock().unwrap() = Some(value.0.clone());
            Ok(())
        }),
    };
    let mut handle = persist_fallible(&store, codec, Some(hook));

    assert!(store.dispatch(|state| state.0 = String::from("boom")));
    assert!(runtime.drain());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(*slot.lock().unwrap(), None, "el save fallido no escribe");
    assert_eq!(errors.lock().unwrap().len(), 1, "el hook reporta el fallo");

    assert!(store.dispatch(|state| state.0 = String::from("ok")));
    assert!(runtime.drain());
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        slot.lock().unwrap().as_deref(),
        Some("ok"),
        "el auto-guardado sigue tras el fallo"
    );
    assert_eq!(errors.lock().unwrap().len(), 1);
    let _ = handle.detach();

    println!(
        "R03-SONDA P3 hook=true autoguardado_sigue=true error_al_llamador=no(hook) \
         error={:?}",
        errors.lock().unwrap().first()
    );
}

/// P4 — permiso denegado con IO real: chmod 0o555 en un directorio temporal
/// hace fallar el save; el hook lo reporta y no se publica archivo.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
#[cfg(unix)]
fn r03_p4_permission_denied_real_io() {
    let guard = TempDirGuard::new("permiso");
    let file = guard.entry("estado.txt");
    let load_file = file.clone();
    let save_file = file.clone();
    guard.set_mode(0o555);
    if !escritura_denegada(guard.path()) {
        // root/ACL: el chmod no impide escribir. Se omite la sonda sin
        // aseverar nada sobre el fallo de E/S.
        println!("R03-SONDA P4 omitido=permisos_no_aplican permiso_denegado=false");
        return;
    }

    let store = Store::new(Texto(String::from("inicial")));
    let (hook, errors) = record_errors();
    let codec = FallibleCodec::<Texto> {
        load: Box::new(move || match read_file(&load_file) {
            Ok(bytes) => String::from_utf8(bytes)
                .map(|text| Some(Texto(text)))
                .map_err(|error| PersistError::corrupt(error.to_string())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(PersistError::from(error)),
        }),
        save: Box::new(move |value: &Texto| {
            write_atomic(&save_file, value.0.as_bytes()).map_err(PersistError::from)
        }),
    };
    let mut handle = persist_fallible(&store, codec, Some(hook));

    assert!(store.dispatch(|state| state.0 = String::from("sin-permiso")));
    assert!(StateRuntime::new().drain());
    let captured = errors.lock().unwrap().clone();
    assert_eq!(
        captured.len(),
        1,
        "un fallo de E/S real reportado: {captured:?}"
    );
    assert!(
        captured[0].contains("Permission denied")
            || captured[0].contains("permiso")
            || captured[0].contains("E/S"),
        "el reporte describe el fallo: {}",
        captured[0]
    );
    assert!(!file.exists(), "el save fallido no publica el archivo");
    assert_eq!(
        store.get().0,
        "sin-permiso",
        "el estado en memoria se conserva"
    );
    let _ = handle.detach();

    println!(
        "R03-SONDA P4 permiso_denegado=true hook=true archivo_creado=false \
         estado_memoria=sin-permiso"
    );
}

/// P5 — archivo corrupto: se conserva el estado inicial, el archivo queda
/// intacto (mismo hash) y el hook recibe el error de carga.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_p5_corrupt_file_preserved() {
    let guard = TempDirGuard::new("corrupto");
    let file = guard.entry("estado.bin");
    let corrupt_bytes = vec![0xff_u8, 0xfe, 0x00, 0x80];
    fs::write(&file, &corrupt_bytes).expect("sembrar archivo corrupto");
    let before = hash_bytes(&fs::read(&file).expect("leer semilla"));

    let store = Store::new(Texto(String::from("inicial")));
    let (hook, errors) = record_errors();
    let load_file = file.clone();
    let codec = FallibleCodec::<Texto> {
        load: Box::new(move || {
            let bytes = read_file(&load_file).map_err(PersistError::from)?;
            let text = String::from_utf8(bytes).map_err(|error| {
                PersistError::corrupt(error.to_string()).with_path("estado.bin")
            })?;
            Ok(Some(Texto(text)))
        }),
        save: Box::new(|_: &Texto| Ok(())),
    };
    let mut handle = persist_fallible(&store, codec, Some(hook));
    let _ = StateRuntime::new().drain();

    assert_eq!(store.get().0, "inicial", "el estado inicial se conserva");
    let after_bytes = fs::read(&file).expect("el archivo sigue existiendo");
    assert_eq!(
        after_bytes, corrupt_bytes,
        "el archivo corrupto queda intacto"
    );
    assert_eq!(hash_bytes(&after_bytes), before, "mismo hash antes/después");
    assert_eq!(
        errors.lock().unwrap().len(),
        1,
        "el hook de carga se invoca"
    );
    let _ = handle.detach();

    println!(
        "R03-SONDA P5 estado_inicial_conservado=true archivo_intacto=true \
         hash_igual=true hook=true"
    );
}

/// P6 — escritura atómica: tras escribir no quedan temporales; un fallo antes
/// del rename (directorio sin escritura) conserva el último dato válido.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
#[cfg(unix)]
fn r03_p6_atomic_write_keeps_last_valid() {
    let guard = TempDirGuard::new("atomico");
    let file = guard.entry("estado.txt");

    write_atomic(&file, b"viejo").expect("primera escritura atómica");
    assert!(
        tmp_leftovers(&file).is_empty(),
        "sin temporales tras escribir"
    );
    write_atomic(&file, b"nuevo").expect("reemplazo atómico");
    assert_eq!(
        read_file(&file).expect("leer el archivo publicado"),
        b"nuevo".to_vec()
    );
    assert!(
        tmp_leftovers(&file).is_empty(),
        "sin temporales tras el reemplazo"
    );

    guard.set_mode(0o555);
    if !escritura_denegada(guard.path()) {
        // root/ACL: el chmod no impide escribir. Los chequeos de escritura
        // atómica previos siguen válidos; el fallo de permisos se omite.
        println!(
            "R03-SONDA P6 fallo_intermedio_inyectable=false temporales=0 \
             ultimo_valido=nuevo omitido=permisos_no_aplican"
        );
        return;
    }
    let error = write_atomic(&file, b"fallo")
        .expect_err("con el directorio sin escritura el tmp no se puede crear");
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(
        read_file(&file).expect("el destino sigue legible"),
        b"nuevo".to_vec(),
        "el último dato válido se conserva"
    );
    assert!(tmp_leftovers(&file).is_empty(), "el tmp no llegó a crearse");

    println!(
        "R03-SONDA P6 fallo_intermedio_inyectable=false temporales=0 \
         ultimo_valido=nuevo error={:?}",
        error.kind()
    );
}

/// P7 — la suscripción de auto-guardado vive en el registro global
/// (`ACTIVE_SUBSCRIPTIONS`), no en el handle: soltar el handle SIN `detach`
/// NO detiene el autoguardado. El escenario corre en un SUBPROCESO para que
/// la entrada retenida en el registro global no contamine otras sondas; el
/// padre hace de watchdog (5 s) y asevera lo que observó el hijo.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_p7_handle_retenido_global() {
    let (colgado, exito, salida) =
        ejecutar_con_watchdog("r03_p7_hijo_handle_soltado", "p7", Duration::from_secs(5));
    assert!(!colgado, "el hijo P7 no debe colgarse; salida: {salida}");
    assert!(
        exito,
        "el hijo P7 debe terminar con éxito; salida: {salida}"
    );
    assert!(
        salida.contains("handle_soltado=true"),
        "el hijo debía soltar el handle sin detach; salida: {salida}"
    );
    assert!(
        salida.contains("registro_global=retenido"),
        "soltar el handle NO debe liberar el registro global; salida: {salida}"
    );
    let saves: usize = extraer_campo(&salida, "saves_tras_soltar=")
        .and_then(|valor| valor.parse().ok())
        .unwrap_or_else(|| panic!("el hijo no reportó saves_tras_soltar; salida: {salida}"));
    assert_eq!(
        saves, 1,
        "tras soltar el handle, el cambio posterior se sigue guardando; salida: {salida}"
    );
    println!(
        "R03-SONDA P7 handle_soltado=true saves_tras_soltar={saves} \
         registro_global=retenido"
    );
}

/// Hijo de P7: crea `persist` con un backend de archivo en un directorio
/// temporal aislado, SUELTA el handle sin `detach`, cambia el estado, drena y
/// cuenta los saves. Si el registro global retiene la suscripción, el save
/// sigue ocurriendo (`saves_tras_soltar=1`).
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_p7_hijo_handle_soltado() {
    if !es_hijo("p7") {
        return;
    }
    let guard = TempDirGuard::new("p7");
    let file = guard.entry("estado.txt");
    let saves = Arc::new(AtomicUsize::new(0));

    let load_file = file.clone();
    let save_file = file.clone();
    let saves_save = Arc::clone(&saves);
    let codec = PersistCodec::<Texto> {
        load: Box::new(move || match read_file(&load_file) {
            Ok(bytes) => String::from_utf8(bytes).ok().map(Texto),
            Err(_) => None,
        }),
        save: Box::new(move |value: &Texto| {
            saves_save.fetch_add(1, Ordering::SeqCst);
            let _ = write_atomic(&save_file, value.0.as_bytes());
        }),
    };

    let runtime = StateRuntime::new();
    let store = Store::new(Texto(String::from("inicial")));
    let handle = persist(&store, codec);
    assert!(
        handle.is_active(),
        "la suscripción vive en el registro global"
    );
    assert_eq!(
        saves.load(Ordering::SeqCst),
        0,
        "sin cambios aún no hay saves"
    );

    // Soltar el handle SIN detach: si el registro global retiene la
    // suscripción, el autoguardado debe seguir vivo. `PersistHandle` no
    // implementa `Drop`, pero soltarlo explícitamente ES la característica
    // bajo prueba (no se usa `detach`).
    #[allow(clippy::drop_non_drop)]
    drop(handle);
    let saves_antes = saves.load(Ordering::SeqCst);

    let _ = store.dispatch(|state| state.0 = String::from("tras-soltar"));
    let _ = runtime.drain();
    let saves_tras_soltar = saves.load(Ordering::SeqCst);
    let registro = if saves_tras_soltar > saves_antes {
        "retenido"
    } else {
        "liberado"
    };

    anunciar(&format!(
        "R03-SONDA P7 handle_soltado=true saves_tras_soltar={saves_tras_soltar} \
         registro_global={registro}"
    ));
}

/// P8 — cierre: no hay `flush`; el save solo ocurre al drenar. La API de
/// cierre es `PersistHandle::detach` (desconecta el auto-guardado).
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_p8_no_flush_api() {
    let runtime = StateRuntime::new();
    let store = Store::new(Texto(String::from("inicial")));
    let backend = MemBackend::empty();
    let mut handle = persist(&store, backend.codec());
    assert!(handle.is_active(), "el handle nace activo");

    assert!(store.dispatch(|state| state.0 = String::from("pendiente")));
    assert_eq!(
        backend.save_count(),
        0,
        "sin drain no hay save (no existe flush explícito)"
    );
    assert!(runtime.drain());
    assert_eq!(
        backend.save_count(),
        1,
        "el drain ejecuta el save pendiente"
    );

    assert!(handle.detach(), "detach desconecta el auto-guardado");
    assert!(!handle.is_active());
    assert!(store.dispatch(|state| state.0 = String::from("tras-detach")));
    let _ = runtime.drain();
    assert_eq!(backend.save_count(), 1, "tras detach ya no guarda");

    println!(
        "R03-SONDA P8 flush_api=false saves_sin_drain=0 saves_con_drain=1 \
         cierre_api=detach"
    );
}
