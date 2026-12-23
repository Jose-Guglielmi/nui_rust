//! Worker de guardado de la persistencia.
//!
//! Sustituye una cola de comandos por un **mapa con una sola entrada por
//! persistencia**: la memoria está acotada por el número de persistencias
//! activas, no por el de cambios, aunque una escritura sea lenta.
//!
//! Invariantes:
//!
//! * Un único hilo ejecuta los guardados: dos escrituras nunca se solapan y,
//!   para una misma persistencia, se ejecutan en el orden de captura.
//! * Ningún trabajo (código de usuario) corre ni se destruye con el lock del
//!   estado tomado.
//! * Un trabajo solo se olvida si se publicó, si lo reemplazó una captura más
//!   nueva de la misma persistencia o si se canceló. Uno fallido queda
//!   *aparcado* y lo reintenta el siguiente `flush`.
//! * Un guardado **huérfano** (su persistencia ya se desconectó conservando el
//!   estado) sigue las mismas reglas si su destino es conocido, con un máximo
//!   de dos por destino. Si no lo es, se intenta una sola vez: reintentarlo
//!   más tarde podría pisar lo que otra persistencia haya escrito allí.
//! * Si el hilo no se puede crear o muere, lo pendiente se conserva y el
//!   siguiente `enqueue`/`flush` intenta crearlo de nuevo.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::{FlushReport, FlushStatus};
use crate::state::id::SubToken;

/// Trabajo de guardado: `true` si publicó. Es reejecutable para poder
/// reintentarlo tras un fallo.
pub(super) type SaveJob = Arc<dyn Fn() -> bool + Send + Sync>;

/// Crea el hilo del worker; sustituible en tests para inyectar fallos.
type Spawner = Box<dyn Fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()> + Send + Sync>;

/// Tope de postergación por cambios continuos: pasado este plazo desde el
/// primer cambio sin guardar, el debounce deja de aplazar. Si el debounce
/// configurado es mayor, manda el debounce.
const MAX_POSTPONE: Duration = Duration::from_secs(2);

/// Cota del debounce para que la aritmética de `Instant` no desborde.
const MAX_DEBOUNCE: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// Creaciones de hilo que un mismo `flush` intenta antes de rendirse.
const MAX_SPAWNS_PER_FLUSH: usize = 3;

thread_local! {
    /// `true` en el hilo del worker: un `flush` desde un codec o un hook no
    /// puede esperarse a sí mismo.
    static IS_WORKER: Cell<bool> = const { Cell::new(false) };
}

/// Guardado en espera o en ejecución.
struct Task {
    job: SaveJob,
    /// Orden global de captura: entre dos guardados de un mismo destino, el
    /// mayor es el más nuevo.
    stamp: u64,
    /// Secuencia del cambio más ANTIGUO que este guardado cubre. Un `flush`
    /// espera por todo lo que tenga `oldest` dentro de su corte.
    oldest: u64,
    first_at: Instant,
    due: Instant,
    /// Pedido por un `flush`: los cambios posteriores ya no lo aplazan.
    urgent: bool,
    /// Falló: no se ejecuta solo, espera un `flush` o un cambio nuevo.
    parked: bool,
}

/// Destino de un guardado huérfano. Los de persistencias que no pudieron leer
/// el destino (`trusted == false`) no reemplazan a los que sí.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct OrphanGroup {
    pub(super) destination: u64,
    pub(super) trusted: bool,
}

/// Dueño de una entrada.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Origin {
    #[default]
    Live,
    /// `None` = destino desconocido.
    Orphan(Option<OrphanGroup>),
}

/// Huérfanos sin destino conocido que pueden esperar a la vez; al superarlo se
/// descarta el más antiguo. Solo se alcanza con el worker detenido.
const MAX_ANONYMOUS_ORPHANS: usize = 1024;

#[derive(Default)]
struct Entry {
    origin: Origin,
    queued: Option<Task>,
    running: Option<Task>,
    /// El último intento terminado falló.
    failed: bool,
    cancelled: bool,
}

impl Entry {
    fn waiting(&self) -> Option<&Task> {
        self.queued.as_ref().filter(|task| !task.parked)
    }

    fn outstanding(&self, cut: u64) -> bool {
        self.waiting()
            .into_iter()
            .chain(&self.running)
            .any(|task| task.oldest <= cut)
    }

    fn is_idle(&self) -> bool {
        self.queued.is_none() && self.running.is_none()
    }

    /// Sello del guardado más nuevo de la entrada.
    fn stamp(&self) -> Option<u64> {
        self.queued
            .as_ref()
            .or(self.running.as_ref())
            .map(|task| task.stamp)
    }

    /// Olvida lo encolado; lo que esté en ejecución ya no se aparcará.
    fn abandon(&mut self) -> Option<Task> {
        self.failed = false;
        self.cancelled = true;
        self.queued.take()
    }
}

#[derive(Default)]
struct WriterState {
    entries: HashMap<SubToken, Entry>,
    last_seq: u64,
    /// Huérfanos perdidos desde el arranque (ver `FlushReport::discarded`).
    discarded: usize,
    alive: bool,
    /// (test) El worker muere por pánico en la próxima vuelta.
    #[cfg(test)]
    kill: bool,
}

impl WriterState {
    fn report(&self, status: FlushStatus) -> FlushReport {
        let pending = self.entries.values().filter(|e| e.outstanding(u64::MAX));
        FlushReport {
            status,
            pending: pending.count(),
            failed: self.entries.values().filter(|e| e.failed).count(),
            orphaned: self
                .entries
                .values()
                .filter(|e| e.origin != Origin::Live)
                .count(),
            discarded: self.discarded,
        }
    }

    /// Abandona las entradas que cumplan `matches` y devuelve lo que hay que
    /// destruir fuera del lock.
    fn abandon_where(&mut self, matches: impl Fn(&SubToken, &Entry) -> bool) -> Vec<Task> {
        let mut dropped = Vec::new();
        self.entries.retain(|token, entry| {
            if matches(token, entry) {
                dropped.extend(entry.abandon());
                return !entry.is_idle();
            }
            true
        });
        dropped
    }

    fn settled(&self) -> FlushReport {
        if self.entries.values().any(|entry| entry.failed) {
            self.report(FlushStatus::WriteFailed)
        } else {
            self.report(FlushStatus::Completed)
        }
    }
}

pub(super) struct Writer {
    state: Mutex<WriterState>,
    /// Hay trabajo nuevo o cambió un vencimiento.
    work: Condvar,
    /// Terminó un guardado, se canceló o murió el worker.
    done: Condvar,
    spawn: Spawner,
}

impl Writer {
    pub(super) fn new() -> Arc<Self> {
        Self::with_spawner(Box::new(|body| {
            std::thread::Builder::new()
                .name("engine-persistence".into())
                .spawn(body)
                .map(drop)
        }))
    }

    pub(super) fn with_spawner(spawn: Spawner) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            work: Condvar::new(),
            done: Condvar::new(),
            spawn,
        })
    }

    fn lock(&self) -> MutexGuard<'_, WriterState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Garantiza que haya worker. El hilo nuevo se bloquea en el lock hasta
    /// que el llamador lo suelte, así que `alive` ya es visible al arrancar.
    fn ensure_worker(self: &Arc<Self>, state: &mut WriterState) -> bool {
        if !state.alive {
            let writer = Arc::clone(self);
            state.alive = (self.spawn)(Box::new(move || writer.run())).is_ok();
        }
        state.alive
    }

    /// Encola la última captura de `token`, reemplazando la que esperaba.
    ///
    /// Devuelve el trabajo reemplazado para que el llamador lo destruya fuera
    /// de sus propios locks.
    #[must_use]
    pub(super) fn enqueue(
        self: &Arc<Self>,
        token: SubToken,
        debounce: Duration,
        stamp: u64,
        job: SaveJob,
    ) -> Option<SaveJob> {
        let debounce = debounce.min(MAX_DEBOUNCE);
        let now = Instant::now();
        let mut state = self.lock();
        state.last_seq += 1;
        let seq = state.last_seq;
        let entry = state.entries.entry(token).or_default();
        let previous = entry.queued.take();
        // Un guardado aparcado ya no aplaza ni retiene nada: empieza de cero.
        let (oldest, first_at, urgent) = match &previous {
            Some(task) if !task.parked => (task.oldest, task.first_at, task.urgent),
            _ => (seq, now, false),
        };
        let due = if urgent {
            now
        } else {
            (now + debounce).min(first_at + debounce.max(MAX_POSTPONE))
        };
        entry.queued = Some(Task {
            job,
            stamp,
            oldest,
            first_at,
            due,
            urgent,
            parked: false,
        });
        // Si falla, lo pendiente queda conservado y `flush` lo hace visible.
        self.ensure_worker(&mut state);
        drop(state);
        self.work.notify_one();
        previous.map(|task| task.job)
    }

    /// Olvida lo pendiente de `token`. Una escritura ya iniciada termina.
    pub(super) fn cancel(&self, token: SubToken) {
        self.abandon_where(|candidate, _| *candidate == token);
    }

    /// Olvida los huérfanos de `group`.
    pub(super) fn cancel_orphans(&self, group: OrphanGroup) {
        self.abandon_where(|_, entry| entry.origin == Origin::Orphan(Some(group)));
    }

    /// Olvida los huérfanos de `destination` cuyo estado ya fue superado por
    /// una publicación (sello `<= published`): no pueden escribir nada útil.
    pub(super) fn discard_superseded(&self, destination: u64, published: u64) {
        self.abandon_where(|_, entry| {
            matches!(entry.origin, Origin::Orphan(Some(group)) if group.destination == destination)
                && entry.stamp().is_some_and(|stamp| stamp <= published)
        });
    }

    /// Olvida los huérfanos cuyo último intento falló. Devuelve cuántos.
    pub(super) fn discard_failed_orphans(&self) -> usize {
        self.abandon_where(|_, entry| entry.failed && entry.origin != Origin::Live)
    }

    fn abandon_where(&self, matches: impl Fn(&SubToken, &Entry) -> bool) -> usize {
        let mut state = self.lock();
        let dropped = state.abandon_where(matches);
        drop(state);
        self.done.notify_all();
        dropped.len()
    }

    /// Convierte en huérfano lo que `token` tenga sin guardar, más la captura
    /// final si la hay, y pide escribirlo ya. No espera.
    ///
    /// Solo conserva el huérfano más nuevo de cada grupo. Devuelve lo que el
    /// llamador debe destruir fuera de sus locks.
    #[must_use]
    pub(super) fn retire(
        self: &Arc<Self>,
        token: SubToken,
        group: Option<OrphanGroup>,
        last: Option<(u64, SaveJob)>,
    ) -> Vec<SaveJob> {
        let now = Instant::now();
        let mut state = self.lock();
        let mut dropped = Vec::new();
        state.last_seq += 1;
        let seq = state.last_seq;
        let entry = state.entries.entry(token).or_default();
        entry.origin = Origin::Orphan(group);
        if let Some((stamp, job)) = last {
            let previous = entry.queued.take();
            let oldest = match &previous {
                Some(task) if !task.parked => task.oldest,
                _ => seq,
            };
            entry.queued = Some(Task {
                job,
                stamp,
                oldest,
                first_at: now,
                due: now,
                urgent: true,
                parked: false,
            });
            dropped.extend(previous);
        } else if let Some(task) = entry.queued.as_mut() {
            task.urgent = true;
            task.parked = false;
            task.due = now;
        }
        let Some(stamp) = entry.stamp() else {
            // Nada sin guardar.
            state.entries.remove(&token);
            return Vec::new();
        };
        dropped.extend(match group {
            Some(_) => Self::keep_newest(&mut state, token, stamp, Origin::Orphan(group)),
            None => Self::cap_anonymous(&mut state),
        });
        self.ensure_worker(&mut state);
        drop(state);
        self.work.notify_one();
        self.done.notify_all();
        dropped.into_iter().map(|task| task.job).collect()
    }

    /// Deja un solo huérfano del grupo: el de mayor sello. Hereda la
    /// antigüedad de los reemplazados, para que un `flush` que esperaba a uno
    /// de ellos espere a su sucesor.
    fn keep_newest(
        state: &mut WriterState,
        token: SubToken,
        stamp: u64,
        origin: Origin,
    ) -> Vec<Task> {
        let newest = state
            .entries
            .iter()
            .filter(|(_, entry)| entry.origin == origin && !entry.cancelled)
            .filter_map(|(token, entry)| Some((entry.stamp()?, *token)))
            .max_by_key(|(stamp, _)| *stamp)
            .filter(|(other, _)| *other > stamp)
            .map_or(token, |(_, token)| token);
        let dropped =
            state.abandon_where(|candidate, entry| entry.origin == origin && *candidate != newest);
        let inherited = dropped
            .iter()
            .filter(|task| !task.parked)
            .map(|task| task.oldest)
            .min();
        if let Some(inherited) = inherited
            && let Some(entry) = state.entries.get_mut(&newest)
            && let Some(task) = entry.queued.as_mut().or(entry.running.as_mut())
        {
            task.oldest = task.oldest.min(inherited);
        }
        dropped
    }

    fn cap_anonymous(state: &mut WriterState) -> Vec<Task> {
        let anonymous = |entry: &Entry| entry.origin == Origin::Orphan(None);
        let waiting = state
            .entries
            .iter()
            .filter(|(_, entry)| anonymous(entry) && entry.queued.is_some());
        if waiting.clone().count() <= MAX_ANONYMOUS_ORPHANS {
            return Vec::new();
        }
        let oldest = waiting
            .min_by_key(|(_, entry)| entry.stamp())
            .map(|(token, _)| *token);
        state.discarded += 1;
        state.abandon_where(|token, _| Some(*token) == oldest)
    }

    /// Publica ya todo lo encolado hasta ahora —incluidos los guardados
    /// fallidos— y espera como máximo hasta `deadline`.
    ///
    /// Los cambios encolados después de empezar no alargan la espera.
    pub(super) fn flush(self: &Arc<Self>, deadline: Instant) -> FlushReport {
        if IS_WORKER.with(Cell::get) {
            return self.status(&[]);
        }
        let mut state = self.lock();
        let cut = state.last_seq;
        let discarded = state.discarded;
        let now = Instant::now();
        for task in state.entries.values_mut().filter_map(|e| e.queued.as_mut()) {
            task.urgent = true;
            task.parked = false;
            task.due = now;
        }
        self.work.notify_one();
        let mut spawns = 0;
        loop {
            if !state.entries.values().any(|entry| entry.outstanding(cut)) {
                if state.discarded > discarded {
                    return state.report(FlushStatus::WriteFailed);
                }
                return state.settled();
            }
            if !state.alive {
                spawns += 1;
                if spawns > MAX_SPAWNS_PER_FLUSH || !self.ensure_worker(&mut state) {
                    return state.report(FlushStatus::WorkerUnavailable);
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return state.report(FlushStatus::TimedOut);
            }
            state = self
                .done
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Estado actual sin esperar. `uncaptured` son las persistencias cuyo
    /// último cambio todavía no llegó al worker.
    pub(super) fn status(&self, uncaptured: &[SubToken]) -> FlushReport {
        let state = self.lock();
        let mut report = state.settled();
        let pending: HashSet<SubToken> = state
            .entries
            .iter()
            .filter(|(_, entry)| entry.outstanding(u64::MAX))
            .map(|(token, _)| *token)
            .chain(uncaptured.iter().copied())
            .collect();
        report.pending = pending.len();
        if report.pending > 0 {
            let stranded = !state.alive && state.entries.values().any(|e| e.waiting().is_some());
            report.status = if stranded {
                FlushStatus::WorkerUnavailable
            } else {
                FlushStatus::Pending
            };
        }
        report
    }

    /// Bucle del worker.
    fn run(self: Arc<Self>) {
        IS_WORKER.with(|flag| flag.set(true));
        let _alive = AliveGuard(&self);
        let mut state = self.lock();
        loop {
            #[cfg(test)]
            if std::mem::take(&mut state.kill) {
                drop(state);
                panic!("muerte inyectada del worker de persistencia");
            }
            let now = Instant::now();
            // El cambio más antiguo primero: una persistencia muy activa no
            // puede dejar sin turno a las demás.
            let ready = state
                .entries
                .iter()
                .filter(|(_, entry)| entry.waiting().is_some_and(|task| task.due <= now))
                .min_by_key(|(_, entry)| entry.waiting().map(|task| task.oldest))
                .map(|(token, _)| *token);
            let Some(token) = ready else {
                let next = state
                    .entries
                    .values()
                    .filter_map(|entry| entry.waiting().map(|task| task.due))
                    .min();
                state = match next {
                    Some(due) => {
                        self.work
                            .wait_timeout(state, due.saturating_duration_since(now))
                            .unwrap_or_else(|e| e.into_inner())
                            .0
                    }
                    None => self.work.wait(state).unwrap_or_else(|e| e.into_inner()),
                };
                continue;
            };
            let Some(entry) = state.entries.get_mut(&token) else {
                continue;
            };
            entry.running = entry.queued.take();
            let Some(job) = entry.running.as_ref().map(|task| Arc::clone(&task.job)) else {
                continue;
            };
            drop(state);
            let saved = catch_unwind(AssertUnwindSafe(|| job())).unwrap_or(false);

            state = self.lock();
            let finished = Self::finish(&mut state, token, saved);
            drop(state);
            self.done.notify_all();
            // Puede soltar el último `Arc` de un estado de usuario.
            let _ = catch_unwind(AssertUnwindSafe(move || drop((job, finished))));
            state = self.lock();
        }
    }

    /// Cierra el guardado en curso de `token` y devuelve lo que haya que
    /// destruir fuera del lock.
    fn finish(state: &mut WriterState, token: SubToken, saved: bool) -> Option<Task> {
        let entry = state.entries.get_mut(&token)?;
        let mut task = entry.running.take();
        entry.failed = !saved && !entry.cancelled;
        let superseded = entry.queued.is_some();
        if entry.failed && !superseded && entry.origin == Origin::Orphan(None) {
            entry.failed = false;
            state.discarded += 1;
        } else if entry.failed
            && !superseded
            && let Some(mut parked) = task.take()
        {
            parked.parked = true;
            parked.urgent = false;
            entry.queued = Some(parked);
        }
        if entry.is_idle() {
            state.entries.remove(&token);
        }
        task
    }

    #[cfg(test)]
    pub(super) fn kill_worker(&self) {
        self.lock().kill = true;
        self.work.notify_one();
    }

    #[cfg(test)]
    pub(super) fn is_alive(&self) -> bool {
        self.lock().alive
    }

    #[cfg(test)]
    pub(super) fn entry_count(&self) -> usize {
        self.lock().entries.len()
    }
}

/// Si el hilo muere, devuelve a la espera lo que estaba en ejecución y avisa a
/// quien espera un `flush`, que intentará crear otro worker.
struct AliveGuard<'a>(&'a Writer);

impl Drop for AliveGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.alive = false;
        for entry in state.entries.values_mut() {
            if entry.queued.is_none() && !entry.cancelled {
                entry.queued = entry.running.take();
            }
            entry.running = None;
        }
        state.entries.retain(|_, entry| !entry.is_idle());
        drop(state);
        self.0.done.notify_all();
    }
}
