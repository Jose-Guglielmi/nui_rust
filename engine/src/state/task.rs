//! Núcleo de tareas ejecutables: identidad, fase y resultado.
//!
//! Un `TaskRecord` es el dueño interno del closure de una tarea y el punto
//! único de linealización de su ciclo de vida. La fase (`Queued`, `Running`,
//! `Finished`) vive en un `AtomicU8`; ningún otro dato decide ejecución o
//! retiro.
//!
//! # Transiciones
//!
//! ```text
//! Queued --try_claim_running--> Running --finish--> Finished
//!    \--try_retire(reason)--------------------------> Finished
//!    \--try_claim_running(deadline vencido)---------> Finished
//! ```
//!
//! * `Queued → Running` solo lo gana el worker con un CAS; es la última
//!   comprobación antes de invocar el closure.
//! * `Queued → Finished` lo gana un retiro (cancelación, deadline, cierre,
//!   `Scope`, `OwnerDropped`). El ganador extrae el closure y lo suelta fuera
//!   de cualquier lock: un job retirado nunca corre.
//! * `Running → Finished` lo produce el retorno físico del closure (o su
//!   panic capturado). Una cancelación de `Running` fija motivo y outcome,
//!   pero **no** adelanta la fase: `is_finished()` sigue siendo `false` hasta
//!   que el closure retorna.
//!
//! # Cierre
//!
//! Cancelar pasa por el dueño del slot y espera su `L_write`: al retornar, el estado
//! ya se publicó. Un cierre no puede esperar, así que lo hace en dos pasos:
//!
//! 1. [`TaskRecord::decide`] fija el resultado sin tomar `L_write`. Es el mismo mutex
//!    en el que la publicación fija el suyo: gana uno solo, y si gana el cierre no se
//!    acepta ningún resultado de la tarea.
//! 2. [`TaskRecord::try_publish`] saca al dueño de `Loading`, ahora o cuando se
//!    libere. Hasta entonces el [`TaskHandle`] no muestra el resultado, igual que en
//!    cualquier otra transición; el token de la tarea sí lo ve.
//!
//! # Deadline
//!
//! El deadline es absoluto (`Instant`) y se calcula en la admisión a partir de
//! [`TaskOptions::deadline`]. Lo vigila el temporizador del pool (`timer.rs`),
//! que vence la tarea por el mismo camino que una cancelación; el worker lo
//! revalida además al reclamarla y al publicar. El reloj se inyecta pasando
//! `now` a `TaskRecord::new` y a `TaskRecord::try_claim_running`, de modo que
//! los tests no usan `sleep`.
//!
//! # `own_epoch`
//!
//! Cada registro guarda la época que abrió al publicar `Loading`, si la abrió.
//! La escribe **solo el dueño del slot** bajo `L_write` (tramo 2); este módulo
//! se limita a almacenarla y exponerla.
//!
//! # Alcance
//!
//! Este módulo no conoce `Resource`, ejecutor, sesiones ni slot. El ejecutor
//! (tramo 2) llama a `run_claimed` después de revalidar que el registro sigue
//! siendo `slot.active`.

// La superficie interna (CAS, retiro, ejecución) la consume el ejecutor del
// tramo 2; hasta entonces solo la ejercitan los tests de este módulo.
#![allow(dead_code)]

use std::any::Any;
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering, fence};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use super::cleanup;
use super::executor::RejectReason;
use super::owned_tasks::Watcher;
use super::signal::OnRelease;
use super::timer::{DeadlineTimer, discard};

const PHASE_QUEUED: u8 = 0;
const PHASE_RUNNING: u8 = 1;
const PHASE_FINISHED: u8 = 2;

/// Contador global de identidades. Arranca en 1 para no reutilizar el cero.
static NEXT_TASK_ID: AtomicU64 = AtomicU64::new(1);

/// Identificador opaco de una tarea.
///
/// Es único dentro del proceso y se genera de forma monótona. No se reutiliza
/// en la práctica: el desbordamiento de `u64` se considera inalcanzable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(u64);

/// Fase observable de una tarea.
///
/// Solo avanza `Queued → Running → Finished`, salvo el atajo
/// `Queued → Finished` cuando la tarea nunca llegará a ejecutarse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskPhase {
    /// Pendiente en la cola del pool o en el slot del `Resource`.
    Queued,
    /// Reclamada por el worker; el closure puede estar ejecutándose.
    ///
    /// Una cancelación lógica puede fijar el `outcome` sin cambiar la fase.
    Running,
    /// Fin físico: el closure retornó o se demostró que nunca correrá.
    Finished,
}

impl TaskPhase {
    const fn as_u8(self) -> u8 {
        match self {
            Self::Queued => PHASE_QUEUED,
            Self::Running => PHASE_RUNNING,
            Self::Finished => PHASE_FINISHED,
        }
    }

    const fn from_u8(value: u8) -> Self {
        match value {
            PHASE_RUNNING => Self::Running,
            PHASE_FINISHED => Self::Finished,
            _ => Self::Queued,
        }
    }
}

/// Motivo de una cancelación lógica.
///
/// La prioridad entre motivos (I-21) es `Shutdown` > `ScopeDismounted` >
/// `OwnerDropped` > `Explicit` > `Superseded`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    /// Reemplazada por otra admisión del mismo `Resource`.
    Superseded,
    /// Cancelación solicitada por el usuario mediante `TaskHandle::cancel`.
    Explicit,
    /// El último propietario de usuario del `Resource` fue soltado.
    OwnerDropped,
    /// El `Scope` que registraba la tarea fue desmontado.
    ScopeDismounted,
    /// La sesión del ejecutor se cerró.
    Shutdown,
}

/// Causa de una interrupción: cancelación lógica o deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupted {
    /// La tarea fue cancelada con un motivo concreto.
    Cancelled(CancelReason),
    /// Venció el deadline de la tarea.
    DeadlineExceeded,
}

/// Información de un panic capturado en el closure de la tarea.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskPanic {
    /// Mensaje del panic, si el payload era `&str` o `String`.
    ///
    /// Es `None` si el estado del `Resource` está marcado con
    /// [`Signal::mark_sensitive`](super::signal::Signal::mark_sensitive): el
    /// texto de un panic puede llevar los datos que se estaban procesando. El
    /// panic hook de Rust es otra vía, que el motor no toca: el predeterminado
    /// ya escribió ese texto en stderr cuando el panic se captura aquí.
    pub message: Option<String>,
}

/// Por qué el último intento de carga de un `Resource` no dejó resultado.
///
/// Son fallos de la ejecución, no de la operación: lo que responde el servidor
/// (credenciales rechazadas, por ejemplo) es un error de negocio y viaja en
/// `ResourceState::Failed(E)`. Cancelar no es un fallo y no aparece aquí; el
/// motivo queda en [`TaskHandle::outcome`].
///
/// Se lee con [`Resource::failure`](super::resource::Resource::failure). No
/// contiene texto, así que no puede llevar datos privados.
///
/// Puede sumar causas: un `match` fuera del motor necesita un caso general.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TaskFailure {
    /// Venció [`TaskOptions::deadline`]. La operación pudo seguir ejecutándose:
    /// lo que haya hecho fuera de la app no se deshace.
    TimedOut,
    /// La tarea entró en panic.
    Panicked,
    /// El ejecutor no admitió la tarea.
    Rejected(RejectReason),
}

/// Resultado lógico de una tarea.
///
/// `Failed` no transporta `E`: el error concreto vive en
/// `ResourceState::Failed(E)`. El panic se reporta aquí, sin añadir bounds
/// sobre `E` (D-B-3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskOutcome {
    /// El closure terminó y su resultado fue aceptado.
    Completed,
    /// El closure terminó con error; el valor de error lo publica el `Resource`.
    Failed,
    /// El closure entró en panic; el `Resource` conserva su último estable.
    Panicked(TaskPanic),
    /// La tarea fue cancelada antes de terminar; el closure puede seguir vivo.
    Cancelled(Interrupted),
    /// El resultado se descartó por una época o un cierre posterior.
    Discarded(Interrupted),
}

/// Informe de una tarea terminada.
///
/// Solo se publica cuando la fase es [`TaskPhase::Finished`] (I-4): una tarea
/// cancelada lógicamente pero todavía `Running` no tiene reporte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskReport {
    /// Identificador de la tarea reportada.
    pub id: TaskId,
    /// Resultado lógico definitivo.
    pub outcome: TaskOutcome,
}

/// Opciones de admisión de una tarea.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskOptions {
    /// Deadline relativo al instante de admisión.
    ///
    /// Incluye la espera en cola y la espera como pendiente (D-B-5). `None`
    /// significa sin deadline.
    ///
    /// Vence solo, sin esperar a que la tarea retorne ni a que haya un worker
    /// libre: el `Resource` sale de `Loading`, vuelve al último estado estable y
    /// [`Resource::failure`](super::resource::Resource::failure) pasa a
    /// [`TaskFailure::TimedOut`]. Una tarea en cola ya no se ejecuta. Una que está
    /// corriendo **no se interrumpe**: ve el vencimiento en su
    /// [`CancelToken`](super::resource::CancelToken), sigue ocupando su worker
    /// hasta que retorna y su resultado se descarta.
    ///
    /// * `Duration::ZERO` vence en la propia admisión: la tarea nunca corre.
    /// * Un plazo que `Instant` no puede representar (`Duration::MAX`) equivale a
    ///   `None`.
    /// * No es tiempo real: el aviso puede retrasarse lo que tarde el sistema en
    ///   despertar un hilo. En los sistemas donde `Instant` se detiene con el
    ///   equipo suspendido, el plazo también.
    pub deadline: Option<Duration>,
}

/// Closure type-erased que ejecuta la tarea y reporta su resultado lógico.
///
/// El ejecutor construye este closure envolviendo la tarea del usuario, el
/// token y la publicación en el `Resource`. `run_claimed` captura el panic y
/// nunca deja el registro en `Running`.
pub(crate) type TaskWork = Box<dyn FnOnce() -> TaskOutcome + Send + 'static>;

/// Lugar de una tarea en la cola del ejecutor. Se devuelve al soltar la última referencia.
pub(crate) trait QueueUnit: Send + Sync {
    /// La tarea se retiró y otro hilo va a destruir lo que capturaba: su lugar ya puede
    /// usarlo otra.
    fn retired(&self);
}

/// El closure de una tarea, con su lugar en la cola.
pub(crate) struct TaskJob {
    // Antes que `work`: el lugar se devuelve al empezar a destruir el closure, no al
    // terminar.
    unit: Option<Arc<dyn QueueUnit>>,
    work: TaskWork,
}

impl TaskJob {
    pub(crate) fn run(self) -> TaskOutcome {
        let Self { unit, work } = self;
        drop(unit);
        work()
    }

    /// [`discard`] del closure de una tarea retirada. No llamar con `L_write` tomado.
    pub(crate) fn discard(self) {
        // Si lo destruye otro hilo, una carga que se pida enseguida no debe rechazarse
        // porque la cola parezca llena.
        if cleanup::on_ui_thread()
            && let Some(unit) = &self.unit
        {
            unit.retired();
        }
        discard(Some(self));
    }
}

/// Estado mutable compartido de motivo y outcome.
#[derive(Default)]
struct OutcomeState {
    reason: Option<CancelReason>,
    outcome: Option<TaskOutcome>,
    /// Sección del dueño en la que se fijó el resultado, si se fijó en una.
    settling: Option<Settling>,
    /// Registros de los que la tarea se retira al fijarse el resultado. Después no hay
    /// ninguno.
    watchers: Vec<Watcher>,
}

/// Dónde está un `Resource`: qué publicó por última vez y si tiene una sección
/// `L_write` en curso (impar) o no (par).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Publication {
    pub(crate) version: u64,
    pub(crate) section: u64,
}

/// Resultado fijado cuando el estado que lo acompaña quizá todavía no se publicó.
///
/// El resultado se fija antes que el estado. Sin esto, quien espera el
/// [`TaskHandle`] y después mira el recurso podría encontrarlo en `Loading`.
#[derive(Clone, Copy)]
struct Settling {
    /// Sección del dueño que lo va a publicar. `None` si se decidió fuera de una y
    /// ninguna lo tomó todavía ([`TaskRecord::decide`]).
    at: Option<Publication>,
    /// Fase en la que estaba la tarea.
    phase: TaskPhase,
}

/// Resultado de intentar reclamar una tarea para ejecución.
///
/// El job se entrega al ganador para que lo ejecute o lo suelte **fuera** de
/// los locks del registro (y, en el tramo 2, fuera de `L_write`).
pub(crate) enum ClaimOutcome {
    /// Ganó `Queued → Running`; el job está listo para ejecutar.
    Running(Option<TaskJob>),
    /// Ganó `Queued → Finished` por deadline; el job no debe ejecutarse.
    DeadlineExceeded(Option<TaskJob>),
    /// No ganó: otro actor es dueño del claim o del retiro.
    NotClaimed,
}

/// Dueño del slot al que pertenece una tarea registrada.
///
/// Lo implementa la capa que mantiene `Slot` + `SlotTarget` bajo `L_write`
/// (B-U2 sobre el `Resource`; en B-U1, un adaptador de tests). `TaskRecord`
/// solo guarda un `Weak` para no crear ciclos: si el dueño ya no vive, la
/// cancelación cae en el camino local.
pub(crate) trait SlotOwner: Send + Sync {
    /// Ejecuta el retiro único (`retire_begin` fuera de `L_write` y
    /// `retire_finish` dentro). Devuelve `true` si la interrupción aplicó.
    fn retire_record(&self, record: &TaskRecord, interrupted: Interrupted) -> bool;

    /// Vence `record` sin esperar a quien tenga `L_write`. `false` si lo tiene
    /// otro hilo: no cambió nada, y ese hilo llamará al aviso al soltarlo.
    fn try_expire_record(&self, record: &TaskRecord, _on_release: &dyn Fn() -> OnRelease) -> bool {
        self.retire_record(record, Interrupted::DeadlineExceeded);
        true
    }

    /// Una tarea de este dueño se decidió con [`TaskRecord::decide`]: la próxima
    /// operación que tome `L_write` tiene que publicarla antes que nada.
    fn note_decided(&self) {}

    /// Publica las tareas decididas del slot, y `record` aunque ya no esté en él, sin
    /// esperar a quien tenga `L_write`. `false` si lo tiene otro hilo, que llamará al
    /// aviso al soltarlo.
    fn try_publish_decided(
        &self,
        record: &TaskRecord,
        _on_release: &dyn Fn() -> OnRelease,
    ) -> bool {
        record.mark_published();
        true
    }

    /// Suelta la referencia con la que [`Self::try_expire_record`] no pudo vencer.
    /// Quien espera a que se libere `L_write` reintenta tantas veces como otros
    /// escriban: solo si es la última puede dejar algo que destruir.
    fn release(self: Arc<Self>) {}

    /// Comprueba **bajo `L_write`** que `record` sigue siendo el `slot.active`
    /// del dueño (gate del worker, §3.3/F-2/I-50). Un job residual que ya no
    /// es la activa no debe ejecutarse.
    fn is_active(&self, record: &TaskRecord) -> bool;

    /// Limpia el slot y promueve la pendiente al retorno FÍSICO del closure
    /// (el registro ya está `Finished`). Es método obligatorio (DB-1): un
    /// dueño que no lo implemente no puede dejar el slot y la pendiente sin
    /// limpiar en silencio. Debe ejecutarse bajo `L_write`.
    fn finish_record(&self, record: &TaskRecord);

    /// `true` si el estado del dueño está marcado como sensible: el texto de un
    /// panic de sus tareas no debe conservarse.
    fn is_sensitive(&self) -> bool;

    /// Última publicación del dueño y sección en curso.
    fn publication(&self) -> Publication {
        Publication::default()
    }
}

/// Enganche que permite encolar una pendiente en el instante de su promoción
/// sin que `task.rs` conozca el ejecutor. Lo instala `executor` al reservar.
pub(crate) type EnqueueHook = Box<dyn Fn(&Arc<TaskRecord>) + Send + Sync + 'static>;

/// Registro interno de una tarea: dueño del closure y de su fase.
///
/// Es no genérico: `TaskHandle` debe poder guardarse de forma heterogénea (por
/// ejemplo, en `Scope::own_task`) y el `E` del `Resource` no forma parte del
/// resultado de la tarea. El cierre se extrae una sola vez con `take_job`.
pub(crate) struct TaskRecord {
    id: TaskId,
    /// Único punto de linealización entre ejecución y retiro.
    phase: AtomicU8,
    /// Closure pendiente. Se extrae una sola vez y se destruye fuera de locks.
    job: Mutex<Option<TaskJob>>,
    /// Motivo y resultado lógico. Puede fijarse antes del fin físico.
    state: Mutex<OutcomeState>,
    /// Deadline absoluto calculado en la admisión.
    deadline: Option<Instant>,
    /// Época que este registro abrió al publicar `Loading`. La escribe solo el
    /// dueño del slot bajo `L_write` (tramo 2).
    own_epoch: Mutex<Option<u64>>,
    /// Dueño del slot, si la tarea pertenece a uno. Débil para no crear ciclos.
    owner: OnceLock<Weak<dyn SlotOwner>>,
    /// Encolado diferido de una pendiente (lo instala el ejecutor).
    enqueue: Mutex<Option<EnqueueHook>>,
    /// Latch `ScopeDismounted` (§9, I-43): una vez marcado, la publicación de
    /// resultados de esta tarea se descarta. Se escribe bajo el `L_write` del
    /// dueño y se lee bajo el mismo lock en la publicación.
    scope_dismounted: AtomicBool,
    /// Temporizador que vigila el deadline, si la tarea tiene uno. Al fijarse el
    /// resultado se le pide que olvide el plazo.
    timer: OnceLock<Arc<DeadlineTimer>>,
    /// (tests) Próximos vencimientos que deben entrar en pánico sin aplicarse.
    #[cfg(test)]
    expiry_panics: std::sync::atomic::AtomicUsize,
}

impl TaskRecord {
    /// Crea el registro con el closure y las opciones de admisión.
    ///
    /// `now` es el instante de admisión: el deadline relativo de `options` se
    /// convierte en absoluto aquí. El llamador debe envolver el registro en un
    /// `Arc` antes de compartirlo con el handle o el ejecutor.
    pub(crate) fn new(work: TaskWork, options: TaskOptions, now: Instant) -> Self {
        Self::with_unit(work, None, options, now)
    }

    /// [`Self::new`], con el lugar que ocupa en la cola del ejecutor.
    pub(crate) fn with_unit(
        work: TaskWork,
        unit: Option<Arc<dyn QueueUnit>>,
        options: TaskOptions,
        now: Instant,
    ) -> Self {
        let job = TaskJob { unit, work };
        Self {
            id: TaskId::next(),
            phase: AtomicU8::new(TaskPhase::Queued.as_u8()),
            job: Mutex::new(Some(job)),
            state: Mutex::new(OutcomeState::default()),
            // Un deadline gigante (`Duration::MAX`) no debe desbordar el
            // `Instant`: sin suma representable se interpreta como «sin
            // deadline efectivo» (C-8).
            deadline: options
                .deadline
                .and_then(|deadline| now.checked_add(deadline)),
            own_epoch: Mutex::new(None),
            owner: OnceLock::new(),
            enqueue: Mutex::new(None),
            scope_dismounted: AtomicBool::new(false),
            timer: OnceLock::new(),
            #[cfg(test)]
            expiry_panics: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// (tests) Hace fallar los próximos `n` intentos de vencer esta tarea.
    #[cfg(test)]
    pub(crate) fn inject_expiry_panics(&self, n: usize) {
        self.expiry_panics.store(n, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn injected_expiry_panic(&self) {
        let pending = self
            .expiry_panics
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        assert!(pending.is_err(), "pánico inyectado al vencer");
    }

    /// Enlaza el temporizador que vigila esta tarea. Lo llama
    /// [`DeadlineTimer::arm`] antes de registrarla.
    pub(crate) fn set_timer(&self, timer: Arc<DeadlineTimer>) {
        let _ = self.timer.set(timer);
    }

    /// El resultado ya se fijó: suelta `state`, el plazo no tiene nada más que vencer y
    /// los scopes dueños no tienen nada más que cancelar. Puede haber un `L_write`
    /// tomado: los candados del temporizador y de los registros son hojas.
    fn settled(&self, mut state: MutexGuard<'_, OutcomeState>) {
        let watchers = std::mem::take(&mut state.watchers);
        drop(state);
        if let (Some(timer), Some(at)) = (self.timer.get(), self.deadline) {
            timer.disarm(at, self.id);
        }
        watchers.into_iter().for_each(Watcher::settled);
    }

    /// Avisa a `watcher` en cuanto la tarea tenga resultado. `false`, sin guardarlo, si
    /// ya lo tiene o si su registro ya la vigila.
    pub(crate) fn watch(&self, watcher: Watcher) -> bool {
        let mut state = self.lock_state();
        if state.outcome.is_some() {
            return false;
        }
        let watchers = &mut state.watchers;
        if watchers.iter().any(|other| other.same_registry(&watcher)) {
            return false;
        }
        if watchers.is_empty() {
            // Casi siempre hay uno solo.
            watchers.reserve_exact(1);
        } else if watchers.len() == watchers.capacity() {
            // Una tarea larga no acumula los scopes que ya no existen.
            watchers.retain(Watcher::is_live);
        }
        watchers.push(watcher);
        true
    }

    #[cfg(test)]
    pub(crate) fn watchers(&self) -> usize {
        self.lock_state().watchers.len()
    }

    /// `true` si la tarea ya tiene resultado, aunque su closure siga corriendo.
    pub(crate) fn is_settled(&self) -> bool {
        self.lock_state().outcome.is_some() || self.is_finished()
    }

    /// `true` si el deadline ya se cumplió en `now`.
    pub(crate) fn is_due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    /// Instala el encolado diferido para la promoción de una pendiente.
    pub(crate) fn set_enqueue_hook(&self, hook: EnqueueHook) {
        *self.enqueue.lock().unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    /// Encola el registro recién promovido usando el enganche del ejecutor.
    /// Devuelve `true` si había enganche.
    pub(crate) fn enqueue_self(self: &Arc<Self>) -> bool {
        let hook = self
            .enqueue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match hook {
            Some(hook) => {
                hook(self);
                true
            }
            None => false,
        }
    }

    /// Fase actual.
    pub(crate) fn phase(&self) -> TaskPhase {
        TaskPhase::from_u8(self.phase.load(Ordering::Acquire))
    }

    /// Identificador del registro.
    pub(crate) fn id(&self) -> TaskId {
        self.id
    }

    /// Enlaza la tarea a su dueño de slot. Solo el primer enlace cuenta.
    pub(crate) fn set_owner(&self, owner: Weak<dyn SlotOwner>) {
        let _ = self.owner.set(owner);
        // Con la de `decide`: si un cierre la decide durante su admisión, o ve al dueño
        // o el dueño la encuentra ya terminada.
        fence(Ordering::SeqCst);
    }

    fn slot_owner(&self) -> Option<Arc<dyn SlotOwner>> {
        self.owner.get().and_then(|owner| owner.upgrade())
    }

    /// Marca el latch `ScopeDismounted`: desde aquí la tarea no empieza a publicar.
    /// Lo que impide que termine una publicación ya empezada es [`Self::decide`].
    pub(crate) fn mark_scope_dismounted(&self) {
        self.scope_dismounted.store(true, Ordering::Release);
    }

    /// `true` si el latch `ScopeDismounted` ya fue marcado.
    pub(crate) fn is_scope_dismounted(&self) -> bool {
        self.scope_dismounted.load(Ordering::Acquire)
    }

    /// `true` si el registro sigue siendo la tarea activa de su dueño de slot
    /// (o si no tiene dueño: tareas sueltas de `submit`). Es el gate del worker
    /// antes del `CAS Queued → Running` (§3.3/F-2/I-50); el dueño lo resuelve
    /// bajo `L_write`.
    pub(crate) fn is_slot_active(&self) -> bool {
        match self.slot_owner() {
            Some(owner) => owner.is_active(self),
            None => true,
        }
    }

    /// Deadline absoluto, si la tarea lo tiene.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// `true` solo en `Finished`.
    pub(crate) fn is_finished(&self) -> bool {
        self.phase() == TaskPhase::Finished
    }

    /// Cancela con un motivo interno (tramo 2 / `Scope`).
    ///
    /// * `Queued`: intenta ganar `CAS Queued → Finished` y libera el closure.
    /// * `Running`: solo fija motivo y outcome si aún no había outcome; no
    ///   cambia la fase ni interrumpe el closure.
    /// * `Finished`: no-op.
    ///
    /// Si retira una tarea `Queued`, suelta el closure en esta llamada: el
    /// llamador no debe mantener `L_write` tomado.
    ///
    /// Si el registro tiene dueño de slot (upgrade del `Weak` todavía válido),
    /// delega en `SlotOwner::retire_record`, que ejecuta `retire_begin` /
    /// `retire_finish` y por tanto limpia slot, restaura `last_stable` y
    /// promueve la pendiente. Sin dueño (tareas sueltas de `submit`) conserva
    /// el camino local.
    ///
    /// En el camino local, la rama `Running` comprueba únicamente
    /// `outcome == None`. La condición adicional «el `Resource` sigue en
    /// `Loading` de la época de la tarea» la aplica la capa de admisión antes
    /// de llegar aquí.
    pub(crate) fn cancel_with(&self, reason: CancelReason) -> bool {
        self.interrupt(Interrupted::Cancelled(reason))
    }

    /// Vence la tarea porque se cumplió su deadline. Es el mismo retiro que
    /// [`Self::cancel_with`], con [`Interrupted::DeadlineExceeded`]: una tarea que
    /// ya tiene resultado no cambia. Espera a quien tenga el `L_write` del recurso.
    pub(crate) fn expire(&self) -> bool {
        #[cfg(test)]
        self.injected_expiry_panic();
        self.interrupt(Interrupted::DeadlineExceeded)
    }

    /// [`Self::expire`] para el hilo de plazos, que no puede esperar a un recurso:
    /// `false` si está trabado por otro hilo. Ver [`SlotOwner::try_expire_record`].
    pub(crate) fn try_expire(&self, on_release: &dyn Fn() -> OnRelease) -> bool {
        #[cfg(test)]
        self.injected_expiry_panic();
        let Some(owner) = self.slot_owner() else {
            self.interrupt(Interrupted::DeadlineExceeded);
            return true;
        };
        let done = owner.try_expire_record(self, on_release);
        // Puede ser la última referencia al `Resource`.
        owner.release();
        done
    }

    /// Retiro único por cancelación o deadline. Lo que se destruye pasa por
    /// [`discard`]: el temporizador no ejecuta destructores de la aplicación.
    fn interrupt(&self, interrupted: Interrupted) -> bool {
        // N-4: nunca se invoca con `L_write` tomado; el dueño del slot lo
        // vuelve a tomar en `retire_record` y se autobloquearía.
        debug_assert!(
            !super::signal::inside_reducer(),
            "cancel_with no debe llamarse con L_write tomado (N-4)"
        );
        if let Some(owner) = self.slot_owner() {
            let applied = owner.retire_record(self, interrupted);
            // Puede ser la última referencia al `Resource`.
            owner.release();
            return applied;
        }
        match self.phase() {
            TaskPhase::Queued => match self.try_retire_with(interrupted) {
                Some(job) => {
                    job.discard();
                    true
                }
                None => self.cancel_running_with(interrupted),
            },
            TaskPhase::Running => self.cancel_running_with(interrupted),
            TaskPhase::Finished => false,
        }
    }

    /// Decide la cancelación de la tarea sin tomar el `L_write` de su dueño. Desde aquí
    /// tiene resultado: no empieza a ejecutarse y nada suyo se publica. Falta publicar
    /// el estado del dueño ([`Self::try_publish`]).
    ///
    /// Es el punto en el que se resuelve la carrera de un cierre con la publicación, el
    /// plazo, otra cancelación o el arranque: `false` si alguno llegó antes. Lo que
    /// capturaba una tarea en cola pasa por [`discard`].
    pub(crate) fn decide(&self, reason: CancelReason) -> bool {
        let mut state = self.lock_state();
        if state.outcome.is_some() {
            return false;
        }
        // Sin resultado solo puede estar en cola o corriendo.
        let queued = self
            .phase
            .compare_exchange(
                PHASE_QUEUED,
                PHASE_FINISHED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok();
        state.reason = Some(reason);
        state.outcome = Some(TaskOutcome::Cancelled(Interrupted::Cancelled(reason)));
        fence(Ordering::SeqCst);
        let owner = self.slot_owner();
        state.settling = owner.is_some().then_some(Settling {
            at: None,
            phase: if queued {
                TaskPhase::Queued
            } else {
                TaskPhase::Running
            },
        });
        self.settled(state);
        if queued && let Some(job) = self.take_job() {
            job.discard();
        }
        if let Some(owner) = owner {
            owner.note_decided();
            // Puede ser la última referencia al `Resource`.
            owner.release();
        }
        true
    }

    /// `true` si se decidió con [`Self::decide`] y su dueño todavía no lo publicó.
    pub(crate) fn is_unpublished(&self) -> bool {
        self.lock_state()
            .settling
            .is_some_and(|settling| settling.at.is_none())
    }

    /// Publica en el dueño lo que decidió [`Self::decide`], sin esperar. `false` si otro
    /// hilo tiene su `L_write`: el aviso correrá cuando lo suelte.
    pub(crate) fn try_publish(&self, on_release: &dyn Fn() -> OnRelease) -> bool {
        if !self.is_unpublished() {
            return true;
        }
        let Some(owner) = self.slot_owner() else {
            // Sin dueño no hay estado que publicar.
            self.mark_published();
            return true;
        };
        let done = owner.try_publish_decided(self, on_release);
        // Puede ser la última referencia al `Resource`.
        owner.release();
        done
    }

    /// [`Self::try_publish`], y si otro hilo tiene el recurso lo completa cuando lo
    /// suelte. No espera. Mientras tanto mantiene vivo al dueño: aunque la aplicación ya
    /// no tenga el `Resource`, puede quedar quien observe su señal.
    pub(crate) fn publish_when_free(self: &Arc<Self>) {
        let owner = self.slot_owner();
        let later = || -> cleanup::Job {
            let (record, owner) = (Arc::clone(self), owner.clone());
            Box::new(move || {
                record.publish_when_free();
                if let Some(owner) = owner {
                    owner.release();
                }
            })
        };
        if !super::signal::inside_reducer() {
            let _ = self.try_publish(&|| {
                let later = later();
                Box::new(move || cleanup::publish(later))
            });
        } else if self.is_unpublished() {
            // Desde un reductor no se puede escribir ninguna señal.
            cleanup::publish(later());
        }
        if let Some(owner) = owner {
            owner.release();
        }
    }

    /// El dueño publica lo decidido en la sección en curso: el resultado se ve cuando
    /// se cierre.
    pub(crate) fn mark_published(&self) {
        let at = self.slot_owner().map(|owner| owner.publication());
        let mut state = self.lock_state();
        if let Some(settling) = &mut state.settling
            && settling.at.is_none()
        {
            match at.filter(|at| at.section % 2 == 1) {
                Some(at) => settling.at = Some(at),
                None => state.settling = None,
            }
        }
    }

    /// Intenta reclamar la tarea para ejecución.
    ///
    /// Comprueba el deadline antes del CAS. Si venció, gana
    /// `Queued → Finished` con `DeadlineExceeded` y entrega el closure al
    /// llamador para que lo suelte sin ejecutarlo. Devuelve
    /// [`ClaimOutcome::Running`] solo si ganó `Queued → Running`.
    pub(crate) fn try_claim_running(&self, now: Instant) -> ClaimOutcome {
        if self.phase.load(Ordering::Acquire) != PHASE_QUEUED {
            return ClaimOutcome::NotClaimed;
        }

        if self.is_due(now) {
            let mut state = self.lock_state();
            if self
                .phase
                .compare_exchange(
                    PHASE_QUEUED,
                    PHASE_FINISHED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                if state.outcome.is_none() {
                    state.outcome = Some(TaskOutcome::Cancelled(Interrupted::DeadlineExceeded));
                }
                self.settled(state);
                return ClaimOutcome::DeadlineExceeded(self.take_job());
            }
            return ClaimOutcome::NotClaimed;
        }

        if self
            .phase
            .compare_exchange(
                PHASE_QUEUED,
                PHASE_RUNNING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            ClaimOutcome::Running(self.take_job())
        } else {
            ClaimOutcome::NotClaimed
        }
    }

    /// Retira una tarea `Queued` con el motivo indicado.
    ///
    /// Solo el ganador del `CAS Queued → Finished` fija el outcome y recibe el
    /// closure para soltarlo fuera de los locks. Devuelve `None` si la fase
    /// observada ya no era `Queued`.
    pub(crate) fn try_retire(&self, reason: CancelReason) -> Option<TaskJob> {
        self.try_retire_with(Interrupted::Cancelled(reason))
    }

    /// Retira una tarea `Queued` con una interrupción genérica (cancelación o
    /// deadline).
    ///
    /// Es la primitiva única del `CAS Queued → Finished`: la usan el retiro
    /// por cancelación y el vencimiento de deadline, tanto de la activa como
    /// de una pendiente no encolada. Solo el ganador fija el outcome y recibe
    /// el closure para soltarlo fuera de los locks.
    pub(crate) fn try_retire_with(&self, interrupted: Interrupted) -> Option<TaskJob> {
        let settling = self.settling(TaskPhase::Queued);
        let mut state = self.lock_state();
        if self
            .phase
            .compare_exchange(
                PHASE_QUEUED,
                PHASE_FINISHED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return None;
        }

        if state.outcome.is_none() {
            if let Interrupted::Cancelled(reason) = interrupted {
                state.reason = Some(reason);
            }
            state.outcome = Some(TaskOutcome::Cancelled(interrupted));
            state.settling = settling;
        }
        self.settled(state);

        self.take_job()
    }

    /// Cierra físicamente una tarea `Running`.
    ///
    /// Si el outcome ya fue fijado por una cancelación, se conserva. Si la
    /// tarea no está `Running` (doble fin o registro ya retirado), es no-op.
    pub(crate) fn finish(&self, outcome: TaskOutcome) {
        let mut state = self.lock_state();
        if self.phase.load(Ordering::Acquire) != PHASE_RUNNING {
            return;
        }
        let settles = state.outcome.is_none();
        if settles {
            state.outcome = Some(outcome);
        }
        self.phase.store(PHASE_FINISHED, Ordering::Release);
        if settles {
            self.settled(state);
        }
    }

    /// Sección del dueño en curso, para fijar en ella un resultado. La llama quien
    /// tiene su `L_write`, así que es la propia.
    fn settling(&self, phase: TaskPhase) -> Option<Settling> {
        let at = self.slot_owner()?.publication();
        (at.section % 2 == 1).then_some(Settling {
            at: Some(at),
            phase,
        })
    }

    /// Fase y resultado como los ve la aplicación: un resultado aparece en el mismo
    /// instante en que el `Resource` publica el estado que lo acompaña.
    fn observe(&self) -> (TaskPhase, Option<TaskOutcome>) {
        let (phase, outcome, settling) = {
            let state = self.lock_state();
            (self.phase(), state.outcome.clone(), state.settling)
        };
        // Ya publicó, o cerró la sección sin nada que publicar. Las dos marcas
        // solo avanzan: un resultado visible no vuelve a ocultarse.
        match settling {
            Some(settling)
                if self.slot_owner().is_some_and(|owner| {
                    settling.at.is_none_or(|at| owner.publication() == at)
                }) =>
            {
                (settling.phase, None)
            }
            _ => (phase, outcome),
        }
    }

    /// Outcome lógico actual, si ya se fijó.
    pub(crate) fn outcome(&self) -> Option<TaskOutcome> {
        self.lock_state().outcome.clone()
    }

    /// Motivo de cancelación registrado, si lo hubo.
    pub(crate) fn cancel_reason(&self) -> Option<CancelReason> {
        self.lock_state().reason
    }

    /// Época que abrió este registro, si abrió alguna.
    pub(crate) fn own_epoch(&self) -> Option<u64> {
        *self
            .own_epoch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Escribe la época del registro. Solo debe llamarlo el dueño del slot
    /// bajo `L_write` (tramo 2).
    pub(crate) fn set_own_epoch(&self, epoch: Option<u64>) {
        *self
            .own_epoch
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = epoch;
    }

    fn lock_state(&self) -> MutexGuard<'_, OutcomeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take_job(&self) -> Option<TaskJob> {
        self.job
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Aplica la rama `Running` de una interrupción genérica: solo fija el
    /// motivo (si es cancelación) y el outcome; no cambia la fase.
    ///
    /// La condición «el `Resource` sigue en `Loading` de la época del
    /// registro» la comprueba la capa de admisión bajo `L_write` antes de
    /// llamar aquí.
    pub(crate) fn cancel_running_with(&self, interrupted: Interrupted) -> bool {
        self.settle_running(TaskOutcome::Cancelled(interrupted))
    }

    /// Fija el resultado de una tarea `Running` que todavía no tiene uno, sin
    /// cambiar la fase. Solo el primero gana.
    ///
    /// El `Resource` la llama en la misma sección `L_write` en que publica o
    /// restaura, de modo que estado y outcome se deciden juntos.
    pub(crate) fn settle_running(&self, outcome: TaskOutcome) -> bool {
        let settling = self.settling(TaskPhase::Running);
        let mut state = self.lock_state();
        if self.phase.load(Ordering::Acquire) != PHASE_RUNNING || state.outcome.is_some() {
            return false;
        }
        if let TaskOutcome::Cancelled(Interrupted::Cancelled(reason)) = outcome {
            state.reason = Some(reason);
        }
        state.outcome = Some(outcome);
        state.settling = settling;
        self.settled(state);
        true
    }

    /// Outcome de un panic de esta tarea, sin su texto si el recurso es sensible.
    ///
    /// Si el dueño ya no existe no se puede consultar la marca: se omite el texto.
    pub(crate) fn panicked(&self, payload: Box<dyn Any + Send>) -> TaskOutcome {
        let private = self.owner.get().is_some_and(|owner| {
            owner
                .upgrade()
                .is_none_or(|resource| resource.is_sensitive())
        });
        let message = panic_message(payload);
        TaskOutcome::Panicked(TaskPanic {
            message: message.filter(|_| !private),
        })
    }
}

impl TaskId {
    fn next() -> Self {
        Self(NEXT_TASK_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// Handle público y clonable de una tarea.
///
/// Es no genérico para poder guardarse de forma heterogénea (por ejemplo, en
/// `Scope::own_task`). Todas las copias comparten el mismo `TaskRecord`.
#[derive(Clone)]
pub struct TaskHandle {
    record: Arc<TaskRecord>,
}

impl TaskHandle {
    /// Construye un handle sobre un registro ya creado.
    pub(crate) fn from_record(record: Arc<TaskRecord>) -> Self {
        Self { record }
    }

    pub(crate) fn record(&self) -> &TaskRecord {
        &self.record
    }

    /// (solo tests del motor) Registro interno, para marcar el latch sin
    /// cancelar y verificar que la publicación se descarta.
    #[cfg(test)]
    pub(crate) fn record_for_test(&self) -> &Arc<TaskRecord> {
        &self.record
    }

    /// Identificador opaco y único de la tarea.
    pub fn id(&self) -> TaskId {
        self.record.id
    }

    /// Fase actual de la tarea.
    pub fn phase(&self) -> TaskPhase {
        self.record.observe().0
    }

    /// `true` si y solo si la fase es [`TaskPhase::Finished`].
    ///
    /// Una cancelación de `Running` fija el outcome pero no adelanta el fin
    /// físico: este método sigue devolviendo `false` hasta que el closure
    /// retorna.
    pub fn is_finished(&self) -> bool {
        self.phase() == TaskPhase::Finished
    }

    /// Cancela la tarea con motivo [`CancelReason::Explicit`].
    ///
    /// Devuelve `true` si la cancelación aplicó: ganó el CAS sobre una tarea
    /// `Queued` o fijó el motivo sobre una `Running` sin outcome. Devuelve
    /// `false` si la tarea ya terminó o ya tenía outcome. En `Running` no
    /// interrumpe el closure: solo fija el outcome, y `is_finished()` sigue
    /// `false` hasta su retorno físico.
    ///
    /// Al retornar, el `Resource` ya salió de `Loading`. Para eso espera, sin
    /// límite, a que termine cualquier escritura de su estado que esté en curso en
    /// otro hilo (`update`, `PartialEq` o `Clone` de `T`). Lo que capturaba una tarea
    /// en cola se destruye aquí mismo, salvo en el hilo de la interfaz con la
    /// aplicación corriendo, donde lo hace otro.
    ///
    /// No esperan a ninguna de las dos cosas
    /// [`SessionHandle::close`](super::executor::SessionHandle::close),
    /// [`Resource::reset`](super::Resource::reset), soltar el último `Resource` ni
    /// desmontar el `Scope` dueño de la tarea.
    pub fn cancel(&self) -> bool {
        self.record.cancel_with(CancelReason::Explicit)
    }

    /// (interno del motor) Cancela la tarea porque se desmontó su `Scope`, sin esperar
    /// a quien esté escribiendo su `Resource`: al volver ya no puede publicar, y el
    /// estado del recurso se actualiza cuando lo suelten.
    ///
    /// Pensado para que el crate `ui` lo use al desmontar un `Scope`. No forma
    /// parte de la API estable. Es idempotente y devuelve `false` sin efectos
    /// si la tarea ya terminó (o si la cancelación no aplicó).
    #[doc(hidden)]
    #[must_use]
    pub fn cancel_scope_dismounted(&self) -> bool {
        // Decidir y publicar un resultado se excluyen: gana uno solo.
        if !self.record.decide(CancelReason::ScopeDismounted) {
            return false;
        }
        self.record.mark_scope_dismounted();
        self.record.publish_when_free();
        true
    }

    /// Outcome lógico actual, si ya se fijó.
    ///
    /// Puede estar fijado mientras la fase sigue `Running` (cancelación
    /// lógica). El reporte completo solo se publica al llegar a `Finished`.
    ///
    /// En una carga de un `Resource`, el resultado y el estado que lo acompaña se
    /// ven a la vez: quien encuentra aquí un resultado ya no encuentra el
    /// `Loading` de esa carga.
    pub fn outcome(&self) -> Option<TaskOutcome> {
        self.record.observe().1
    }

    /// Reporte completo de la tarea; `None` hasta el fin físico.
    ///
    /// Coincide con I-4: `is_finished()` es `true` si y solo si
    /// `phase() == Finished`, y el reporte solo aparece en ese estado.
    pub fn report(&self) -> Option<TaskReport> {
        let (phase, outcome) = self.record.observe();
        let outcome = outcome.filter(|_| phase == TaskPhase::Finished)?;
        Some(TaskReport {
            id: self.record.id(),
            outcome,
        })
    }
}

impl fmt::Debug for TaskHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TaskHandle")
            .field("id", &self.id())
            .field("phase", &self.phase())
            .finish()
    }
}

/// Guard RAII que cierra el registro aunque el worker sufra un unwind entre el
/// claim y la asignación explícita del outcome.
struct FinishGuard<'a> {
    record: &'a TaskRecord,
    outcome: Option<TaskOutcome>,
}

impl Drop for FinishGuard<'_> {
    fn drop(&mut self) {
        self.record
            .finish(self.outcome.take().unwrap_or(TaskOutcome::Failed));
    }
}

/// Ejecuta una tarea reclamada por el worker.
///
/// Invoca el closure **solo** después de ganar `CAS Queued → Running`. Si otro
/// actor ganó el claim o el retiro, no toca el closure. Si vence el deadline,
/// suelta el closure sin ejecutarlo. Cualquier panic del closure se captura y se
/// reporta como [`TaskOutcome::Panicked`]; en todos los caminos en que el claim
/// gana se llega a `Finished` mediante `FinishGuard`.
///
/// Devuelve `true` si esta llamada ganó el claim y ejecutó el closure.
pub(crate) fn run_claimed(record: &TaskRecord, now: Instant) -> bool {
    if record.is_due(now) {
        // Venció en la cola y el temporizador todavía no llegó: se retira por el
        // mismo camino, que restaura el recurso y promueve a la pendiente.
        let _ = record.expire();
        return false;
    }
    let job = match record.try_claim_running(now) {
        ClaimOutcome::Running(job) => job,
        ClaimOutcome::DeadlineExceeded(job) => {
            // El ganador del deadline suelta el closure fuera de los locks del
            // registro y sin ejecutarlo. Este CAS `Queued → Finished` es el
            // ganador: ejecuta la limpieza de slot/estado/promoción (§3.3).
            drop(job);
            record.notify_slot_finished();
            return false;
        }
        ClaimOutcome::NotClaimed => return false,
    };

    let Some(job) = job else {
        // Un registro reclamado siempre tiene su job; si no, se cierra sin
        // dejarlo en `Running`.
        record.finish(TaskOutcome::Failed);
        record.notify_slot_finished();
        return true;
    };

    run_claimed_job(record, job)
}

/// Ejecuta un job que ya ganó `Queued → Running`.
///
/// El tramo 2 llama a esta función **después** de soltar `L_write` (por
/// ejemplo, tras obtener [`ClaimOutcome::Running`] en la sección del gate). El
/// guard RAII garantiza que el registro llega a `Finished` incluso con panic
/// del closure.
pub(crate) fn run_claimed_job(record: &TaskRecord, job: TaskJob) -> bool {
    let mut finish = FinishGuard {
        record,
        outcome: None,
    };
    let outcome = match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
        Ok(outcome) => outcome,
        Err(payload) => record.panicked(payload),
    };
    finish.outcome = Some(outcome);
    drop(finish);
    // Retorno físico: el registro ya está `Finished`; el dueño del slot limpia
    // y promueve (B-U2).
    record.notify_slot_finished();
    true
}

impl TaskRecord {
    /// Avisa al dueño del slot del retorno físico (idempotente y sin dueño =
    /// no-op).
    fn notify_slot_finished(&self) {
        if let Some(owner) = self.slot_owner() {
            owner.finish_record(self);
        }
    }
}

fn panic_message(payload: Box<dyn Any + Send>) -> Option<String> {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;

    /// Techo de todas las esperas. Solo evita que un fallo cuelgue el binario.
    const TIMEOUT: Duration = Duration::from_secs(5);

    /// Libera un worker bloqueado aunque el test falle antes de abrirlo.
    struct ReleaseGate {
        sender: Option<mpsc::Sender<()>>,
    }

    impl ReleaseGate {
        fn new(sender: mpsc::Sender<()>) -> Self {
            Self {
                sender: Some(sender),
            }
        }

        fn open(&mut self) {
            if let Some(sender) = self.sender.take() {
                let _ = sender.send(());
            }
        }
    }

    impl Drop for ReleaseGate {
        fn drop(&mut self) {
            self.open();
        }
    }

    /// Contador de liberación de las capturas del closure.
    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn handle(record: &Arc<TaskRecord>) -> TaskHandle {
        TaskHandle::from_record(Arc::clone(record))
    }

    /// b15 — cancelar una tarea `Queued` gana el CAS, no ejecuta el closure y
    /// libera sus capturas.
    #[test]
    fn b15_cancel_queued_never_runs() {
        let executed = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let executed_job = Arc::clone(&executed);
        let drop_counter = DropCounter(Arc::clone(&dropped));
        let job: TaskWork = Box::new(move || {
            let _keep = drop_counter;
            executed_job.fetch_add(1, Ordering::SeqCst);
            TaskOutcome::Completed
        });

        let record = Arc::new(TaskRecord::new(job, TaskOptions::default(), Instant::now()));
        let handle = handle(&record);

        assert_eq!(handle.phase(), TaskPhase::Queued);
        assert!(!handle.is_finished());
        assert_eq!(handle.outcome(), None);

        assert!(handle.cancel(), "cancelar Queued gana el CAS");
        assert_eq!(handle.phase(), TaskPhase::Finished);
        assert!(handle.is_finished());
        assert_eq!(
            handle.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Explicit
            )))
        );
        assert_eq!(record.cancel_reason(), Some(CancelReason::Explicit));
        assert_eq!(executed.load(Ordering::SeqCst), 0, "el closure no corre");
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            1,
            "las capturas se liberan al retirar"
        );
        assert!(!handle.cancel(), "cancelar de nuevo es no-op");
        assert!(
            !run_claimed(&record, Instant::now()),
            "un job retirado no se reclama"
        );
        assert_eq!(executed.load(Ordering::SeqCst), 0);
    }

    /// b9 — la fase ya es `Running` cuando el closure empieza a ejecutarse.
    #[test]
    fn b9_running_cas_immediately_before_closure() {
        let observed = Arc::new(AtomicBool::new(false));
        let observed_job = Arc::clone(&observed);
        let record = Arc::new_cyclic(|weak: &std::sync::Weak<TaskRecord>| {
            let weak = weak.clone();
            TaskRecord::new(
                Box::new(move || {
                    if let Some(record) = weak.upgrade() {
                        observed_job.store(record.phase() == TaskPhase::Running, Ordering::SeqCst);
                    }
                    TaskOutcome::Completed
                }),
                TaskOptions::default(),
                Instant::now(),
            )
        });
        let handle = handle(&record);

        assert_eq!(handle.phase(), TaskPhase::Queued);
        assert!(run_claimed(&record, Instant::now()));
        assert!(
            observed.load(Ordering::SeqCst),
            "el CAS Queued→Running precede al closure"
        );
        assert_eq!(handle.phase(), TaskPhase::Finished);
        assert_eq!(handle.outcome(), Some(TaskOutcome::Completed));
    }

    /// b10 — cancelar `Running` fija el motivo, mantiene `is_finished` en
    /// `false` y solo pasa a `true` tras el retorno físico.
    #[test]
    fn b10_is_finished_is_physical() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut release = ReleaseGate::new(release_tx);
        let job: TaskWork = Box::new(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(TIMEOUT);
            TaskOutcome::Completed
        });

        let record = Arc::new(TaskRecord::new(job, TaskOptions::default(), Instant::now()));
        let handle = handle(&record);

        let (done_tx, done_rx) = mpsc::channel();
        let worker_record = Arc::clone(&record);
        let worker = thread::spawn(move || {
            let claimed = run_claimed(&worker_record, Instant::now());
            let _ = done_tx.send(());
            claimed
        });

        started_rx.recv_timeout(TIMEOUT).expect("el closure corre");
        assert_eq!(handle.phase(), TaskPhase::Running);
        assert!(!handle.is_finished());

        assert!(handle.cancel(), "cancelar Running fija el outcome");
        assert_eq!(record.cancel_reason(), Some(CancelReason::Explicit));
        assert_eq!(
            handle.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Explicit
            )))
        );
        assert_eq!(
            handle.phase(),
            TaskPhase::Running,
            "la cancelación lógica no adelanta la fase"
        );
        assert!(
            !handle.is_finished(),
            "sigue Running hasta que el closure retorna"
        );
        assert!(!handle.cancel(), "una segunda cancelación no aplica");

        release.open();
        done_rx.recv_timeout(TIMEOUT).expect("el worker retorna");
        assert!(worker.join().expect("join del worker"));
        assert!(handle.is_finished());
        assert_eq!(handle.phase(), TaskPhase::Finished);
        assert_eq!(
            handle.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Explicit
            ))),
            "el fin físico no pisa el outcome de cancelación"
        );
    }

    /// Carrera cancel vs claim, orden forzado: el claim gana primero y el
    /// closure queda bloqueado mientras llega el cancel.
    #[test]
    fn b9_cancel_vs_claim_claim_first() {
        let executed = Arc::new(AtomicUsize::new(0));
        let executed_job = Arc::clone(&executed);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut release = ReleaseGate::new(release_tx);
        let job: TaskWork = Box::new(move || {
            executed_job.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(TIMEOUT);
            TaskOutcome::Completed
        });

        let record = Arc::new(TaskRecord::new(job, TaskOptions::default(), Instant::now()));
        let handle = handle(&record);

        let (run_tx, run_rx) = mpsc::channel();
        let mut run_gate = ReleaseGate::new(run_tx);
        let (cancel_result_tx, cancel_result_rx) = mpsc::channel();
        let cancel_handle = handle.clone();
        let cancel_thread = thread::spawn(move || {
            let _ = run_rx.recv_timeout(TIMEOUT);
            let cancelled = cancel_handle.cancel();
            let _ = cancel_result_tx.send(cancelled);
            cancelled
        });

        let claim_record = Arc::clone(&record);
        let claim_thread = thread::spawn(move || run_claimed(&claim_record, Instant::now()));

        started_rx
            .recv_timeout(TIMEOUT)
            .expect("el claim gana y el closure corre");
        assert_eq!(handle.phase(), TaskPhase::Running);

        run_gate.open();
        assert!(
            cancel_result_rx
                .recv_timeout(TIMEOUT)
                .expect("el cancel responde"),
            "la cancelación de Running aplica"
        );
        assert_eq!(record.cancel_reason(), Some(CancelReason::Explicit));
        assert!(!handle.is_finished());

        release.open();
        assert!(claim_thread.join().expect("join del claim"));
        assert!(cancel_thread.join().expect("join del cancel"));
        assert!(handle.is_finished());
        assert_eq!(executed.load(Ordering::SeqCst), 1, "el closure terminó");
    }

    /// Carrera cancel vs claim, orden forzado: el cancel gana primero y el
    /// claim posterior no ejecuta el closure.
    #[test]
    fn b15_cancel_vs_claim_cancel_first() {
        let executed = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let executed_job = Arc::clone(&executed);
        let drop_counter = DropCounter(Arc::clone(&dropped));
        let job: TaskWork = Box::new(move || {
            let _keep = drop_counter;
            executed_job.fetch_add(1, Ordering::SeqCst);
            TaskOutcome::Completed
        });

        let record = Arc::new(TaskRecord::new(job, TaskOptions::default(), Instant::now()));
        let handle = handle(&record);

        let (run_tx, run_rx) = mpsc::channel();
        let mut run_gate = ReleaseGate::new(run_tx);
        let claim_record = Arc::clone(&record);
        let claim_thread = thread::spawn(move || {
            let _ = run_rx.recv_timeout(TIMEOUT);
            run_claimed(&claim_record, Instant::now())
        });

        assert!(handle.cancel(), "el cancel gana antes del claim");
        assert_eq!(handle.phase(), TaskPhase::Finished);
        assert_eq!(executed.load(Ordering::SeqCst), 0);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);

        run_gate.open();
        assert!(
            !claim_thread.join().expect("join del claim"),
            "el claim pierde el CAS"
        );
        assert_eq!(executed.load(Ordering::SeqCst), 0);
        assert!(handle.is_finished());
        assert_eq!(
            handle.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Explicit
            )))
        );
    }

    /// Deadline vencido antes del claim: no ejecuta y libera el closure.
    #[test]
    fn deadline_expired_before_claim_never_runs() {
        let executed = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let executed_job = Arc::clone(&executed);
        let drop_counter = DropCounter(Arc::clone(&dropped));
        let job: TaskWork = Box::new(move || {
            let _keep = drop_counter;
            executed_job.fetch_add(1, Ordering::SeqCst);
            TaskOutcome::Completed
        });

        let now = Instant::now();
        let options = TaskOptions {
            deadline: Some(Duration::from_millis(250)),
        };
        let record = Arc::new(TaskRecord::new(job, options, now));
        let handle = handle(&record);

        assert_eq!(handle.phase(), TaskPhase::Queued);
        let after_deadline = now + Duration::from_millis(250);
        assert_eq!(record.deadline(), Some(after_deadline));
        match record.try_claim_running(after_deadline) {
            ClaimOutcome::DeadlineExceeded(job) => drop(job),
            ClaimOutcome::Running(_) => panic!("el deadline vencido no debe reclamar"),
            ClaimOutcome::NotClaimed => panic!("el deadline debe ganar el CAS"),
        }
        assert_eq!(handle.phase(), TaskPhase::Finished);
        assert!(handle.is_finished());
        assert_eq!(
            handle.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::DeadlineExceeded))
        );
        assert_eq!(record.cancel_reason(), None);
        assert_eq!(executed.load(Ordering::SeqCst), 0, "el closure no corre");
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "el closure se libera");
        assert!(!run_claimed(&record, after_deadline));
    }

    /// Un panic del closure se captura, se reporta y el registro termina.
    #[test]
    fn panic_is_reported_and_finishes() {
        let job: TaskWork = Box::new(|| -> TaskOutcome { panic!("boom") });
        let record = Arc::new(TaskRecord::new(job, TaskOptions::default(), Instant::now()));
        let handle = handle(&record);

        assert!(run_claimed(&record, Instant::now()));
        assert_eq!(handle.phase(), TaskPhase::Finished);
        assert!(handle.is_finished());
        match handle.outcome() {
            Some(TaskOutcome::Panicked(TaskPanic { message })) => {
                assert!(
                    message
                        .as_deref()
                        .is_some_and(|message| message.contains("boom")),
                    "mensaje de panic conservado: {message:?}"
                );
            }
            other => panic!("outcome inesperado: {other:?}"),
        }
    }

    /// Los identificadores no se repiten y los clones comparten el mismo id.
    #[test]
    #[allow(clippy::redundant_clone)] // el test verifica justamente el clon
    fn task_ids_are_unique_per_process() {
        let mut ids = HashSet::new();
        for _ in 0..64 {
            let record = Arc::new(TaskRecord::new(
                Box::new(|| TaskOutcome::Completed),
                TaskOptions::default(),
                Instant::now(),
            ));
            let handle = handle(&record);
            let clone = handle.clone();
            assert_eq!(clone.id(), handle.id(), "el clon comparte id");
            assert_eq!(clone.phase(), handle.phase(), "el clon comparte fase");
            let id = handle.id();
            assert!(ids.insert(id), "id duplicado: {id:?}");
        }
    }

    /// C-5 — el reporte solo aparece al terminar físicamente y transporta id y
    /// outcome.
    #[test]
    fn b10_report_only_after_physical_finish() {
        let record = Arc::new(TaskRecord::new(
            Box::new(|| TaskOutcome::Completed),
            TaskOptions::default(),
            Instant::now(),
        ));
        let handle = handle(&record);

        assert!(handle.report().is_none(), "Queued no tiene reporte");
        assert!(handle.cancel(), "cancelar Queued gana el CAS");
        assert!(handle.is_finished());
        let report = handle.report().expect("Finished publica reporte");
        assert_eq!(report.id, handle.id());
        assert_eq!(
            report.outcome,
            TaskOutcome::Cancelled(Interrupted::Cancelled(CancelReason::Explicit))
        );
    }

    /// C-8 — un deadline que desbordaría el `Instant` no hace panic y se
    /// interpreta como sin deadline efectivo.
    #[test]
    fn huge_deadline_does_not_panic_or_overflow() {
        let record = Arc::new(TaskRecord::new(
            Box::new(|| TaskOutcome::Completed),
            TaskOptions {
                deadline: Some(Duration::MAX),
            },
            Instant::now(),
        ));
        assert_eq!(
            record.deadline(),
            None,
            "sin suma representable no hay deadline"
        );

        // Un deadline representable conserva su valor absoluto.
        let now = Instant::now();
        let record = Arc::new(TaskRecord::new(
            Box::new(|| TaskOutcome::Completed),
            TaskOptions {
                deadline: Some(Duration::from_millis(10)),
            },
            now,
        ));
        assert_eq!(record.deadline(), Some(now + Duration::from_millis(10)));
    }

    /// `own_epoch` conserva la distinción `None`/`Some` para la restauración
    /// por época del tramo 2.
    #[test]
    fn own_epoch_roundtrips_as_option() {
        let record = Arc::new(TaskRecord::new(
            Box::new(|| TaskOutcome::Completed),
            TaskOptions::default(),
            Instant::now(),
        ));
        assert_eq!(record.own_epoch(), None);
        record.set_own_epoch(Some(7));
        assert_eq!(record.own_epoch(), Some(7));
        record.set_own_epoch(None);
        assert_eq!(record.own_epoch(), None);
    }
}
