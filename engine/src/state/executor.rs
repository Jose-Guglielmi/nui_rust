//! Ejecutor acotado del motor y sesiones de tareas (R03-B, tramo 2).
//!
//! Este módulo implementa la capa de admisión de bajo nivel que usa el
//! ejecutor global del proceso:
//!
//! - [`PoolConfig`] fija el número de workers, la capacidad de la cola y el
//!   presupuesto de hilos legacy (este último se consume en el tramo 3).
//! - [`ExecutorHandle`] es la concesión pública sobre el pool interno. El pool
//!   concreto (`BoundedPool`) **no** se exporta (D-B-11): solo se instala una
//!   vez con [`install_default_executor`] y se obtiene con
//!   [`default_executor`].
//! - [`SessionHandle`] es una sesión explícita, `Clone + Send + Sync`. Cada
//!   tarea registra su sesión al admitirse; no hay thread-local de admisión.
//! - La sesión headless del proceso se crea con el pool y ninguna `App` la
//!   cierra.
//!
//! # Regla única de liberación de cupos
//!
//! Cada tarea retiene exactamente una unidad de cola desde la admisión hasta
//! que:
//!
//! - el worker gana `CAS Queued → Running` y la convierte en una unidad de
//!   ejecución; o
//! - el retiro/deadline gana `CAS Queued → Finished` y el closure se suelta sin
//!   ejecutarse, liberando la unidad de cola.
//!
//! La unidad de ejecución la libera un guard RAII del worker al retorno físico
//! del closure, también si el closure entra en panic.
//!
//! # Hilos
//!
//! Además de los workers, el pool puede tener hasta tres hilos auxiliares. No
//! ejecutan tareas, no cuentan en el presupuesto de workers y terminan con el pool:
//!
//! - el temporizador ([`DeadlineTimer`]), creado con la primera tarea que trae
//!   plazo;
//! - el de limpieza, creado la primera vez que hay que destruir lo que capturaba
//!   una tarea vencida o cerrada sin ningún worker libre. Así ni el temporizador ni
//!   quien cierra ejecutan destructores de la aplicación;
//! - el de publicación, que solo existe mientras hay algo que publicar: saca de
//!   `Loading` a los recursos que estaban tomados cuando se cerró su sesión. No
//!   espera a ninguno: si vuelve a encontrarlo tomado, lo suelta y termina.
//!
//! Con un worker libre, las dos cosas las hace el worker.
//!
//! # Cierre
//!
//! Un cierre no espera a código de la aplicación más que con su plazo. Por eso no
//! cancela las tareas una por una como lo haría [`TaskHandle::cancel`]:
//!
//! 1. deja de admitir;
//! 2. decide el resultado de **todas** las tareas, sin tomar ningún `L_write`
//!    ([`TaskRecord::decide`]);
//! 3. publica cada recurso que encuentra libre. A los demás los publica el hilo que
//!    los suelte, por medio del pool;
//! 4. espera, con un único plazo desde el principio, a que las tareas retornen y a que
//!    termine esa limpieza.
//!
//! # Locks
//!
//! `L_executor` es el mutex interno de [`BoundedPool`]. Nunca se anida con el
//! lock de señal del `Resource` (tramo 3) ni con el del temporizador. Las esperas
//! de cierre usan la condvar del pool y no mantienen ningún otro lock. Lo único que
//! se toma con él es el mutex del registro de una tarea, que es una hoja.

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use super::task::{
    CancelReason, QueueUnit, TaskHandle, TaskId, TaskOptions, TaskOutcome, TaskRecord, run_claimed,
};
use super::timer::{DeadlineTimer, Garbage, Leftovers, collecting, destroy};

/// Lo que un cierre con un plazo menor espera, como máximo y una sola vez, a que
/// termine su limpieza: publicar un recurso que otro hilo está escribiendo y destruir
/// lo que capturaban las tareas en cola. Normalmente tarda microsegundos.
const CLEANUP_GRACE: Duration = Duration::from_millis(10);

const GUARD_UNRESERVED: u8 = 0;
const GUARD_QUEUED: u8 = 1;
const GUARD_EXECUTING: u8 = 2;

/// Identificador opaco de una sesión de tareas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

impl SessionId {
    fn next() -> Self {
        static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);
        Self(NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// Configuración del pool del motor.
///
/// El primer [`install_default_executor`] fija estos valores para el proceso.
/// Un `PoolConfig` posterior incompatible devuelve
/// [`PoolError::ConfigMismatch`] (D-B-10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolConfig {
    /// Número de workers. Debe ser mayor que cero.
    pub workers: usize,
    /// Capacidad máxima de unidades de cola reservadas. Debe ser mayor que
    /// cero.
    pub queue_capacity: usize,
    /// Presupuesto de hilos legacy de `load_with`; `0` desactiva la API
    /// heredada (D-B-8). Este tramo lo conserva para el tramo 3.
    pub legacy_threads: usize,
}

impl Default for PoolConfig {
    fn default() -> Self {
        let workers = thread::available_parallelism()
            .map(|parallelism| parallelism.get())
            .unwrap_or(1)
            .min(4);
        Self {
            workers,
            queue_capacity: 64,
            legacy_threads: 16,
        }
    }
}

/// Error de creación, presupuesto o configuración del pool.
#[derive(Debug)]
pub enum PoolError {
    /// `PoolConfig::workers` era cero.
    ZeroWorkers,
    /// `PoolConfig::queue_capacity` era cero.
    ZeroQueueCapacity,
    /// No se pudo crear un hilo trabajador.
    ThreadSpawn(std::io::Error),
    /// El presupuesto global de hilos trabajadores está agotado.
    ThreadBudgetExhausted {
        /// Hilos trabajadores vivos en el proceso.
        live: usize,
        /// Límite fijado por el primer `PoolConfig`.
        limit: usize,
    },
    /// Ya hay un pool instalado con otra configuración.
    ConfigMismatch {
        /// Configuración solicitada.
        requested: PoolConfig,
        /// Configuración ya instalada.
        installed: PoolConfig,
    },
}

impl fmt::Display for PoolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroWorkers => write!(formatter, "PoolConfig::workers debe ser mayor que cero"),
            Self::ZeroQueueCapacity => {
                write!(
                    formatter,
                    "PoolConfig::queue_capacity debe ser mayor que cero"
                )
            }
            Self::ThreadSpawn(error) => write!(formatter, "no se pudo crear un worker: {error}"),
            Self::ThreadBudgetExhausted { live, limit } => write!(
                formatter,
                "presupuesto de workers agotado: {live} vivos de {limit}"
            ),
            Self::ConfigMismatch {
                requested,
                installed,
            } => write!(
                formatter,
                "PoolConfig incompatible: solicitado {requested:?}, instalado {installed:?}"
            ),
        }
    }
}

impl std::error::Error for PoolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ThreadSpawn(error) => Some(error),
            _ => None,
        }
    }
}

/// Error de instalación del ejecutor por defecto.
///
/// `ConfigMismatch` conserva D-B-10 con los mismos campos que
/// [`PoolError::ConfigMismatch`]; `Pool` transporta los fallos de creación o
/// presupuesto del pool interno (`ThreadBudgetExhausted`, `ZeroWorkers`, …).
#[derive(Debug)]
pub enum ExecutorInstallError {
    /// Ya hay un ejecutor vivo instalado con la misma configuración.
    AlreadyInstalled,
    /// El ejecutor instalado sigue en uso y no puede reemplazarse.
    InUse,
    /// Ya hay un pool instalado con otra configuración (D-B-10).
    ConfigMismatch {
        /// Configuración solicitada.
        requested: PoolConfig,
        /// Configuración ya instalada.
        installed: PoolConfig,
    },
    /// Fallo al crear el pool (configuración inválida, spawn o presupuesto).
    Pool(PoolError),
}

impl fmt::Display for ExecutorInstallError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyInstalled => {
                write!(formatter, "el ejecutor por defecto ya está instalado")
            }
            Self::InUse => write!(formatter, "el ejecutor por defecto sigue en uso"),
            Self::ConfigMismatch {
                requested,
                installed,
            } => write!(
                formatter,
                "PoolConfig incompatible: solicitado {requested:?}, instalado {installed:?}"
            ),
            Self::Pool(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for ExecutorInstallError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pool(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PoolError> for ExecutorInstallError {
    fn from(error: PoolError) -> Self {
        Self::Pool(error)
    }
}

/// Resultado de una admisión de bajo nivel.
///
/// Hay que mirarlo: un rechazo no deja ningún otro rastro (el estado del `Resource` no
/// cambia), y sin el [`TaskHandle`] no se puede registrar la tarea en un `Scope` ni
/// cancelarla sola. Si de verdad no importa, `let _ = …` lo deja dicho.
#[derive(Debug)]
#[must_use = "la carga pudo ser rechazada, y sin el handle no se puede ligar a un scope"]
pub enum Admission {
    /// Una reserva y un handle. Al retornar puede estar `Queued`, `Running` o
    /// `Finished`; `Queued` es la fase inicial, no una promesa.
    Accepted(TaskHandle),
    /// Sustituye la pendiente anterior del mismo `Resource` (tramo 3).
    Replaced(TaskHandle),
    /// Sin reserva, sin handle y sin cambio visible.
    Rejected(RejectReason),
}

/// Motivo por el que una admisión fue rechazada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    /// La cola ya tenía `queue_capacity` unidades reservadas.
    QueueFull,
    /// La sesión del ejecutor está cerrada.
    ShuttingDown,
    /// El ejecutor no puede atender la tarea: no se pudo crear el pool por
    /// defecto o, si la tarea trae plazo, el hilo que debía vigilarlo.
    ExecutorUnavailable,
}

/// Informe de un cierre de sesión o del ejecutor.
///
/// Cada tarea registrada al empezar cuenta una sola vez en `finished_in_time` o en
/// `still_running`. `cancelled` y `pending_cleanup` dicen algo más de esas mismas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Tareas a las que este cierre aplicó una cancelación lógica.
    pub cancelled: usize,
    /// Tareas registradas que ya no ejecutan nada al retornar: su función retornó
    /// dentro del plazo o se retiraron sin llegar a correr.
    pub finished_in_time: usize,
    /// Tareas registradas que seguían corriendo al retornar. Su resultado se descarta.
    pub still_running: usize,
    /// De las de `finished_in_time`, las que dejaron limpieza sin terminar: un
    /// destructor de lo que capturaban, o un `Resource` que otro hilo está escribiendo
    /// y que sale de `Loading` cuando lo suelte. Termina sola, después.
    pub pending_cleanup: usize,
    /// Hilos legacy vivos; siempre `0` en un cierre de sesión.
    pub legacy_still_running: usize,
    /// Tiempo total consumido por el cierre.
    pub elapsed: Duration,
}

/// Sesión explícita de tareas.
///
/// Es `Clone + Send + Sync`; soltar un clon no cierra la sesión.
#[derive(Clone)]
pub struct SessionHandle {
    id: SessionId,
    pool: Arc<BoundedPool>,
    /// Copia atómica del flag `closed`, legible bajo `L_write` sin tomar
    /// `L_executor` (R-8).
    closed: Arc<AtomicBool>,
}

impl SessionHandle {
    /// Identificador opaco de la sesión.
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Indica si la sesión ya dejó de admitir tareas.
    ///
    /// Lee el flag atómico: es seguro llamarlo bajo `L_write` (la admisión lo
    /// hace en el paso (b)).
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Cierra la sesión con un plazo total único.
    ///
    /// Deja de admitir tareas, retira o cancela todas las registradas y espera
    /// sin locks a que terminen físicamente o venza el plazo. Si se llama desde
    /// un worker de esta sesión, no se espera a sí mismo.
    ///
    /// # Qué vale cuando retorna
    ///
    /// * Ninguna tarea en cola llega a ejecutarse y ninguna de la sesión publica un
    ///   resultado que no estuviera ya aceptado.
    /// * Una tarea que ignora la cancelación **sigue corriendo**: ocupa su worker y
    ///   cuenta en `still_running`. Lo que haga fuera de la app no se deshace.
    /// * Los `Resource` salieron de `Loading`, salvo los que otro hilo esté
    ///   escribiendo en ese momento: esos salen cuando los suelte, y cualquier
    ///   operación posterior sobre ellos ya los encuentra cancelados.
    ///
    /// Cerrar no borra datos: para eso está
    /// [`Resource::reset`](super::resource::Resource::reset).
    ///
    /// # Plazo
    ///
    /// Es el máximo que se espera a las tareas entre todas, no a cada una, y no
    /// depende de que nadie coopere: ni una tarea, ni quien tenga tomado un recurso,
    /// ni un destructor. Con un plazo menor de 10 ms se espera hasta 10 ms, una sola
    /// vez y solo si hace falta, a que termine la limpieza; lo que quede está en
    /// `pending_cleanup`. No es tiempo real: se suma lo que tarde el sistema en
    /// devolver el procesador.
    ///
    /// Lo que capturaban las tareas en cola se destruye en un hilo del pool, no en
    /// este.
    pub fn close(&self, deadline: Duration) -> ShutdownReport {
        self.close_inner(deadline, None)
    }

    /// Cierra la sesión sin esperar a las tareas que siguen ejecutándose
    /// (TAREA 010-C).
    ///
    /// Hace lo mismo que [`Self::close`] con plazo cero: la sesión deja de
    /// admitir tareas en esta llamada, las encoladas se retiran sin correr y
    /// las activas reciben la cancelación cooperativa. No espera a ninguna; a la
    /// limpieza, lo mismo que `close`.
    ///
    /// Si quedan tareas activas, la sesión sigue registrada en el pool hasta
    /// que la última retorna; entonces el propio worker la retira e invoca
    /// `on_residual_done` una sola vez, fuera de los locks del pool. Si no
    /// queda ninguna, `on_residual_done` se suelta sin llamarse. Un segundo
    /// cierre no reemplaza el aviso del primero.
    pub(crate) fn close_detached(&self, on_residual_done: ResidualCallback) -> ShutdownReport {
        self.close_inner(Duration::ZERO, Some(on_residual_done))
    }

    /// Empieza a vigilar el plazo de una tarea ya admitida. Va después de la
    /// decisión de slot y del encolado: un plazo muy corto no debe convertir la
    /// admisión en un rechazo.
    pub(crate) fn arm_deadline(&self, record: &Arc<TaskRecord>) {
        self.pool.timer.arm(record);
    }

    /// Carga actual del pool de esta sesión.
    pub(crate) fn executor_load(&self) -> ExecutorLoad {
        ExecutorHandle {
            pool: Arc::clone(&self.pool),
        }
        .load()
    }

    fn close_inner(&self, deadline: Duration, detach: Option<ResidualCallback>) -> ShutdownReport {
        let start = Instant::now();
        {
            let mut state = lock(&self.pool.state);
            self.closed.store(true, Ordering::Release);
            if let Some(session) = state.sessions.get_mut(&self.id) {
                session.closed = true;
            }
            self.pool.wake.notify_all();
        }
        #[cfg(test)]
        test_support::pause(test_support::PausePoint::CloseAfterMark);
        let tasks = {
            let state = lock(&self.pool.state);
            state
                .sessions
                .get(&self.id)
                .map(|session| session.tasks.values().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let cancelled = self.pool.cancel_all(&tasks);
        let (mut state, mut report) = self.pool.wait_closed(start, deadline, &tasks, |_| false);
        report.cancelled = cancelled;
        // La sesión espera a lo que corre, no a los destructores de lo que nunca
        // corrió: esas tareas ya terminaron y las cuenta `pending_cleanup`.
        {
            let PoolState {
                sessions,
                queued_tasks,
                ..
            } = &mut *state;
            if let Some(session) = sessions.get_mut(&self.id) {
                session
                    .tasks
                    .retain(|id, record| !(record.is_finished() && queued_tasks.contains(id)));
            }
        }
        // C-9: una sesión cerrada y sin tareas no se retiene en el mapa.
        let done = remove_session_if_empty(&mut state, self.id);
        let mut unused = None;
        if let Some(callback) = detach {
            match state.sessions.get_mut(&self.id) {
                Some(session) if session.detached.is_none() && !session.tasks.is_empty() => {
                    session.detached = Some(Detached {
                        requested: start,
                        residual: session.tasks.len(),
                        callback,
                    });
                }
                _ => unused = Some(callback),
            }
        }
        drop(state);
        drop(unused);
        notify_residual_done(done);
        report.elapsed = start.elapsed();
        report
    }
}

/// Aviso de fin de las tareas residuales de una sesión cerrada sin espera.
pub(crate) type ResidualCallback = Box<dyn FnOnce(ResidualDone) + Send>;

/// Datos del aviso residual (TAREA 010-C).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResidualDone {
    /// Sesión ya retirada del pool.
    pub(crate) session: SessionId,
    /// Tareas registradas en la sesión cuando su cierre retornó.
    pub(crate) residual: usize,
    /// Tiempo real entre la solicitud de cierre y el fin de la última tarea.
    pub(crate) total: Duration,
}

/// Cierre sin espera todavía pendiente de sus tareas residuales.
struct Detached {
    requested: Instant,
    residual: usize,
    callback: ResidualCallback,
}

/// Invoca el aviso residual fuera de los locks del pool. Un panic del aviso
/// no debe llegar al worker que lo ejecuta.
fn notify_residual_done(done: Option<(SessionId, Detached)>) {
    if let Some((session, detached)) = done {
        let report = ResidualDone {
            session,
            residual: detached.residual,
            total: detached.requested.elapsed(),
        };
        let callback = detached.callback;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || callback(report)));
    }
}

/// Carga del pool, para hacer visible la saturación (TAREA 010-C).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExecutorLoad {
    /// Workers del pool.
    pub(crate) workers: usize,
    /// Tareas ejecutándose ahora, de cualquier sesión.
    pub(crate) executing: usize,
    /// Unidades de cola reservadas.
    pub(crate) queued: usize,
    /// Capacidad de la cola.
    pub(crate) queue_capacity: usize,
    /// Sesiones cerradas que esperan el fin de sus tareas residuales.
    pub(crate) closed_sessions: usize,
    /// Tareas registradas en esas sesiones cerradas.
    pub(crate) residual_tasks: usize,
}

/// Concesión pública sobre el pool interno del motor.
#[derive(Clone)]
pub struct ExecutorHandle {
    pool: Arc<BoundedPool>,
}

impl ExecutorHandle {
    /// Abre una sesión nueva sobre el pool.
    ///
    /// Si el pool ya está apagándose, la sesión nace cerrada.
    pub fn open_session(&self) -> SessionHandle {
        let (id, closed_flag) = {
            let mut state = lock(&self.pool.state);
            let id = SessionId::next();
            let closed = state.shutting_down;
            let closed_flag = Arc::new(AtomicBool::new(closed));
            state.sessions.insert(
                id,
                SessionState {
                    closed,
                    closed_flag: Arc::clone(&closed_flag),
                    tasks: HashMap::new(),
                    detached: None,
                },
            );
            (id, closed_flag)
        };
        SessionHandle {
            id,
            pool: Arc::clone(&self.pool),
            closed: closed_flag,
        }
    }

    /// Apaga el pool con un plazo total único y devuelve el informe agregado.
    pub fn shutdown(&self, deadline: Duration) -> ShutdownReport {
        self.pool.shutdown(deadline)
    }

    /// Sesión headless del pool; ninguna `App` la cierra.
    #[allow(dead_code)]
    pub(crate) fn headless_session(&self) -> SessionHandle {
        let (id, closed) = {
            let state = lock(&self.pool.state);
            let id = state
                .headless
                .expect("el pool siempre tiene una sesión headless");
            let closed = state
                .sessions
                .get(&id)
                .map(|session| Arc::clone(&session.closed_flag))
                .unwrap_or_else(|| Arc::new(AtomicBool::new(true)));
            (id, closed)
        };
        SessionHandle {
            id,
            pool: Arc::clone(&self.pool),
            closed,
        }
    }

    /// Carga actual del pool (lectura bajo `L_executor`, sin esperas).
    pub(crate) fn load(&self) -> ExecutorLoad {
        let state = lock(&self.pool.state);
        let mut load = ExecutorLoad {
            workers: self.pool.config.workers,
            executing: state.executing_tasks.len(),
            queued: state.queued(),
            queue_capacity: self.pool.config.queue_capacity,
            ..ExecutorLoad::default()
        };
        for session in state.sessions.values().filter(|session| session.closed) {
            load.closed_sessions += 1;
            load.residual_tasks += session.tasks.len();
        }
        load
    }

    #[cfg(test)]
    pub(crate) fn counters(&self) -> PoolCounters {
        let state = lock(&self.pool.state);
        PoolCounters {
            queued: state.queued(),
            enqueued: state.queue.len(),
            enqueued_total: state.enqueued_total,
            executing: state.executing_tasks.len(),
            live_workers: state.live_threads,
            max_executing: state.max_executing,
        }
    }

    #[cfg(test)]
    pub(crate) fn session_count(&self) -> usize {
        lock(&self.pool.state).sessions.len()
    }

    #[cfg(test)]
    pub(crate) fn timer(&self) -> &Arc<DeadlineTimer> {
        &self.pool.timer
    }

    /// (tests) Hilos auxiliares vivos: temporizador y limpieza.
    #[cfg(test)]
    pub(crate) fn helper_threads(&self) -> usize {
        lock(&self.pool.state).helper_threads
    }

    /// (tests) Workers esperando trabajo.
    #[cfg(test)]
    pub(crate) fn idle_workers(&self) -> usize {
        lock(&self.pool.state).idle_workers
    }

    /// (tests) Lotes a la espera de destruirse.
    #[cfg(test)]
    pub(crate) fn trash(&self) -> usize {
        lock(&self.pool.state).trash.len()
    }

    /// (tests) Hace fallar la creación de hilos auxiliares.
    #[cfg(test)]
    pub(crate) fn fail_helpers(&self, fail: bool) {
        self.pool.fail_helpers.store(fail, Ordering::SeqCst);
    }

    /// (tests) Hace pasar el reloj simulado: vence lo que tenga plazo hasta `now`.
    #[cfg(test)]
    pub(crate) fn tick(&self, now: Instant) {
        self.pool
            .timer
            .tick(now, |garbage| self.pool.dispose(garbage));
    }
}

/// Reserva y registro de la admisión (paso (a), §7.2).
///
/// Todavía **no** encola: B-U2 puede usar la reserva para instalar una
/// pendiente en el slot y encolarla recién en la promoción.
pub(crate) struct Reservation {
    pool: Arc<BoundedPool>,
    session: SessionId,
    record: Arc<TaskRecord>,
}

impl Reservation {
    /// Registro admitido, para la decisión de slot/época del llamador.
    #[allow(dead_code)]
    pub(crate) fn record(&self) -> Arc<TaskRecord> {
        Arc::clone(&self.record)
    }
}

/// Paso (a): comprueba la sesión, reserva una unidad de cola y registra el
/// `TaskRecord` en la sesión. Devuelve la reserva sin encolar.
pub(crate) fn reserve_and_register<F>(
    session: &SessionHandle,
    options: TaskOptions,
    task: F,
) -> Result<Reservation, RejectReason>
where
    F: FnOnce() -> TaskOutcome + Send + 'static,
{
    let pool = Arc::clone(&session.pool);
    if options.deadline.is_some() {
        pool.ensure_timer()?;
    }
    let guard = Arc::new(TaskGuard::new(Arc::downgrade(&pool), session.id));
    let job = {
        let guard = Arc::clone(&guard);
        Box::new(move || {
            guard.begin_execution();
            task()
        })
    };
    let unit: Arc<dyn QueueUnit> = Arc::clone(&guard) as _;
    let record = Arc::new(TaskRecord::with_unit(
        job,
        Some(unit),
        options,
        Instant::now(),
    ));
    guard.attach(record.id());
    // Una pendiente no se encola hasta su promoción (F-2); el enganche
    // reconstruye la reserva (pool + sesión + registro) en ese instante.
    {
        let hook_pool = Arc::downgrade(&pool);
        let hook_session = session.id;
        record.set_enqueue_hook(Box::new(move |record: &Arc<TaskRecord>| {
            if let Some(pool) = hook_pool.upgrade() {
                let _ = enqueue(Reservation {
                    pool,
                    session: hook_session,
                    record: Arc::clone(record),
                });
            }
        }));
    }

    let mut state = lock(&pool.state);
    let open = !state.shutting_down
        && state
            .sessions
            .get(&session.id)
            .is_some_and(|session| !session.closed);
    if !open {
        return Err(RejectReason::ShuttingDown);
    }
    if state.queued() >= pool.config.queue_capacity {
        return Err(RejectReason::QueueFull);
    }
    guard.reserve();
    state.queued_tasks.insert(record.id());
    state.task_sessions.insert(record.id(), session.id);
    if let Some(session_state) = state.sessions.get_mut(&session.id) {
        session_state.tasks.insert(record.id(), Arc::clone(&record));
    }
    drop(state);
    // Desde aquí el único dueño del guard es el closure: si el retiro gana
    // antes de ejecutarse, su `Drop` libera la reserva de cola.
    drop(guard);
    Ok(Reservation {
        pool,
        session: session.id,
        record,
    })
}

/// Paso (c): encola una reserva vigente, sin distinguir el rechazo.
///
/// Es la vía de la promoción de una pendiente (el resultado se ignora) y de
/// tests de bajo nivel. Si la sesión se cerró entre (b) y este punto, el
/// registro se cancela como en un cierre y no se retiene en la cola; en ese caso
/// devuelve un `Accepted(Finished)`. No espera a quien esté escribiendo el recurso:
/// promueven también el temporizador y quien cierra una sesión. El camino de admisión
/// con contrato de rechazo ([`submit`], `Resource`) usa [`enqueue_checked`].
pub(crate) fn enqueue(reservation: Reservation) -> Admission {
    let pool = Arc::clone(&reservation.pool);
    match enqueue_inner(reservation) {
        Ok(admission) => admission,
        Err((_reason, record)) => {
            if record.decide(CancelReason::Shutdown) {
                pool.publish(&record);
            }
            Admission::Accepted(TaskHandle::from_record(record))
        }
    }
}

/// Variante de [`enqueue`] para la admisión del `Resource` (N-5).
///
/// Si la sesión se cerró entre (b) y (c), devuelve
/// `Err(RejectReason::ShuttingDown)` en lugar de un `Accepted(Finished)`: la
/// admisión no promete una tarea que el cierre ya retiró. El registro se
/// retira igualmente (restauración por época incluida) antes de responder.
pub(crate) fn enqueue_checked(reservation: Reservation) -> Result<Admission, RejectReason> {
    enqueue_inner(reservation).map_err(|(reason, record)| {
        // N-5: gane quien gane el retiro, el ganador restaura por época y no
        // queda `Loading` huérfano. Una admisión ya espera a su recurso.
        let _ = record.cancel_with(CancelReason::Shutdown);
        reason
    })
}

fn enqueue_inner(reservation: Reservation) -> Result<Admission, (RejectReason, Arc<TaskRecord>)> {
    let Reservation {
        pool,
        session,
        record,
    } = reservation;
    #[cfg(test)]
    test_support::pause(test_support::PausePoint::AfterRegister);
    let mut state = lock(&pool.state);
    let open = !state.shutting_down
        && state
            .sessions
            .get(&session)
            .is_some_and(|session| !session.closed);
    if !open {
        drop(state);
        return Err((RejectReason::ShuttingDown, record));
    }
    if record.is_finished() {
        drop(state);
        // DA-3/N-5: la tarea se retiró entre (b) y (c) (cancelación explícita,
        // cierre o deadline). No se encola ni se responde `Accepted` sobre un
        // registro ya terminado: la admisión rechaza y el ganador del retiro
        // ya liberó la reserva exactamente una vez. `enqueue` conserva la
        // semántica histórica de `submit` mapeando este `Err` a `Accepted`.
        return Err((RejectReason::ShuttingDown, record));
    }
    state.queue.push_back(Arc::clone(&record));
    #[cfg(test)]
    {
        state.enqueued_total += 1;
    }
    pool.wake.notify_all();
    drop(state);
    Ok(Admission::Accepted(TaskHandle::from_record(record)))
}

/// Admite una tarea en la sesión indicada.
///
/// Es la admisión de bajo nivel que el `Resource` usará en el tramo 3. Bajo
/// `L_executor` comprueba la sesión, reserva una unidad de cola y registra el
/// `TaskRecord`; después encola de forma infalible. Si la cola está llena
/// devuelve [`RejectReason::QueueFull`] sin cambios.
#[allow(dead_code)]
pub(crate) fn submit<F>(session: &SessionHandle, options: TaskOptions, task: F) -> Admission
where
    F: FnOnce() -> TaskOutcome + Send + 'static,
{
    // U3-1: misma semántica que `enqueue_checked` (N-5). Si la sesión se
    // cerró o el registro terminó entre (b) y (c), la admisión responde
    // `Rejected(ShuttingDown)` en vez de prometer una tarea ya retirada.
    let reservation = match reserve_and_register(session, options, task) {
        Ok(reservation) => reservation,
        Err(reason) => return Admission::Rejected(reason),
    };
    let record = reservation.record();
    match enqueue_checked(reservation) {
        Ok(admission) => {
            session.arm_deadline(&record);
            admission
        }
        Err(reason) => Admission::Rejected(reason),
    }
}

/// Pool interno del motor. No se exporta (D-B-11, R-9).
pub(crate) struct BoundedPool {
    config: PoolConfig,
    state: Mutex<PoolState>,
    wake: Condvar,
    timer: Arc<DeadlineTimer>,
    /// (tests) Hace fallar la creación de hilos auxiliares.
    #[cfg(test)]
    fail_helpers: AtomicBool,
}

impl BoundedPool {
    fn new(config: PoolConfig) -> Result<Arc<Self>, PoolError> {
        if config.workers == 0 {
            return Err(PoolError::ZeroWorkers);
        }
        if config.queue_capacity == 0 {
            return Err(PoolError::ZeroQueueCapacity);
        }
        let pool = Arc::new(Self {
            config,
            state: Mutex::new(PoolState::default()),
            wake: Condvar::new(),
            timer: DeadlineTimer::new(),
            #[cfg(test)]
            fail_helpers: AtomicBool::new(false),
        });
        {
            let mut state = lock(&pool.state);
            let headless = SessionId::next();
            state.sessions.insert(headless, SessionState::default());
            state.headless = Some(headless);
        }
        for index in 0..config.workers {
            if let Err(error) = reserve_worker(config.workers) {
                pool.stop_started_workers();
                return Err(error);
            }
            {
                let mut state = lock(&pool.state);
                state.live_threads += 1;
            }
            let worker_pool = Arc::clone(&pool);
            let spawned = thread::Builder::new()
                .name(format!("nui-worker-{index}"))
                .spawn(move || worker_loop(worker_pool));
            if let Err(error) = spawned {
                let _ = LIVE_PROCESS_WORKERS.fetch_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |live| Some(live.saturating_sub(1)),
                );
                {
                    let mut state = lock(&pool.state);
                    state.live_threads = state.live_threads.saturating_sub(1);
                }
                pool.stop_started_workers();
                return Err(PoolError::ThreadSpawn(error));
            }
        }
        Ok(pool)
    }

    fn is_shutdown(&self) -> bool {
        lock(&self.state).shutting_down
    }

    fn stop_started_workers(&self) {
        {
            let mut state = lock(&self.state);
            state.shutting_down = true;
            self.wake.notify_all();
        }
        let start = Instant::now();
        let mut state = lock(&self.state);
        while state.live_threads > 0 {
            let remaining = Duration::from_secs(5).saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break;
            }
            let (guard, _) = self
                .wake
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            state = guard;
        }
    }

    fn shutdown(self: &Arc<Self>, deadline: Duration) -> ShutdownReport {
        let start = Instant::now();
        let tasks = {
            let mut state = lock(&self.state);
            state.shutting_down = true;
            for session in state.sessions.values_mut() {
                session.closed = true;
                session.closed_flag.store(true, Ordering::Release);
            }
            let tasks = state
                .sessions
                .values()
                .flat_map(|session| session.tasks.values().cloned())
                .collect::<Vec<_>>();
            self.wake.notify_all();
            tasks
        };
        let cancelled = self.cancel_all(&tasks);
        // Todas las tareas registradas ya tienen resultado: no quedan plazos.
        self.timer.close();
        // Un hilo del propio pool (una tarea, un destructor) no se espera a sí mismo.
        let (own_worker, own_helper) = match POOL_THREAD.get() {
            Some((pool, worker)) if pool == self.address() => (worker, !worker),
            _ => (false, false),
        };
        let threads_alive = |state: &PoolState| {
            state.live_threads > usize::from(own_worker)
                || state.helper_threads > usize::from(own_helper)
        };
        let (state, report) = self.wait_closed(start, deadline, &tasks, threads_alive);
        drop(state);
        ShutdownReport {
            cancelled,
            // I-26: el cierre de proceso reporta los hilos legacy vivos.
            legacy_still_running: super::legacy::active_legacy_threads(),
            elapsed: start.elapsed(),
            ..report
        }
    }

    /// Identidad del pool para sus propios hilos, que lo mantienen vivo.
    fn address(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    /// Cancela todas las tareas de un cierre sin esperar a nadie. Devuelve cuántas
    /// canceló esta llamada.
    fn cancel_all(self: &Arc<Self>, tasks: &[Arc<TaskRecord>]) -> usize {
        let mut cancelled = 0;
        // Primero se deciden todas. Publicar una puede promover a otra: así ninguna
        // de las que se cierran llega a promoverse, y todas quedan sin poder publicar
        // aunque la primera tenga el recurso tomado.
        let decided = tasks
            .iter()
            .map(|record| {
                let garbage = collecting(|| {
                    cancelled += usize::from(record.decide(CancelReason::Shutdown));
                });
                (record.id(), garbage)
            })
            .collect();
        if cancelled > 0 {
            // De una vez: soltarlas una por una recorre la cola cada vez.
            lock(&self.state)
                .queue
                .retain(|record| !record.is_finished());
        }
        self.dispose(decided);
        #[cfg(test)]
        test_support::pause(test_support::PausePoint::CloseDecided);
        let published = tasks
            .iter()
            .map(|record| (record.id(), collecting(|| self.publish(record))))
            .collect();
        self.dispose(published);
        cancelled
    }

    /// Publica la cancelación ya decidida de `record`, sin esperar a quien tenga su
    /// recurso: si está tomado, lo retoma el pool cuando se suelte. Repetirlo no hace
    /// nada.
    fn publish(self: &Arc<Self>, record: &Arc<TaskRecord>) {
        if super::signal::inside_reducer() {
            // Se cierra desde un reductor: este hilo no puede escribir ninguna señal.
            if record.is_unpublished() {
                self.publish_later(Arc::clone(record));
            }
            return;
        }
        let _ = record.try_publish(&|| {
            let (pool, record) = (Arc::clone(self), Arc::clone(record));
            Box::new(move || pool.publish_later(record))
        });
    }

    /// Encarga [`Self::publish`] a un hilo del pool. Lo llama el hilo que suelta el
    /// recurso: solo encola y despierta. Crea el hilo de publicación si no hay ningún
    /// worker libre; si no se puede, lo hará el próximo que se libere.
    fn publish_later(self: &Arc<Self>, record: Arc<TaskRecord>) {
        let needs_publisher = {
            let mut state = lock(&self.state);
            state.unpublished.push_back(record);
            self.wake.notify_all();
            state.idle_workers == 0 && !std::mem::replace(&mut state.publisher, true)
        };
        if needs_publisher
            && self
                .spawn_helper("nui-cierre", |pool| {
                    let mut state = lock(&pool.state);
                    while let Some(record) = state.unpublished.pop_front() {
                        state = pool.publish_next(state, record);
                    }
                    state.publisher = false;
                })
                .is_err()
        {
            lock(&self.state).publisher = false;
        }
    }

    /// Publica una de las encargadas y avisa a los cierres que esperan.
    fn publish_next<'a>(
        self: &'a Arc<Self>,
        state: MutexGuard<'a, PoolState>,
        record: Arc<TaskRecord>,
    ) -> MutexGuard<'a, PoolState> {
        drop(state);
        let garbage = collecting(|| self.publish(&record));
        self.dispose(vec![(record.id(), garbage)]);
        let state = lock(&self.state);
        self.wake.notify_all();
        state
    }

    /// Espera de un cierre, con un único plazo contado desde `start`: a que `tasks`
    /// dejen de ejecutarse, y `others` de ser cierto, hasta `deadline`; a que termine
    /// su limpieza, hasta [`CLEANUP_GRACE`] si el plazo es menor.
    fn wait_closed<'a>(
        self: &'a Arc<Self>,
        start: Instant,
        deadline: Duration,
        tasks: &[Arc<TaskRecord>],
        others: impl Fn(&PoolState) -> bool,
    ) -> (MutexGuard<'a, PoolState>, ShutdownReport) {
        let caller = thread::current().id();
        // Quien cierra desde un reductor tiene un recurso tomado: no se espera a sí
        // mismo.
        let can_publish = !super::signal::inside_reducer();
        let mut state = lock(&self.state);
        let own = state.thread_sessions.get(&caller).map(|(_, task)| *task);
        // Lo que ya terminó no vuelve atrás: cada despertar sigue donde quedó.
        let mut running = tasks
            .iter()
            .filter(|record| Some(record.id()) != own)
            .peekable();
        let mut cleaning = tasks.iter().peekable();
        loop {
            while running
                .next_if(|record| !state.is_running(record))
                .is_some()
            {}
            while cleaning
                .next_if(|record| {
                    !(state.keeps_captures(record, caller)
                        || can_publish && record.is_unpublished())
                })
                .is_some()
            {}
            let limit = if cleaning.peek().is_some() {
                deadline.max(CLEANUP_GRACE)
            } else if running.peek().is_some() || others(&state) {
                deadline
            } else {
                break;
            };
            let remaining = limit.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break;
            }
            (state, _) = self
                .wake
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let mut report = ShutdownReport::default();
        for record in tasks {
            if !record.is_finished() {
                report.still_running += 1;
                continue;
            }
            report.finished_in_time += 1;
            report.pending_cleanup +=
                usize::from(state.keeps_captures(record, caller) || record.is_unpublished());
        }
        (state, report)
    }

    /// Crea el hilo temporizador si todavía no existe.
    fn ensure_timer(self: &Arc<Self>) -> Result<(), RejectReason> {
        self.timer
            .ensure_running(|| {
                self.spawn_helper("nui-plazos", |pool| {
                    pool.timer.run(|garbage| pool.dispose(garbage));
                })
            })
            .map_err(|_| RejectReason::ExecutorUnavailable)
    }

    /// Crea un hilo auxiliar que termina con el pool.
    fn spawn_helper(
        self: &Arc<Self>,
        name: &str,
        body: impl FnOnce(&Arc<Self>) + Send + 'static,
    ) -> std::io::Result<()> {
        #[cfg(test)]
        if self.fail_helpers.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("hilo auxiliar inyectado"));
        }
        lock(&self.state).helper_threads += 1;
        // El closure es dueño de la salida: también descuenta si el hilo no se
        // llega a crear.
        let exit = HelperExit(Arc::clone(self));
        thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                POOL_THREAD.set(Some((exit.0.address(), false)));
                body(&exit.0);
            })
            .map(drop)
    }

    /// Recibe lo que el temporizador o un cierre no deben destruir y despierta a
    /// quien pueda hacerlo. Las capturas de una tarea vencida o cerrada siguen
    /// ocupando su unidad de cola hasta que se sueltan.
    fn dispose(self: &Arc<Self>, mut garbage: Leftovers) {
        garbage.retain(|(_, garbage)| !garbage.is_empty());
        if garbage.is_empty() {
            return;
        }
        let needs_cleaner = {
            let mut state = lock(&self.state);
            state.trash.extend(garbage);
            self.wake.notify_all();
            state.needs_cleaner()
        };
        if needs_cleaner {
            self.start_cleaner();
        }
    }

    /// Crea el hilo de limpieza que pidió [`PoolState::needs_cleaner`].
    fn start_cleaner(self: &Arc<Self>) {
        // Si no se puede crear, lo destruirá el próximo worker que se libere.
        if self.spawn_helper("nui-limpieza", cleaner_loop).is_err() {
            lock(&self.state).cleaner = false;
        }
    }

    /// Destruye un lote que ya se sacó de la basura, con el lock suelto.
    fn destroy_next<'a>(
        &'a self,
        mut state: MutexGuard<'a, PoolState>,
        (task, garbage): (TaskId, Vec<Garbage>),
    ) -> MutexGuard<'a, PoolState> {
        let thread = thread::current().id();
        state.destroying.push((thread, task));
        drop(state);
        destroy(garbage);
        let mut state = lock(&self.state);
        state.destroying.retain(|entry| *entry != (thread, task));
        self.wake.notify_all();
        state
    }

    fn release_execution_for_task(&self, task: TaskId) {
        let mut state = lock(&self.state);
        let session = state.task_sessions.remove(&task);
        state.executing_tasks.remove(&task);
        let mut done = None;
        if let Some(session_id) = session {
            let _ = state
                .sessions
                .get_mut(&session_id)
                .map(|session| session.tasks.remove(&task));
            done = remove_session_if_empty(&mut state, session_id);
        }
        self.wake.notify_all();
        drop(state);
        notify_residual_done(done);
    }
}

/// Constructor de pool para tests de otros módulos internos (por ejemplo,
/// `slot::b59`); comparte el presupuesto global de workers.
#[cfg(test)]
pub(crate) fn test_executor(config: PoolConfig) -> ExecutorHandle {
    let pool = BoundedPool::new(config).expect("crear pool de prueba");
    ExecutorHandle { pool }
}

#[derive(Default)]
struct PoolState {
    queue: VecDeque<Arc<TaskRecord>>,
    queued_tasks: HashSet<TaskId>,
    /// De ellas, las retiradas cuyo closure va a destruir otro hilo: siguen contando como
    /// limpieza pendiente, pero no ocupan lugar.
    retired: HashSet<TaskId>,
    executing_tasks: HashSet<TaskId>,
    max_executing: usize,
    live_threads: usize,
    /// Workers esperando trabajo.
    idle_workers: usize,
    /// Hilos auxiliares vivos (temporizador y limpieza).
    helper_threads: usize,
    /// El hilo de limpieza existe o se está creando.
    cleaner: bool,
    /// Lo que dejó cada tarea vencida o cerrada, a la espera de destruirse. Va por
    /// tarea para que un destructor trabado no retenga las capturas de las demás.
    trash: VecDeque<(TaskId, Vec<Garbage>)>,
    /// Lo que se está destruyendo y en qué hilo: a lo sumo uno por hilo del pool.
    destroying: Vec<(ThreadId, TaskId)>,
    /// Tareas decididas por un cierre que encontró su recurso tomado y ya se soltó.
    unpublished: VecDeque<Arc<TaskRecord>>,
    /// El hilo de publicación existe o se está creando.
    publisher: bool,
    shutting_down: bool,
    sessions: HashMap<SessionId, SessionState>,
    headless: Option<SessionId>,
    task_sessions: HashMap<TaskId, SessionId>,
    thread_sessions: HashMap<ThreadId, (SessionId, TaskId)>,
    /// Total de encolados reales (`queue.push_back`), solo para tests.
    #[cfg(test)]
    enqueued_total: usize,
}

impl PoolState {
    /// `true` si quedó basura y ningún worker libre que la tome: hace falta el hilo
    /// de limpieza, y quien preguntó tiene que crearlo.
    fn needs_cleaner(&mut self) -> bool {
        !self.trash.is_empty()
            && self.idle_workers == 0
            && !std::mem::replace(&mut self.cleaner, true)
    }

    /// `true` si `record` puede estar ejecutando código de la aplicación o todavía no
    /// devolvió su worker.
    fn is_running(&self, record: &TaskRecord) -> bool {
        !record.is_finished() || self.executing_tasks.contains(&record.id())
    }

    /// Unidades de cola reservadas.
    fn queued(&self) -> usize {
        self.queued_tasks.len() - self.retired.len()
    }

    /// `true` si `record` se retiró sin correr y lo que capturaba sigue sin destruirse.
    /// No cuenta lo que está destruyendo `caller`: no puede esperarse a sí mismo.
    fn keeps_captures(&self, record: &TaskRecord, caller: ThreadId) -> bool {
        let id = record.id();
        record.is_finished()
            && (self.queued_tasks.contains(&id)
                || self
                    .destroying
                    .iter()
                    .any(|(thread, task)| *task == id && *thread != caller))
    }
}

thread_local! {
    /// Pool al que pertenece este hilo ([`BoundedPool::address`]) y si es un worker.
    static POOL_THREAD: Cell<Option<(usize, bool)>> = const { Cell::new(None) };
}

struct SessionState {
    closed: bool,
    /// Flag compartido con los `SessionHandle` (lectura atómica bajo
    /// `L_write`).
    closed_flag: Arc<AtomicBool>,
    tasks: HashMap<TaskId, Arc<TaskRecord>>,
    /// Aviso pendiente de un cierre sin espera (TAREA 010-C).
    detached: Option<Detached>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            closed: false,
            closed_flag: Arc::new(AtomicBool::new(false)),
            tasks: HashMap::new(),
            detached: None,
        }
    }
}

/// C-9: elimina la entrada de una sesión cerrada que ya no tiene tareas.
///
/// La headless es de proceso y nunca se elimina: `shutdown_default_executor`
/// la necesita hasta el apagado total.
///
/// Si la sesión tenía un aviso residual pendiente, lo devuelve para que el
/// llamador lo invoque con [`notify_residual_done`] después de soltar el lock.
#[must_use]
fn remove_session_if_empty(
    state: &mut PoolState,
    session: SessionId,
) -> Option<(SessionId, Detached)> {
    if state.headless == Some(session) {
        return None;
    }
    let removable = state
        .sessions
        .get(&session)
        .is_some_and(|session| session.closed && session.tasks.is_empty());
    if removable {
        let removed = state.sessions.remove(&session)?;
        return removed.detached.map(|detached| (session, detached));
    }
    None
}

struct TaskGuard {
    pool: Weak<BoundedPool>,
    session: SessionId,
    task: OnceLock<TaskId>,
    phase: AtomicU8,
}

impl TaskGuard {
    fn new(pool: Weak<BoundedPool>, session: SessionId) -> Self {
        Self {
            pool,
            session,
            task: OnceLock::new(),
            phase: AtomicU8::new(GUARD_UNRESERVED),
        }
    }

    fn attach(&self, task: TaskId) {
        let _ = self.task.set(task);
    }

    fn task(&self) -> Option<TaskId> {
        self.task.get().copied()
    }

    fn reserve(&self) {
        let _ = self.phase.compare_exchange(
            GUARD_UNRESERVED,
            GUARD_QUEUED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    fn begin_execution(&self) {
        // N-3/DA-2: resolvé la tarea y el pool ANTES del CAS. Así ningún
        // retorno temprano deja el guard en `EXECUTING` consumiendo la unidad:
        // si no se puede ejecutar, el guard sigue `QUEUED` y su `Drop` libera
        // la reserva (cuando la tarea está enlazada).
        let Some(task) = self.task() else {
            return;
        };
        let Some(pool) = self.pool.upgrade() else {
            return;
        };
        if self
            .phase
            .compare_exchange(
                GUARD_QUEUED,
                GUARD_EXECUTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return;
        }
        let thread = thread::current().id();
        let mut state = lock(&pool.state);
        if state.queued_tasks.remove(&task) {
            state.executing_tasks.insert(task);
            state.max_executing = state.max_executing.max(state.executing_tasks.len());
        }
        state.thread_sessions.insert(thread, (self.session, task));
        pool.wake.notify_all();
    }
}

impl QueueUnit for TaskGuard {
    fn retired(&self) {
        if let (Some(task), Some(pool)) = (self.task(), self.pool.upgrade()) {
            let mut state = lock(&pool.state);
            if state.queued_tasks.contains(&task) {
                state.retired.insert(task);
            }
        }
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        if self.phase.load(Ordering::Acquire) != GUARD_QUEUED {
            return;
        }
        let Some(task) = self.task() else {
            return;
        };
        let Some(pool) = self.pool.upgrade() else {
            return;
        };
        let mut state = lock(&pool.state);
        state.queued_tasks.remove(&task);
        state.retired.remove(&task);
        state.queue.retain(|record| record.id() != task);
        state.task_sessions.remove(&task);
        if let Some(session) = state.sessions.get_mut(&self.session) {
            session.tasks.remove(&task);
        }
        let done = remove_session_if_empty(&mut state, self.session);
        pool.wake.notify_all();
        drop(state);
        notify_residual_done(done);
    }
}

struct WorkerExit {
    pool: Weak<BoundedPool>,
    thread: ThreadId,
}

impl Drop for WorkerExit {
    fn drop(&mut self) {
        // El presupuesto de proceso se libera ANTES de notificar: quien
        // despierte al ver `live_threads == 0` (p. ej. `shutdown`) observa
        // también `LIVE_PROCESS_WORKERS` ya decrementado.
        let _ = LIVE_PROCESS_WORKERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |live| {
            Some(live.saturating_sub(1))
        });
        if let Some(pool) = self.pool.upgrade() {
            let mut state = lock(&pool.state);
            state.live_threads = state.live_threads.saturating_sub(1);
            state.thread_sessions.remove(&self.thread);
            pool.wake.notify_all();
        }
    }
}

/// Baja de un hilo auxiliar.
struct HelperExit(Arc<BoundedPool>);

impl Drop for HelperExit {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.helper_threads = state.helper_threads.saturating_sub(1);
        self.0.wake.notify_all();
    }
}

/// Hilo de limpieza: destruye lo que dejan las tareas vencidas o cerradas cuando no
/// hay workers libres. Un destructor lento solo retrasa a los siguientes, no a los
/// plazos ni a las tareas.
fn cleaner_loop(pool: &Arc<BoundedPool>) {
    let mut state = lock(&pool.state);
    loop {
        if let Some(garbage) = state.trash.pop_front() {
            state = pool.destroy_next(state, garbage);
        } else if state.shutting_down {
            // Un vencimiento simultáneo con el cierre puede necesitar otro.
            state.cleaner = false;
            return;
        } else {
            state = pool
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Guard RAII de la reserva de ejecución. Se arma solo si el worker ganó el
/// claim y libera la unidad al retorno físico, incluido el panic del closure
/// (que `run_claimed` captura antes de volver).
struct ExecutionLease<'a> {
    pool: &'a BoundedPool,
    task: TaskId,
    armed: bool,
}

impl Drop for ExecutionLease<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.pool.release_execution_for_task(self.task);
        }
    }
}

/// Motivo del retiro de un job residual (U3-2).
///
/// Si la sesión del registro ya está cerrada o el pool está en apagado, el
/// motivo observable es [`CancelReason::Shutdown`]; en cualquier otro caso
/// (supersesión, cancelación o cambio de época) es
/// [`CancelReason::Superseded`]. Lee el estado bajo `L_executor` y suelta el
/// lock antes de que el llamador tome `L_write` en `cancel_with`.
fn residual_cancel_reason(pool: &BoundedPool, record: &TaskRecord) -> CancelReason {
    let closed = {
        let state = lock(&pool.state);
        state.shutting_down
            || state
                .task_sessions
                .get(&record.id())
                .and_then(|session| state.sessions.get(session))
                .is_some_and(|session| session.closed)
    };
    // R-5 (informativo): si el registro ya se desregistró, no encontramos su
    // sesión y esto puede reportar `Superseded` aunque la causa fuera el cierre.
    if closed {
        CancelReason::Shutdown
    } else {
        CancelReason::Superseded
    }
}

fn worker_loop(pool: Arc<BoundedPool>) {
    let thread = thread::current().id();
    POOL_THREAD.set(Some((pool.address(), true)));
    let _exit = WorkerExit {
        pool: Arc::downgrade(&pool),
        thread,
    };
    loop {
        let record = {
            let mut state = lock(&pool.state);
            loop {
                // Primero lo que saca a un recurso de `Loading`: no espera a nadie.
                if let Some(record) = state.unpublished.pop_front() {
                    state = pool.publish_next(state, record);
                    continue;
                }
                // Después la limpieza: devuelve unidades de cola. Este destructor
                // puede no terminar nunca: lo que queda necesita a otro.
                if let Some(garbage) = state.trash.pop_front() {
                    if state.needs_cleaner() {
                        drop(state);
                        pool.start_cleaner();
                        state = lock(&pool.state);
                    }
                    state = pool.destroy_next(state, garbage);
                    continue;
                }
                if let Some(record) = state.queue.pop_front() {
                    break Some(record);
                }
                if state.shutting_down {
                    break None;
                }
                state.idle_workers += 1;
                state = pool
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
                state.idle_workers -= 1;
            }
        };
        let Some(record) = record else {
            break;
        };
        #[cfg(test)]
        test_support::pause(test_support::PausePoint::AfterDequeue);
        #[cfg(test)]
        test_support::pause(test_support::PausePoint::WorkerGate);
        // DA-1/F-2/I-50: antes del `CAS Queued → Running`, revalidá bajo
        // `L_write` que el registro sigue siendo `slot.active`. Un job residual
        // (p. ej. una pendiente encolada antes de su promoción) no ejecuta y se
        // retira por la vía normal (CAS + liberación única del closure); si ya
        // estaba `Finished`, `cancel_with` es no-op y no libera dos veces.
        //
        // Retirada mientras esperaba (un cierre, un plazo): nada que revalidar, y
        // hacerlo esperaría a quien esté escribiendo su recurso.
        if record.is_finished() {
            continue;
        }
        if !record.is_slot_active() {
            // U3-2: el motivo observable depende de la causa. Un job residual
            // por cierre de sesión/apagado del pool es `Shutdown`; cualquier
            // otro (supersesión, cancelación, cambio de época) es `Superseded`.
            let reason = residual_cancel_reason(&pool, &record);
            let _ = record.cancel_with(reason);
            continue;
        }
        let mut lease = ExecutionLease {
            pool: &pool,
            task: record.id(),
            armed: false,
        };
        if run_claimed(&record, Instant::now()) {
            lease.armed = true;
        }
        drop(lease);
    }
}

/// Presupuesto global de workers vivos del proceso.
static WORKER_BUDGET: AtomicUsize = AtomicUsize::new(0);
/// Workers vivos del proceso, incluidos los atascados de instalaciones
/// anteriores.
static LIVE_PROCESS_WORKERS: AtomicUsize = AtomicUsize::new(0);

fn reserve_worker(requested_limit: usize) -> Result<(), PoolError> {
    loop {
        let mut limit = WORKER_BUDGET.load(Ordering::Acquire);
        if limit == 0 {
            match WORKER_BUDGET.compare_exchange(
                0,
                requested_limit,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => limit = requested_limit,
                Err(actual) => limit = actual,
            }
        }
        let live = LIVE_PROCESS_WORKERS.load(Ordering::Acquire);
        if live >= limit {
            return Err(PoolError::ThreadBudgetExhausted { live, limit });
        }
        if LIVE_PROCESS_WORKERS
            .compare_exchange(live, live + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Ok(());
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct DefaultState {
    pool: Option<Arc<BoundedPool>>,
    installed: Option<PoolConfig>,
}

static DEFAULT_STATE: OnceLock<Mutex<DefaultState>> = OnceLock::new();

fn default_state() -> &'static Mutex<DefaultState> {
    DEFAULT_STATE.get_or_init(|| {
        Mutex::new(DefaultState {
            pool: None,
            installed: None,
        })
    })
}

/// Instala el ejecutor por defecto del proceso.
///
/// El primer `PoolConfig` fija la configuración. Una instalación posterior con
/// la misma configuración viva devuelve [`ExecutorInstallError::AlreadyInstalled`];
/// una incompatible, [`ExecutorInstallError::ConfigMismatch`] (D-B-10) sin
/// instalar un pool parcial. Tras un cierre puede recrearse el pool, pero el
/// presupuesto global de hilos no se supera.
pub fn install_default_executor(config: PoolConfig) -> Result<(), ExecutorInstallError> {
    let mut state = lock(default_state());
    if let Some(pool) = &state.pool
        && !pool.is_shutdown()
    {
        if pool.config == config {
            return Err(ExecutorInstallError::AlreadyInstalled);
        }
        return Err(ExecutorInstallError::ConfigMismatch {
            requested: config,
            installed: pool.config,
        });
    }
    if let Some(installed) = state.installed
        && installed != config
    {
        return Err(ExecutorInstallError::ConfigMismatch {
            requested: config,
            installed,
        });
    }
    let pool = BoundedPool::new(config)?;
    state.installed = Some(config);
    state.pool = Some(Arc::clone(&pool));
    Ok(())
}

/// Límite legacy de proceso de la configuración instalada.
///
/// `load_with` lo consulta **antes** de abrir la época o crear el hilo. Si aún
/// no se instaló ningún ejecutor, usa `PoolConfig::default()` (16). No crea el
/// pool ni toca `L_write`.
pub(crate) fn legacy_thread_limit() -> usize {
    let state = lock(default_state());
    state
        .installed
        .or_else(|| state.pool.as_ref().map(|pool| pool.config))
        .unwrap_or_default()
        .legacy_threads
}

/// Obtiene el ejecutor por defecto, creándolo de forma perezosa si hace falta.
///
/// Si el pool no se pudo crear, devuelve [`RejectReason::ExecutorUnavailable`]
/// sin entrar en panic (§1.1).
pub fn default_executor() -> Result<ExecutorHandle, RejectReason> {
    let mut state = lock(default_state());
    if let Some(pool) = &state.pool
        && !pool.is_shutdown()
    {
        return Ok(ExecutorHandle {
            pool: Arc::clone(pool),
        });
    }
    let config = state.installed.unwrap_or_default();
    let pool = BoundedPool::new(config).map_err(|_| RejectReason::ExecutorUnavailable)?;
    state.installed = Some(config);
    state.pool = Some(Arc::clone(&pool));
    Ok(ExecutorHandle { pool })
}

/// Apaga el ejecutor por defecto con el plazo indicado.
///
/// Sin pool instalado devuelve un informe vacío.
pub fn shutdown_default_executor(deadline: Duration) -> ShutdownReport {
    let pool = {
        let state = lock(default_state());
        state.pool.clone()
    };
    pool.map_or_else(
        || ShutdownReport {
            legacy_still_running: super::legacy::active_legacy_threads(),
            ..ShutdownReport::default()
        },
        |pool| pool.shutdown(deadline),
    )
}

#[cfg(test)]
fn reset_default_for_tests() {
    let pool = {
        let mut state = lock(default_state());
        state.installed = None;
        state.pool.take()
    };
    if let Some(pool) = pool {
        let _ = pool.shutdown(Duration::from_secs(5));
    }
}

#[cfg(test)]
fn reset_worker_budget_for_tests() {
    let live = LIVE_PROCESS_WORKERS.load(Ordering::Acquire);
    assert_eq!(
        live, 0,
        "quedan workers vivos antes de resetear el presupuesto"
    );
    WORKER_BUDGET.store(0, Ordering::Release);
    LIVE_PROCESS_WORKERS.store(0, Ordering::Release);
}

/// (tests) Deja el ejecutor por defecto y el presupuesto de workers en cero.
#[cfg(test)]
pub(crate) fn reset_default_executor_for_tests() {
    reset_default_for_tests();
    reset_worker_budget_for_tests();
}

/// (tests) Indica si el ejecutor por defecto ya se instaló o creó un pool.
#[cfg(test)]
pub(crate) fn default_executor_started_for_tests() -> bool {
    let state = lock(default_state());
    state.pool.is_some() || state.installed.is_some()
}

/// (tests) Workers vivos del proceso en este instante.
#[cfg(test)]
pub(crate) fn live_process_workers_for_tests() -> usize {
    LIVE_PROCESS_WORKERS.load(Ordering::Acquire)
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct PoolCounters {
    pub queued: usize,
    /// Jobs presentes ahora mismo en la cola real del pool.
    pub enqueued: usize,
    /// Total histórico de `queue.push_back` (solo tests).
    pub enqueued_total: usize,
    pub executing: usize,
    pub live_workers: usize,
    pub max_executing: usize,
}

#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub mod test_support {
    //! (interno) Puntos de pausa deterministas para tests del motor y de
    //! consumidores.
    //!
    //! En builds normales solo existe con `cfg(test)`; con la feature
    //! `test-hooks` se expone a los tests de integración de otros crates del
    //! workspace (p. ej. `ui/tests`). No forma parte de la API estable.
    use std::collections::HashMap;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
    use std::time::{Duration, Instant};

    /// Serializa todos los tests que crean o reinician pools: el presupuesto de
    /// workers es global de proceso.
    #[doc(hidden)]
    pub static POOL_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[doc(hidden)]
    pub fn pool_serial_guard() -> MutexGuard<'static, ()> {
        POOL_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Punto de pausa determinista de los tests.
    #[doc(hidden)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum PausePoint {
        /// Entre la reserva/registro y el encolado de `submit`.
        AfterRegister,
        /// Justo después de `reserve_and_register` en `load_cancellable_in`,
        /// antes de leer el flag `closed` y decidir el slot (prueba del
        /// rechazo entre (a) y (b)).
        AfterReserve,
        /// Justo después de marcar cerrada una sesión en `close`.
        CloseAfterMark,
        /// En un cierre, con todas sus tareas decididas y ninguna publicada.
        CloseDecided,
        /// Después de extraer un job de la cola, antes del claim.
        AfterDequeue,
        /// Antes del gate `slot.active` del worker (DA-1).
        WorkerGate,
        /// En la publicación de `Resource`: tras el chequeo temprano del latch
        /// `ScopeDismounted` y antes de la sección `L_write` que vuelve a
        /// validarlo y aplica el resultado. Permite a un test intercalar el
        /// desmontaje del `Scope` entre ambos puntos (b48).
        PublishAfterLatchCheck,
        /// Al registrar una tarea en un `Scope`, después de guardarla y antes de pedirle
        /// que avise al terminar.
        OwnTask,
    }

    /// Puerta de pausa con cota para no colgar el binario si falla una prueba.
    #[doc(hidden)]
    pub struct PauseGate {
        reached: Mutex<bool>,
        reached_cv: Condvar,
        released: Mutex<bool>,
        released_cv: Condvar,
    }

    const TIMEOUT: Duration = Duration::from_secs(5);

    impl PauseGate {
        #[doc(hidden)]
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                reached: Mutex::new(false),
                reached_cv: Condvar::new(),
                released: Mutex::new(false),
                released_cv: Condvar::new(),
            })
        }

        #[doc(hidden)]
        pub fn wait_reached(&self) {
            let deadline = Instant::now() + TIMEOUT;
            let mut reached = self.reached.lock().unwrap_or_else(PoisonError::into_inner);
            while !*reached {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero(), "PauseGate: timeout esperando reached");
                let (guard, _) = self
                    .reached_cv
                    .wait_timeout(reached, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                reached = guard;
            }
        }

        fn reach_and_wait(&self) {
            {
                let mut reached = self.reached.lock().unwrap_or_else(PoisonError::into_inner);
                *reached = true;
                self.reached_cv.notify_all();
            }
            let deadline = Instant::now() + TIMEOUT;
            let mut released = self.released.lock().unwrap_or_else(PoisonError::into_inner);
            while !*released {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero(), "PauseGate: timeout esperando release");
                let (guard, _) = self
                    .released_cv
                    .wait_timeout(released, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                released = guard;
            }
        }

        #[doc(hidden)]
        pub fn release(&self) {
            let mut released = self.released.lock().unwrap_or_else(PoisonError::into_inner);
            *released = true;
            self.released_cv.notify_all();
        }
    }

    static GATES: OnceLock<Mutex<HashMap<PausePoint, Arc<PauseGate>>>> = OnceLock::new();

    fn gates() -> &'static Mutex<HashMap<PausePoint, Arc<PauseGate>>> {
        GATES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    #[doc(hidden)]
    pub fn install(point: PausePoint, gate: Arc<PauseGate>) {
        let mut gates = gates().lock().unwrap_or_else(PoisonError::into_inner);
        gates.insert(point, gate);
    }

    #[doc(hidden)]
    pub fn clear() {
        let mut gates = gates().lock().unwrap_or_else(PoisonError::into_inner);
        gates.clear();
    }

    #[doc(hidden)]
    pub fn pause(point: PausePoint) {
        let gate = {
            let gates = gates().lock().unwrap_or_else(PoisonError::into_inner);
            gates.get(&point).cloned()
        };
        if let Some(gate) = gate {
            gate.reach_and_wait();
        }
    }
}

#[cfg(test)]
mod cierre_tests;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::test_support::{self, PauseGate, PausePoint, pool_serial_guard};
    use super::*;
    use crate::state::legacy;
    use crate::state::slot::test_support::{TestSlotOwner, TestSlotState};
    use crate::state::slot::{SlotPlacement, SlotTarget, admit_with_slot};
    use crate::state::task::{Interrupted, SlotOwner, TaskPhase};

    fn test_guard() -> MutexGuard<'static, ()> {
        let guard = pool_serial_guard();
        reset_default_for_tests();
        reset_worker_budget_for_tests();
        guard
    }

    fn local_pool(config: PoolConfig) -> ExecutorHandle {
        let pool = BoundedPool::new(config).expect("crear pool");
        ExecutorHandle { pool }
    }

    fn accepted(admission: Admission) -> TaskHandle {
        match admission {
            Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
            Admission::Rejected(reason) => panic!("admisión rechazada: {reason:?}"),
        }
    }

    fn rejected(admission: Admission) -> RejectReason {
        match admission {
            Admission::Rejected(reason) => reason,
            Admission::Accepted(_) | Admission::Replaced(_) => {
                panic!("la admisión debía ser rechazada")
            }
        }
    }

    fn wait_until(label: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timeout: {label}");
            thread::yield_now();
        }
    }

    /// Puerta compartida por varios closures; se abre en el `Drop` del guard.
    struct Gate {
        open: Mutex<bool>,
        wake: Condvar,
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                open: Mutex::new(false),
                wake: Condvar::new(),
            })
        }

        fn wait(&self) {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            while !*open {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero(), "Gate: timeout");
                let (guard, _) = self
                    .wake
                    .wait_timeout(open, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                open = guard;
            }
        }

        fn open(&self) {
            let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            *open = true;
            self.wake.notify_all();
        }
    }

    struct GateGuard(Arc<Gate>);

    impl Drop for GateGuard {
        fn drop(&mut self) {
            self.0.open();
        }
    }

    struct PauseInstall;

    impl PauseInstall {
        fn new() -> Self {
            test_support::clear();
            Self
        }
    }

    impl Drop for PauseInstall {
        fn drop(&mut self) {
            test_support::clear();
        }
    }

    #[test]
    fn workers_zero_and_capacity_zero_are_errors() {
        let _guard = test_guard();
        match BoundedPool::new(PoolConfig {
            workers: 0,
            queue_capacity: 4,
            legacy_threads: 0,
        }) {
            Err(PoolError::ZeroWorkers) => {}
            Err(other) => panic!("esperaba ZeroWorkers: {other:?}"),
            Ok(_) => panic!("esperaba ZeroWorkers"),
        }
        match BoundedPool::new(PoolConfig {
            workers: 1,
            queue_capacity: 0,
            legacy_threads: 0,
        }) {
            Err(PoolError::ZeroQueueCapacity) => {}
            Err(other) => panic!("esperaba ZeroQueueCapacity: {other:?}"),
            Ok(_) => panic!("esperaba ZeroQueueCapacity"),
        }
    }

    #[test]
    fn burst_100_submits_respects_workers_and_capacity() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 2,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let gate = Gate::new();
        let gate_guard = GateGuard(Arc::clone(&gate));

        let mut starts = Vec::new();
        let mut blockers = Vec::new();
        for _ in 0..2 {
            let (started_tx, started_rx) = mpsc::channel();
            let task_gate = Arc::clone(&gate);
            let handle = accepted(submit(&session, TaskOptions::default(), move || {
                let _ = started_tx.send(());
                task_gate.wait();
                TaskOutcome::Completed
            }));
            starts.push(started_rx);
            blockers.push(handle);
        }
        for started in &starts {
            started
                .recv_timeout(Duration::from_secs(5))
                .expect("el worker bloqueado arranca");
        }
        wait_until("dos workers ejecutando", || {
            executor.counters().executing == 2
        });

        let current = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let mut accepted_handles = Vec::new();
        let mut rejected_count = 0;
        for _ in 0..100 {
            let current = Arc::clone(&current);
            let maximum = Arc::clone(&maximum);
            match submit(&session, TaskOptions::default(), move || {
                let now = current.fetch_add(1, Ordering::SeqCst) + 1;
                maximum.fetch_max(now, Ordering::SeqCst);
                thread::yield_now();
                current.fetch_sub(1, Ordering::SeqCst);
                TaskOutcome::Completed
            }) {
                Admission::Accepted(handle) => accepted_handles.push(handle),
                Admission::Replaced(handle) => accepted_handles.push(handle),
                Admission::Rejected(reason) => {
                    assert_eq!(reason, RejectReason::QueueFull);
                    rejected_count += 1;
                }
            }
        }
        assert_eq!(accepted_handles.len(), 8, "cola llena en la capacidad");
        assert_eq!(rejected_count, 92, "el resto se rechaza sin cambios");
        let counters = executor.counters();
        assert_eq!(counters.queued, 8, "cola ≤ capacidad");
        assert_eq!(counters.executing, 2);
        assert!(counters.max_executing <= 2);

        gate_guard.0.open();
        drop(gate_guard);
        wait_until("tareas encoladas terminan", || {
            accepted_handles.iter().all(TaskHandle::is_finished)
                && blockers.iter().all(TaskHandle::is_finished)
        });
        wait_until("cupos vuelven a cero", || {
            let counters = executor.counters();
            counters.queued == 0 && counters.executing == 0
        });
        assert!(maximum.load(Ordering::SeqCst) <= 2);
        assert!(executor.counters().max_executing <= 2);
        let report = executor.shutdown(Duration::from_secs(5));
        assert_eq!(report.still_running, 0);
        assert_eq!(executor.counters().live_workers, 0);
    }

    #[test]
    fn cancel_queued_releases_exactly_once() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let gate = Gate::new();
        let gate_guard = GateGuard(Arc::clone(&gate));
        let (started_tx, started_rx) = mpsc::channel();
        let task_gate = Arc::clone(&gate);
        let _blocker = accepted(submit(&session, TaskOptions::default(), move || {
            let _ = started_tx.send(());
            task_gate.wait();
            TaskOutcome::Completed
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el worker arranca");
        wait_until("worker ejecutando", || executor.counters().executing == 1);

        let victim = accepted(submit(&session, TaskOptions::default(), || {
            TaskOutcome::Completed
        }));
        assert_eq!(executor.counters().queued, 1);
        assert!(victim.cancel(), "cancelar Queued gana el CAS");
        assert!(victim.is_finished());
        assert_eq!(
            executor.counters().queued,
            0,
            "la reserva se libera una vez"
        );
        assert!(!victim.cancel(), "cancelar de nuevo es no-op");
        assert_eq!(executor.counters().queued, 0, "sin doble liberación");

        drop(gate_guard);
        gate.open();
        let report = executor.shutdown(Duration::from_secs(5));
        assert_eq!(report.still_running, 0);
        let counters = executor.counters();
        assert_eq!(counters.queued, 0);
        assert_eq!(counters.executing, 0);
    }

    #[test]
    fn panic_releases_execution() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let handle = accepted(submit(&session, TaskOptions::default(), || panic!("boom")));
        wait_until("panic termina", || handle.is_finished());
        match handle.outcome() {
            Some(TaskOutcome::Panicked(panic)) => {
                assert!(
                    panic
                        .message
                        .as_deref()
                        .is_some_and(|message| message.contains("boom"))
                );
            }
            other => panic!("outcome inesperado: {other:?}"),
        }
        wait_until("ejecución liberada", || executor.counters().executing == 0);
        let report = executor.shutdown(Duration::from_secs(5));
        assert_eq!(report.still_running, 0);
    }

    #[test]
    fn close_cooperative_finishes_in_time() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let gate = Gate::new();
        let gate_guard = GateGuard(Arc::clone(&gate));
        let (started_tx, started_rx) = mpsc::channel();
        let task_gate = Arc::clone(&gate);
        let handle = accepted(submit(&session, TaskOptions::default(), move || {
            let _ = started_tx.send(());
            task_gate.wait();
            TaskOutcome::Completed
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la tarea cooperativa arranca");
        wait_until("ejecutando", || executor.counters().executing == 1);

        let close_session = session.clone();
        let (report_tx, report_rx) = mpsc::channel();
        let closer = thread::spawn(move || {
            let report = close_session.close(Duration::from_secs(5));
            let _ = report_tx.send(report);
        });
        wait_until("cancelación Shutdown marcada", || {
            handle.outcome()
                == Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                    CancelReason::Shutdown,
                )))
        });
        gate.open();
        drop(gate_guard);
        let report = report_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("close retorna");
        closer.join().expect("join close");
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.finished_in_time, 1);
        assert_eq!(report.still_running, 0);
        assert!(report.elapsed < Duration::from_secs(5));
        wait_until("tarea terminada", || handle.is_finished());
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    #[test]
    fn close_non_cooperative_respects_total_deadline() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let gate = Gate::new();
        let gate_guard = GateGuard(Arc::clone(&gate));
        let (started_tx, started_rx) = mpsc::channel();
        let task_gate = Arc::clone(&gate);
        let handle = accepted(submit(&session, TaskOptions::default(), move || {
            let _ = started_tx.send(());
            task_gate.wait();
            TaskOutcome::Completed
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la tarea no cooperativa arranca");
        wait_until("ejecutando", || executor.counters().executing == 1);

        let deadline = Duration::from_millis(100);
        let report = session.close(deadline);
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.finished_in_time, 0);
        assert_eq!(report.still_running, 1);
        assert!(report.elapsed >= deadline, "respeta el plazo total");

        gate.open();
        drop(gate_guard);
        wait_until("la tarea se libera", || handle.is_finished());
        let shutdown = executor.shutdown(Duration::from_secs(5));
        assert_eq!(shutdown.still_running, 0);
        assert_eq!(executor.counters().live_workers, 0);
    }

    #[test]
    fn close_from_worker_does_not_wait_for_itself() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let worker_session = session.clone();
        let (report_tx, report_rx) = mpsc::channel();
        let handle = accepted(submit(&session, TaskOptions::default(), move || {
            let report = worker_session.close(Duration::from_secs(5));
            let _ = report_tx.send(report);
            TaskOutcome::Completed
        }));
        let report = report_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("close desde el worker no se autoespera");
        assert_eq!(report.still_running, 1, "el worker se reporta a sí mismo");
        assert_eq!(report.finished_in_time, 0);
        assert!(report.elapsed < Duration::from_secs(2));
        wait_until("la tarea propia termina", || handle.is_finished());
        assert_eq!(
            handle.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Shutdown
            )))
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    #[test]
    fn closed_session_rejects_submit() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let report = session.close(Duration::ZERO);
        assert_eq!(report.still_running, 0);
        assert_eq!(
            rejected(submit(&session, TaskOptions::default(), || {
                TaskOutcome::Completed
            })),
            RejectReason::ShuttingDown
        );
        assert_eq!(executor.counters().queued, 0);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// U3-1 (antes C-7) — el cierre entre la reserva y el encolado de `submit`
    /// ya no se presenta como `Accepted(Finished)`: la admisión rechaza con
    /// `ShuttingDown`, igual que `enqueue_checked`. El registro lo retira el
    /// cierre y el reporte lo cuenta una sola vez.
    #[test]
    fn submit_close_race_submit_first_rejects_after_u3_1() {
        let _guard = test_guard();
        let _pauses = PauseInstall::new();
        let gate = PauseGate::new();
        test_support::install(PausePoint::AfterRegister, Arc::clone(&gate));
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let submit_session = session.clone();
        let (admission_tx, admission_rx) = mpsc::channel();
        let submitter = thread::spawn(move || {
            let admission = submit(&submit_session, TaskOptions::default(), || {
                TaskOutcome::Completed
            });
            let _ = admission_tx.send(admission);
        });
        gate.wait_reached();
        let report = session.close(Duration::from_secs(5));
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.finished_in_time, 1);
        assert_eq!(report.still_running, 0);
        gate.release();
        assert_eq!(
            rejected(
                admission_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("submit retorna"),
            ),
            RejectReason::ShuttingDown
        );
        submitter.join().expect("join submit");
        let counters = executor.counters();
        assert_eq!(counters.queued, 0, "el rechazo no retiene cupo");
        assert_eq!(counters.enqueued, 0);
        assert_eq!(counters.executing, 0);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    #[test]
    fn submit_close_race_close_first_rejects() {
        let _guard = test_guard();
        let _pauses = PauseInstall::new();
        let gate = PauseGate::new();
        test_support::install(PausePoint::CloseAfterMark, Arc::clone(&gate));
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let close_session = session.clone();
        let (report_tx, report_rx) = mpsc::channel();
        let closer = thread::spawn(move || {
            let report = close_session.close(Duration::from_secs(5));
            let _ = report_tx.send(report);
        });
        gate.wait_reached();
        assert_eq!(
            rejected(submit(&session, TaskOptions::default(), || {
                TaskOutcome::Completed
            })),
            RejectReason::ShuttingDown
        );
        assert_eq!(executor.counters().queued, 0);
        gate.release();
        let report = report_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("close retorna");
        closer.join().expect("join close");
        assert_eq!(report.cancelled, 0);
        assert_eq!(report.finished_in_time, 0);
        assert_eq!(report.still_running, 0);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    #[test]
    fn headless_survives_app_session_close() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let app_session = executor.open_session();
        let headless = executor.headless_session();
        let report = app_session.close(Duration::from_secs(1));
        assert_eq!(report.still_running, 0);
        assert!(!headless.is_closed(), "la headless no la cierra una App");
        let handle = accepted(submit(&headless, TaskOptions::default(), || {
            TaskOutcome::Completed
        }));
        wait_until("la headless ejecuta", || handle.is_finished());
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    #[test]
    fn config_mismatch_is_explicit() {
        let _guard = test_guard();
        let config = PoolConfig {
            workers: 1,
            queue_capacity: 2,
            legacy_threads: 0,
        };
        install_default_executor(config).expect("instalación inicial");
        let other = PoolConfig {
            workers: 2,
            queue_capacity: 2,
            legacy_threads: 0,
        };
        match install_default_executor(other) {
            Err(ExecutorInstallError::ConfigMismatch {
                requested,
                installed,
            }) => {
                assert_eq!(requested, other);
                assert_eq!(installed, config);
            }
            Err(other) => panic!("esperaba ConfigMismatch: {other:?}"),
            Ok(()) => panic!("esperaba ConfigMismatch"),
        }
        let report = shutdown_default_executor(Duration::from_secs(5));
        assert_eq!(report.still_running, 0);
    }

    #[test]
    fn recreation_respects_live_thread_budget() {
        let _guard = test_guard();
        let config = PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        };
        let executor = {
            install_default_executor(config).expect("instalación inicial");
            default_executor().expect("ejecutor instalado")
        };
        let session = executor.open_session();
        let gate = Gate::new();
        let gate_guard = GateGuard(Arc::clone(&gate));
        let (started_tx, started_rx) = mpsc::channel();
        let task_gate = Arc::clone(&gate);
        let handle = accepted(submit(&session, TaskOptions::default(), move || {
            let _ = started_tx.send(());
            task_gate.wait();
            TaskOutcome::Completed
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la tarea atasca al worker");
        wait_until("worker atascado", || executor.counters().executing == 1);

        let report = shutdown_default_executor(Duration::from_millis(50));
        assert_eq!(report.still_running, 1);
        match install_default_executor(config) {
            Err(ExecutorInstallError::Pool(PoolError::ThreadBudgetExhausted { live, limit })) => {
                assert_eq!(live, 1);
                assert_eq!(limit, 1);
            }
            Err(other) => panic!("esperaba ThreadBudgetExhausted: {other:?}"),
            Ok(()) => panic!("esperaba ThreadBudgetExhausted"),
        }

        gate.open();
        drop(gate_guard);
        wait_until("la tarea atascada termina", || handle.is_finished());
        let report = shutdown_default_executor(Duration::from_secs(5));
        assert_eq!(report.still_running, 0);
        let recreated = {
            install_default_executor(config).expect("recreación sin atascados");
            default_executor().expect("ejecutor recreado")
        };
        assert!(!recreated.open_session().is_closed());
        let report = shutdown_default_executor(Duration::from_secs(5));
        assert_eq!(report.still_running, 0);
    }

    /// C-1 — cerrar la sesión con una activa `Queued` enlazada a un slot
    /// delega en el dueño: limpia el slot, restaura `last_stable` y promueve
    /// la pendiente.
    #[test]
    fn c1_close_session_retires_linked_active_and_promotes() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let owner = Arc::new(TestSlotOwner::new());
        let reservation =
            reserve_and_register(&session, TaskOptions::default(), || TaskOutcome::Completed)
                .expect("reserva y registro");
        let active = reservation.record();
        let owner_dyn: Arc<dyn SlotOwner> = owner.clone();
        let owner_ref = Arc::downgrade(&owner_dyn);
        active.set_owner(owner_ref.clone());
        let pending = Arc::new(TaskRecord::new(
            Box::new(|| TaskOutcome::Completed),
            TaskOptions::default(),
            Instant::now(),
        ));
        pending.set_owner(owner_ref);
        {
            let mut state = owner.lock();
            let TestSlotState { slot, target } = &mut *state;
            assert_eq!(
                admit_with_slot(slot, target, Arc::clone(&active)).placement,
                Some(SlotPlacement::Active)
            );
            assert_eq!(
                admit_with_slot(slot, target, Arc::clone(&pending)).placement,
                Some(SlotPlacement::Pending)
            );
        }
        // El job retiene el guard: al retirar, libera la reserva y el registro
        // de sesión sin esperar a que el `Reservation` local se suelte.
        drop(reservation);

        let report = session.close(Duration::from_secs(1));
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.finished_in_time, 1);
        assert_eq!(report.still_running, 0);
        assert!(active.is_finished());
        assert_eq!(
            active.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Shutdown
            )))
        );

        let state = owner.lock();
        assert_eq!(state.target.restores, 1, "restaura last_stable una vez");
        assert!(
            state
                .slot
                .active()
                .is_some_and(|a| Arc::ptr_eq(a, &pending)),
            "la pendiente se promovió"
        );
        assert!(state.slot.pending().is_none());
        assert_eq!(pending.own_epoch(), state.target.loading_epoch());
        drop(state);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// U3-1 (antes C-7) — el cierre entre la reserva y el encolado no retiene
    /// el registro `Finished` en la cola y `submit` rechaza en vez de inventar
    /// un `Accepted` sobre una tarea ya retirada.
    #[test]
    fn u3_1_close_between_reserve_and_enqueue_rejects_without_retention() {
        let _guard = test_guard();
        let _pauses = PauseInstall::new();
        let gate = PauseGate::new();
        test_support::install(PausePoint::AfterRegister, Arc::clone(&gate));
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let submit_session = session.clone();
        let (admission_tx, admission_rx) = mpsc::channel();
        let submitter = thread::spawn(move || {
            let admission = submit(&submit_session, TaskOptions::default(), || {
                TaskOutcome::Completed
            });
            let _ = admission_tx.send(admission);
        });
        gate.wait_reached();
        let report = executor.shutdown(Duration::from_secs(1));
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.finished_in_time, 1);
        assert_eq!(report.still_running, 0);
        gate.release();

        assert_eq!(
            rejected(
                admission_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("submit retorna"),
            ),
            RejectReason::ShuttingDown
        );
        submitter.join().expect("join submit");
        let counters = executor.counters();
        assert_eq!(counters.queued, 0, "no queda retenido en la cola");
        assert_eq!(counters.enqueued, 0);
        assert_eq!(counters.executing, 0);
    }

    /// C-6/I-26 — un hilo legacy vivo al cerrar el proceso solo aparece en
    /// `legacy_still_running`, nunca en el reporte de sesión.
    #[test]
    fn b23_legacy_in_process_report_only() {
        let _guard = test_guard();
        let _legacy_guard = legacy::legacy_test_guard();

        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 1,
        });
        let session = executor.open_session();
        let gate = Gate::new();
        let gate_guard = GateGuard(Arc::clone(&gate));
        let (started_tx, started_rx) = mpsc::channel();
        let task_gate = Arc::clone(&gate);
        legacy::spawn_legacy("nui-legacy-b23", 1, move || {
            let _ = started_tx.send(());
            task_gate.wait();
        })
        .expect("spawn legacy aceptado");
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el hilo legacy arranca");
        assert_eq!(legacy::active_legacy_threads(), 1);

        let session_report = session.close(Duration::from_millis(20));
        assert_eq!(
            session_report.legacy_still_running, 0,
            "el cierre de sesión no reporta hilos legacy"
        );
        let report = executor.shutdown(Duration::from_millis(20));
        assert_eq!(report.still_running, 0);
        assert_eq!(
            report.legacy_still_running, 1,
            "el cierre de proceso sí reporta el legacy vivo"
        );

        gate.open();
        drop(gate_guard);
        wait_until("el hilo legacy termina", || {
            legacy::active_legacy_threads() == 0
        });
        let report = executor.shutdown(Duration::from_secs(5));
        assert_eq!(report.legacy_still_running, 0);
    }

    /// C-9 — abrir y cerrar 50 sesiones vacías no hace crecer el mapa.
    #[test]
    fn c9_closed_empty_sessions_do_not_accumulate() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let base = executor.session_count();
        for _ in 0..50 {
            let session = executor.open_session();
            let report = session.close(Duration::ZERO);
            assert_eq!(report.still_running, 0);
            assert!(session.is_closed());
        }
        assert_eq!(
            executor.session_count(),
            base,
            "las sesiones cerradas y vacías se eliminan del mapa"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// b59/DA-1 — el worker revalida `slot.active` antes del CAS: un job
    /// residual (una pendiente encolada a mano antes de su promoción) no se
    /// ejecuta y se retira por la vía normal, sin doble liberación.
    #[test]
    fn b59_worker_gate_skips_residual_non_active_job() {
        let _guard = test_guard();
        let _pauses = PauseInstall::new();
        let executor = local_pool(PoolConfig {
            workers: 2,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let owner = Arc::new(TestSlotOwner::new());
        let owner_dyn: Arc<dyn SlotOwner> = owner.clone();

        let concurrent = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let active_concurrent = Arc::clone(&concurrent);
        let active_maximum = Arc::clone(&maximum);
        let active_reservation =
            reserve_and_register(&session, TaskOptions::default(), move || {
                let now = active_concurrent.fetch_add(1, Ordering::SeqCst) + 1;
                active_maximum.fetch_max(now, Ordering::SeqCst);
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                active_concurrent.fetch_sub(1, Ordering::SeqCst);
                TaskOutcome::Completed
            })
            .expect("reserva de la activa");
        let active = active_reservation.record();
        active.set_owner(Arc::downgrade(&owner_dyn));
        {
            let mut state = owner.lock();
            let TestSlotState { slot, target } = &mut *state;
            assert_eq!(
                admit_with_slot(slot, target, Arc::clone(&active)).placement,
                Some(SlotPlacement::Active)
            );
        }
        let active_handle = accepted(enqueue(active_reservation));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la activa ejecuta");

        let pending_executions = Arc::new(AtomicUsize::new(0));
        let pending_counter = Arc::clone(&pending_executions);
        let pending_reservation =
            reserve_and_register(&session, TaskOptions::default(), move || {
                pending_counter.fetch_add(1, Ordering::SeqCst);
                TaskOutcome::Completed
            })
            .expect("reserva de la pendiente");
        let pending = pending_reservation.record();
        pending.set_owner(Arc::downgrade(&owner_dyn));
        {
            let mut state = owner.lock();
            let TestSlotState { slot, target } = &mut *state;
            assert_eq!(
                admit_with_slot(slot, target, Arc::clone(&pending)).placement,
                Some(SlotPlacement::Pending)
            );
        }

        // Escenario residual forzado: se encola una pendiente que NO es
        // `slot.active` (viola F-2 a propósito). El gate debe frenarla.
        let gate = PauseGate::new();
        test_support::install(PausePoint::WorkerGate, Arc::clone(&gate));
        let _pending_handle = accepted(enqueue(pending_reservation));
        gate.wait_reached();
        assert_eq!(pending.phase(), TaskPhase::Queued, "el gate aún no reclama");
        assert_eq!(pending_executions.load(Ordering::SeqCst), 0);
        gate.release();

        wait_until("el job residual se retira sin ejecutar", || {
            pending.is_finished()
        });
        assert_eq!(
            pending_executions.load(Ordering::SeqCst),
            0,
            "un registro que no es slot.active no ejecuta"
        );
        assert_eq!(
            pending.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Superseded
            )))
        );
        assert_eq!(
            concurrent.load(Ordering::SeqCst),
            1,
            "solo la activa sigue ejecutándose"
        );

        let _ = release_tx.send(());
        wait_until("la activa termina", || active_handle.is_finished());
        wait_until("contadores a cero", || {
            let counters = executor.counters();
            counters.queued == 0 && counters.executing == 0 && counters.enqueued == 0
        });
        assert_eq!(
            maximum.load(Ordering::SeqCst),
            1,
            "nunca dos closures del mismo Resource"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// U3-2 — el motivo del job residual depende de la causa: `Superseded` con
    /// la sesión abierta, `Shutdown` si la sesión se cerró o el pool apaga.
    #[test]
    fn u3_2_residual_cancel_reason_shutdown_vs_superseded() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let reservation =
            reserve_and_register(&session, TaskOptions::default(), || TaskOutcome::Completed)
                .expect("reserva");
        let record = reservation.record();

        assert_eq!(
            residual_cancel_reason(&executor.pool, &record),
            CancelReason::Superseded,
            "sin cierre, un residual es Superseded"
        );

        {
            let mut state = lock(&executor.pool.state);
            state
                .sessions
                .get_mut(&session.id())
                .expect("sesión viva")
                .closed = true;
        }
        assert_eq!(
            residual_cancel_reason(&executor.pool, &record),
            CancelReason::Shutdown,
            "sesión cerrada => Shutdown"
        );

        {
            let mut state = lock(&executor.pool.state);
            state.shutting_down = true;
        }
        assert_eq!(
            residual_cancel_reason(&executor.pool, &record),
            CancelReason::Shutdown,
            "apagado del pool => Shutdown"
        );

        drop(reservation);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// U3-2 — un job residual dequeado tras el cierre de la sesión se retira
    /// con `Shutdown` observable, no con `Superseded`.
    #[test]
    fn u3_2_residual_job_reports_shutdown_when_session_closed() {
        let _guard = test_guard();
        let _pauses = PauseInstall::new();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let owner = Arc::new(TestSlotOwner::new());
        let owner_dyn: Arc<dyn SlotOwner> = owner.clone();

        let reservation =
            reserve_and_register(&session, TaskOptions::default(), || TaskOutcome::Completed)
                .expect("reserva");
        let record = reservation.record();
        // El registro nunca es `slot.active`: el gate del worker lo descarta.
        record.set_owner(Arc::downgrade(&owner_dyn));

        let gate = PauseGate::new();
        test_support::install(PausePoint::WorkerGate, Arc::clone(&gate));
        let _handle = accepted(enqueue(reservation));
        gate.wait_reached();
        assert_eq!(record.phase(), TaskPhase::Queued, "el gate aún no reclama");

        // Cierre lógico sin pasar por `close` (que retiraría el registro):
        // el worker debe leer el flag y elegir `Shutdown`.
        {
            let mut state = lock(&executor.pool.state);
            state
                .sessions
                .get_mut(&session.id())
                .expect("sesión viva")
                .closed = true;
        }
        gate.release();

        wait_until("el residual se retira", || record.is_finished());
        assert_eq!(
            record.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Shutdown
            )))
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// N-3/DA-2 — un retorno temprano de `begin_execution` no consume la
    /// unidad: el guard sigue `QUEUED` y su `Drop` libera el cupo de cola.
    #[test]
    fn n3_begin_execution_early_return_releases_reservation() {
        let _guard = test_guard();
        let executor = local_pool(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let record = Arc::new(TaskRecord::new(
            Box::new(|| TaskOutcome::Completed),
            TaskOptions::default(),
            Instant::now(),
        ));
        // Registro manual equivalente al de (a).
        {
            let mut state = lock(&executor.pool.state);
            state.queued_tasks.insert(record.id());
            state.task_sessions.insert(record.id(), session.id);
            state
                .sessions
                .get_mut(&session.id)
                .expect("sesión viva")
                .tasks
                .insert(record.id(), Arc::clone(&record));
        }

        let guard = TaskGuard::new(Arc::downgrade(&executor.pool), session.id);
        guard.reserve();
        // Retorno temprano por `task() == None`: no debe pasar a `EXECUTING`.
        guard.begin_execution();
        assert_eq!(
            guard.phase.load(Ordering::Acquire),
            GUARD_QUEUED,
            "un retorno temprano no consume la unidad"
        );
        guard.attach(record.id());
        drop(guard);
        let counters = executor.counters();
        assert_eq!(counters.queued, 0, "el cupo de cola vuelve a 0");
        assert_eq!(counters.executing, 0);
        drop(record);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    // ── TAREA 010-C: cierre sin espera ─────────────────────────────────────

    fn done_channel() -> (ResidualCallback, mpsc::Receiver<ResidualDone>) {
        let (tx, rx) = mpsc::channel();
        (
            Box::new(move |done| {
                let _ = tx.send(done);
            }),
            rx,
        )
    }

    /// Tarea retenida por un canal: no mira la cancelación (no cooperativa).
    fn blocked_task(session: &SessionHandle) -> (TaskHandle, mpsc::Sender<()>) {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let handle = accepted(submit(session, TaskOptions::default(), move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
            TaskOutcome::Completed
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la tarea retenida arranca");
        (handle, release_tx)
    }

    fn small_pool(workers: usize, queue_capacity: usize) -> ExecutorHandle {
        local_pool(PoolConfig {
            workers,
            queue_capacity,
            legacy_threads: 0,
        })
    }

    /// 1 — sin tareas: informe vacío, la sesión se retira y el aviso no corre.
    #[test]
    fn t010c_detached_close_without_tasks() {
        let _guard = test_guard();
        let executor = small_pool(1, 4);
        let base = executor.session_count();
        let session = executor.open_session();
        let (callback, done) = done_channel();
        let report = session.close_detached(callback);
        assert_eq!(report.cancelled, 0);
        assert_eq!(report.still_running, 0);
        assert!(session.is_closed());
        assert_eq!(executor.session_count(), base, "no retiene la sesión");
        assert!(
            matches!(done.try_recv(), Err(mpsc::TryRecvError::Disconnected)),
            "sin residuales el aviso se suelta sin llamarse"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 3 — la tarea no cooperativa sigue retenida mientras el cierre retorna;
    /// el aviso llega una vez, al liberarla, y la sesión desaparece.
    #[test]
    fn t010c_detached_close_does_not_wait_for_blocked_task() {
        let _guard = test_guard();
        let executor = small_pool(1, 4);
        let base = executor.session_count();
        let session = executor.open_session();
        let (handle, release) = blocked_task(&session);
        let (callback, done) = done_channel();

        let report = session.close_detached(callback);
        // El cierre ya retornó y la tarea sigue retenida por el canal.
        assert!(!handle.is_finished(), "retorna ANTES de liberar la tarea");
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.finished_in_time, 0);
        assert_eq!(report.still_running, 1);
        assert_eq!(
            handle.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Shutdown
            )))
        );
        let load = executor.load();
        assert_eq!((load.closed_sessions, load.residual_tasks), (1, 1));
        assert!(matches!(done.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(
            rejected(submit(&session, TaskOptions::default(), || {
                TaskOutcome::Completed
            })) == RejectReason::ShuttingDown,
            "la sesión cerrada rechaza trabajo nuevo de inmediato"
        );

        release.send(()).expect("liberar");
        let residual = done
            .recv_timeout(Duration::from_secs(5))
            .expect("aviso residual");
        assert_eq!(residual.session, session.id());
        assert_eq!(residual.residual, 1);
        assert!(handle.is_finished());
        assert_eq!(executor.session_count(), base, "sesión retirada");
        assert_eq!(
            executor.load(),
            ExecutorLoad {
                workers: 1,
                queue_capacity: 4,
                ..Default::default()
            }
        );
        // Como en `t010c_double_detached_close_reports_once`: el emisor se
        // destruye al terminar el closure, tras enviar el aviso. Se espera el
        // desenlace por evento; un segundo aviso llegaría como `Ok`.
        assert!(
            matches!(
                done.recv_timeout(Duration::from_secs(5)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ),
            "el aviso no se repite"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 4 y 18 — las encoladas se retiran sin correr y su closure (con el
    /// último `Arc` capturado) se suelta dentro del cierre.
    #[test]
    fn t010c_queued_tasks_are_retired_and_released() {
        let _guard = test_guard();
        let executor = small_pool(1, 8);
        let session = executor.open_session();
        let (running, release) = blocked_task(&session);
        let payload = Arc::new(());
        let ran = Arc::new(AtomicUsize::new(0));
        let queued: Vec<_> = (0..3)
            .map(|_| {
                let payload = Arc::clone(&payload);
                let ran = Arc::clone(&ran);
                accepted(submit(&session, TaskOptions::default(), move || {
                    let _keep = payload;
                    ran.fetch_add(1, Ordering::SeqCst);
                    TaskOutcome::Completed
                }))
            })
            .collect();
        assert_eq!(Arc::strong_count(&payload), 4);

        let (callback, done) = done_channel();
        let report = session.close_detached(callback);
        assert_eq!(report.cancelled, 4);
        assert_eq!(report.finished_in_time, 3, "las encoladas ya terminaron");
        assert_eq!(report.still_running, 1);
        assert_eq!(Arc::strong_count(&payload), 1, "último Arc liberado");
        assert!(queued.iter().all(TaskHandle::is_finished));
        assert_eq!(executor.counters().queued, 0, "cupos de cola devueltos");

        release.send(()).expect("liberar");
        assert_eq!(
            done.recv_timeout(Duration::from_secs(5))
                .expect("aviso")
                .residual,
            1
        );
        assert!(running.is_finished());
        assert_eq!(ran.load(Ordering::SeqCst), 0, "ninguna encolada corrió");
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 5 — cierre entre la reserva y el encolado: la admisión se rechaza y no
    /// queda nada retenido ni avisos pendientes.
    #[test]
    fn t010c_close_while_admitting_rejects() {
        let _guard = test_guard();
        let _pauses = PauseInstall::new();
        let executor = small_pool(1, 4);
        let base = executor.session_count();
        let session = executor.open_session();
        let gate = PauseGate::new();
        test_support::install(PausePoint::AfterRegister, Arc::clone(&gate));
        let submitter = {
            let session = session.clone();
            thread::spawn(move || {
                submit(&session, TaskOptions::default(), || TaskOutcome::Completed)
            })
        };
        gate.wait_reached();
        let (callback, done) = done_channel();
        let report = session.close_detached(callback);
        assert_eq!(report.cancelled, 1);
        gate.release();
        let admission = submitter.join().expect("join");
        assert_eq!(rejected(admission), RejectReason::ShuttingDown);
        assert_eq!(executor.session_count(), base);
        assert!(matches!(
            done.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 6 y 17 — el segundo cierre no cancela de nuevo ni duplica el aviso.
    #[test]
    fn t010c_double_detached_close_reports_once() {
        let _guard = test_guard();
        let executor = small_pool(1, 4);
        let session = executor.open_session();
        let (_handle, release) = blocked_task(&session);
        let (first, first_done) = done_channel();
        let (second, second_done) = done_channel();
        assert_eq!(session.close_detached(first).cancelled, 1);
        let again = session.close_detached(second);
        assert_eq!(again.cancelled, 0);
        assert_eq!(again.still_running, 1);
        assert!(matches!(
            second_done.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        release.send(()).expect("liberar");
        first_done
            .recv_timeout(Duration::from_secs(5))
            .expect("un solo aviso");
        // El emisor del callback se destruye al terminar de ejecutarse el
        // closure, un instante DESPUÉS de enviar el aviso: `try_recv` justo
        // tras `recv_timeout` puede ver `Empty` sin que haya un segundo aviso.
        // Esperar el desenlace por evento distingue ambos casos: un aviso
        // duplicado llega como `Ok` y falla; el cierre limpio es `Disconnected`.
        assert!(matches!(
            first_done.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 7 — desde un worker de la propia sesión: retorna sin esperarse y el
    /// aviso llega cuando esa misma tarea retorna.
    #[test]
    fn t010c_detached_close_from_worker() {
        let _guard = test_guard();
        let executor = small_pool(1, 4);
        let session = executor.open_session();
        let (report_tx, report_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let inner = session.clone();
        let _handle = accepted(submit(&session, TaskOptions::default(), move || {
            let report = inner.close_detached(Box::new(move |done| {
                let _ = done_tx.send(done);
            }));
            let _ = report_tx.send(report);
            TaskOutcome::Completed
        }));
        let report = report_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("retorna");
        assert_eq!(
            report.still_running, 1,
            "se cuenta a sí misma como residual"
        );
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("aviso al retornar");
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 8 y 16 — con un residual ocupando un worker, una sesión nueva y la
    /// headless siguen admitiendo y completando trabajo.
    #[test]
    fn t010c_new_session_runs_beside_residual() {
        let _guard = test_guard();
        let executor = small_pool(2, 4);
        let old = executor.open_session();
        let (_residual, release) = blocked_task(&old);
        let (callback, done) = done_channel();
        let _ = old.close_detached(callback);

        let fresh = executor.open_session();
        let headless = executor.headless_session();
        for session in [&fresh, &headless] {
            let (tx, rx) = mpsc::channel();
            let handle = accepted(submit(session, TaskOptions::default(), move || {
                let _ = tx.send(());
                TaskOutcome::Completed
            }));
            rx.recv_timeout(Duration::from_secs(5))
                .expect("corre al lado del residual");
            wait_until("completa", || handle.is_finished());
            assert_eq!(handle.outcome(), Some(TaskOutcome::Completed));
        }
        assert!(!fresh.is_closed() && !headless.is_closed());
        release.send(()).expect("liberar");
        done.recv_timeout(Duration::from_secs(5)).expect("aviso");
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 10 — pool saturado por residuales: la sesión nueva encola sin correr,
    /// la cola llena rechaza y la carga lo hace visible; al liberar, corre.
    #[test]
    fn t010c_saturated_pool_is_bounded_and_visible() {
        let _guard = test_guard();
        let executor = small_pool(2, 3);
        let mut releases = Vec::new();
        let mut dones = Vec::new();
        for _ in 0..2 {
            let session = executor.open_session();
            let (_handle, release) = blocked_task(&session);
            let (callback, done) = done_channel();
            let _ = session.close_detached(callback);
            releases.push(release);
            dones.push(done);
        }
        let fresh = executor.open_session();
        let (ran_tx, ran_rx) = mpsc::channel();
        let waiting: Vec<_> = (0..3)
            .map(|_| {
                let ran_tx = ran_tx.clone();
                accepted(submit(&fresh, TaskOptions::default(), move || {
                    let _ = ran_tx.send(());
                    TaskOutcome::Completed
                }))
            })
            .collect();
        assert_eq!(
            rejected(submit(&fresh, TaskOptions::default(), || {
                TaskOutcome::Completed
            })),
            RejectReason::QueueFull,
            "la saturación no se oculta"
        );
        let load = executor.load();
        assert_eq!(load.executing, 2);
        assert_eq!(load.queued, 3);
        assert_eq!((load.closed_sessions, load.residual_tasks), (2, 2));
        assert_eq!(executor.counters().live_workers, 2, "no crecen los workers");
        assert!(ran_rx.try_recv().is_err(), "sin workers libres no corre");

        for release in releases {
            release.send(()).expect("liberar");
        }
        for done in dones {
            done.recv_timeout(Duration::from_secs(5)).expect("aviso");
        }
        for _ in 0..3 {
            ran_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("recupera");
        }
        wait_until("terminan", || waiting.iter().all(TaskHandle::is_finished));
        assert_eq!(executor.load().closed_sessions, 0);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 11 — lo capturado por la tarea residual vive solo hasta su retorno.
    #[test]
    fn t010c_residual_releases_captures_after_return() {
        let _guard = test_guard();
        let executor = small_pool(1, 4);
        let session = executor.open_session();
        let payload = Arc::new(vec![0u8; 1024]);
        let weak = Arc::downgrade(&payload);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let _handle = accepted(submit(&session, TaskOptions::default(), move || {
            let _keep = payload;
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
            TaskOutcome::Completed
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("arranca");
        let (callback, done) = done_channel();
        let _ = session.close_detached(callback);
        assert!(weak.upgrade().is_some(), "la tarea viva retiene su captura");
        release_tx.send(()).expect("liberar");
        done.recv_timeout(Duration::from_secs(5)).expect("aviso");
        assert!(weak.upgrade().is_none(), "liberada al retornar");
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 12 — un residual que entra en panic: aviso único, worker vivo y el pool
    /// sigue sirviendo.
    #[test]
    fn t010c_residual_panic_is_contained() {
        let _guard = test_guard();
        let executor = small_pool(1, 4);
        let session = executor.open_session();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let handle = accepted(submit(&session, TaskOptions::default(), move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
            panic!("panic residual de prueba");
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("arranca");
        let (callback, done) = done_channel();
        let _ = session.close_detached(callback);
        release_tx.send(()).expect("liberar");
        done.recv_timeout(Duration::from_secs(5))
            .expect("aviso tras el panic");
        assert!(handle.is_finished());
        assert_eq!(executor.counters().live_workers, 1, "el worker sobrevive");
        let next = executor.open_session();
        let (tx, rx) = mpsc::channel();
        let _ = accepted(submit(&next, TaskOptions::default(), move || {
            let _ = tx.send(());
            TaskOutcome::Completed
        }));
        rx.recv_timeout(Duration::from_secs(5))
            .expect("el pool sigue sirviendo");
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 13 — el cierre corre dentro de un `Drop` durante un unwind (teardown
    /// tras panic del runtime) sin bloquear ni provocar un doble panic.
    #[test]
    fn t010c_detached_close_during_unwind() {
        struct CloseOnDrop(SessionHandle, mpsc::Sender<ShutdownReport>);
        impl Drop for CloseOnDrop {
            fn drop(&mut self) {
                let report = self.0.close_detached(Box::new(|_| {}));
                let _ = self.1.send(report);
            }
        }
        let _guard = test_guard();
        let executor = small_pool(1, 4);
        let session = executor.open_session();
        let (_handle, release) = blocked_task(&session);
        let (tx, rx) = mpsc::channel();
        let closer = CloseOnDrop(session.clone(), tx);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _closer = closer;
            panic!("panic del runtime de prueba");
        }));
        assert!(result.is_err());
        let report = rx
            .try_recv()
            .expect("el cierre ya retornó durante el unwind");
        assert_eq!(report.still_running, 1);
        assert!(session.is_closed());
        release.send(()).expect("liberar");
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// 14 y 15 — 120 sesiones seguidas con residual: el mapa de sesiones no
    /// crece después de que sus trabajos terminan.
    #[test]
    fn t010c_many_sessions_do_not_accumulate() {
        let _guard = test_guard();
        let executor = small_pool(2, 4);
        let base = executor.session_count();
        for _ in 0..120 {
            let session = executor.open_session();
            let (_handle, release) = blocked_task(&session);
            let (callback, done) = done_channel();
            let report = session.close_detached(callback);
            assert_eq!(report.still_running, 1);
            release.send(()).expect("liberar");
            done.recv_timeout(Duration::from_secs(5)).expect("aviso");
        }
        assert_eq!(executor.session_count(), base);
        let counters = executor.counters();
        assert_eq!((counters.queued, counters.executing), (0, 0));
        assert_eq!(executor.load().closed_sessions, 0);
        let _ = executor.shutdown(Duration::from_secs(5));
    }
}
