//! Identidad de los destinos de guardado.
//!
//! Dos persistencias que se suceden sobre el mismo destino (se cierra una
//! pantalla y se vuelve a abrir) deben verse entre sí aunque la primera
//! todavía no haya escrito. El [`Destination`] es lo único que comparten:
//!
//! * las capturas **aún no publicadas**, para que quien se conecta parta del
//!   último estado confirmado y no del contenido viejo del disco;
//! * el sello de la última captura **publicada**, para que un guardado atrasado
//!   (p. ej. el reintento de uno fallido) no pise a uno más nuevo.
//!
//! Vive mientras lo use alguna persistencia activa o algún guardado pendiente.
//! Orden de locks: puede tomarse con el lock de un slot o del worker ya
//! tomado; con él tomado no se toma ningún otro ni se destruye código de
//! usuario.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

/// Nombre de un destino dentro del proceso.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Key {
    File(PathBuf),
    Named(String),
}

impl Key {
    /// Clave de un archivo. Se resuelve el directorio (enlaces, `..`), no el
    /// archivo: la escritura atómica reemplaza la entrada, no su destino.
    pub(super) fn file(path: &Path) -> Self {
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let resolved = match (absolute.parent(), absolute.file_name()) {
            (Some(dir), Some(name)) => dir.canonicalize().ok().map(|dir| dir.join(name)),
            _ => None,
        };
        Self::File(resolved.unwrap_or(absolute))
    }
}

/// Captura todavía sin publicar.
#[derive(Clone)]
pub(super) struct Unpublished {
    stamp: u64,
    pub(super) value: Arc<dyn Any + Send + Sync>,
    trusted: Arc<AtomicBool>,
}

impl Unpublished {
    /// `false`: proviene de una persistencia que no pudo leer el destino, así
    /// que ignora lo que hubiera en él.
    pub(super) fn is_trusted(&self) -> bool {
        self.trusted.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct State {
    unpublished: Vec<Unpublished>,
    published: u64,
}

pub(super) struct Destination {
    pub(super) id: u64,
    state: Mutex<State>,
}

impl Destination {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn resolve(key: Key) -> Arc<Self> {
        static KNOWN: OnceLock<Mutex<HashMap<Key, Weak<Destination>>>> = OnceLock::new();
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let mut known = KNOWN
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(found) = known.get(&key).and_then(Weak::upgrade) {
            return found;
        }
        known.retain(|_, destination| destination.strong_count() > 0);
        let created = Arc::new(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            state: Mutex::default(),
        });
        known.insert(key, Arc::downgrade(&created));
        created
    }

    /// Registra una captura hasta que el [`Ticket`] devuelto se destruya.
    pub(super) fn record(
        self: &Arc<Self>,
        stamp: u64,
        value: Arc<dyn Any + Send + Sync>,
        trusted: Arc<AtomicBool>,
    ) -> Ticket {
        self.lock().unpublished.push(Unpublished {
            stamp,
            value,
            trusted,
        });
        Ticket {
            destination: Arc::clone(self),
            stamp,
        }
    }

    /// Capturas aún vigentes (más nuevas que lo último publicado), la más
    /// nueva primero, y ese último sello publicado. Se leen bajo un mismo lock:
    /// la vista es coherente aunque otra publicación ocurra a continuación.
    fn current(&self) -> (Vec<Unpublished>, u64) {
        let state = self.lock();
        let mut all: Vec<_> = state
            .unpublished
            .iter()
            .filter(|capture| capture.stamp > state.published)
            .cloned()
            .collect();
        let published = state.published;
        drop(state);
        all.sort_by_key(|capture| std::cmp::Reverse(capture.stamp));
        (all, published)
    }
}

/// Vínculo entre un guardado pendiente y su destino. Lo posee el propio
/// trabajo: publicado, reemplazado, descartado o cancelado, al destruirse
/// retira la captura.
pub(super) struct Ticket {
    destination: Arc<Destination>,
    stamp: u64,
}

impl Ticket {
    /// Ya se publicó una captura posterior en el mismo destino.
    pub(super) fn is_superseded(&self) -> bool {
        self.destination.lock().published > self.stamp
    }

    /// Marca la captura como publicada y descarta las que ya no pueden
    /// restaurar nada (la propia y las anteriores). Sus estados se destruyen
    /// fuera del lock.
    pub(super) fn publish(&self) {
        let superseded = {
            let mut state = self.destination.lock();
            state.published = state.published.max(self.stamp);
            let published = state.published;
            let (old, keep) = std::mem::take(&mut state.unpublished)
                .into_iter()
                .partition::<Vec<_>, _>(|capture| capture.stamp <= published);
            state.unpublished = keep;
            old
        };
        drop(superseded);
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let removed = {
            let mut state = self.destination.lock();
            let index = state
                .unpublished
                .iter()
                .position(|capture| capture.stamp == self.stamp);
            index.map(|index| state.unpublished.swap_remove(index))
        };
        // Puede ser la última referencia a un estado de usuario: sin locks.
        drop(removed);
    }
}

/// Destino anunciado por un `load` y lo que tenía sin publicar ANTES de leer.
pub(super) struct Announced {
    pub(super) destination: Arc<Destination>,
    pub(super) unpublished: Vec<Unpublished>,
    /// Último sello publicado al anunciar. Lo anterior ya está en el disco o
    /// fue superado.
    pub(super) published: u64,
}

enum Collector {
    Idle,
    Listening,
    Announced(Announced),
}

thread_local! {
    /// Un codec son dos closures públicas sin sitio para una identidad: `load`
    /// la anuncia por aquí a la conexión que lo está ejecutando. Funciona
    /// también si la app envolvió el `load` de `file_codec` en el suyo.
    static COLLECTOR: RefCell<Collector> = const { RefCell::new(Collector::Idle) };
}

/// Ejecuta `load` recogiendo el destino que anuncie.
pub(super) fn collect<R>(load: impl FnOnce() -> R) -> (R, Option<Announced>) {
    /// Restaura el recolector previo también si `load` paniquea.
    struct Restore(Option<Collector>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                COLLECTOR.set(previous);
            }
        }
    }
    let restore = Restore(Some(COLLECTOR.replace(Collector::Listening)));
    let result = load();
    let collected = COLLECTOR.replace(Collector::Idle);
    drop(restore);
    match collected {
        Collector::Announced(announced) => (result, Some(announced)),
        _ => (result, None),
    }
}

/// Anuncia el destino a la conexión en curso; sin ella no hace nada. Debe
/// llamarse ANTES de leer: lo que se publique después ya lo verá la lectura.
/// El primer anuncio gana (el más externo, si hay codecs anidados).
///
/// `capture_live` pone al día las persistencias aún activas sobre el destino.
pub(super) fn announce(key: impl FnOnce() -> Key, capture_live: impl FnOnce(&Arc<Destination>)) {
    let listening = COLLECTOR.with_borrow(|c| matches!(c, Collector::Listening));
    if !listening {
        return;
    }
    let destination = Destination::resolve(key());
    capture_live(&destination);
    let (unpublished, published) = destination.current();
    COLLECTOR.set(Collector::Announced(Announced {
        destination,
        unpublished,
        published,
    }));
}
