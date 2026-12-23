//! Temporizador de los plazos del ejecutor (TAREA 014-B2).
//!
//! Un único hilo por pool vigila el plazo de todas sus tareas. Se crea con la
//! primera tarea que trae plazo y termina con el pool. No depende de que haya un
//! worker libre, del hilo de interfaz ni de una ventana.
//!
//! # Reposo
//!
//! Sin plazos pendientes el hilo duerme sin límite de tiempo; con plazos, hasta
//! el más próximo. No hay consultas periódicas. Un registro cancelado se borra en
//! el acto de una estructura ordenada, así que no queda nada que compactar.
//!
//! # Aislamiento
//!
//! El hilo no espera a ningún recurso. Si otro hilo está escribiendo el estado del
//! que vence —la aplicación puede tardar en un reductor, un `PartialEq` o un
//! `Clone`—, la tarea se aparta y ese hilo avisa al soltar el lock; mientras tanto
//! los demás plazos siguen. La apartada no puede publicar un resultado: la
//! publicación vuelve a mirar el reloj.
//!
//! Extraer una tarea de la cola no es olvidarla: queda en
//! [`DeadlineQueue::taken`] hasta que tiene resultado, así que un pánico a mitad
//! de camino no la pierde.
//!
//! # Qué ejecuta y qué no
//!
//! Vencer una tarea es retirarla por el mismo camino que una cancelación
//! ([`TaskRecord::expire`]). El hilo no ejecuta closures ni callbacks de
//! suscriptores, y tampoco destruye valores de la aplicación: un `Drop` lento
//! retrasaría todos los demás plazos. Lo que habría que soltar pasa por
//! [`discard`], que en este hilo lo aparta para que el pool lo destruya en otro.
//! Sí invoca, como cualquier hilo que escribe una señal, el aviso que despierta
//! al event loop. Es el único código ajeno que corre aquí: si se bloquea, atrasa
//! los plazos siguientes ([`WakeFn`](super::runtime::WakeFn)).
//!
//! # Locks
//!
//! `L_timer` (el mutex de este módulo) es una hoja: puede tomarse con `L_write`
//! tomado, y con él tomado no se toma ningún otro. El hilo lo suelta antes de
//! procesar un vencimiento.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use super::cleanup;
use super::signal::OnRelease;
use super::task::{TaskId, TaskRecord};

/// Vencimientos que se extraen de una vez: acota cuánto se retiene `L_timer` y
/// cuánto espera lo descartado cuando vencen muchos juntos.
const BATCH: usize = 64;

/// Pánicos seguidos del propio temporizador, sin atender nada en medio, que se
/// toleran antes de darlo por roto.
const MAX_RESTARTS: usize = 3;

/// Intentos de vencer una tarea si el motor entra en pánico al hacerlo.
const MAX_ATTEMPTS: usize = 3;

/// Valor apartado para destruirse en otro hilo.
pub(crate) type Garbage = Box<dyn Any + Send>;

/// Lo que dejó cada tarea para destruirse en otro hilo.
pub(crate) type Leftovers = Vec<(TaskId, Vec<Garbage>)>;

thread_local! {
    /// Destino de lo que este hilo descarta; `None` fuera de [`collecting`].
    static SINK: RefCell<Option<Vec<Garbage>>> = const { RefCell::new(None) };
}

/// Suelta un valor que puede ejecutar código de la aplicación en su `Drop`.
///
/// En el hilo temporizador y mientras se cierra una sesión lo aparta. En el hilo de la
/// interfaz, con la aplicación corriendo, lo destruye otro ([`cleanup::destroy`]). En
/// cualquier otro caso equivale a `drop`.
pub(crate) fn discard<V: Send + 'static>(value: Option<V>) {
    let Some(value) = value else {
        return;
    };
    let mut value = Some(value);
    let _ = SINK.try_with(|sink| {
        if let Some(sink) = sink.borrow_mut().as_mut()
            && let Some(value) = value.take()
        {
            sink.push(Box::new(value));
        }
    });
    if value.is_some() && std::mem::needs_drop::<V>() && cleanup::on_ui_thread() {
        cleanup::destroy(vec![Box::new(value)]);
    }
}

/// Ejecuta `f` y devuelve lo que habría destruido. Se puede anidar.
pub(crate) fn collecting(f: impl FnOnce()) -> Vec<Garbage> {
    let outer = SINK.with(|sink| sink.borrow_mut().replace(Vec::new()));
    let result = panic::catch_unwind(AssertUnwindSafe(f));
    let mut garbage = SINK
        .with(|sink| std::mem::replace(&mut *sink.borrow_mut(), outer))
        .unwrap_or_default();
    if let Err(payload) = result {
        garbage.push(payload);
    }
    garbage
}

/// Destruye lo apartado. Un pánico de un `Drop` no debe matar al hilo que limpia
/// ni impedir que se destruya el resto.
pub(crate) fn destroy(garbage: Vec<Garbage>) {
    for item in garbage {
        if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(move || drop(item))) {
            // El `Drop` del propio pánico también es código ajeno.
            if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(move || drop(payload))) {
                std::mem::forget(payload);
            }
        }
    }
}

/// Orden de los plazos. La identidad desempata los iguales y permite borrar uno
/// exacto.
type Key = (Instant, TaskId);

/// Plazos pendientes ordenados por instante. No consulta el reloj: `now` lo pasa
/// quien llama. Los registros son débiles: un plazo no mantiene viva la tarea ni
/// su recurso.
#[derive(Default)]
struct DeadlineQueue {
    entries: BTreeMap<Key, Weak<TaskRecord>>,
    /// Extraídas que todavía no tienen resultado: se están venciendo o esperan a
    /// que se libere su recurso.
    taken: BTreeMap<Key, Weak<TaskRecord>>,
}

impl DeadlineQueue {
    fn insert(&mut self, at: Instant, id: TaskId, record: Weak<TaskRecord>) {
        self.entries.insert((at, id), record);
    }

    fn remove(&mut self, at: Instant, id: TaskId) {
        if self.entries.remove(&(at, id)).is_none() {
            self.taken.remove(&(at, id));
        }
    }

    /// Devuelve a la cola una extraída, si sigue sin resultado.
    fn put_back(&mut self, key: Key) -> bool {
        let record = self.taken.remove(&key);
        let found = record.is_some();
        self.entries.extend(record.map(|record| (key, record)));
        found
    }

    fn next(&self) -> Option<Instant> {
        self.entries.first_key_value().map(|((at, _), _)| *at)
    }

    /// Extrae hasta `limit` tareas cuyo plazo ya se cumplió en `now`. Quedan en
    /// [`Self::taken`] hasta que se las borre.
    fn take_due(&mut self, now: Instant, limit: usize) -> Vec<(Key, Weak<TaskRecord>)> {
        let mut due = Vec::new();
        while due.len() < limit
            && self.next().is_some_and(|at| at <= now)
            && let Some((key, record)) = self.entries.pop_first()
        {
            self.taken.insert(key, Weak::clone(&record));
            due.push((key, record));
        }
        due
    }
}

/// Vida del hilo temporizador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Todavía no hizo falta, o falló su creación y se reintentará.
    Stopped,
    /// Otro hilo lo está creando.
    Starting,
    Running,
    /// Entró en pánico repetidas veces: ya no acepta plazos.
    Broken,
    /// El pool se cerró. Terminal.
    Closed,
    /// (tests) Sin hilo: el test hace avanzar el reloj con `tick`.
    #[cfg(test)]
    Manual,
}

/// Hasta cuándo duerme el hilo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sleep {
    Awake,
    Until(Instant),
    Forever,
}

struct TimerState {
    queue: DeadlineQueue,
    phase: Phase,
    sleep: Sleep,
    /// Veces que el hilo despertó, para comprobar que no hay sondeo.
    #[cfg(test)]
    wakeups: usize,
}

/// El temporizador no puede atender plazos nuevos.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TimerUnavailable;

/// Servicio de plazos de un pool.
pub(crate) struct DeadlineTimer {
    state: Mutex<TimerState>,
    wake: Condvar,
    /// (tests) Próximas pasadas del hilo que deben entrar en pánico.
    #[cfg(test)]
    panics: std::sync::atomic::AtomicUsize,
}

impl DeadlineTimer {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(TimerState {
                queue: DeadlineQueue::default(),
                phase: Phase::Stopped,
                sleep: Sleep::Awake,
                #[cfg(test)]
                wakeups: 0,
            }),
            wake: Condvar::new(),
            #[cfg(test)]
            panics: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn lock(&self) -> MutexGuard<'_, TimerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Garantiza que hay un hilo que atienda plazos, creándolo con `spawn` si
    /// hace falta. Se llama **antes** de admitir la tarea: si falla, la admisión
    /// se rechaza en lugar de aceptar un plazo que nadie vigilaría.
    ///
    /// Un intento por llamada; una admisión posterior vuelve a intentarlo. Con el
    /// pool cerrado devuelve `Ok`: el rechazo lo decide la admisión.
    pub(crate) fn ensure_running<E>(
        &self,
        spawn: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), TimerUnavailable> {
        let mut state = self.lock();
        while state.phase == Phase::Starting {
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        match state.phase {
            Phase::Stopped => state.phase = Phase::Starting,
            Phase::Broken => return Err(TimerUnavailable),
            _ => return Ok(()),
        }
        // El hilo se crea sin `L_timer`: al fallar, el closure se destruye y
        // toma el lock del pool.
        drop(state);
        let spawned = spawn().is_ok();
        let mut state = self.lock();
        // Si el pool se cerró mientras tanto, `Closed` gana y el hilo termina.
        if state.phase == Phase::Starting {
            state.phase = if spawned {
                Phase::Running
            } else {
                Phase::Stopped
            };
        }
        self.wake.notify_all();
        if spawned {
            Ok(())
        } else {
            Err(TimerUnavailable)
        }
    }

    /// Vigila el plazo de una tarea ya admitida; sin plazo no hace nada.
    ///
    /// La tarea pudo terminar antes de llegar aquí: por eso se la vuelve a mirar
    /// después de registrarla (quien la termina borra el registro si ya existe).
    pub(crate) fn arm(self: &Arc<Self>, record: &Arc<TaskRecord>) {
        let Some(at) = record.deadline() else {
            return;
        };
        record.set_timer(Arc::clone(self));
        let mut state = self.lock();
        match state.phase {
            // El cierre del pool cancela todas sus tareas.
            Phase::Closed => return,
            Phase::Broken => {
                drop(state);
                let _ = record.expire();
                return;
            }
            _ => {}
        }
        state.queue.insert(at, record.id(), Arc::downgrade(record));
        self.wake_for(state, at);
        if record.is_settled() {
            self.disarm(at, record.id());
        }
    }

    /// Despierta al hilo si duerme más allá de `at`.
    fn wake_for(&self, mut state: MutexGuard<'_, TimerState>, at: Instant) {
        let late = match state.sleep {
            Sleep::Awake => false,
            Sleep::Until(until) => at < until,
            Sleep::Forever => true,
        };
        if late {
            state.sleep = Sleep::Awake;
            self.wake.notify_all();
        }
    }

    /// Se liberó el recurso de una tarea apartada: vuelve a la cola, ya vencida. Lo
    /// llama el hilo que lo tenía ([`OnRelease`]).
    fn retry(&self, key: Key) {
        let mut state = self.lock();
        if state.queue.put_back(key) {
            self.wake_for(state, key.0);
        }
    }

    /// Olvida el plazo de una tarea que ya tiene resultado. No despierta al hilo:
    /// a lo sumo despertará una vez de más en el instante que ya esperaba.
    pub(crate) fn disarm(&self, at: Instant, id: TaskId) {
        self.lock().queue.remove(at, id);
    }

    /// Termina el hilo y olvida los plazos. El pool ya decidió el resultado de todas
    /// sus tareas; publicar lo que falte no depende de este hilo.
    pub(crate) fn close(&self) {
        let forgotten = {
            let mut state = self.lock();
            state.phase = Phase::Closed;
            self.wake.notify_all();
            std::mem::take(&mut state.queue)
        };
        drop(forgotten);
    }

    /// Cuerpo del hilo. `dispose` recibe lo que hay que destruir fuera de él, por
    /// tarea.
    ///
    /// Un pánico al vencer una tarea no llega hasta aquí ([`settle`]). Si aun así
    /// el hilo entra en pánico, retoma los plazos pendientes, incluidos los que ya
    /// había extraído. Solo si falla varias veces seguidas sin atender nada se
    /// declara roto: vence lo que quedaba —nadie más lo haría— y las admisiones con
    /// plazo pasan a rechazarse.
    pub(crate) fn run(self: &Arc<Self>, dispose: impl Fn(Leftovers)) {
        let mut failures = 0;
        while failures <= MAX_RESTARTS {
            let progress = Cell::new(false);
            let served =
                panic::catch_unwind(AssertUnwindSafe(|| self.serve(&dispose, &progress))).is_ok();
            if served {
                return;
            }
            failures = if progress.get() { 1 } else { failures + 1 };
            let queue = &mut self.lock().queue;
            queue.entries.append(&mut queue.taken);
        }
        let orphans = {
            let mut state = self.lock();
            if state.phase == Phase::Closed {
                return;
            }
            state.phase = Phase::Broken;
            self.wake.notify_all();
            std::mem::take(&mut state.queue).entries
        };
        // Las que se pueden resolver ya no esperan a las que tienen el recurso
        // trabado. Después no queda ningún plazo más que atender: ahora sí se espera.
        let mut stuck = Vec::new();
        for record in orphans.into_values().filter_map(|record| record.upgrade()) {
            let id = record.id();
            let (done, mut garbage) =
                settle(&record, |record| record.try_expire(&|| Box::new(|| ())));
            if done {
                garbage.extend(release(record));
            } else {
                stuck.push(record);
            }
            dispose(vec![(id, garbage)]);
        }
        for record in stuck {
            let id = record.id();
            let (_, mut garbage) = settle(&record, |record| {
                record.expire();
                true
            });
            garbage.extend(release(record));
            dispose(vec![(id, garbage)]);
        }
    }

    /// Vence cada tarea extraída y devuelve lo que hay que destruir de cada una. Una
    /// con el recurso trabado queda apartada hasta que se libere.
    fn expire_all(self: &Arc<Self>, due: Vec<(Key, Weak<TaskRecord>)>) -> Leftovers {
        let expire_one = |(key, record): (Key, Weak<TaskRecord>)| {
            let on_release = || -> OnRelease {
                let timer = Arc::clone(self);
                Box::new(move || timer.retry(key))
            };
            let (done, garbage) = match record.upgrade() {
                Some(record) => {
                    let (done, mut garbage) =
                        settle(&record, |record| record.try_expire(&on_release));
                    garbage.extend(release(record));
                    (done, garbage)
                }
                None => (true, Vec::new()),
            };
            if done {
                self.disarm(key.0, key.1);
            }
            (key.1, garbage)
        };
        due.into_iter().map(expire_one).collect()
    }

    /// Atiende plazos hasta que se cierre el pool. `progress` queda en `true` cuando
    /// el hilo llegó a dormir o a vencer algo.
    fn serve(self: &Arc<Self>, dispose: &impl Fn(Leftovers), progress: &Cell<bool>) {
        let mut state = self.lock();
        while state.phase != Phase::Closed {
            #[cfg(test)]
            self.injected_panic();
            let now = Instant::now();
            let due = state.queue.take_due(now, BATCH);
            if !due.is_empty() {
                drop(state);
                let garbage = self.expire_all(due);
                progress.set(true);
                dispose(garbage);
                state = self.lock();
                continue;
            }
            // Un despertar espurio, o por un plazo ya cancelado, vuelve a pasar
            // por aquí y se duerme otra vez.
            state = match state.queue.next() {
                Some(at) => {
                    state.sleep = Sleep::Until(at);
                    self.wake
                        .wait_timeout(state, at.saturating_duration_since(now))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => {
                    state.sleep = Sleep::Forever;
                    self.wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner)
                }
            };
            state.sleep = Sleep::Awake;
            progress.set(true);
            #[cfg(test)]
            {
                state.wakeups += 1;
            }
        }
    }
}

/// Suelta la referencia de este hilo. Si era la última, devuelve el registro para
/// que se destruya en otro. Si no, no queda nada que limpiar: reintentar una tarea
/// apartada no acumula basura.
fn release(record: Arc<TaskRecord>) -> Option<Garbage> {
    Arc::into_inner(record).map(|record| Box::new(record) as Garbage)
}

/// Vence una tarea con `expire`, que dice si quedó resuelta. Devuelve eso mismo y lo
/// que hay que destruir.
///
/// Si `expire` entra en pánico antes de fijar el resultado, se vuelve a intentar:
/// nadie más lo haría hasta que el worker retorne, y puede no retornar.
fn settle(record: &TaskRecord, expire: impl Fn(&TaskRecord) -> bool) -> (bool, Vec<Garbage>) {
    let mut garbage = Vec::new();
    for _ in 0..MAX_ATTEMPTS {
        let mut done = None;
        garbage.extend(collecting(|| done = Some(expire(record))));
        if let Some(done) = done.or_else(|| record.is_settled().then_some(true)) {
            return (done, garbage);
        }
    }
    (false, garbage)
}

#[cfg(test)]
impl DeadlineTimer {
    fn injected_panic(&self) {
        use std::sync::atomic::Ordering;
        if self
            .panics
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            panic!("pánico inyectado en el temporizador");
        }
    }

    /// Hace entrar en pánico las próximas `n` pasadas del hilo.
    pub(crate) fn inject_panics(&self, n: usize) {
        // Con el lock: sin él, el aviso podría caer entre que el hilo lee `panics` y
        // se duerme, y perderse.
        let _state = self.lock();
        self.panics.store(n, std::sync::atomic::Ordering::SeqCst);
        self.wake.notify_all();
    }

    pub(crate) fn pending_panics(&self) -> usize {
        self.panics.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Reloj simulado: sin hilo, los plazos solo vencen con [`Self::tick`].
    pub(crate) fn set_manual(&self) {
        let mut state = self.lock();
        assert_eq!(state.phase, Phase::Stopped, "el hilo ya existe");
        state.phase = Phase::Manual;
    }

    /// Vence en este hilo todo lo que ya cumplió su plazo en `now`. Como el hilo
    /// verdadero, retoma lo apartado cuando se libera: vuelve cuando no queda nada.
    pub(crate) fn tick(self: &Arc<Self>, now: Instant, dispose: impl Fn(Leftovers)) {
        let mut state = self.lock();
        loop {
            let due = state.queue.take_due(now, usize::MAX);
            if !due.is_empty() {
                drop(state);
                dispose(self.expire_all(due));
                state = self.lock();
            } else if state.queue.taken.is_empty() {
                return;
            } else {
                // Sin aviso: el reloj simulado no duerme en `sleep`.
                state = self
                    .wake
                    .wait_timeout(state, std::time::Duration::from_micros(200))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        }
    }

    /// Plazos sin resolver, incluidos los apartados.
    pub(crate) fn armed(&self) -> usize {
        let state = self.lock();
        state.queue.entries.len() + state.queue.taken.len()
    }

    /// Vencidas apartadas porque otro hilo tiene su recurso.
    pub(crate) fn set_aside(&self) -> usize {
        self.lock().queue.taken.len()
    }

    pub(crate) fn wakeups(&self) -> usize {
        self.lock().wakeups
    }

    /// Despertar sin causa, como los que permite `Condvar`.
    pub(crate) fn wake_spuriously(&self) {
        let _state = self.lock();
        self.wake.notify_all();
    }

    pub(crate) fn is_asleep_forever(&self) -> bool {
        self.lock().sleep == Sleep::Forever
    }

    pub(crate) fn is_broken(&self) -> bool {
        self.lock().phase == Phase::Broken
    }
}

#[cfg(test)]
mod tests;
