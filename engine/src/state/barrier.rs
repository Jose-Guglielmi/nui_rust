//! Barrera de escrituras: saber cuándo terminó de propagarse todo lo escrito hasta
//! un momento dado.
//!
//! La propagación es diferida, un nivel por drenaje (regla 3 de
//! [`computed`](super::computed)). Quien va a mostrar estado derivado que acaba de
//! cambiar por completo, como el `Navigator` de `ui` al cambiar de cuenta, necesita
//! esperar a que los `Computed` globales lo hayan seguido.
//!
//! # Olas
//!
//! Cada notificación lleva la ola de la escritura de la que deriva ([`Origin`]). Una
//! escritura hecha fuera de una entrega toma la ola vigente; la que hace un
//! suscriptor hereda la de la notificación que lo ejecutó. Crear una barrera cierra
//! la ola: lo que se escriba después es de otra. La barrera se cumple cuando no
//! queda nada pendiente de una ola suya:
//!
//! * en la cola;
//! * en el cursor que dejó un drenaje sin terminar;
//! * en una evaluación que otro hilo empezó antes con `Computed::refresh`.
//!
//! Lo que llega después no la demora. Vaciar la cola, en cambio, podría no terminar
//! nunca: una app puede publicar sin pausa. Por eso [`settle_ui`] también entrega
//! solo lo de la barrera y deja lo demás para el drenaje normal del frame.
//!
//! # Trabajo por llamada
//!
//! [`settle_ui`] drena un nivel por vuelta y comparte entre todas UN presupuesto de
//! drenaje ([`DrainBudget`]). Si se agota, retorna y sigue en el frame siguiente.
//!
//! # Lo que no converge
//!
//! El drenador descarta una notificación que supera `HOP_LIMIT`: lo que dependía de
//! ella conserva su valor anterior, así que la barrera lo informa. El contador de
//! saltos vuelve a empezar cuando una escritura nueva se fusiona con la pendiente;
//! un ciclo alimentado así duraría para siempre. `Origin::depth` no vuelve a empezar
//! y pone el mismo límite: a partir de ahí lo derivado pasa a la ola vigente, se
//! sigue entregando y deja de retener a la barrera, que también lo informa.
//!
//! # Derivados que quedaron atrás
//!
//! Dos cosas dejan un derivado con un valor viejo sin nada pendiente que lo delate:
//! un `Computed` detenido por un pánico, para siempre, y una notificación
//! descartada, hasta que esa señal vuelva a entregarse. Una barrera posterior se
//! cumpliría sin notarlo. Se recuerdan en el hub: [`StateRuntime::stale`].
//!
//! # Coste
//!
//! Sin barreras, cada notificación lleva dos números más y cada `refresh` fuera de
//! una entrega se anota en una lista. No hay hilos, sondeo ni trabajo en reposo.

use std::any::Any;
use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Instant;

use super::binding::apply_bindings;
use super::id::SubToken;
use super::runtime::{DrainBudget, DrainOutcome, HOP_LIMIT, ReactiveHub, StateRuntime};
use super::signal::Signal;
use crate::tree::WidgetTree;

/// Ola vigente. Es del proceso: solo se compara dentro de un mismo hub, y que otro
/// la adelante no cambia nada.
static WAVE: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Origen que heredan las escrituras de este hilo durante una entrega o una
    /// evaluación.
    static CURRENT: Cell<Option<Origin>> = const { Cell::new(None) };
}

/// Escritura de la que deriva una notificación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    pub(crate) wave: u64,
    /// Entregas desde esa escritura.
    pub(crate) depth: u32,
}

impl Origin {
    /// El que corresponde a una escritura hecha ahora en este hilo.
    pub(crate) fn current() -> Self {
        CURRENT.with(Cell::get).unwrap_or_else(Self::fresh)
    }

    fn fresh() -> Self {
        Self {
            wave: WAVE.load(Ordering::SeqCst),
            depth: 0,
        }
    }

    /// El de quien responde por los dos: la ola más antigua, con el recorrido más
    /// largo si son de la misma.
    pub(crate) fn oldest(self, other: Self) -> Self {
        match self.wave.cmp(&other.wave) {
            std::cmp::Ordering::Less => self,
            std::cmp::Ordering::Greater => other,
            std::cmp::Ordering::Equal => Self {
                wave: self.wave,
                depth: self.depth.max(other.depth),
            },
        }
    }
}

/// Instala un [`Origin`] en el hilo y restaura el anterior al soltarse, también si
/// se desenrolla un pánico.
pub(crate) struct OriginGuard(Option<Origin>);

impl OriginGuard {
    pub(crate) fn install(origin: Origin) -> Self {
        Self(CURRENT.with(|current| current.replace(Some(origin))))
    }

    /// Para lo que se escriba al entregar una notificación con origen `origin`.
    pub(crate) fn derived(origin: Origin) -> Self {
        Self::install(Origin {
            depth: origin.depth.saturating_add(1),
            ..origin
        })
    }
}

impl Drop for OriginGuard {
    fn drop(&mut self) {
        CURRENT.with(|current| current.set(self.0));
    }
}

fn lock<V>(mutex: &Mutex<V>) -> MutexGuard<'_, V> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Evaluación fuera de una entrega.
struct Evaluation {
    /// Distingue a dos hilos que piden evaluar el mismo `Computed`.
    id: u64,
    /// Dirección del estado del `Computed`, vivo mientras se evalúa.
    computed: usize,
    /// De qué responde: lo que escriba y los avisos que encontraron el turno ocupado.
    origin: Origin,
}

/// Lo que el hub recuerda para las barreras. Sus locks son hojas, no se toman
/// juntos y se sueltan antes de avisar.
#[derive(Default)]
pub(crate) struct Barriers {
    waiting: Mutex<Vec<Weak<BarrierInner>>>,
    evaluations: Mutex<Vec<Evaluation>>,
    next_evaluation: AtomicU64,
    /// Salidas de `Computed` que un pánico detuvo.
    stopped: Mutex<Vec<Weak<dyn Any + Send + Sync>>>,
    /// Señales con un aviso descartado que no volvieron a entregarse.
    dropped: Mutex<HashSet<SubToken>>,
    /// `dropped` tiene algo: evita tomar su lock en cada entrega.
    has_dropped: AtomicBool,
}

impl Barriers {
    fn waiting_since(&self, wave: u64) -> Vec<Arc<BarrierInner>> {
        let waiting = lock(&self.waiting);
        let live = waiting.iter().filter_map(Weak::upgrade);
        live.filter(|barrier| barrier.wave >= wave).collect()
    }

    /// Algo de la ola `wave` no llegará a propagarse.
    fn cut(&self, wave: u64) {
        for barrier in self.waiting_since(wave) {
            barrier.cut.store(true, Ordering::SeqCst);
        }
    }

    /// Se descartó un aviso de `signal`: sus suscriptores no se enteraron.
    pub(crate) fn dropped(&self, signal: SubToken, origin: Origin) {
        self.cut(origin.wave);
        lock(&self.dropped).insert(signal);
        self.has_dropped.store(true, Ordering::SeqCst);
    }

    /// `signal` se entrega: si se había descartado un aviso suyo, ya no importa.
    pub(crate) fn delivered(&self, signal: SubToken) {
        if self.has_dropped.load(Ordering::SeqCst) {
            let mut dropped = lock(&self.dropped);
            dropped.remove(&signal);
            self.has_dropped
                .store(!dropped.is_empty(), Ordering::SeqCst);
        }
    }

    /// Origen con el que se entrega una notificación: el suyo, salvo que ya haya
    /// recorrido más de lo que admite una propagación.
    pub(crate) fn admit(&self, origin: Origin) -> Origin {
        if origin.depth <= HOP_LIMIT {
            return origin;
        }
        self.cut(origin.wave);
        Origin::fresh()
    }

    /// Anota una evaluación que empieza fuera de una entrega. Va antes de tomar el
    /// turno: así un aviso que lo encuentre ocupado encuentra también la anotación.
    pub(crate) fn evaluation(&self, computed: usize) -> EvaluationGuard<'_> {
        let id = self.next_evaluation.fetch_add(1, Ordering::Relaxed);
        let mut evaluations = lock(&self.evaluations);
        // Con el lock tomado: una barrera posterior la ve anotada, o empieza en una
        // ola que ya no le toca.
        let origin = Origin::current();
        evaluations.push(Evaluation {
            id,
            computed,
            origin,
        });
        drop(evaluations);
        EvaluationGuard {
            barriers: self,
            id,
            _origin: OriginGuard::install(origin),
        }
    }

    /// Un aviso encontró a `computed` evaluándose en otro hilo: quien evalúa responde
    /// también por la ola del aviso. `note` lo deja anotado en el turno, con el
    /// lock tomado para que el final de la evaluación no se cuele en el medio.
    pub(crate) fn note<R>(&self, computed: usize, note: impl FnOnce() -> R) -> R {
        let mut evaluations = lock(&self.evaluations);
        let origin = Origin::current();
        for evaluation in evaluations.iter_mut().filter(|e| e.computed == computed) {
            evaluation.origin = evaluation.origin.oldest(origin);
        }
        note()
    }

    /// Un pánico detuvo un `Computed` y `output` conservará su valor para siempre.
    pub(crate) fn stopped(&self, output: Weak<dyn Any + Send + Sync>) {
        let mut stopped = lock(&self.stopped);
        stopped.retain(|output| output.strong_count() > 0);
        stopped.push(output);
    }
}

/// Evaluación anotada en [`Barriers`]; se borra al soltarse. Mientras tanto, lo que
/// escriba este hilo deriva de ella.
pub(crate) struct EvaluationGuard<'a> {
    barriers: &'a Barriers,
    id: u64,
    _origin: OriginGuard,
}

impl EvaluationGuard<'_> {
    /// Devuelve el turno con `release` y retorna de qué responde la evaluación.
    pub(crate) fn finish<R>(&self, release: impl FnOnce() -> R) -> (R, Origin) {
        let evaluations = lock(&self.barriers.evaluations);
        let own = evaluations.iter().find(|e| e.id == self.id);
        let origin = own.map_or_else(Origin::current, |own| own.origin);
        (release(), origin)
    }
}

impl Drop for EvaluationGuard<'_> {
    fn drop(&mut self) {
        let ended = {
            let mut evaluations = lock(&self.barriers.evaluations);
            let own = evaluations.iter().position(|e| e.id == self.id);
            own.map(|index| evaluations.swap_remove(index).origin.wave)
        };
        if let Some(wave) = ended {
            // El aviso no deriva de lo evaluado: no debe demorar a quien despierta.
            let _origin = OriginGuard::install(Origin::fresh());
            for barrier in self.barriers.waiting_since(wave) {
                if barrier.evaluating.swap(false, Ordering::SeqCst) {
                    barrier.wake();
                }
            }
        }
    }
}

struct BarrierInner {
    /// Última ola que cubre.
    wave: u64,
    cut: AtomicBool,
    /// La última consulta solo esperaba evaluaciones de otros hilos.
    evaluating: AtomicBool,
    /// Escribirla despierta a la app: es una señal más, sin suscriptores.
    pulse: Signal<u64>,
}

impl BarrierInner {
    fn wake(&self) {
        let _ = self.pulse.update(|pulses| *pulses = pulses.wrapping_add(1));
    }
}

/// Marca de todo lo escrito hasta que se creó: ver [`StateRuntime::barrier`].
#[derive(Clone)]
pub struct Barrier(Arc<BarrierInner>);

impl Barrier {
    /// Despierta a la app para que vuelva a consultar la barrera. Seguro desde
    /// cualquier hilo.
    pub fn wake(&self) {
        self.0.wake();
    }
}

impl std::fmt::Debug for Barrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Barrier")
            .field("wave", &self.0.wave)
            .finish()
    }
}

/// Resultado de [`settle_ui`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Settling {
    /// Todo lo anterior a la barrera se propagó: los derivados están al día.
    Settled,
    /// Se agotó el presupuesto de este frame. Hay que volver a llamar en el
    /// siguiente.
    OutOfBudget,
    /// Solo falta que terminen evaluaciones en otros hilos. La app se despierta sola
    /// cuando termina una: no hace falta pedir frames.
    Evaluating,
    /// Una parte superó el límite de saltos (`HOP_LIMIT`): hay un ciclo, o una cadena
    /// más larga de lo admitido, y algún derivado conserva su valor anterior.
    NotConverged,
}

impl StateRuntime {
    /// Marca todo lo escrito hasta ahora, incluido lo que falta propagar. Con
    /// [`settle_ui`] se espera a que los `Computed`, efectos y bindings lo reflejen.
    ///
    /// No cubre lo que otro hilo escriba después, aunque use datos leídos antes.
    #[must_use]
    pub fn barrier(&self) -> Barrier {
        let hub = self.hub();
        let pulse = Signal::new_in(0, Arc::clone(hub));
        // Con la cola tomada: una escritura simultánea queda en ella con la ola que
        // se cierra, o toma la siguiente.
        let wave = {
            let _queue = hub.queue.lock().unwrap_or_else(|e| e.into_inner());
            WAVE.fetch_add(1, Ordering::SeqCst)
        };
        let inner = Arc::new(BarrierInner {
            wave,
            cut: AtomicBool::new(false),
            evaluating: AtomicBool::new(false),
            pulse,
        });
        let mut waiting = lock(&hub.barriers.waiting);
        waiting.retain(|barrier| barrier.strong_count() > 0);
        waiting.push(Arc::downgrade(&inner));
        drop(waiting);
        Barrier(inner)
    }

    /// ¿Quedó atrás, y no va a actualizarse solo, algún derivado que todavía se puede
    /// leer? Una barrera cumplida no lo descarta: no hay nada pendiente que lo delate.
    ///
    /// Un [`Effect`](super::Effect) detenido no cuenta: no guarda ningún valor.
    #[must_use]
    pub fn stale(&self) -> Option<Stale> {
        let (hub, barriers) = (self.hub(), &self.hub().barriers);
        if (lock(&barriers.stopped).iter()).any(|output| output.strong_count() > 0) {
            return Some(Stale::Stopped);
        }
        let dropped: Vec<SubToken> = lock(&barriers.dropped).iter().copied().collect();
        let deliveries = hub.delivery.lock().unwrap_or_else(|e| e.into_inner());
        (dropped.iter())
            .any(|signal| deliveries.contains_key(signal))
            .then_some(Stale::Dropped)
    }
}

/// Por qué un derivado quedó atrás: ver [`StateRuntime::stale`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stale {
    /// Un pánico detuvo el `Computed`: conserva su último valor para siempre.
    Stopped,
    /// Se descartó un aviso por superar el límite de saltos, y la señal no volvió a
    /// cambiar desde entonces.
    Dropped,
}

/// Lo que falta para que se cumpla una barrera.
enum Missing {
    Nothing,
    Deliveries,
    Evaluations,
}

fn missing(hub: &ReactiveHub, barrier: &BarrierInner) -> Missing {
    // Las evaluaciones primero: al terminar, una deja su aviso en la cola y después
    // se borra. En el otro orden se podría no ver ninguna de las dos cosas.
    let evaluating = {
        let evaluations = lock(&hub.barriers.evaluations);
        let pending = evaluations.iter().any(|e| e.origin.wave <= barrier.wave);
        // Con el lock tomado: la que termine después ve que hay que despertar.
        barrier.evaluating.store(pending, Ordering::SeqCst);
        pending
    };
    if hub.has_until(barrier.wave) {
        Missing::Deliveries
    } else if evaluating {
        Missing::Evaluations
    } else {
        Missing::Nothing
    }
}

/// Propaga lo anterior a `barrier` y aplica los bindings, dentro del presupuesto de
/// un drenaje. No bloquea ni espera. En el hilo de UI y fuera de una entrega.
pub fn settle_ui(runtime: &StateRuntime, tree: &mut WidgetTree, barrier: &Barrier) -> Settling {
    let (hub, inner) = (runtime.hub(), &*barrier.0);
    let limit = runtime.drain_budget();
    let started = Instant::now();
    let mut done = 0;
    let mut advanced = false;
    loop {
        match missing(hub, inner) {
            _ if inner.cut.load(Ordering::SeqCst) => return Settling::NotConverged,
            Missing::Nothing => return Settling::Settled,
            Missing::Evaluations => return Settling::Evaluating,
            Missing::Deliveries => {}
        }
        let left = DrainBudget {
            max_invocations: limit.max_invocations.map(|max| max.saturating_sub(done)),
            max_duration: (limit.max_duration).map(|max| max.saturating_sub(started.elapsed())),
        };
        let spent =
            left.max_invocations == Some(0) || left.max_duration.is_some_and(|d| d.is_zero());
        // La primera vuelta siempre avanza, como un drenaje. Las demás cuentan aunque
        // no hayan encontrado suscriptores.
        if spent && advanced {
            return Settling::OutOfBudget;
        }
        advanced = true;
        match hub.drain_until(inner.wave, left) {
            // Otro drenaje en curso: nada que hacer en este frame.
            DrainOutcome::Rejected(_) => return Settling::OutOfBudget,
            DrainOutcome::Delivered { invocations, .. } => done += invocations,
            DrainOutcome::Discarded | DrainOutcome::Empty => {}
        }
        let _ = apply_bindings(runtime, tree);
    }
}

#[cfg(test)]
mod tests;
