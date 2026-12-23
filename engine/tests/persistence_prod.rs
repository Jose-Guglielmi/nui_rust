//! Verifica garantías de producción del sistema de persistencia asíncrono.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use engine::error::PersistError;
use engine::state::persistence::{
    ErrorHook, FallibleCodec, FlushStatus, discard_failed_orphans, file_codec, flush_all,
    flush_status, flush_with_timeout, persist_fallible, persist_fallible_with_options,
};
use engine::state::{PersistHandle, PersistOptions, StateRuntime, Store};

#[derive(Clone, Debug, PartialEq)]
struct Value(u64);
static SERIAL: Mutex<()> = Mutex::new(());

fn temp_file(label: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("persist_prod_{label}_{}_{n}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir.join("state.bin")
}

fn hook() -> (ErrorHook, Arc<Mutex<Vec<String>>>) {
    let errors = Arc::new(Mutex::new(Vec::new()));
    let sink = errors.clone();
    (
        Arc::new(move |e| sink.lock().unwrap().push(e.to_string())),
        errors,
    )
}

#[test]
fn burst_coalesces_off_ui_and_flushes_latest() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("burst");
    let writes = Arc::new(AtomicUsize::new(0));
    let threads = Arc::new(Mutex::new(Vec::new()));
    let ui_thread = std::thread::current().id();
    let w = writes.clone();
    let t = threads.clone();
    let save_path = path.clone();
    let codec = FallibleCodec {
        load: Box::new(|| Ok(None)),
        save: Box::new(move |v: &Value| {
            w.fetch_add(1, Ordering::SeqCst);
            t.lock().unwrap().push(std::thread::current().id());
            fs::write(&save_path, v.0.to_string()).map_err(PersistError::from)?;
            Ok(())
        }),
    };
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let _handle = persist_fallible(&store, codec, None);
    for i in 1..=1000 {
        store.dispatch(|v| v.0 = i);
    }
    let _ = runtime.drain();
    flush_all();
    assert!(writes.load(Ordering::SeqCst) <= 3);
    assert!(threads.lock().unwrap().iter().all(|id| *id != ui_thread));
    assert_eq!(fs::read_to_string(path).unwrap(), "1000");
}

#[test]
fn corrupt_file_is_quarantined_and_reported() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("corrupt");
    fs::write(&path, b"not-number").unwrap();
    let store = Store::new(Value(9));
    let (on_error, errors) = hook();
    let codec = file_codec(
        &path,
        |v: &Value| Ok(v.0.to_string().into_bytes()),
        |b| {
            std::str::from_utf8(b)
                .ok()
                .and_then(|s| s.parse().ok())
                .map(Value)
                .ok_or_else(|| PersistError::corrupt("invalid integer"))
        },
    );
    let _handle = persist_fallible(&store, codec, Some(on_error));
    assert_eq!(store.get(), Value(9));
    assert!(!errors.lock().unwrap().is_empty());
    assert!(!path.exists());
    assert!(path.parent().unwrap().read_dir().unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".corrupt-")
    }));
}

#[test]
fn failed_write_reports_without_panicking() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("invalid").join("missing-parent").join("state");
    let store = Store::new(Value(0));
    let (on_error, errors) = hook();
    let codec = file_codec(
        &path,
        |v: &Value| Ok(v.0.to_string().into_bytes()),
        |b| {
            std::str::from_utf8(b)
                .ok()
                .and_then(|s| s.parse().ok())
                .map(Value)
                .ok_or_else(|| PersistError::corrupt("invalid"))
        },
    );
    let mut handle = persist_fallible(&store, codec, Some(on_error));
    store.dispatch(|v| v.0 = 1);
    let runtime = StateRuntime::new();
    let _ = runtime.drain();
    flush_all();
    assert_eq!(store.get(), Value(1));
    assert!(!errors.lock().unwrap().is_empty());
    // El guardado fallido se conserva para reintentarlo: sin desconectar, los
    // informes de flush de los demás tests del proceso lo incluirían.
    handle.detach();
}

#[test]
fn lifecycle_suspend_flushes_before_returning() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("suspend");
    let codec = file_codec(
        &path,
        |v: &Value| Ok(v.0.to_string().into_bytes()),
        |b| {
            std::str::from_utf8(b)
                .ok()
                .and_then(|s| s.parse().ok())
                .map(Value)
                .ok_or_else(|| PersistError::corrupt("invalid"))
        },
    );
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let _handle = persist_fallible(&store, codec, None);
    store.dispatch(|v| v.0 = 42);
    let _ = runtime.drain();

    // Equivale al hook de ApplicationHandler::suspended/exiting.
    flush_all();
    assert_eq!(fs::read_to_string(path).unwrap(), "42");
}

#[test]
fn atomic_file_is_always_parseable_during_replacement() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("atomic");
    fs::write(&path, b"0").unwrap();
    let codec = file_codec(
        &path,
        |v: &Value| Ok(v.0.to_string().into_bytes()),
        |b| {
            std::str::from_utf8(b)
                .ok()
                .and_then(|s| s.parse().ok())
                .map(Value)
                .ok_or_else(|| PersistError::corrupt("invalid"))
        },
    );
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let _handle = persist_fallible(&store, codec, None);
    let reading = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let valid = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let read_path = path.clone();
    let reading_thread = reading.clone();
    let valid_thread = valid.clone();
    let reader = std::thread::spawn(move || {
        while reading_thread.load(Ordering::SeqCst) {
            match fs::read_to_string(&read_path) {
                Ok(content) if content.parse::<u64>().is_ok() => {}
                _ => valid_thread.store(false, Ordering::SeqCst),
            }
        }
    });
    for n in 1..=50 {
        store.dispatch(|v| v.0 = n);
        let _ = runtime.drain();
        flush_all();
        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content.parse::<u64>().is_ok(),
            "truncated content: {content:?}"
        );
    }
    reading.store(false, Ordering::SeqCst);
    reader.join().unwrap();
    assert!(
        valid.load(Ordering::SeqCst),
        "reader observed a missing or truncated destination"
    );
}

// ---------------------------------------------------------------------------
// Regresiones de integridad (API pública preexistente)
// ---------------------------------------------------------------------------

fn value_codec(path: &std::path::Path) -> FallibleCodec<Value> {
    file_codec(
        path,
        |v: &Value| Ok(v.0.to_string().into_bytes()),
        |b| {
            std::str::from_utf8(b)
                .ok()
                .and_then(|s| s.parse().ok())
                .map(Value)
                .ok_or_else(|| PersistError::corrupt("invalid integer"))
        },
    )
}

fn entries(path: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Cambio confirmado pero todavía sin drenar: el flush debe contemplarlo, y el
/// drenaje posterior no debe volver a escribir el mismo estado.
#[test]
fn flush_covers_changes_not_yet_drained() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("undrained");
    fs::write(&path, b"10").unwrap();
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let mut handle = persist_fallible(&store, value_codec(&path), None);
    while runtime.drain() {}
    assert_eq!(store.get(), Value(10));

    store.dispatch(|v| v.0 = 42);
    assert!(runtime.has_pending());
    flush_all();
    assert_eq!(fs::read_to_string(&path).unwrap(), "42");
    assert!(
        runtime.has_pending(),
        "el flush no ejecuta callbacks reactivos"
    );

    fs::write(&path, b"centinela").unwrap();
    let _ = runtime.drain();
    flush_all();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "centinela",
        "sin escritura duplicada"
    );
    handle.detach();
}

#[test]
fn flush_covers_many_undrained_stores() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let runtime = StateRuntime::new();
    let mut live = Vec::new();
    for n in 0..8u64 {
        let path = temp_file(&format!("many_{n}"));
        let store = Store::new(Value(0));
        let handle = persist_fallible(&store, value_codec(&path), None);
        live.push((path, store, handle));
    }
    let threads: Vec<_> = live
        .iter()
        .enumerate()
        .map(|(n, (_, store, _))| {
            let store = store.clone();
            std::thread::spawn(move || store.dispatch(|v| v.0 = 100 + n as u64))
        })
        .collect();
    for thread in threads {
        assert!(thread.join().unwrap());
    }
    flush_all();
    for (n, (path, _, handle)) in live.iter_mut().enumerate() {
        assert_eq!(fs::read_to_string(path).unwrap(), (100 + n).to_string());
        handle.detach();
    }
    while runtime.drain() {}
}

#[test]
fn directory_as_state_path_is_never_moved_or_replaced() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("directory");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("ajeno.txt"), b"datos del usuario").unwrap();
    let store = Store::new(Value(9));
    let runtime = StateRuntime::new();
    let (on_error, errors) = hook();
    let mut handle = persist_fallible(&store, value_codec(&path), Some(on_error));
    assert_eq!(
        errors.lock().unwrap().len(),
        1,
        "la carga fallida se reporta"
    );
    store.dispatch(|v| v.0 = 11);
    let _ = runtime.drain();
    flush_all();
    assert!(path.is_dir(), "el directorio original sigue en su sitio");
    assert_eq!(
        fs::read(path.join("ajeno.txt")).unwrap(),
        b"datos del usuario"
    );
    assert_eq!(entries(&path), ["state.bin"], "ni cuarentena ni temporales");
    assert_eq!(store.get(), Value(11), "el estado en memoria se conserva");
    handle.detach();
}

#[cfg(unix)]
#[test]
fn unreadable_file_is_preserved_and_never_overwritten() {
    use std::os::unix::fs::PermissionsExt;
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("denied");
    fs::write(&path, b"77").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&path).is_ok() {
        eprintln!("omitido: el usuario actual ignora los permisos (root)");
        return;
    }
    let store = Store::new(Value(1));
    let runtime = StateRuntime::new();
    let (on_error, errors) = hook();
    let mut handle = persist_fallible(&store, value_codec(&path), Some(on_error));
    store.dispatch(|v| v.0 = 2);
    let _ = runtime.drain();
    flush_all();
    assert!(
        errors.lock().unwrap().len() >= 2,
        "se reportan carga y guardado bloqueado"
    );
    assert_eq!(entries(&path), ["state.bin"]);
    handle.detach();

    // Recuperación: corregidos los permisos, reconectar recupera el original.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "77",
        "dato original intacto"
    );
    let mut handle = persist_fallible(&store, value_codec(&path), None);
    assert_eq!(store.get(), Value(77));
    store.dispatch(|v| v.0 = 78);
    flush_all();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "78",
        "el guardado vuelve a operar"
    );
    handle.detach();
    while runtime.drain() {}
}

/// Un pánico del codec se reporta, no mata al worker y no pierde el cambio.
#[test]
fn panicking_save_is_reported_and_retained_for_the_next_flush() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let attempts = Arc::new(AtomicUsize::new(0));
    let saved = Arc::new(Mutex::new(None));
    let (a, s) = (attempts.clone(), saved.clone());
    let codec = FallibleCodec {
        load: Box::new(|| Ok(None)),
        save: Box::new(move |v: &Value| {
            assert!(a.fetch_add(1, Ordering::SeqCst) > 0, "pánico inyectado");
            *s.lock().unwrap() = Some(v.0);
            Ok(())
        }),
    };
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let (on_error, errors) = hook();
    let mut handle = persist_fallible(&store, codec, Some(on_error));
    store.dispatch(|v| v.0 = 5);
    let _ = runtime.drain();
    flush_all();
    assert_eq!(errors.lock().unwrap().len(), 1, "el pánico llega al hook");
    assert!(errors.lock().unwrap()[0].contains("pánico inyectado"));
    flush_all();
    assert_eq!(
        *saved.lock().unwrap(),
        Some(5),
        "el cambio fallido se reintenta"
    );
    handle.detach();
}

/// Cambios más frecuentes que el debounce no pueden postergar el guardado para
/// siempre. La condición de corte es el guardado; 10 s es solo el watchdog.
#[test]
fn continuous_changes_cannot_postpone_saving_forever() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let writes = Arc::new(AtomicUsize::new(0));
    let w = writes.clone();
    let codec = FallibleCodec {
        load: Box::new(|| Ok(None)),
        save: Box::new(move |_: &Value| {
            w.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    };
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let mut handle = persist_fallible(&store, codec, None);
    let started = std::time::Instant::now();
    while writes.load(Ordering::SeqCst) == 0 && started.elapsed().as_secs() < 10 {
        store.dispatch(|v| v.0 += 1);
        let _ = runtime.drain();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        writes.load(Ordering::SeqCst) > 0,
        "el debounce postergó el guardado sin límite"
    );
    handle.detach();
}

// ---------------------------------------------------------------------------
// Resultado observable del flush
// ---------------------------------------------------------------------------

/// Escritura lenta controlada por canal: timeout observable, trabajo pendiente
/// visible y, al liberarla, guardado completo del último valor.
#[test]
fn slow_write_times_out_observably_and_then_completes() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let path = temp_file("slow");
    let save_path = path.clone();
    let codec = FallibleCodec {
        load: Box::new(|| Ok(None)),
        save: Box::new(move |v: &Value| {
            gate.lock().unwrap().recv().unwrap();
            engine::write_atomic(&save_path, v.0.to_string().as_bytes()).map_err(PersistError::from)
        }),
    };
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let mut handle = persist_fallible(&store, codec, None);
    assert!(flush_status().is_completed());
    store.dispatch(|v| v.0 = 1);
    assert_eq!(
        flush_status().status,
        FlushStatus::Pending,
        "sin drenar ya cuenta"
    );

    let started = Instant::now();
    let report = flush_with_timeout(Duration::from_millis(50));
    assert_eq!((report.status, report.pending), (FlushStatus::TimedOut, 1));
    assert!(started.elapsed() < Duration::from_secs(5), "espera acotada");
    assert!(!path.exists());

    store.dispatch(|v| v.0 = 2);
    release.send(()).unwrap();
    release.send(()).unwrap();
    assert!(flush_with_timeout(Duration::from_secs(30)).is_completed());
    assert_eq!(fs::read_to_string(&path).unwrap(), "2");
    handle.detach();
    while runtime.drain() {}
}

/// Un fallo de escritura es visible, conserva el último archivo válido y el
/// cambio se publica en cuanto el destino vuelve a estar disponible.
#[cfg(unix)]
#[test]
fn failed_write_keeps_last_valid_state_and_is_retried() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("retry");
    let dir = path.parent().unwrap().to_path_buf();
    let mode = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let mut handle = persist_fallible(&store, value_codec(&path), None);
    store.dispatch(|v| v.0 = 1);
    assert!(flush_with_timeout(Duration::from_secs(30)).is_completed());

    mode(0o555);
    if fs::write(dir.join("sonda"), b"").is_ok() {
        eprintln!("omitido: el usuario actual ignora los permisos (root)");
        return;
    }
    store.dispatch(|v| v.0 = 2);
    let report = flush_with_timeout(Duration::from_secs(30));
    mode(0o755);
    assert_eq!(
        (report.status, report.failed),
        (FlushStatus::WriteFailed, 1)
    );
    assert_eq!(flush_status().status, FlushStatus::WriteFailed);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "1",
        "último estado válido"
    );
    assert_eq!(entries(&path), ["state.bin"], "sin temporales");

    assert!(flush_with_timeout(Duration::from_secs(30)).is_completed());
    assert_eq!(fs::read_to_string(&path).unwrap(), "2");
    handle.detach();
    while runtime.drain() {}
}

#[test]
fn missing_file_is_a_silent_first_run() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("missing");
    let store = Store::new(Value(3));
    let runtime = StateRuntime::new();
    let (on_error, errors) = hook();
    let mut handle = persist_fallible(&store, value_codec(&path), Some(on_error));
    flush_all();
    assert!(errors.lock().unwrap().is_empty());
    assert!(
        entries(&path).is_empty(),
        "el estado inicial intacto no se escribe"
    );
    store.dispatch(|v| v.0 = 4);
    flush_all();
    assert_eq!(fs::read_to_string(&path).unwrap(), "4");
    handle.detach();
    while runtime.drain() {}
}

/// Tras apartar un archivo corrupto, el auto-guardado escribe en la ruta ya
/// libre y el contenido original sigue disponible en la cuarentena.
#[test]
fn corrupt_content_survives_later_saves() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("corrupt_kept");
    fs::write(&path, b"not-number").unwrap();
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let mut handle = persist_fallible(&store, value_codec(&path), None);
    store.dispatch(|v| v.0 = 6);
    flush_all();
    assert_eq!(fs::read_to_string(&path).unwrap(), "6");
    let names = entries(&path);
    assert_eq!(names.len(), 2);
    assert!(names[1].starts_with("state.bin.corrupt-"));
    assert_eq!(
        fs::read(path.with_file_name(&names[1])).unwrap(),
        b"not-number"
    );
    handle.detach();
    while runtime.drain() {}
}

#[test]
fn detached_store_is_not_captured_by_flush() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("detached");
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let mut handle = persist_fallible(&store, value_codec(&path), None);
    store.dispatch(|v| v.0 = 1);
    flush_all();
    assert!(handle.detach());
    store.dispatch(|v| v.0 = 2);
    let _ = runtime.drain();
    flush_all();
    assert!(flush_status().is_completed());
    assert_eq!(fs::read_to_string(&path).unwrap(), "1");
}

#[test]
fn ten_thousand_changes_persist_the_last_one() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("burst_10k");
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let mut handle = persist_fallible(&store, value_codec(&path), None);
    for n in 1..=10_000 {
        store.dispatch(|v| v.0 = n);
        if n % 3 == 0 {
            let _ = runtime.drain();
        }
    }
    assert!(flush_with_timeout(std::time::Duration::from_secs(30)).is_completed());
    assert_eq!(fs::read_to_string(&path).unwrap(), "10000");
    handle.detach();
    while runtime.drain() {}
}

// ---------------------------------------------------------------------------
// P008: la protección de datos sin recuperar no se libera antes de publicar
// ---------------------------------------------------------------------------

/// Codec cuyo `decode` falla con E/S (no demuestra corrupción): el archivo
/// original queda protegido.
fn unreadable_codec(path: &std::path::Path) -> FallibleCodec<Value> {
    file_codec(
        path,
        |v: &Value| Ok(v.0.to_string().into_bytes()),
        |_| Err(PersistError::from(std::io::Error::other("no disponible"))),
    )
}

fn flush30() -> engine::state::persistence::FlushReport {
    flush_with_timeout(std::time::Duration::from_secs(30))
}

/// Estado común: dir con `state` = ORIGINAL, protegido, Store en 42.
struct Protected {
    path: PathBuf,
    parked: PathBuf,
    store: Store<Value>,
    runtime: StateRuntime,
    handle: engine::state::PersistHandle,
}

fn protected(label: &str) -> Protected {
    let path = temp_file(label);
    fs::write(&path, b"ORIGINAL").unwrap();
    let parked = path.parent().unwrap().with_extension("aparcado");
    let store = Store::new(Value(0));
    let runtime = StateRuntime::new();
    let handle = persist_fallible(&store, unreadable_codec(&path), None);
    store.dispatch(|v| v.0 = 42);
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    assert_eq!(fs::read_to_string(&path).unwrap(), "ORIGINAL");
    Protected {
        path,
        parked,
        store,
        runtime,
        handle,
    }
}

impl Protected {
    fn dir(&self) -> &std::path::Path {
        self.path.parent().unwrap()
    }
    fn hide_dir(&self) {
        fs::rename(self.dir(), &self.parked).unwrap();
    }
    fn restore_dir(&self) {
        fs::rename(&self.parked, self.dir()).unwrap();
    }
    fn finish(mut self) {
        self.handle.detach();
        while self.runtime.drain() {}
    }
}

/// Reproducción exacta del informe: padre ausente → restaurado → ORIGINAL.
#[test]
fn p008_missing_parent_keeps_protection() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let p = protected("p008_parent");
    p.hide_dir();
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    p.restore_dir();
    assert_eq!(
        flush30().status,
        FlushStatus::WriteFailed,
        "sigue bloqueado"
    );
    assert_eq!(fs::read_to_string(&p.path).unwrap(), "ORIGINAL");
    assert_eq!(entries(&p.path), ["state.bin"], "sin temporales");
    p.finish();
}

/// Varios flush seguidos tras el error: ninguno libera la protección.
#[test]
fn p008_repeated_flushes_stay_blocked() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let p = protected("p008_repeat");
    for _ in 0..5 {
        assert_eq!(flush30().status, FlushStatus::WriteFailed);
    }
    p.hide_dir();
    for _ in 0..3 {
        assert_eq!(flush30().status, FlushStatus::WriteFailed);
    }
    p.restore_dir();
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    assert_eq!(fs::read_to_string(&p.path).unwrap(), "ORIGINAL");
    p.finish();
}

/// Borrado intencional del archivo: se recupera y el cambio se publica.
#[test]
fn p008_intentional_deletion_recovers() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let p = protected("p008_delete");
    fs::remove_file(&p.path).unwrap();
    assert!(flush30().is_completed());
    assert_eq!(fs::read_to_string(&p.path).unwrap(), "42");
    assert_eq!(entries(&p.path), ["state.bin"]);
    // Ya recuperado: la escritura atómica normal sigue funcionando.
    p.store.dispatch(|v| v.0 = 43);
    assert!(flush30().is_completed());
    assert_eq!(fs::read_to_string(&p.path).unwrap(), "43");
    p.finish();
}

/// Si la publicación de la recuperación falla, la protección se conserva.
#[cfg(unix)]
#[test]
fn p008_failed_recovery_write_keeps_protection() {
    use std::os::unix::fs::PermissionsExt;
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let p = protected("p008_failwrite");
    fs::remove_file(&p.path).unwrap();
    let mode = |m| fs::set_permissions(p.dir(), fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    if fs::write(p.dir().join("sonda"), b"").is_ok() {
        eprintln!("omitido: el usuario actual ignora los permisos (root)");
        return;
    }
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    mode(0o755);
    // El original reaparece: la escritura fallida no liberó la protección.
    fs::write(&p.path, b"ORIGINAL").unwrap();
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    assert_eq!(fs::read_to_string(&p.path).unwrap(), "ORIGINAL");
    assert_eq!(entries(&p.path), ["state.bin"], "sin temporales");
    p.finish();
}

/// Archivo borrado y luego restaurado antes del reintento: no se pisa.
#[test]
fn p008_reappearing_original_is_not_replaced() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let p = protected("p008_reappear");
    fs::remove_file(&p.path).unwrap();
    fs::write(&p.path, b"ORIGINAL-2").unwrap();
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    assert_eq!(fs::read_to_string(&p.path).unwrap(), "ORIGINAL-2");
    p.finish();
}

/// Tras el bloqueo, reconectar con una lectura exitosa restablece todo.
#[test]
fn p008_reconnect_with_successful_read_resumes_saving() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let mut p = protected("p008_reconnect");
    p.handle.detach();
    let mut handle = persist_fallible(&p.store, value_codec(&p.path), None);
    // `value_codec` no entiende "ORIGINAL": se aparta como corrupto, no se pierde.
    assert!(entries(&p.path).iter().any(|n| n.contains(".corrupt-")));
    p.store.dispatch(|v| v.0 = 50);
    assert!(flush30().is_completed());
    assert_eq!(fs::read_to_string(&p.path).unwrap(), "50");
    handle.detach();
    p.finish();
}

// ---------------------------------------------------------------------------
// P010: capturas obsoletas no deben restaurar una conexión nueva
// ---------------------------------------------------------------------------

const SLOW: PersistOptions = PersistOptions {
    debounce: std::time::Duration::from_secs(30),
};

/// Codec de archivo cuyo encoder falla para `poison` mientras `failing` esté activo.
fn poisoned_codec(
    path: &std::path::Path,
    poison: u64,
    failing: &Arc<AtomicBool>,
) -> FallibleCodec<Value> {
    let failing = Arc::clone(failing);
    file_codec(
        path,
        move |v: &Value| {
            if v.0 == poison && failing.load(Ordering::SeqCst) {
                return Err(PersistError::from(std::io::Error::other("no codificable")));
            }
            Ok(v.0.to_string().into_bytes())
        },
        |b| {
            std::str::from_utf8(b)
                .ok()
                .and_then(|s| s.parse().ok())
                .map(Value)
                .ok_or_else(|| PersistError::corrupt("invalid integer"))
        },
    )
}

fn open_with(codec: FallibleCodec<Value>) -> (Store<Value>, PersistHandle) {
    let store = Store::new(Value(0));
    let handle = persist_fallible_with_options(&store, codec, None, SLOW);
    (store, handle)
}

fn disk(path: &std::path::Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// Un huérfano fallido y viejo no debe revivir tras una publicación posterior.
#[test]
fn p010_stale_failed_capture_is_not_restored_after_newer_publication() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("p010_abc");
    fs::write(&path, b"10").unwrap();
    let failing = Arc::new(AtomicBool::new(true));

    // A
    let (a, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    assert_eq!(a.get(), Value(10));
    a.dispatch(|v| v.0 = 42);
    assert!(handle.detach_and_save());
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    assert_eq!(disk(&path), "10");

    // B
    let (b, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    assert_eq!(b.get(), Value(42), "recupera lo confirmado desde memoria");
    b.dispatch(|v| v.0 = 43);
    let _ = flush30();
    assert_eq!(disk(&path), "43");
    assert!(handle.detach_and_save());

    // C: sin flush intermedio
    failing.store(false, Ordering::SeqCst);
    let (c, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    assert_eq!(c.get(), Value(43), "no se restaura la captura obsoleta");
    assert!(handle.detach_and_save());
    let report = flush30();
    assert!(report.is_completed(), "{report:?}");
    assert_eq!(disk(&path), "43");
    assert_eq!(report.failed, 0, "el trabajo obsoleto no queda retenido");
    assert_eq!(report.orphaned, 0);
}

/// Varias reaperturas seguidas, sin flush entre medias, ven siempre lo último.
#[test]
fn p010_repeated_reopen_without_flush_keeps_latest() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("p010_reopen");
    fs::write(&path, b"10").unwrap();
    let failing = Arc::new(AtomicBool::new(true));
    let (a, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    a.dispatch(|v| v.0 = 42);
    assert!(handle.detach_and_save());
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    for round in 43..53u64 {
        let (store, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
        assert_eq!(store.get(), Value(round - 1));
        store.dispatch(move |v| v.0 = round);
        assert!(handle.detach_and_save());
    }
    failing.store(false, Ordering::SeqCst);
    let (last, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    assert_eq!(last.get(), Value(52));
    assert!(handle.detach());
    assert!(flush30().is_completed());
    assert_eq!(disk(&path), "52");
}

/// Una captura realmente más nueva que el disco sí se recupera.
#[test]
fn p010_pending_capture_newer_than_disk_is_restored() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("p010_newer");
    fs::write(&path, b"10").unwrap();
    let failing = Arc::new(AtomicBool::new(true));
    let (a, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    a.dispatch(|v| v.0 = 42);
    assert!(handle.detach_and_save());
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    let (b, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    assert_eq!(b.get(), Value(42));
    failing.store(false, Ordering::SeqCst);
    assert!(handle.detach_and_save());
    assert!(flush30().is_completed());
    assert_eq!(disk(&path), "42");
}

/// Reintento tardío tras la reconexión: nunca pisa lo nuevo y se limpia solo.
#[test]
fn p010_late_retry_after_reconnect_never_overwrites() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("p010_retry");
    fs::write(&path, b"10").unwrap();
    let failing = Arc::new(AtomicBool::new(true));
    let (a, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    a.dispatch(|v| v.0 = 42);
    assert!(handle.detach_and_save());
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    let (b, mut handle) = open_with(poisoned_codec(&path, 42, &failing));
    b.dispatch(|v| v.0 = 43);
    assert!(handle.detach_and_save());
    failing.store(false, Ordering::SeqCst);
    // El reintento del trabajo viejo (42) ya es posible y debe ser inerte.
    let report = flush30();
    assert!(report.is_completed(), "{report:?}");
    assert_eq!(disk(&path), "43");
    assert_eq!(discard_failed_orphans(), 0);
}

/// P008: con el original irrecuperable no se pisa ni se restaura lo viejo.
#[test]
fn p010_unrecoverable_original_stays_protected() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let path = temp_file("p010_p008");
    fs::write(&path, b"ORIGINAL").unwrap();
    for round in 1..4u64 {
        let (store, mut handle) = open_with(unreadable_codec(&path));
        store.dispatch(move |v| v.0 = round);
        assert!(handle.detach_and_save());
    }
    assert_eq!(flush30().status, FlushStatus::WriteFailed);
    assert_eq!(disk(&path), "ORIGINAL");
    discard_failed_orphans();
}
