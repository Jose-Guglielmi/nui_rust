//! Persistencia de Stores (spec §8) — plumbing sin dependencias.
//!
//! El engine NO impone un formato de serialización: el FORMATO lo aporta el
//! usuario vía [`PersistCodec`] (dos closures `load`/`save`). Si su app quiere
//! JSON, puede usar `serde_json` dentro de esas closures; si quiere un formato
//! propio de texto, también. El engine solo trae el PLUMBING:
//!
//! 1. **Restauración al conectar**: al llamar a [`persist`], se invoca
//!    `codec.load()` UNA vez; si hay un guardado válido y distinto del estado
//!    actual, se aplica al Store con `dispatch`.
//! 2. **Auto-guardado por cambio efectivo**: el Store se suscribe a su señal
//!    interna. El callback UI solo captura el último snapshot por
//!    persistencia; un worker dedicado ejecuta el guardado tras el debounce.
//!    Cambios continuos no lo aplazan más de 2 s (o del debounce, si es mayor).
//! 3. **Anti-eco**: el valor restaurado NO se re-guarda. Cada persistencia
//!    recuerda el `Arc` del último estado capturado (al restaurar, el
//!    restaurado) y solo captura si el Store publicó otro distinto.
//!
//! El backend es enchufable: archivo con `std::fs`, storage nativo de la
//! plataforma, memoria para tests... cualquier cosa que quepa en las closures.
//!
//! # Ausencia vs error (API con errores)
//!
//! [`PersistCodec`] es la API v1: su `load` devuelve `Option<S>`, así que
//! **`None` funde dos casos distintos**: (a) no hay datos todavía (primera
//! ejecución) y (b) había datos pero no se pudieron leer (corruptos o E/S).
//! Además `save` no puede reportar fallos, de modo que un guardado roto solo
//! puede acabar en un `eprintln!` del usuario.
//!
//! [`FallibleCodec`] + [`persist_fallible`] son la vía ADITIVA que resuelve
//! ambas cosas sin tocar a los consumidores de v1 (la API y el comportamiento
//! de [`persist`] siguen idénticos):
//!
//! * `load` devuelve `Result<Option<S>, PersistError>`: **`Ok(None)` = no hay
//!   datos (primera ejecución); `Ok(Some(s))` = había datos válidos;
//!   `Err(e)` = había datos y fallaron (corrupto/IO)**. El consumidor ya puede
//!   distinguir "primera vez" de "no pude leer lo que había".
//! * `save` devuelve `Result<(), PersistError>`: el fallo NO se traga.
//! * Los fallos (de carga o de guardado) se entregan al hook opcional
//!   [`ErrorHook`] y NO alteran el flujo: una carga fallida conserva el estado
//!   inicial (no se despacha nada) y un guardado fallido no detiene el
//!   auto-guardado: el cambio se conserva y lo reintentan el siguiente cambio
//!   o el siguiente flush.
//!
//! La vía fallible está probada con IO REAL (permisos Unix de un directorio
//! real: `chmod 0o555` → fallo de escritura → reporte → recuperación), no
//! solo con backends de memoria.
//!
//! # Flush y ciclo de vida
//!
//! [`flush_all`] y [`flush_with_timeout`] NO dependen del drenaje reactivo:
//! leen directamente el estado vigente de cada Store persistido, así que todo
//! `dispatch` que ya retornó queda contemplado aunque su notificación siga en
//! cola. No ejecutan callbacks reactivos. El runner, en suspensión y salida,
//! drena además durante un tiempo acotado para que los Stores DERIVADOS de
//! otros (vía suscripciones) lleguen a su último valor.
//!
//! La espera siempre está acotada. Lo que no se publicó en disco antes de que
//! el proceso termine se pierde: ningún resultado distinto de
//! [`FlushStatus::Completed`] garantiza que los datos estén a salvo.
//!
//! # Desconexión y reconexión
//!
//! * [`PersistHandle::detach`] DESCARTA lo que no se haya publicado.
//! * [`PersistHandle::detach_and_save`] lo CONSERVA: captura el estado vigente
//!   y lo entrega al worker sin esperar. Es lo que hace `ui::Scope` al
//!   desmontarse. El guardado pasa a ser *huérfano*: retiene el estado
//!   capturado, el `save` del codec y el hook de error, pero ni el Store, ni su
//!   señal, ni la suscripción.
//!
//! Un huérfano que falla se reporta al hook. Si su destino es conocido
//! ([`file_codec`] o [`FallibleCodec::for_destination`]) se conserva y cada
//! flush lo reintenta, hasta que se publique, lo reemplace un estado más nuevo
//! del mismo destino, una reconexión recupere los datos originales o la app
//! llame a [`discard_failed_orphans`]. Hay como máximo dos por destino. Si el
//! destino es desconocido no se reintenta y cuenta en
//! [`FlushReport::discarded`].
//!
//! Volver a conectar un destino conocido con guardados sin publicar parte del
//! último estado confirmado, no del contenido viejo del disco, y un guardado
//! atrasado nunca pisa a uno capturado después. Requiere que ambas
//! persistencias usen el mismo tipo de estado.
//!
//! Dos persistencias SIMULTÁNEAMENTE activas sobre un destino siguen sin estar
//! soportadas: gana la última captura, pero ninguna ve los cambios que la otra
//! haga después de conectar.

mod destination;
mod writer;

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use self::destination::{Destination, Key};
use self::writer::{OrphanGroup, SaveJob, Writer};
use super::id::SubToken;
use super::signal::Signal;
use super::store::Store;
use super::subscriber::Subscription;
use crate::error::{PersistError, PersistErrorKind, is_transient};

/// Persistencias activas (retención fuera del handle: descartar el handle NO
/// desactiva; solo `detach`/`detach_and_save`). Cada llamada a `persist` agrega
/// una entrada hasta desconectarla, y esa entrada mantiene vivo el estado del
/// Store: soltar el Store no pierde un cambio todavía sin capturar.
static ACTIVE: Mutex<Vec<Active>> = Mutex::new(Vec::new());

const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(250);
/// Presupuesto de [`flush_all`] y de cada transición de ciclo de vida.
const FLUSH_BUDGET: Duration = Duration::from_millis(500);
/// Parte de ese presupuesto que puede consumir el drenaje reactivo previo.
const SETTLE_BUDGET: Duration = Duration::from_millis(100);

/// Worker de guardado del proceso.
#[cfg(not(test))]
fn writer() -> Arc<Writer> {
    static WRITER: OnceLock<Arc<Writer>> = OnceLock::new();
    Arc::clone(WRITER.get_or_init(Writer::new))
}

/// (test) Un worker por hilo de test: los tests corren en paralelo y el flush
/// de uno no debe publicar ni reintentar guardados de otro.
#[cfg(test)]
fn writer() -> Arc<Writer> {
    thread_local! {
        static WRITER: OnceLock<Arc<Writer>> = const { OnceLock::new() };
    }
    WRITER.with(|writer| Arc::clone(writer.get_or_init(Writer::new)))
}

/// Resultado de un flush o de una consulta de estado.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FlushStatus {
    /// Todo lo confirmado antes de la llamada quedó guardado.
    Completed,
    /// Hay guardados en espera o en curso (solo en respuestas que no esperan:
    /// [`flush_status`], o un flush pedido desde el propio worker).
    Pending,
    /// Se intentó todo y al menos un guardado falló. El cambio se conserva en
    /// memoria y se reintenta en el siguiente flush.
    WriteFailed,
    /// Se agotó el tiempo con guardados sin terminar; siguen en background.
    TimedOut,
    /// No se pudo crear (o mantener vivo) el hilo de guardado. Lo pendiente se
    /// conserva en memoria y se vuelve a intentar en la siguiente llamada.
    WorkerUnavailable,
}

/// Informe de [`flush_with_timeout`] y [`flush_status`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FlushReport {
    /// Resultado global.
    pub status: FlushStatus,
    /// Persistencias con cambios en espera o escribiéndose.
    pub pending: usize,
    /// Persistencias cuyo último intento de guardado falló. Puede ser mayor
    /// que cero aunque `status` sea otro (p. ej. `TimedOut`).
    pub failed: usize,
    /// De los anteriores (en espera, escribiéndose o fallidos), cuántos son de
    /// persistencias ya desconectadas con [`PersistHandle::detach_and_save`].
    pub orphaned: usize,
    /// Guardados de persistencias desconectadas que se perdieron desde el
    /// arranque: fallaron y su destino es desconocido. Solo crece.
    pub discarded: usize,
}

impl FlushReport {
    /// `true` si todo lo confirmado antes de la llamada quedó guardado.
    #[must_use]
    pub fn is_completed(&self) -> bool {
        self.status == FlushStatus::Completed
    }
}

/// Guarda lo pendiente esperando como máximo 500 ms.
/// Los guardados que excedan el presupuesto siguen ejecutándose en background.
///
/// Contempla todo cambio cuyo `dispatch` ya retornó, esté drenado o no. Para
/// conocer el resultado, usar [`flush_with_timeout`].
pub fn flush_all() {
    let _ = flush_with_timeout(FLUSH_BUDGET);
}

/// Como [`flush_all`], con presupuesto propio y resultado observable.
///
/// Reintenta también los guardados que habían fallado. Los cambios hechos
/// después de empezar no alargan la espera. Llamada desde un codec o un
/// [`ErrorHook`] que corre en el worker no espera: devuelve el estado actual.
pub fn flush_with_timeout(timeout: Duration) -> FlushReport {
    let now = Instant::now();
    flush_until(now.checked_add(timeout).unwrap_or(now + FLUSH_BUDGET))
}

fn flush_until(deadline: Instant) -> FlushReport {
    let writer = writer();
    for slot in slots_of(&writer) {
        slot.capture();
    }
    writer.flush(deadline)
}

/// Abandona los guardados fallidos de persistencias ya desconectadas y libera
/// lo que retienen. Devuelve cuántos había.
///
/// Sin esta llamada se conservan en memoria y cada flush los reintenta. No
/// afecta a las persistencias activas ni a lo que aún no falló.
pub fn discard_failed_orphans() -> usize {
    writer().discard_failed_orphans()
}

/// Estado de los guardados, sin esperar ni forzar nada.
pub fn flush_status() -> FlushReport {
    let writer = writer();
    let uncaptured: Vec<SubToken> = slots_of(&writer)
        .iter()
        .filter(|slot| slot.is_dirty())
        .map(|slot| slot.token())
        .collect();
    writer.status(&uncaptured)
}

/// (crate) Guardado de una transición de ciclo de vida de la `App`.
///
/// 1. Captura los estados confirmados ANTES de ejecutar código de usuario.
/// 2. Drena con `drain_step` mientras haya notificaciones, para que los Stores
///    derivados se pongan al día. Está acotado en tiempo; si se corta (o el
///    drenaje se rechaza) solo quedan fuera escrituras que aún no ocurrieron.
/// 3. Vuelve a capturar y espera al worker. El total está acotado por
///    `FLUSH_BUDGET`, salvo que un callback en curso tarde más (no se
///    interrumpe).
///
/// Un pánico de un callback se propaga, pero después de guardar.
pub(crate) fn flush_for_lifecycle(
    has_pending: impl Fn() -> bool,
    mut drain_step: impl FnMut() -> bool,
) -> FlushReport {
    let writer = writer();
    for slot in slots_of(&writer) {
        slot.capture();
    }
    let started = Instant::now();
    let settle_until = started + SETTLE_BUDGET;
    let settled = catch_unwind(AssertUnwindSafe(|| {
        // `false` = nada entregado: lote descartado o drenaje rechazado.
        let mut idle_steps = 0;
        while has_pending() && idle_steps < 8 && Instant::now() < settle_until {
            idle_steps = if drain_step() { 0 } else { idle_steps + 1 };
        }
    }));
    let deadline = started + FLUSH_BUDGET;
    match settled {
        Ok(()) => flush_until(deadline),
        Err(panic) => {
            flush_after_panic(deadline);
            resume_unwind(panic);
        }
    }
}

/// Último guardado antes de propagar un pánico de la aplicación. No ejecuta código suyo.
fn flush_after_panic(deadline: Instant) {
    if cfg!(target_os = "android") {
        // El proceso sobrevive: solo se publica lo ya capturado (ver
        // `discard_uncaptured`).
        writer().flush(deadline);
    } else {
        flush_until(deadline);
    }
}

/// (crate) Tras un pánico al desmontar la interfaz para salir, espera a que se publique lo
/// que ya se había confirmado. Con el mismo presupuesto que cualquier otro cierre.
pub(crate) fn flush_after_teardown_panic() {
    flush_after_panic(Instant::now() + FLUSH_BUDGET);
}

/// (crate) Tras un panic contenido, renuncia a guardar lo que aún no llegó al
/// worker. Devuelve cuántas persistencias tenían cambios así.
///
/// Un callback interrumpido pudo confirmar solo parte de sus cambios. Lo que
/// el worker ya tenía se publica con normalidad; el estado vigente pasa a
/// contar como capturado, de modo que no sobrescribe el destino. Las
/// persistencias siguen activas: un cambio posterior (p. ej. de un Store
/// `static` en la generación siguiente) sí se guarda.
#[cfg(any(target_os = "android", test))]
pub(crate) fn discard_uncaptured() -> usize {
    slots_of(&writer())
        .iter()
        .filter(|slot| slot.skip_current())
        .count()
}

/// (crate) Espera a que el worker publique lo ya capturado, sin leer el estado
/// vigente de ninguna persistencia.
#[cfg(any(target_os = "android", test))]
pub(crate) fn flush_captured() -> FlushReport {
    writer().flush(Instant::now() + FLUSH_BUDGET)
}

/// Opciones de guardado asíncrono.
#[derive(Clone, Copy, Debug)]
pub struct PersistOptions {
    /// Ventana de coalescing desde el último cambio.
    pub debounce: Duration,
}

impl Default for PersistOptions {
    fn default() -> Self {
        Self {
            debounce: DEFAULT_DEBOUNCE,
        }
    }
}

/// Construye un codec de archivo con lectura validada y escritura atómica.
///
/// Qué hace `load` según lo que encuentre:
///
/// | Situación | Resultado | Archivo original | Guardados posteriores |
/// |---|---|---|---|
/// | No existe | `Ok(None)` | — | permitidos |
/// | Falta el directorio padre | `Err` (`InvalidPath`) | — | permitidos si aparece |
/// | `decode` devuelve `Corrupt` | `Err` (`Corrupt`) | se aparta como `<nombre>.corrupt-<timestamp>` | permitidos |
/// | Sin permiso, directorio, archivo especial, otra E/S | `Err` | intacto | bloqueados |
/// | `decode` devuelve `Io` | `Err` (`Decode`) | intacto | bloqueados |
///
/// Los errores de E/S transitorios se reintentan brevemente antes de
/// reportarse. Un guardado **bloqueado** devuelve `Err`
/// ([`PersistErrorKind::Unrecovered`]) sin tocar el destino: allí hay datos que
/// no se pudieron recuperar. Se desbloquea solo si el destino deja de existir;
/// si la causa se corrige, hay que desconectar y volver a conectar la
/// persistencia para recuperar el contenido original.
///
/// La protección solo se libera tras **publicar con éxito**, y solo si el
/// archivo no existe con el directorio padre presente (borrado intencional).
/// La publicación no reemplaza nada: si el original reaparece, el guardado se
/// rechaza. Un padre ausente, un fallo de escritura o un filesystem sin
/// enlaces duros mantienen el bloqueo.
pub fn file_codec<S, E, D>(path: impl Into<PathBuf>, encode: E, decode: D) -> FallibleCodec<S>
where
    S: Clone + PartialEq + Send + Sync + 'static,
    E: Fn(&S) -> Result<Vec<u8>, PersistError> + Send + Sync + 'static,
    D: Fn(&[u8]) -> Result<S, PersistError> + Send + Sync + 'static,
{
    let save_path = path.into();
    let load_path = save_path.clone();
    // `Some(causa)`: el destino contiene datos sin recuperar.
    let blocked = Arc::new(Mutex::new(None::<String>));
    let load_blocked = Arc::clone(&blocked);
    let load = Box::new(move || {
        announce(|| Key::file(&load_path));
        let result = load_file(&load_path, &decode, crate::read_file);
        let reason = match &result {
            Err(failure) if failure.unrecovered => Some(failure.error.to_string()),
            _ => None,
        };
        *load_blocked.lock().unwrap_or_else(|e| e.into_inner()) = reason;
        result.map_err(|failure| failure.error)
    });
    let save = Box::new(move |value: &S| {
        let with_path = |error: PersistError| error.with_path(save_path.display().to_string());
        let bytes = encode(value).map_err(with_path)?;
        // Se sostiene durante todo el guardado: la protección solo se libera
        // DESPUÉS de publicar con éxito.
        let mut guard = blocked.lock().unwrap_or_else(|e| e.into_inner());
        let Some(reason) = guard.clone() else {
            return crate::write_atomic(&save_path, &bytes)
                .map_err(|error| with_path(PersistError::from(error)));
        };
        let refuse = |detail: &str| {
            with_path(PersistError::classified(
                PersistErrorKind::Unrecovered,
                std::io::ErrorKind::Other,
                format!(
                    "guardado bloqueado para no sobrescribir datos sin recuperar: {reason}{detail}"
                ),
            ))
        };
        match recovery_state(&save_path) {
            Recovery::Occupied => Err(refuse("")),
            Recovery::Unknown(why) => Err(refuse(&format!("; destino no verificable: {why}"))),
            Recovery::Gone => match crate::fs_atomic::write_atomic_new(&save_path, &bytes) {
                Ok(()) => {
                    *guard = None;
                    Ok(())
                }
                // Reapareció entre la comprobación y la publicación.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(refuse("")),
                Err(error) => Err(with_path(PersistError::from(error))),
            },
        }
    });
    FallibleCodec { load, save }
}

/// Situación de un destino protegido.
enum Recovery {
    /// Hay algo en la ruta: los datos originales siguen ahí.
    Occupied,
    /// El archivo no existe Y el directorio padre sí: el usuario lo borró.
    Gone,
    /// No se puede afirmar nada (padre ausente o ilegible, error de E/S).
    Unknown(String),
}

/// Distingue un archivo borrado de un directorio padre ausente. Solo `Gone`
/// permite intentar la recuperación, y aun así sin pisar nada (ver
/// `write_atomic_new`).
fn recovery_state(path: &Path) -> Recovery {
    use std::io::ErrorKind::NotFound;
    match std::fs::symlink_metadata(path) {
        Ok(_) => Recovery::Occupied,
        Err(error) if error.kind() == NotFound => {
            let parent = path
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            match std::fs::metadata(parent) {
                Ok(meta) if meta.is_dir() => Recovery::Gone,
                Ok(_) => Recovery::Unknown("el padre no es un directorio".into()),
                Err(error) => Recovery::Unknown(format!("directorio padre: {error}")),
            }
        }
        Err(error) => Recovery::Unknown(error.to_string()),
    }
}

/// Carga fallida. `unrecovered`: en el destino siguen los datos originales.
struct LoadFailure {
    error: PersistError,
    unrecovered: bool,
}

/// Lee y decodifica `path`. `read` es inyectable para probar fallos de E/S.
fn load_file<S>(
    path: &Path,
    decode: impl Fn(&[u8]) -> Result<S, PersistError>,
    read: impl Fn(&Path) -> std::io::Result<Vec<u8>>,
) -> Result<Option<S>, LoadFailure> {
    let fail = |error: PersistError, unrecovered| LoadFailure {
        error: error.with_path(path.display().to_string()),
        unrecovered,
    };
    let mut attempts = 0;
    let bytes = loop {
        match read_regular(path, &read) {
            Ok(Some(bytes)) => break bytes,
            Ok(None) => return Ok(None),
            Err(PersistError::Io { source, .. }) if attempts < 2 && is_transient(&source) => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(5 * attempts));
            }
            // No prueba corrupción: el original no se toca. Si en realidad no
            // hay nada en la ruta, el primer guardado lo comprobará.
            Err(error) => return Err(fail(error, true)),
        }
    };
    match decode(&bytes) {
        Ok(value) => Ok(Some(value)),
        Err(PersistError::Io { source, .. }) => Err(fail(
            PersistError::classified(
                PersistErrorKind::Decode,
                source.kind(),
                format!("no se pudo decodificar: {source}"),
            ),
            true,
        )),
        Err(error @ PersistError::Corrupt { .. }) => match quarantine(path) {
            Ok(target) => Err(fail(
                PersistError::corrupt(format!("{error}; movido a {}", target.display())),
                false,
            )),
            Err(rename) => Err(fail(
                PersistError::corrupt(format!("{error}; no se pudo archivar: {rename}")),
                true,
            )),
        },
    }
}

/// Lee `path` solo si es un archivo regular (`None` = no existe). Abrir un
/// FIFO u otro archivo especial podría bloquear el hilo UI sin límite.
fn read_regular(
    path: &Path,
    read: impl Fn(&Path) -> std::io::Result<Vec<u8>>,
) -> Result<Option<Vec<u8>>, PersistError> {
    use std::io::ErrorKind;
    let invalid = |message: &str| {
        Err(PersistError::classified(
            PersistErrorKind::InvalidPath,
            ErrorKind::InvalidInput,
            message.into(),
        ))
    };
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Err(PersistError::classified(
            PersistErrorKind::IsDirectory,
            ErrorKind::IsADirectory,
            "la ruta de estado es un directorio".into(),
        )),
        Ok(meta) if !meta.is_file() => invalid("la ruta de estado no es un archivo regular"),
        Ok(_) => match read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        },
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                return invalid("la ruta de estado es un enlace simbólico roto");
            }
            let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty());
            match parent.map(std::fs::metadata) {
                Some(Err(error)) if error.kind() == ErrorKind::NotFound => {
                    invalid("no existe el directorio que debe contener el estado")
                }
                _ => Ok(None),
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Aparta un archivo corrupto sin pisar cuarentenas anteriores.
fn quarantine(path: &Path) -> std::io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut target = path.with_file_name(format!("{name}.corrupt-{stamp}"));
    let mut suffix = 1;
    while std::fs::symlink_metadata(&target).is_ok() {
        target = path.with_file_name(format!("{name}.corrupt-{stamp}-{suffix}"));
        suffix += 1;
    }
    std::fs::rename(path, &target)?;
    Ok(target)
}

/// Persistencia activa: la suscripción que dispara la captura en el drenaje y
/// el slot que permite capturar sin él.
struct Active {
    /// Su `Drop` cancela la suscripción en la señal.
    _subscription: Subscription,
    slot: Arc<dyn Capture>,
}

fn active() -> std::sync::MutexGuard<'static, Vec<Active>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Copia de los slots de `writer`, para operar sin el lock del registro.
fn slots_of(writer: &Arc<Writer>) -> Vec<Arc<dyn Capture>> {
    active()
        .iter()
        .filter(|entry| entry.slot.uses(writer))
        .map(|entry| Arc::clone(&entry.slot))
        .collect()
}

/// [`Slot`] sin el tipo del estado.
trait Capture: Send + Sync {
    fn token(&self) -> SubToken;
    fn uses(&self, writer: &Arc<Writer>) -> bool;
    /// Encola el estado vigente si cambió desde la última captura.
    fn capture(&self);
    fn is_dirty(&self) -> bool;
    /// Da el estado vigente por capturado sin guardarlo. `true` si difería.
    fn skip_current(&self) -> bool;
    fn targets(&self, destination: &Arc<Destination>) -> bool;
    /// Impide capturas nuevas y cancela la pendiente.
    fn close(&self);
    /// Impide capturas nuevas y entrega al worker el último estado.
    fn retire(&self);
}

/// Anuncia el destino de un codec a la conexión en curso (ver
/// [`destination::announce`]).
fn announce(key: impl FnOnce() -> Key) {
    destination::announce(key, |destination| {
        // La pantalla anterior puede seguir montada, con cambios sin drenar.
        let live: Vec<_> = active()
            .iter()
            .filter(|entry| entry.slot.targets(destination))
            .map(|entry| Arc::clone(&entry.slot))
            .collect();
        for slot in live {
            slot.capture();
        }
    });
}

/// Sello de una captura nueva: creciente en todo el proceso.
fn next_stamp() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// Vínculo entre un Store y el worker.
struct Slot<S: Clone + PartialEq + Send + Sync + 'static> {
    token: SubToken,
    signal: Signal<S>,
    writer: Arc<Writer>,
    debounce: Duration,
    save: Arc<FallibleSaveDyn<S>>,
    on_error: Option<ErrorHook>,
    /// `None` = el codec no anunció identidad.
    destination: Option<Arc<Destination>>,
    /// Este estado desciende de lo que hay en el destino: la carga no falló, o
    /// ya se publicó algo desde aquí.
    trusted: Arc<AtomicBool>,
    /// Se sostiene durante lectura + encolado: las capturas de un Store llegan
    /// al worker en el mismo orden en que se leyeron. Orden de locks: este →
    /// estado del worker → destino; bajo él nunca corre código de usuario.
    captured: Mutex<Captured<S>>,
}

struct Captured<S> {
    open: bool,
    /// Último estado entregado al worker, o restaurado del backend.
    last: Option<Arc<S>>,
}

impl<S> Captured<S> {
    fn is_current(&self, current: &Arc<S>) -> bool {
        self.last
            .as_ref()
            .is_some_and(|last| Arc::ptr_eq(last, current))
    }
}

impl<S: Clone + PartialEq + Send + Sync + 'static> Slot<S> {
    fn lock(&self) -> std::sync::MutexGuard<'_, Captured<S>> {
        self.captured.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Trabajo autónomo: no retiene el slot, la señal ni el Store.
    fn job(&self, stamp: u64, value: Arc<S>) -> SaveJob {
        let save = Arc::clone(&self.save);
        let on_error = self.on_error.clone();
        let trusted = Arc::clone(&self.trusted);
        let ticket = self.destination.as_ref().map(|destination| {
            let value = Arc::clone(&value) as Arc<dyn std::any::Any + Send + Sync>;
            destination.record(stamp, value, Arc::clone(&trusted))
        });
        Arc::new(move || {
            if ticket.as_ref().is_some_and(|ticket| ticket.is_superseded()) {
                return true;
            }
            let error = match catch_unwind(AssertUnwindSafe(|| save(&value))) {
                Ok(Ok(())) => {
                    trusted.store(true, Ordering::SeqCst);
                    if let Some(ticket) = &ticket {
                        ticket.publish();
                    }
                    return true;
                }
                Ok(Err(error)) => error,
                Err(panic) => {
                    let detail = panic
                        .downcast_ref::<String>()
                        .map(String::as_str)
                        .or_else(|| panic.downcast_ref::<&str>().copied())
                        .unwrap_or("sin mensaje");
                    PersistError::classified(
                        PersistErrorKind::Panicked,
                        std::io::ErrorKind::Other,
                        format!("pánico al guardar: {detail}"),
                    )
                }
            };
            if let Some(hook) = &on_error {
                let _ = catch_unwind(AssertUnwindSafe(|| hook(&error)));
            }
            false
        })
    }
}

impl<S: Clone + PartialEq + Send + Sync + 'static> Capture for Slot<S> {
    fn token(&self) -> SubToken {
        self.token
    }

    fn uses(&self, writer: &Arc<Writer>) -> bool {
        Arc::ptr_eq(&self.writer, writer)
    }

    fn capture(&self) {
        let mut captured = self.lock();
        let current = self.signal.snapshot_untracked();
        if !captured.open || captured.is_current(&current) {
            return;
        }
        let previous = captured.last.replace(Arc::clone(&current));
        let stamp = next_stamp();
        let job = self.job(stamp, current);
        let replaced = self.writer.enqueue(self.token, self.debounce, stamp, job);
        // Los estados desplazados se destruyen sin locks tomados.
        drop(captured);
        drop((previous, replaced));
    }

    fn is_dirty(&self) -> bool {
        let captured = self.lock();
        captured.open && !captured.is_current(&self.signal.snapshot_untracked())
    }

    fn skip_current(&self) -> bool {
        let mut captured = self.lock();
        let current = self.signal.snapshot_untracked();
        if !captured.open || captured.is_current(&current) {
            return false;
        }
        let previous = captured.last.replace(current);
        drop(captured);
        drop(previous);
        true
    }

    fn targets(&self, destination: &Arc<Destination>) -> bool {
        self.destination
            .as_ref()
            .is_some_and(|own| Arc::ptr_eq(own, destination))
    }

    fn close(&self) {
        self.lock().open = false;
        self.writer.cancel(self.token);
    }

    fn retire(&self) {
        let mut captured = self.lock();
        if !captured.open {
            return;
        }
        captured.open = false;
        let current = self.signal.snapshot_untracked();
        let last = (!captured.is_current(&current)).then(|| {
            let stamp = next_stamp();
            (stamp, self.job(stamp, current))
        });
        let previous = captured.last.take();
        let group = self.destination.as_ref().map(|destination| OrphanGroup {
            destination: destination.id,
            trusted: self.trusted.load(Ordering::SeqCst),
        });
        let replaced = self.writer.retire(self.token, group, last);
        // Los estados desplazados se destruyen sin locks tomados.
        drop(captured);
        drop((previous, replaced));
    }
}

/// Codec de persistencia: recupera y guarda el estado `S` en el backend que
/// sea (archivo, memoria, storage nativo...). `load` corre al conectar;
/// `save` corre en el worker de persistencia.
///
/// El FORMATO lo decide el usuario: dentro de las closures puede serializar
/// como quiera (JSON con `serde_json`, texto plano, binario propio...). El
/// valor restaurado al conectar NO se pasa por `save` (anti-eco: ver
/// [`persist`]).
pub struct PersistCodec<S: Clone + PartialEq + Send + Sync + 'static> {
    /// Recupera el estado guardado (`None` = no hay guardado previo / corrupto).
    pub load: Box<dyn Fn() -> Option<S> + Send + Sync>,
    /// Guarda el estado dado.
    pub save: Box<dyn Fn(&S) + Send + Sync>,
}

/// Cargador falible: `Ok(None)` = primera ejecución (sin datos), `Err` = datos
/// corruptos o fallo de lectura.
type FallibleLoadFn<S> = Box<dyn Fn() -> Result<Option<S>, PersistError> + Send + Sync>;

/// Guardado falible: `Err` = fallo de escritura (se reporta al hook, el
/// auto-guardado continúa).
type FallibleSaveFn<S> = Box<dyn Fn(&S) -> Result<(), PersistError> + Send + Sync>;

/// [`FallibleSaveFn`] sin `Box`, para compartirlo entre capturas.
type FallibleSaveDyn<S> = dyn Fn(&S) -> Result<(), PersistError> + Send + Sync;

/// Codec de persistencia CON errores: variante aditiva de [`PersistCodec`] que
/// distingue "no hay datos" de "los datos fallaron" y permite que `save`
/// reporte su fallo.
///
/// * `load` → `Ok(None)` = no hay guardado (primera ejecución); `Ok(Some(s))` =
///   guardado válido; `Err(e)` = había datos y fallaron (corrupto/IO).
/// * `save` → `Err(e)` no se traga: se entrega al [`ErrorHook`] y el
///   auto-guardado sigue activo para los cambios siguientes.
///
/// `load` corre al conectar y `save` en el worker dedicado; el FORMATO lo
/// decide el usuario. El valor restaurado tampoco se re-guarda (anti-eco).
///
/// Los bounds replican los de [`PersistCodec`] (`Box<dyn ... + Send + Sync>`),
/// porque ambas APIs comparten la misma maquinaria y las mismas garantías: el
/// codec no necesita `Arc` (se consume una sola vez) y sí `Send + Sync` (cruza
/// el registro global de suscripciones).
pub struct FallibleCodec<S: Clone + PartialEq + Send + Sync + 'static> {
    /// Recupera el estado guardado: `Ok(None)` = sin datos, `Err` = fallo.
    pub load: FallibleLoadFn<S>,
    /// Guarda el estado dado; `Err` se reporta al hook sin cortar el guardado.
    pub save: FallibleSaveFn<S>,
}

impl<S: Clone + PartialEq + Send + Sync + 'static> FallibleCodec<S> {
    /// Da identidad al destino de un codec propio, para poder cerrarlo y
    /// volver a abrirlo sin perder cambios (ver "Desconexión y reconexión" en
    /// las docs del módulo). [`file_codec`] ya la tiene: es su ruta.
    ///
    /// `name` debe ser único por destino en el proceso: dos codecs con el
    /// mismo nombre se consideran el mismo almacenamiento.
    #[must_use]
    pub fn for_destination(self, name: impl Into<String>) -> Self {
        let Self { load, save } = self;
        let name = name.into();
        Self {
            load: Box::new(move || {
                announce(|| Key::Named(name.clone()));
                load()
            }),
            save,
        }
    }
}

/// Hook de error de la persistencia fallible: recibe una referencia al fallo
/// de `load` o de `save`. Los errores de carga corren al conectar; los de
/// guardado corren en el worker.
///
/// Es `Send + Sync` porque el closure de auto-guardado que lo retiene debe
/// cruzar hilos; [`PersistError`] también lo es, pero no es `Clone`, así que el
/// hook recibe `&PersistError` (no una copia).
pub type ErrorHook = Arc<dyn Fn(&PersistError) + Send + Sync>;

/// Handle de la persistencia activa de un [`Store`].
///
/// SOLO un ticket: conserva el token de la persistencia, que vive retenida en
/// el registro global del módulo (`ACTIVE`). RAII NO: descartar
/// el handle NO desactiva la persistencia (el registro sigue sosteniendo la
/// suscripción). Para desactivar el auto-guardado:
///
/// * [`PersistHandle::detach`] descarta lo que no se haya publicado.
/// * [`PersistHandle::detach_and_save`] lo conserva, sin esperar al disco.
#[derive(Debug)]
pub struct PersistHandle {
    /// Token de la persistencia retenida en el registro global del módulo.
    token: SubToken,
}

impl PersistHandle {
    /// Desactiva el auto-guardado: retira del registro global la suscripción
    /// con el token de este handle (su `Drop` la cancela en la señal). La
    /// restauración ya hecha no se deshace.
    ///
    /// DESCARTA lo pendiente: un cambio confirmado que todavía no se publicó
    /// se pierde (una escritura ya iniciada termina). Para conservarlo, usar
    /// [`PersistHandle::detach_and_save`].
    ///
    /// Retorna `true` si el auto-guardado estaba activo (había una
    /// suscripción con este token en el registro); `false` si ya estaba
    /// desconectado.
    pub fn detach(&mut self) -> bool {
        self.disconnect(|slot| slot.close())
    }

    /// Desactiva el auto-guardado CONSERVANDO el último estado confirmado.
    ///
    /// Captura el estado vigente del Store, aunque sus notificaciones sigan
    /// sin drenar, y lo entrega al worker para que lo escriba ya. **No espera
    /// al disco** ni adelanta guardados de otras persistencias. Después no se
    /// retiene el Store, su señal ni la suscripción.
    ///
    /// El resultado se observa con [`flush_status`]/[`flush_with_timeout`] y
    /// el [`ErrorHook`]; ver en las docs del módulo qué ocurre si falla.
    ///
    /// Retorna `false`, sin efectos, si ya estaba desconectado.
    pub fn detach_and_save(&mut self) -> bool {
        self.disconnect(|slot| slot.retire())
    }

    /// (interno del motor) Entrega al worker el estado vigente, como haría el próximo
    /// drenaje. No desconecta. Para el crate `ui`.
    #[doc(hidden)]
    pub fn capture(&self) {
        let slot = active()
            .iter()
            .find(|entry| entry.slot.token() == self.token)
            .map(|entry| Arc::clone(&entry.slot));
        if let Some(slot) = slot {
            slot.capture();
        }
    }

    /// (interno del motor) Como [`Self::detach_and_save`], sin lo que cambió después de la
    /// última captura: lo pudo dejar a medias un callback que entró en pánico. Para el
    /// crate `ui`.
    #[doc(hidden)]
    pub fn detach_captured(&mut self) -> bool {
        self.disconnect(|slot| {
            let _ = slot.skip_current();
            slot.retire();
        })
    }

    fn disconnect(&mut self, finish: impl FnOnce(&dyn Capture)) -> bool {
        let removed = {
            let mut active = active();
            let index = active.iter().position(|e| e.slot.token() == self.token);
            index.map(|index| active.remove(index))
        };
        // Fuera del lock del registro: suelta closures del usuario.
        match removed {
            Some(entry) => {
                finish(entry.slot.as_ref());
                true
            }
            None => false,
        }
    }

    /// `true` si el auto-guardado sigue activo (el registro global retiene
    /// una suscripción con el token de este handle).
    pub fn is_active(&self) -> bool {
        active()
            .iter()
            .any(|entry| entry.slot.token() == self.token)
    }
}

/// Conecta un [`Store`] a un backend de persistencia:
///
/// 1. **RESTAURA**: si `codec.load()` retorna `Some(saved)` y `saved` es
///    distinto del estado actual, aplica `store.dispatch(|s| *s = saved)`.
///    Si el guardado coincide con el estado actual, se salta (dispatch sin
///    efecto = sin notificación).
/// 2. **SUSCRIBE**: en cada cambio EFECTIVO el callback de drenaje captura el
///    estado vigente para el worker. El valor restaurado NO se re-guarda: ya
///    cuenta como capturado.
///
/// Retorna el handle: retenlo para poder desconectar después con
/// [`PersistHandle::detach`]; descartarlo NO desactiva la persistencia.
pub fn persist<S: Clone + PartialEq + Send + Sync + 'static>(
    store: &Store<S>,
    codec: PersistCodec<S>,
) -> PersistHandle {
    let PersistCodec { load, save } = codec;
    // La API v1 no puede fallar: `None` (ausente o corrupto) se ignora y un
    // fallo de `save` no tiene canal de reporte. Se adapta a la maquinaria
    // común sin cambiar el comportamiento existente.
    connect(
        store,
        move || Ok::<Option<S>, PersistError>(load()),
        move |value: &S| {
            save(value);
            Ok(())
        },
        None,
        PersistOptions::default(),
    )
}

/// Variante de [`persist`] con debounce configurable.
pub fn persist_with_options<S: Clone + PartialEq + Send + Sync + 'static>(
    store: &Store<S>,
    codec: PersistCodec<S>,
    options: PersistOptions,
) -> PersistHandle {
    let PersistCodec { load, save } = codec;
    connect(
        store,
        move || Ok::<Option<S>, PersistError>(load()),
        move |value: &S| {
            save(value);
            Ok(())
        },
        None,
        options,
    )
}

/// Conecta un [`Store`] a un backend de persistencia que PUEDE fallar:
/// variante aditiva de [`persist`] pensada para [`FallibleCodec`].
///
/// Comportamiento:
///
/// 1. **RESTAURA**: si `codec.load()` devuelve `Ok(Some(saved))` y es distinto
///    del estado actual, aplica `store.dispatch(|s| *s = saved)` (anti-eco
///    idéntico a [`persist`]). `Ok(None)` no hace nada: primera ejecución.
/// 2. **REPORTA la carga fallida**: si `load` devuelve `Err`, se invoca
///    `on_error` (si lo hay) y NO se despacha nada: el estado inicial del
///    Store se conserva intacto. La suscripción de auto-guardado SÍ se crea,
///    para que los cambios posteriores se intenten guardar (con
///    [`file_codec`], sin sobrescribir datos no recuperados).
/// 3. **SUSCRIBE y REPORTA el guardado fallido**: cada cambio efectivo llama a
///    `codec.save`; si devuelve `Err` o entra en pánico, se invoca `on_error` y
///    el auto-guardado sigue activo: el cambio se conserva hasta que otro lo
///    reemplace o un flush lo reintente (cada intento fallido se reporta).
///
/// `on_error` corre al conectar para un fallo de carga y en el worker para
/// los de guardado. Retorna el mismo [`PersistHandle`]
/// que [`persist`] (misma retención global, mismo [`PersistHandle::detach`]).
pub fn persist_fallible<S: Clone + PartialEq + Send + Sync + 'static>(
    store: &Store<S>,
    codec: FallibleCodec<S>,
    on_error: Option<ErrorHook>,
) -> PersistHandle {
    let FallibleCodec { load, save } = codec;
    connect(store, load, save, on_error, PersistOptions::default())
}

/// Variante de [`persist_fallible`] con debounce configurable.
pub fn persist_fallible_with_options<S: Clone + PartialEq + Send + Sync + 'static>(
    store: &Store<S>,
    codec: FallibleCodec<S>,
    on_error: Option<ErrorHook>,
    options: PersistOptions,
) -> PersistHandle {
    let FallibleCodec { load, save } = codec;
    connect(store, load, save, on_error, options)
}

/// Maquinaria común de [`persist`] y [`persist_fallible`]: restauración con
/// anti-eco, suscripción de auto-guardado, reporte opcional de errores y
/// retención en el registro global.
///
/// `load` se invoca UNA vez aquí; `save` se mueve al closure de la
/// suscripción. No es pública: las dos fachadas fijan el contrato (la v1
/// ignora los errores, la fallible los reporta).
fn connect<S, L, V>(
    store: &Store<S>,
    load: L,
    save: V,
    on_error: Option<ErrorHook>,
    options: PersistOptions,
) -> PersistHandle
where
    S: Clone + PartialEq + Send + Sync + 'static,
    L: FnOnce() -> Result<Option<S>, PersistError>,
    V: Fn(&S) -> Result<(), PersistError> + Send + Sync + 'static,
{
    let signal = store.signal().clone();
    let writer = writer();
    let before = signal.snapshot_untracked();
    let (loaded, announced) = destination::collect(load);
    // Estado confirmado por otra persistencia del mismo destino que aún no
    // llegó al disco: es más nuevo que lo leído. Excepción: si proviene de una
    // que no pudo leer los datos originales y ahora sí se leen, mandan ellos.
    let recovered = matches!(loaded, Ok(Some(_)));
    let mut resumed = None;
    let mut destination = None;
    if let Some(announced) = announced {
        // Lo superado por una publicación posterior no restaura nada y su
        // trabajo fallido, parado, ya no tiene sentido retenerlo.
        writer.discard_superseded(announced.destination.id, announced.published);
        resumed = announced
            .unpublished
            .into_iter()
            .filter(|capture| capture.is_trusted() || !recovered)
            .find_map(|capture| capture.value.downcast::<S>().ok());
        if recovered {
            writer.cancel_orphans(OrphanGroup {
                destination: announced.destination.id,
                trusted: false,
            });
        }
        destination = Some(announced.destination);
    }
    let restore = |saved: &S| {
        if *saved != store.get() {
            let saved = saved.clone();
            store.dispatch(move |s| *s = saved);
        }
    };
    let trusted = loaded.is_ok();
    // 1. Restauración. `last` es el estado que NO hace falta guardar; si el
    //    Store difiere de él al terminar de conectar, se guarda.
    let last = match (&resumed, loaded) {
        (Some(saved), loaded) => {
            restore(saved);
            if let (Err(error), Some(hook)) = (loaded, on_error.as_ref()) {
                hook(&error);
            }
            // Esta persistencia asume el guardado: no depende de que el
            // pendiente de la anterior llegue a publicarse.
            None
        }
        (None, Ok(Some(saved))) => {
            restore(&saved);
            // Otro hilo pudo escribir entre medias: solo es eco si el estado
            // vigente es exactamente el restaurado.
            let current = signal.snapshot_untracked();
            (*current == saved).then_some(current)
        }
        // Primera ejecución: el estado inicial intacto no se guarda, pero un
        // cambio anterior a la conexión sí.
        (None, Ok(None)) => (signal.version() == 0).then_some(before),
        (None, Err(error)) => {
            // NO se despacha: el estado inicial se conserva. El fallo se
            // reporta una sola vez, aquí, en el hilo que conecta. Lo que el
            // propio hook escriba en el Store sí se guardará.
            if let Some(hook) = on_error.as_ref() {
                hook(&error);
            }
            Some(before)
        }
    };
    let token = SubToken::next();
    let slot = Arc::new(Slot {
        token,
        signal,
        writer,
        debounce: options.debounce,
        save: Arc::new(save),
        on_error,
        destination,
        trusted: Arc::new(AtomicBool::new(trusted)),
        captured: Mutex::new(Captured { open: true, last }),
    });
    // 2. Auto-guardado. `Weak`: el slot retiene la señal, y la señal este
    //    callback; una referencia fuerte cerraría un ciclo.
    let weak: Weak<Slot<S>> = Arc::downgrade(&slot);
    let subscription = store.signal().subscribe(move |_: &S| {
        if let Some(slot) = weak.upgrade() {
            slot.capture();
        }
    });
    // 3. Retención FUERA del handle: solo desconectarlo la retira.
    active().push(Active {
        _subscription: subscription,
        slot: Arc::clone(&slot) as Arc<dyn Capture>,
    });
    // 4. Cambios entre la carga y la suscripción (otro hilo, el hook, o
    //    anteriores a la conexión): no dependen de una notificación futura.
    slot.capture();
    PersistHandle { token }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::state::runtime::ReactiveHub;
    use crate::state::runtime::StateRuntime;

    /// Hub propio + runtime acoplado (mismo patrón que los tests hermanos):
    /// los tests corren en paralelo y el hub por defecto de proceso es
    /// compartido, así que cada test usa un hub fresco para no robarse
    /// notificaciones entre sí.
    fn isolated() -> (Arc<ReactiveHub>, StateRuntime) {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        (hub, runtime)
    }

    /// Tipo de estado de los tests: un String sencillo para un "codec de
    /// texto" PASSTHROUGH como serialización de usuario (el formato aquí es
    /// la identidad).
    #[derive(Clone, PartialEq, Debug)]
    struct Nombre(String);

    /// Backend de memoria: guarda `Option<String>` y cuenta cuántas veces se
    /// invocó `save` (para verificar que los no-ops y la restauración NO
    /// re-guardan). Nada de `Rc`: todo cruza hilos vía `Arc`.
    struct MemBackend {
        slot: Arc<Mutex<Option<String>>>,
        saves: Arc<AtomicUsize>,
    }

    impl MemBackend {
        fn empty() -> Self {
            Self {
                slot: Arc::new(Mutex::new(None)),
                saves: Arc::new(AtomicUsize::new(0)),
            }
        }

        /// Precarga el backend con el texto dado (simula un guardado previo).
        fn with(saved: &str) -> Self {
            let backend = Self::empty();
            *backend.slot.lock().unwrap() = Some(String::from(saved));
            backend
        }

        /// Codec de texto PASSTHROUGH: `Nombre` ↔ `String` tal cual (el
        /// formato lo pone el usuario; aquí es la identidad, así que los
        /// datos string del backend SÍ cargan — un parser numérico dejaría
        /// `load` siempre en `None` y los tests restaurarían vacuamente).
        fn codec(&self) -> PersistCodec<Nombre> {
            let slot = Arc::clone(&self.slot);
            let saves = Arc::clone(&self.saves);
            let save_slot = Arc::clone(&self.slot);
            PersistCodec {
                load: Box::new(move || slot.lock().unwrap().clone().map(Nombre)),
                save: Box::new(move |value: &Nombre| {
                    saves.fetch_add(1, Ordering::SeqCst);
                    *save_slot.lock().unwrap() = Some(value.0.clone());
                }),
            }
        }

        fn saved_text(&self) -> Option<String> {
            self.slot.lock().unwrap().clone()
        }

        fn save_count(&self) -> usize {
            self.saves.load(Ordering::SeqCst)
        }
    }

    /// 1. Restauración: el backend trae "Jose" → `persist` aplica el estado
    ///    guardado al Store (y el anti-eco evita re-guardarlo).
    #[test]
    fn persist_restores_saved_state() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("inicial")), hub);
        let backend = MemBackend::with("Jose");

        let _handle = persist(&store, backend.codec());
        let _ = runtime.drain();
        flush_all(); // la restauración dispara un cambio efectivo

        assert_eq!(store.get().0, "Jose");
        assert_eq!(
            backend.save_count(),
            0,
            "la restauración no re-guarda (anti-eco)"
        );
    }

    /// 2. Si el guardado es IGUAL al estado actual, no hay dispatch: el
    ///    `dispatch` de salto por igualdad no genera notificación (la versión
    ///    del Store no sube).
    #[test]
    fn restoration_skips_if_equal() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("mismo")), hub.clone());
        let version_before = store.signal().version();
        let backend = MemBackend::with("mismo");

        let _handle = persist(&store, backend.codec());
        let pending = runtime.drain();

        assert_eq!(store.get().0, "mismo");
        assert_eq!(
            store.signal().version(),
            version_before,
            "sin cambio: la versión no sube"
        );
        assert!(!pending, "un no-op no deja nada pendiente");
        assert_eq!(backend.save_count(), 0, "el guardado idéntico no re-guarda");
    }

    /// 3. Auto-guardado: un dispatch CON cambio efectivo guarda el nuevo
    ///    estado en el backend; un dispatch SIN cambio (no-op) NO re-guarda.
    #[test]
    fn auto_save_on_effective_change() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("a")), hub);
        let backend = MemBackend::empty();

        let _handle = persist(&store, backend.codec());

        // Cambio efectivo: tras el drenaje el backend recibió el nuevo valor.
        store.dispatch(|s| s.0 = String::from("nuevo"));
        assert!(
            runtime.drain(),
            "cambio efectivo: había notificación pendiente"
        );
        flush_all();
        assert_eq!(backend.saved_text().as_deref(), Some("nuevo"));
        assert_eq!(backend.save_count(), 1);

        // No-op (mismo valor): el backend NO re-guarda.
        store.dispatch(|s| {
            let actual = s.0.clone();
            s.0 = actual;
        });
        assert!(!runtime.drain(), "un no-op no deja nada pendiente");
        assert!(!runtime.has_pending(), "un no-op no deja cursor ni cola");
        assert_eq!(backend.save_count(), 1, "sin cambio efectivo no hay save");
    }

    /// 4. El valor restaurado NO se re-guarda: la entrega es por token AL
    ///    MOMENTO DEL DRENAJE, así que el suscriptor —ya creado entonces— SÍ
    ///    recibe la notificación de la restauración; el anti-eco por valor
    ///    (one-shot) la descarta y el contador no sube (el estado quedó con
    ///    el valor del backend).
    #[test]
    fn no_save_for_restored_value() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("inicial")), hub);
        let backend = MemBackend::with("X");

        let _handle = persist(&store, backend.codec());
        let _ = runtime.drain();
        flush_all();

        assert_eq!(store.get().0, "X", "el estado quedó restaurado");
        assert_eq!(backend.save_count(), 0, "la restauración no dispara save");
    }

    /// 5. `detach` desactiva el auto-guardado: dispatches posteriores no
    ///    llegan al backend y `is_active` pasa a `false`.
    #[test]
    fn detach_stops_saving() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("a")), hub);
        let backend = MemBackend::empty();

        let mut handle = persist(&store, backend.codec());
        assert!(handle.is_active());
        handle.detach();
        assert!(!handle.is_active());

        store.dispatch(|s| s.0 = String::from("otro"));
        let _ = runtime.drain();
        flush_all();
        assert_eq!(backend.save_count(), 0, "detach: ya no guarda");
        assert_eq!(backend.saved_text(), None);
    }

    /// 6. Descartar el handle SIN detach NO desactiva la persistencia: la
    ///    suscripción queda retenida por el propio mecanismo y el backend
    ///    sigue recibiendo cambios.
    #[test]
    fn handle_drop_keeps_persisting() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("a")), hub);
        let backend = MemBackend::empty();

        let handle = persist(&store, backend.codec());
        let _ = handle;

        store.dispatch(|s| s.0 = String::from("vivo"));
        let _ = runtime.drain();
        flush_all();
        assert_eq!(
            backend.saved_text().as_deref(),
            Some("vivo"),
            "drop del handle no desactiva"
        );
        assert_eq!(backend.save_count(), 1);
    }

    /// 7. Una carga AUSENTE (backend vacío: `load` → `None`) se ignora sin
    ///    pánico: el estado inicial queda intacto y no hay guardado.
    #[test]
    fn missing_load_is_ignored() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("inicial")), hub);
        let backend = MemBackend::empty();

        let _handle = persist(&store, backend.codec());
        let _ = runtime.drain();
        flush_all();

        assert_eq!(store.get().0, "inicial", "carga ausente: estado intacto");
        assert_eq!(
            backend.save_count(),
            0,
            "sin carga previa no hay save (ni eco que saltar)"
        );
    }

    /// Colector de errores para los tests de la vía fallible: devuelve el hook
    /// y la lista compartida donde aterrizan los `Display` de cada fallo.
    fn record_errors() -> (ErrorHook, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let hook: ErrorHook = Arc::new(move |error: &PersistError| {
            sink.lock().unwrap().push(error.to_string());
        });
        (hook, seen)
    }

    /// 8. Un fallo de CARGA se reporta al hook y NO despacha: el estado
    ///    inicial del Store queda intacto (a diferencia de v1, donde `None`
    ///    era indistinguible de "no hay datos").
    #[test]
    fn fallible_load_error_keeps_initial_state_and_reports() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("inicial")), hub);
        let (hook, errors) = record_errors();
        let codec = FallibleCodec::<Nombre> {
            load: Box::new(|| Err(PersistError::corrupt("json inválido").with_path("estado.json"))),
            save: Box::new(|_: &Nombre| Ok(())),
        };

        let _handle = persist_fallible(&store, codec, Some(hook));
        let _ = runtime.drain();
        flush_all();

        assert_eq!(
            store.get().0,
            "inicial",
            "un fallo de carga conserva el estado inicial (no se despacha)"
        );
        let errors = errors.lock().unwrap();
        assert_eq!(errors.len(), 1, "el fallo de carga se reporta una vez");
        assert!(errors[0].contains("json inválido"));
        assert!(errors[0].contains("estado.json"));
    }

    /// 9. Un fallo de GUARDADO se reporta al hook y NO corta el auto-guardado:
    ///    el siguiente cambio efectivo con `save` OK persiste.
    #[test]
    fn fallible_save_error_reports_and_keeps_watching() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("a")), hub);
        let (hook, errors) = record_errors();
        let slot = Arc::new(Mutex::new(None::<String>));
        let failures_left = Arc::new(AtomicUsize::new(1));
        let save_slot = Arc::clone(&slot);
        let save_failures = Arc::clone(&failures_left);
        let codec = FallibleCodec::<Nombre> {
            load: Box::new(|| Ok(None)),
            save: Box::new(move |value: &Nombre| {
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

        let _handle = persist_fallible(&store, codec, Some(hook));

        // Primer cambio: `save` falla, no escribe y reporta.
        store.dispatch(|s| s.0 = String::from("boom"));
        assert!(
            runtime.drain(),
            "cambio efectivo: había notificación pendiente"
        );
        flush_all();
        assert_eq!(*slot.lock().unwrap(), None, "el save fallido no escribe");
        assert_eq!(
            errors.lock().unwrap().len(),
            1,
            "el fallo de save se reporta"
        );

        // Segundo cambio: `save` ya funciona; el auto-guardado sigue vivo.
        store.dispatch(|s| s.0 = String::from("ok"));
        assert!(runtime.drain());
        flush_all();
        assert_eq!(
            slot.lock().unwrap().as_deref(),
            Some("ok"),
            "el siguiente cambio se persiste"
        );
        assert_eq!(
            errors.lock().unwrap().len(),
            1,
            "el segundo guardado no falla"
        );
    }

    /// 10. Camino feliz de la vía fallible: `Ok(Some(saved))` restaura igual
    ///     que `persist` y el anti-eco evita re-guardar lo restaurado.
    #[test]
    fn fallible_load_ok_restores() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("inicial")), hub);
        let saves = Arc::new(AtomicUsize::new(0));
        let save_count = Arc::clone(&saves);
        let codec = FallibleCodec::<Nombre> {
            load: Box::new(|| Ok(Some(Nombre(String::from("guardado"))))),
            save: Box::new(move |_: &Nombre| {
                save_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        };

        let _handle = persist_fallible(&store, codec, None);
        let _ = runtime.drain();
        flush_all();

        assert_eq!(store.get().0, "guardado");
        assert_eq!(
            saves.load(Ordering::SeqCst),
            0,
            "la restauración no re-guarda (anti-eco)"
        );
    }

    /// 11. `Ok(None)` (primera ejecución) NO es un error: conserva el estado
    ///     inicial y no invoca el hook de error.
    #[test]
    fn fallible_missing_load_is_not_an_error() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("inicial")), hub);
        let (hook, errors) = record_errors();
        let codec = FallibleCodec::<Nombre> {
            load: Box::new(|| Ok(None)),
            save: Box::new(|_: &Nombre| Ok(())),
        };

        let _handle = persist_fallible(&store, codec, Some(hook));
        let _ = runtime.drain();
        flush_all();

        assert_eq!(store.get().0, "inicial");
        assert!(
            errors.lock().unwrap().is_empty(),
            "sin datos guardados no hay error que reportar"
        );
    }

    /// Guard de limpieza para el test de IO real: aunque un assert falle (y
    /// el panic desenrolle el test), el `Drop` RESTAURA los permisos del
    /// directorio antes de borrarlo (sin restaurar, `remove_dir_all` fallaría
    /// sobre un dir `0o555` y dejaría basura en el temp del sistema).
    #[cfg(unix)]
    struct DirGuard(std::path::PathBuf);

    #[cfg(unix)]
    impl DirGuard {
        /// Restaura permisos y elimina el árbol del directorio de prueba.
        fn cleanup(&self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    impl Drop for DirGuard {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    /// 12. IO REAL: el framework maneja un error de ESCRITURA DE DISCO (un
    ///     directorio sin permisos de escritura, no un stub en memoria) y se
    ///     RECUPERA: reporta el fallo al hook, conserva el estado en memoria,
    ///     no deja escrituras a medias, y cuando los permisos vuelven el
    ///     siguiente cambio SÍ se persiste al archivo (sin errores extra).
    #[test]
    #[cfg(unix)]
    fn disk_write_error_is_reported_and_recovery_persists() {
        use std::os::unix::fs::PermissionsExt;
        use std::path::PathBuf;
        use std::process;
        use std::time::{SystemTime, UNIX_EPOCH};

        use crate::fs_atomic::{read_file, write_atomic};

        // 1. Directorio único (pid + nanos) y archivo dentro.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir: PathBuf =
            std::env::temp_dir().join(format!("ui_rust_persist_io_{}_{nanos}", process::id()));
        std::fs::create_dir_all(&dir).expect("crear dir de prueba");
        let guard = DirGuard(dir.clone());
        let file = dir.join("estado.txt");
        let file_path = file.display().to_string();

        // 2. Codec REAL respaldado por `fs_atomic`: texto passthrough
        //    (`Nombre` ↔ bytes UTF-8). `NotFound` en load = primera vez.
        let load_file = file.clone();
        let save_file = file.clone();
        let load_path = file_path.clone();
        let save_path = file_path.clone();
        let codec = FallibleCodec::<Nombre> {
            load: Box::new(move || match read_file(&load_file) {
                Ok(bytes) => {
                    let text = String::from_utf8(bytes).map_err(|e| {
                        PersistError::corrupt(e.to_string()).with_path(load_path.clone())
                    })?;
                    Ok(Some(Nombre(text)))
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(PersistError::from(error).with_path(load_path.clone())),
            }),
            save: Box::new(move |value: &Nombre| {
                write_atomic(&save_file, value.0.as_bytes())
                    .map_err(|error| PersistError::from(error).with_path(save_path.clone()))
            }),
        };

        // 3. Dir SIN permiso de escritura: el save con write_atomic fallará
        //    con PermissionDenied (el propio write_atomic crea el tmp dentro
        //    del dir, así que el fallo es real del sistema de archivos).
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555))
            .expect("chmod del dir de prueba");

        // 4. Persistencia fallible con hook que acumula los Display.
        let (hook, errors) = record_errors();
        let (hub, runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("inicial")), hub);
        let _handle = persist_fallible(&store, codec, Some(hook));
        let _ = runtime.drain();
        flush_all(); // la carga (NotFound → Ok(None)) no reporta

        // 5. Cambio efectivo → save FALLA (PermissionDenied).
        store.dispatch(|s| s.0 = String::from("con-disco-roto"));
        assert!(
            runtime.drain(),
            "cambio efectivo: había notificación pendiente"
        );
        flush_all();

        let captured = errors.lock().unwrap().clone();
        assert_eq!(
            captured.len(),
            1,
            "el fallo de E/S real se reporta una vez: {captured:?}"
        );
        assert!(
            captured[0].contains("estado.txt"),
            "el reporte menciona la ruta del archivo: {}",
            captured[0]
        );
        assert!(!captured[0].is_empty());
        assert_eq!(
            store.get().0,
            "con-disco-roto",
            "el error de guardado NO revierte el estado en memoria"
        );
        assert!(
            !file.exists(),
            "el save fallido no dejó escrituras a medias"
        );

        // 6. RECUPERACIÓN: permisos restaurados → el siguiente cambio se
        //    persiste de verdad y el hook NO acumula errores extra.
        guard.cleanup();
        std::fs::create_dir_all(&dir).expect("recrear dir con permisos normales");

        store.dispatch(|s| s.0 = String::from("recuperado"));
        assert!(runtime.drain());
        flush_all();

        assert_eq!(
            store.get().0,
            "recuperado",
            "el recovery tampoco altera el estado en memoria"
        );
        let written = read_file(&file).expect("el archivo existe tras la recuperación");
        assert_eq!(
            String::from_utf8(written).as_deref(),
            Ok("recuperado"),
            "el contenido en disco es el estado serializado esperado"
        );
        assert_eq!(
            errors.lock().unwrap().len(),
            1,
            "la recuperación no genera errores nuevos"
        );

        // 7. Limpieza garantizada por el `Drop` de `DirGuard` (y el `cleanup`
        //    explícito de arriba ya dejó permisos normales: borrar no falla).
    }

    // -- Worker, drenaje y clasificación de lectura ------------------------

    use std::sync::mpsc;

    const LONG: Duration = Duration::from_secs(30);

    fn job(run: impl Fn() -> bool + Send + Sync + 'static) -> SaveJob {
        Arc::new(run)
    }

    /// 13. Sin worker, la cola no pierde nada: se informa y, en cuanto se puede
    ///     crear el hilo, el cambio se publica.
    #[test]
    fn spawn_failure_is_reported_and_recovered() {
        let broken = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&broken);
        let writer = Writer::with_spawner(Box::new(move |body| {
            if flag.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("sin hilos"));
            }
            std::thread::spawn(body);
            Ok(())
        }));
        let saves = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&saves);
        let save = job(move || {
            count.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert!(writer.enqueue(SubToken::next(), LONG, 1, save).is_none());
        let report = writer.flush(Instant::now() + LONG);
        assert_eq!(report.status, FlushStatus::WorkerUnavailable);
        assert_eq!((report.pending, saves.load(Ordering::SeqCst)), (1, 0));
        assert_eq!(writer.status(&[]).status, FlushStatus::WorkerUnavailable);

        broken.store(false, Ordering::SeqCst);
        assert!(writer.flush(Instant::now() + LONG).is_completed());
        assert_eq!(saves.load(Ordering::SeqCst), 1);
    }

    /// 14. Si el hilo muere con trabajo pendiente, el flush crea otro.
    #[test]
    fn dead_worker_is_replaced_without_losing_pending_work() {
        let writer = Writer::new();
        let saves = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&saves);
        let save = job(move || {
            count.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert!(writer.enqueue(SubToken::next(), LONG, 1, save).is_none());
        writer.kill_worker();
        let started = Instant::now();
        while writer.is_alive() && started.elapsed() < LONG {
            std::thread::yield_now();
        }
        assert!(!writer.is_alive());
        assert!(writer.flush(Instant::now() + LONG).is_completed());
        assert_eq!(saves.load(Ordering::SeqCst), 1);
        assert_eq!(writer.entry_count(), 0);
    }

    /// 15. 10.000 cambios drenados uno a uno mientras una escritura está
    ///     bloqueada: una sola entrada en espera y solo se publica el último.
    #[test]
    fn burst_during_slow_write_stays_bounded() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(0u32, hub);
        let (entered, on_enter) = mpsc::channel();
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let saved = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&saved);
        let codec = PersistCodec {
            load: Box::new(|| None),
            save: Box::new(move |value: &u32| {
                if *value == 1 {
                    entered.send(()).unwrap();
                    gate.lock().unwrap().recv().unwrap();
                }
                sink.lock().unwrap().push(*value);
            }),
        };
        let mut handle = persist(&store, codec);
        store.dispatch(|v| *v = 1);
        assert_eq!(
            flush_with_timeout(Duration::ZERO).status,
            FlushStatus::TimedOut
        );
        on_enter.recv().unwrap();
        for value in 2..=10_000 {
            store.dispatch(|v| *v = value);
            assert!(runtime.drain());
        }
        assert_eq!(writer().entry_count(), 1);
        assert_eq!(flush_status().status, FlushStatus::Pending);
        release.send(()).unwrap();
        assert!(flush_with_timeout(LONG).is_completed());
        assert_eq!(*saved.lock().unwrap(), [1, 10_000]);
        handle.detach();
    }

    /// 16. Desconectar durante una escritura que termina fallando no deja nada
    ///     aparcado ni vuelve a ejecutar el codec.
    #[test]
    fn detach_during_failing_write_leaves_nothing_behind() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(0u32, hub);
        let (entered, on_enter) = mpsc::channel();
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let codec = FallibleCodec {
            load: Box::new(|| Ok(None)),
            save: Box::new(move |_: &u32| {
                entered.send(()).unwrap();
                gate.lock().unwrap().recv().unwrap();
                Err(PersistError::from(std::io::Error::other("fallo")))
            }),
        };
        let mut handle = persist_fallible(&store, codec, None);
        store.dispatch(|v| *v = 1);
        let _ = flush_with_timeout(Duration::ZERO);
        on_enter.recv().unwrap();
        store.dispatch(|v| *v = 2);
        assert!(handle.detach());
        let _ = runtime.drain();
        release.send(()).unwrap();
        assert!(flush_with_timeout(LONG).is_completed());
        assert!(on_enter.try_recv().is_err(), "sin segunda ejecución");
        assert_eq!(writer().entry_count(), 0);
    }

    /// 17. Un flush pedido desde el hook (hilo del worker) no se espera a sí
    ///     mismo: con un presupuesto enorme retorna de inmediato.
    #[test]
    fn flush_from_the_worker_does_not_deadlock() {
        let (hub, _runtime) = isolated();
        let store = Store::new_in(0u32, hub);
        let own = writer();
        let (reported, on_report) = mpsc::channel();
        let hook: ErrorHook = Arc::new(move |_| {
            let _ = reported.send(own.flush(Instant::now() + LONG).status);
        });
        let codec = FallibleCodec {
            load: Box::new(|| Ok(None)),
            save: Box::new(|_: &u32| Err(PersistError::from(std::io::Error::other("fallo")))),
        };
        let mut handle = persist_fallible(&store, codec, Some(hook));
        store.dispatch(|v| *v = 1);
        let report = flush_with_timeout(LONG);
        assert_eq!(report.status, FlushStatus::WriteFailed);
        assert_eq!(on_report.recv().unwrap(), FlushStatus::Pending);
        handle.detach();
    }

    /// 18. Con el presupuesto de drenaje mínimo, el ciclo de vida guarda el
    ///     estado confirmado, y lo hace incluso si un callback paniquea.
    #[test]
    fn lifecycle_saves_with_partial_drains_and_panicking_callbacks() {
        let (hub, runtime) = isolated();
        runtime.set_drain_budget(crate::state::DrainBudget {
            max_invocations: Some(1),
            max_duration: None,
        });
        let store = Store::new_in(0u32, hub);
        let saved = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&saved);
        let _noise: Vec<_> = (0..20).map(|_| store.signal().subscribe(|_| {})).collect();
        let mut handle = persist(
            &store,
            PersistCodec {
                load: Box::new(|| None),
                save: Box::new(move |value: &u32| sink.lock().unwrap().push(*value)),
            },
        );
        store.dispatch(|v| *v = 1);
        let report = flush_for_lifecycle(|| runtime.has_pending(), || runtime.drain());
        assert!(report.is_completed() && !runtime.has_pending());

        // Drenaje siempre rechazado: no gira sin fin y aun así guarda.
        store.dispatch(|v| *v = 2);
        assert!(flush_for_lifecycle(|| runtime.has_pending(), || false).is_completed());

        store.dispatch(|v| *v = 3);
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            flush_for_lifecycle(|| runtime.has_pending(), || panic!("callback roto"))
        }));
        assert!(unwound.is_err(), "el pánico no se oculta");
        assert_eq!(*saved.lock().unwrap(), [1, 2, 3]);
        handle.detach();
    }

    /// Tras un panic se publica lo capturado antes y nada de lo posterior; la
    /// persistencia sigue sirviendo para cambios nuevos.
    #[test]
    fn after_a_panic_only_captured_state_is_saved() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(0u32, hub);
        let saved = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&saved);
        let mut handle = persist(
            &store,
            PersistCodec {
                load: Box::new(|| None),
                save: Box::new(move |value: &u32| sink.lock().unwrap().push(*value)),
            },
        );
        store.dispatch(|v| *v = 1);
        runtime.drain();
        store.dispatch(|v| *v = 2); // Sin drenar cuando llega el panic.
        assert_eq!(discard_uncaptured(), 1);
        assert_eq!(discard_uncaptured(), 0);
        assert!(flush_captured().is_completed());
        flush_all();
        assert_eq!(*saved.lock().unwrap(), [1]);
        store.dispatch(|v| *v = 3);
        flush_all();
        assert_eq!(*saved.lock().unwrap(), [1, 3]);
        handle.detach();
    }

    /// 19. Soltar el Store antes del drenaje no pierde su último cambio.
    #[test]
    fn dropping_the_store_keeps_its_last_change() {
        let (hub, _runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("a")), hub);
        let backend = MemBackend::empty();
        let mut handle = persist(&store, backend.codec());
        store.dispatch(|s| s.0 = String::from("último"));
        drop(store);
        flush_all();
        assert_eq!(backend.saved_text().as_deref(), Some("último"));
        handle.detach();
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
            let dir = std::env::temp_dir().join(format!(
                "persist_unit_{label}_{}_{}",
                std::process::id(),
                nanos.as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn decode(bytes: &[u8]) -> Result<u32, PersistError> {
        std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| PersistError::corrupt("no numérico"))
    }

    fn u32_codec(path: &Path) -> FallibleCodec<u32> {
        file_codec(path, |v: &u32| Ok(v.to_string().into_bytes()), decode)
    }

    /// 20. Un error transitorio se reintenta; si persiste, se reporta como tal
    ///     y el original queda marcado como no recuperado.
    #[test]
    fn transient_read_errors_are_retried_then_reported() {
        let dir = TempDir::new("transient");
        let path = dir.0.join("estado");
        std::fs::write(&path, "7").unwrap();
        let calls = std::cell::Cell::new(0);
        let busy = || std::io::Error::from(std::io::ErrorKind::WouldBlock);
        let loaded = load_file(&path, decode, |path| {
            calls.set(calls.get() + 1);
            if calls.get() < 3 {
                Err(busy())
            } else {
                std::fs::read(path)
            }
        });
        assert_eq!(loaded.ok().flatten(), Some(7));

        let failure = load_file(&path, decode, |_| Err(busy())).err().unwrap();
        assert_eq!(failure.error.kind(), PersistErrorKind::Transient);
        assert!(failure.unrecovered);

        let eio = load_file(&path, decode, |_| Err(std::io::Error::other("EIO")));
        assert_eq!(eio.err().unwrap().error.kind(), PersistErrorKind::Other);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "7");
    }

    /// 21. Un fallo del decodificador que no prueba corrupción no mueve el
    ///     archivo y bloquea los guardados; si el archivo desaparece, se
    ///     desbloquean.
    #[test]
    fn non_corrupt_decode_error_blocks_saving_until_file_is_gone() {
        let dir = TempDir::new("decode");
        let path = dir.0.join("estado");
        std::fs::write(&path, "cifrado").unwrap();
        let codec = file_codec(
            &path,
            |v: &u32| Ok(v.to_string().into_bytes()),
            |_| Err(PersistError::from(std::io::Error::other("sin clave"))),
        );
        assert_eq!((codec.load)().unwrap_err().kind(), PersistErrorKind::Decode);
        let error = (codec.save)(&1).unwrap_err();
        assert_eq!(error.kind(), PersistErrorKind::Unrecovered);
        assert!(error.to_string().contains("sin clave"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "cifrado");

        std::fs::remove_file(&path).unwrap();
        (codec.save)(&1).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "1");
    }

    /// 22. Rutas ausentes, incorrectas y directorios se distinguen entre sí.
    #[test]
    fn path_problems_are_classified() {
        let dir = TempDir::new("paths");
        let kind = |path: &Path| (u32_codec(path).load)().map_err(|error| error.kind());
        assert_eq!(kind(&dir.0.join("ausente")), Ok(None));
        assert_eq!(kind(&dir.0), Err(PersistErrorKind::IsDirectory));
        std::fs::write(dir.0.join("archivo"), "1").unwrap();
        assert_eq!(
            kind(&dir.0.join("no/existe")),
            Err(PersistErrorKind::InvalidPath)
        );
        #[cfg(unix)]
        {
            assert_eq!(
                kind(&dir.0.join("archivo/estado")),
                Err(PersistErrorKind::InvalidPath)
            );
            let link = dir.0.join("enlace");
            std::os::unix::fs::symlink(dir.0.join("destino"), &link).unwrap();
            assert_eq!(kind(&link), Err(PersistErrorKind::InvalidPath));
        }
        // Un directorio padre creado más tarde permite guardar.
        let late = dir.0.join("tarde/estado");
        let codec = u32_codec(&late);
        assert!((codec.load)().is_err());
        std::fs::create_dir(dir.0.join("tarde")).unwrap();
        (codec.save)(&3).unwrap();
        assert_eq!(std::fs::read_to_string(&late).unwrap(), "3");
    }

    /// 23. Si el archivo corrupto no se puede apartar, tampoco se sobrescribe.
    #[test]
    #[cfg(unix)]
    fn failed_quarantine_blocks_saving() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("quarantine");
        let path = dir.0.join("estado");
        std::fs::write(&path, "basura").unwrap();
        let mode = |mode| {
            std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o555);
        if std::fs::write(dir.0.join("sonda"), "").is_ok() {
            eprintln!("omitido: el usuario actual ignora los permisos (root)");
            return;
        }
        let codec = u32_codec(&path);
        assert_eq!(
            (codec.load)().unwrap_err().kind(),
            PersistErrorKind::Corrupt
        );
        mode(0o755);
        assert_eq!(
            (codec.save)(&1).unwrap_err().kind(),
            PersistErrorKind::Unrecovered
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "basura");
    }

    // -- Desconexión conservando y reconexión -----------------------------

    const NEVER: PersistOptions = PersistOptions {
        debounce: Duration::from_secs(3600),
    };

    fn connect_u32(path: &Path, hub: &Arc<ReactiveHub>) -> (Store<u32>, PersistHandle) {
        let store = Store::new_in(0, Arc::clone(hub));
        let handle = persist_fallible_with_options(&store, u32_codec(path), None, NEVER);
        (store, handle)
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// 24. El reintento de un huérfano fallido no pisa a una captura posterior
    ///     que ya se publicó.
    #[test]
    fn late_orphan_never_overwrites_a_newer_save() {
        let (hub, _runtime) = isolated();
        let backend = Arc::new(Mutex::new(Vec::new()));
        let broken = Arc::new(AtomicBool::new(true));
        let open = |fails: bool| {
            let (sink, broken) = (Arc::clone(&backend), Arc::clone(&broken));
            let codec = FallibleCodec {
                load: Box::new(|| Ok(Some(10u32))),
                save: Box::new(move |v: &u32| {
                    if fails && broken.load(Ordering::SeqCst) {
                        return Err(PersistError::from(std::io::Error::other("lleno")));
                    }
                    sink.lock().unwrap().push(*v);
                    Ok(())
                }),
            }
            .for_destination("late_orphan");
            let store = Store::new_in(0, Arc::clone(&hub));
            let handle = persist_fallible_with_options(&store, codec, None, NEVER);
            (store, handle)
        };
        let (first, mut first_handle) = open(true);
        first.dispatch(|v| *v = 42);
        assert!(first_handle.detach_and_save());
        assert_eq!(flush_with_timeout(LONG).status, FlushStatus::WriteFailed);

        let (second, mut second_handle) = open(false);
        assert_eq!(second.get(), 42, "parte del cambio fallido, no del disco");
        second.dispatch(|v| *v = 43);
        let _ = flush_with_timeout(LONG);
        broken.store(false, Ordering::SeqCst);
        let report = flush_with_timeout(LONG);
        assert!(report.is_completed() && report.orphaned == 0);
        assert_eq!(*backend.lock().unwrap(), [43]);
        second_handle.detach();
    }

    /// 25. Sin identidad de destino, un fallo posterior a la desconexión no se
    ///     reintenta: se informa como descartado y no retiene nada.
    #[test]
    fn anonymous_failed_orphan_is_discarded_observably() {
        let (hub, _runtime) = isolated();
        let attempts = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&attempts);
        let codec = FallibleCodec {
            load: Box::new(|| Ok(None)),
            save: Box::new(move |_: &u32| {
                count.fetch_add(1, Ordering::SeqCst);
                Err(PersistError::from(std::io::Error::other("fallo")))
            }),
        };
        let (hook, errors) = record_errors();
        let store = Store::new_in(0, hub);
        let mut handle = persist_fallible_with_options(&store, codec, Some(hook), NEVER);
        store.dispatch(|v| *v = 1);
        // El worker solo avanza cuando el flush ya espera o el intento terminó.
        assert!(handle.detach_and_save());
        let _ = flush_with_timeout(LONG);
        let report = flush_with_timeout(LONG);
        assert_eq!(
            (report.failed, report.orphaned, report.discarded),
            (0, 0, 1)
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(errors.lock().unwrap().len(), 1);
        assert_eq!(writer().entry_count(), 0);
    }

    /// 26. P008 con huérfanos: lo capturado por una pantalla que no pudo leer
    ///     el original no lo pisa ni tapa su recuperación al reconectar, y
    ///     abrir/cerrar muchas veces no acumula guardados.
    #[test]
    fn unrecovered_original_wins_over_blind_orphans() {
        let dir = TempDir::new("blind");
        let path = dir.0.join("estado");
        std::fs::write(&path, "7").unwrap();
        let (hub, _runtime) = isolated();
        for round in 0..20u32 {
            let codec = file_codec(
                &path,
                |v: &u32| Ok(v.to_string().into_bytes()),
                |_| Err(PersistError::from(std::io::Error::other("sin clave"))),
            );
            let store = Store::new_in(0, Arc::clone(&hub));
            let mut handle = persist_fallible_with_options(&store, codec, None, NEVER);
            assert_eq!(store.get(), round, "no se pierde lo hecho sin el original");
            store.dispatch(|v| *v += 1);
            assert!(handle.detach_and_save());
        }
        let report = flush_with_timeout(LONG);
        assert_eq!(report.status, FlushStatus::WriteFailed);
        assert_eq!((report.failed, report.orphaned), (1, 1));
        assert_eq!(read(&path), "7");

        let (store, mut handle) = connect_u32(&path, &hub);
        assert_eq!(store.get(), 7, "manda el original recuperado");
        assert!(flush_with_timeout(LONG).is_completed());
        assert_eq!(read(&path), "7");
        store.dispatch(|v| *v = 8);
        assert!(handle.detach_and_save());
        assert!(flush_with_timeout(LONG).is_completed());
        assert_eq!(read(&path), "8");
    }

    /// 27. Si la pantalla nueva conecta ANTES de desmontar la anterior, ve sus
    ///     cambios sin drenar, y cerrar la anterior después no la pisa.
    #[test]
    fn overlapping_screens_hand_over_undrained_changes() {
        let dir = TempDir::new("overlap");
        let path = dir.0.join("estado");
        std::fs::write(&path, "10").unwrap();
        let (hub, _runtime) = isolated();
        let (old, mut old_handle) = connect_u32(&path, &hub);
        old.dispatch(|v| *v = 42);
        // Misma ruta escrita de otra forma.
        let alias = dir.0.join(".").join("estado");
        let (new, mut new_handle) = connect_u32(&alias, &hub);
        assert_eq!(new.get(), 42);
        new.dispatch(|v| *v = 43);
        assert!(new_handle.detach_and_save());
        assert!(old_handle.detach_and_save());
        assert!(flush_with_timeout(LONG).is_completed());
        assert_eq!(read(&path), "43");
    }

    /// 28. El descarte explícito de la pantalla reabierta no arrastra lo que la
    ///     anterior pidió conservar.
    #[test]
    fn discarding_a_reopened_screen_keeps_the_previous_save() {
        let dir = TempDir::new("discard_reopened");
        let path = dir.0.join("estado");
        std::fs::write(&path, "10").unwrap();
        let (hub, _runtime) = isolated();
        let (first, mut handle) = connect_u32(&path, &hub);
        first.dispatch(|v| *v = 42);
        assert!(handle.detach_and_save());
        let (second, mut handle) = connect_u32(&path, &hub);
        second.dispatch(|v| *v = 99);
        assert!(handle.detach());
        assert!(flush_with_timeout(LONG).is_completed());
        assert_eq!(read(&path), "42");
    }

    /// 29. Desconectar sin cambios no escribe ni deja nada encolado.
    #[test]
    fn detach_and_save_without_changes_is_silent() {
        let (hub, _runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("a")), hub);
        let backend = MemBackend::empty();
        let mut handle = persist(&store, backend.codec());
        assert!(handle.detach_and_save());
        assert!(!handle.is_active());
        store.dispatch(|s| s.0 = String::from("tarde"));
        flush_all();
        assert_eq!(backend.save_count(), 0);
        assert_eq!(writer().entry_count(), 0);
    }

    /// 30. Un huérfano sobrevive a la muerte del worker.
    #[test]
    fn orphan_survives_worker_death() {
        let (hub, _runtime) = isolated();
        let store = Store::new_in(Nombre(String::from("a")), hub);
        let backend = MemBackend::empty();
        let mut handle = persist(&store, backend.codec());
        writer().kill_worker();
        store.dispatch(|s| s.0 = String::from("b"));
        assert!(handle.detach_and_save());
        assert!(flush_with_timeout(LONG).is_completed());
        assert_eq!(backend.saved_text().as_deref(), Some("b"));
    }

    /// 31. Una publicación que termina MIENTRAS otra conexión carga: la carga
    ///     pudo leer el contenido viejo, así que la captura anunciada antes de
    ///     leer sigue siendo la fuente; y una vez publicada no vuelve a ser
    ///     candidata para conexiones posteriores.
    #[test]
    fn publication_during_load_is_deterministic() {
        use std::sync::mpsc;
        let (hub, _runtime) = isolated();
        let disk = Arc::new(Mutex::new(10u32));
        let (entered_tx, entered) = mpsc::channel::<()>();
        let (release_save, gate) = mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(gate));
        let codec_a = {
            let (disk, gate, entered_tx) = (Arc::clone(&disk), Arc::clone(&gate), entered_tx);
            FallibleCodec {
                load: Box::new({
                    let disk = Arc::clone(&disk);
                    move || Ok(Some(*disk.lock().unwrap()))
                }),
                save: Box::new(move |v: &u32| {
                    let _ = entered_tx.send(());
                    let _ = gate.lock().unwrap().recv();
                    *disk.lock().unwrap() = *v;
                    Ok(())
                }),
            }
            .for_destination("p010_race")
        };
        let store = Store::new_in(0u32, Arc::clone(&hub));
        let mut a = persist_fallible_with_options(&store, codec_a, None, NEVER);
        store.dispatch(|v| *v = 42);
        assert!(a.detach_and_save());
        entered.recv().unwrap(); // escritura de 42 en curso, aún sin publicar

        let (loading_tx, loading) = mpsc::channel::<()>();
        let (release_load, load_gate) = mpsc::channel::<()>();
        let load_gate = Mutex::new(load_gate);
        let stale_disk = Arc::clone(&disk);
        let hub_b = Arc::clone(&hub);
        let connect = std::thread::spawn(move || {
            let codec = FallibleCodec {
                load: Box::new(move || {
                    let stale = *stale_disk.lock().unwrap(); // 10: antes de publicar
                    loading_tx.send(()).unwrap();
                    let _ = load_gate.lock().unwrap().recv();
                    Ok(Some(stale))
                }),
                save: Box::new(|_: &u32| Ok(())),
            }
            .for_destination("p010_race");
            let store = Store::new_in(0u32, hub_b);
            let handle = persist_fallible_with_options(&store, codec, None, NEVER);
            (store.get(), handle)
        });
        loading.recv().unwrap();
        release_save.send(()).unwrap(); // publica 42 durante la carga
        while flush_status().pending > 0 {
            std::thread::yield_now();
        }
        release_load.send(()).unwrap();
        let (restored, mut handle) = connect.join().unwrap();
        assert_eq!(restored, 42, "no se pierde lo publicado durante la carga");
        handle.detach();

        // Ya publicada: una conexión posterior no la ve como pendiente.
        let probe = Store::new_in(0u32, hub);
        let codec = FallibleCodec {
            load: Box::new(|| Ok(Some(5u32))),
            save: Box::new(|_: &u32| Ok(())),
        }
        .for_destination("p010_race");
        let mut probe_handle = persist_fallible_with_options(&probe, codec, None, NEVER);
        assert_eq!(probe.get(), 5, "una captura publicada no restaura");
        probe_handle.detach();
    }
}
