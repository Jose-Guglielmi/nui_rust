//! Avisos de cambios de archivos de macOS (FSEvents), sin dependencias.
//!
//! El sistema llama desde una cola de GCD solo cuando hay cambios: no queda un
//! hilo propio esperando ni se consulta el disco en reposo.

use std::ffi::{CStr, OsStr, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Rutas que se recuerdan entre dos consultas; más allá se compara todo.
const MAX_PATHS: usize = 256;
/// Agrupación del sistema. El primer aviso tras una pausa llega enseguida.
const LATENCY_SECONDS: f64 = 0.01;

const SINCE_NOW: u64 = u64::MAX;
const NO_DEFER: u32 = 0x2;
const WATCH_ROOT: u32 = 0x4;
const FILE_EVENTS: u32 = 0x10;
/// El sistema perdió detalle, cambió la raíz o se montó un volumen.
const UNKNOWN_SCOPE: u32 = 0x1 | 0x2 | 0x4 | 0x20 | 0x40 | 0x80;
const UTF8: u32 = 0x0800_0100;

type Callback =
    extern "C" fn(*const c_void, *mut c_void, usize, *mut c_void, *const u32, *const u64);

#[repr(C)]
struct Context {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    describe: *const c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFStringCreateWithBytes(
        allocator: *const c_void,
        bytes: *const u8,
        len: isize,
        encoding: u32,
        external: u8,
    ) -> *const c_void;
    fn CFArrayCreate(
        allocator: *const c_void,
        values: *const *const c_void,
        len: isize,
        callbacks: *const c_void,
    ) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        allocator: *const c_void,
        callback: Callback,
        context: *const Context,
        paths: *const c_void,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> *mut c_void;
    fn FSEventStreamSetDispatchQueue(stream: *mut c_void, queue: *mut c_void);
    fn FSEventStreamStart(stream: *mut c_void) -> u8;
    fn FSEventStreamStop(stream: *mut c_void);
    fn FSEventStreamInvalidate(stream: *mut c_void);
    fn FSEventStreamRelease(stream: *mut c_void);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attributes: *const c_void) -> *mut c_void;
    fn dispatch_sync_f(queue: *mut c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn dispatch_release(object: *mut c_void);
}

#[derive(Default)]
struct Pending {
    at: Option<Instant>,
    paths: Vec<PathBuf>,
    everything: bool,
}

struct Shared {
    pending: Mutex<Pending>,
    arrived: Condvar,
    skip: Box<dyn Fn(&Path) -> bool + Send + Sync>,
}

/// Suscripción a los cambios de unas carpetas. Se cierra al soltarla.
pub(crate) struct Stream {
    stream: *mut c_void,
    queue: *mut c_void,
    shared: Arc<Shared>,
}

extern "C" fn on_events(
    _stream: *const c_void,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const u32,
    _ids: *const u64,
) {
    // SAFETY: `info` es el `Arc<Shared>` que `Stream` mantiene vivo hasta después
    // de cerrar la suscripción y vaciar la cola. Sin la opción de tipos CF, el
    // sistema entrega `count` cadenas C y `count` banderas.
    let (shared, paths, flags) = unsafe {
        (
            &*info.cast::<Shared>(),
            std::slice::from_raw_parts(paths.cast::<*const c_char>(), count),
            std::slice::from_raw_parts(flags, count),
        )
    };
    let mut pending = shared.pending.lock().unwrap_or_else(|p| p.into_inner());
    let mut useful = false;
    for (path, flags) in paths.iter().zip(flags) {
        // SAFETY: cadena C válida durante la llamada.
        let bytes = unsafe { CStr::from_ptr(*path) }.to_bytes();
        let path = Path::new(OsStr::from_bytes(bytes));
        if flags & UNKNOWN_SCOPE != 0 {
            pending.everything = true;
        } else if (shared.skip)(path) {
            continue;
        } else if pending.paths.len() < MAX_PATHS {
            pending.paths.push(path.to_path_buf());
        } else {
            pending.everything = true;
        }
        useful = true;
    }
    if useful {
        pending.at.get_or_insert_with(Instant::now);
        shared.arrived.notify_all();
    }
}

extern "C" fn nothing(_: *mut c_void) {}

impl Stream {
    /// `None` si el sistema no acepta la suscripción.
    pub(crate) fn start(
        roots: &[PathBuf],
        skip: impl Fn(&Path) -> bool + Send + Sync + 'static,
    ) -> Option<Self> {
        let shared = Arc::new(Shared {
            pending: Mutex::default(),
            arrived: Condvar::new(),
            skip: Box::new(skip),
        });
        // SAFETY: cada objeto creado se libera una vez; el contexto apunta a
        // `shared`, que vive tanto como `Stream`.
        unsafe {
            let names: Vec<_> = roots
                .iter()
                .map(|root| {
                    let bytes = root.as_os_str().as_bytes();
                    CFStringCreateWithBytes(
                        std::ptr::null(),
                        bytes.as_ptr(),
                        bytes.len() as isize,
                        UTF8,
                        0,
                    )
                })
                .filter(|name| !name.is_null())
                .collect();
            if names.is_empty() || names.len() != roots.len() {
                names.into_iter().for_each(|name| CFRelease(name));
                return None;
            }
            let paths = CFArrayCreate(
                std::ptr::null(),
                names.as_ptr(),
                names.len() as isize,
                &raw const kCFTypeArrayCallBacks,
            );
            names.into_iter().for_each(|name| CFRelease(name));
            if paths.is_null() {
                return None;
            }
            let context = Context {
                version: 0,
                info: Arc::as_ptr(&shared).cast_mut().cast(),
                retain: std::ptr::null(),
                release: std::ptr::null(),
                describe: std::ptr::null(),
            };
            let stream = FSEventStreamCreate(
                std::ptr::null(),
                on_events,
                &raw const context,
                paths,
                SINCE_NOW,
                LATENCY_SECONDS,
                NO_DEFER | WATCH_ROOT | FILE_EVENTS,
            );
            CFRelease(paths);
            if stream.is_null() {
                return None;
            }
            let queue = dispatch_queue_create(c"nui.archivos".as_ptr(), std::ptr::null());
            FSEventStreamSetDispatchQueue(stream, queue);
            let started = FSEventStreamStart(stream) != 0;
            let subscription = Self {
                stream,
                queue,
                shared,
            };
            started.then_some(subscription)
        }
    }

    /// Espera avisos hasta `timeout`. Devuelve el instante del primero, las
    /// rutas y si hay que comparar todo.
    pub(crate) fn wait(&self, timeout: Duration) -> (Option<Instant>, Vec<PathBuf>, bool) {
        let pending = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (mut pending, _) = self
            .shared
            .arrived
            .wait_timeout_while(pending, timeout, |pending| pending.at.is_none())
            .unwrap_or_else(|poison| poison.into_inner());
        let Pending {
            at,
            paths,
            everything,
        } = std::mem::take(&mut *pending);
        (at, paths, everything)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: tras invalidar no se programan más llamadas; la tarea vacía
        // espera a que termine la que estuviera en curso antes de soltar `shared`.
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            dispatch_sync_f(self.queue, std::ptr::null_mut(), nothing);
            FSEventStreamRelease(self.stream);
            dispatch_release(self.queue);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avisa_un_guardado_y_descarta_lo_excluido() {
        let dir = std::env::temp_dir().join(format!("nui-fsevents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let dir = crate::paths::canonicalize(&dir).unwrap();
        let excluded = dir.join("fuera");
        std::fs::create_dir_all(&excluded).unwrap();
        // La creación de las carpetas puede llegar como aviso atrasado.
        std::thread::sleep(Duration::from_millis(300));
        let skipped = excluded.clone();
        let stream = Stream::start(std::slice::from_ref(&dir), move |path| {
            path.starts_with(&skipped)
        })
        .expect("suscripción");
        while stream.wait(Duration::from_millis(300)).0.is_some() {}

        std::fs::write(excluded.join("a.o"), "x").unwrap();
        assert_eq!(stream.wait(Duration::from_millis(400)).0, None);

        let file = dir.join("src/ui.rs");
        std::fs::write(&file, "fn a() {}").unwrap();
        let (at, paths, everything) = stream.wait(Duration::from_secs(5));
        assert!(at.is_some());
        assert!(everything || paths.contains(&file), "{paths:?}");
        drop(stream);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
