//! Slot del `Resource` y retiro único de tareas (R03-B, tramo 3 / B-U1).
//!
//! Este módulo implementa la mecánica genérica del slot sin conocer
//! `Resource`: [`SlotTarget`] abstrae el estado que B-U2 mantendrá bajo
//! `L_write` (época monótona, `Loading(epoch)`, restauración de `last_stable` y
//! apertura de una época nueva).
//!
//! # Reglas
//!
//! - [`Slot`] guarda como máximo una activa y una pendiente, ambas
//!   `Arc<TaskRecord>`. La pendiente **no se encola** hasta su promoción
//!   (F-2/I-50); este módulo solo la instala y devuelve el registro que el
//!   llamador debe encolar tras soltar `L_write`.
//! - Todo cambio del slot y de la época ocurre bajo `L_write`. Las funciones
//!   que reciben `&mut Slot` y `&mut SlotTarget` asumen ese lock tomado.
//!   `retire_begin` admite además hacer el CAS antes de tomarlo (§3.2).
//! - La restauración de `last_stable` se decide **solo** por propiedad de
//!   época: `own_epoch == Loading actual` (§3.2/G-1).
//! - Los closures extraídos se devuelven al llamador en `discarded` para que
//!   los suelte fuera de cualquier lock.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Instant;

use super::task::{
    CancelReason, Interrupted, TaskFailure, TaskJob, TaskOutcome, TaskPhase, TaskRecord,
};

/// Slot de ejecución. Se muta únicamente bajo `L_write`.
#[derive(Default)]
pub(crate) struct Slot {
    active: Option<Arc<TaskRecord>>,
    pending: Option<Arc<TaskRecord>>,
    /// Época vigente al instalar la pendiente: si avanzó, hubo otro vuelo
    /// después y el fallo de la pendiente ya no es el del último intento.
    pending_epoch: u64,
}

impl Slot {
    /// Crea un slot libre.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Tarea activa del ejecutor (física o en la cola del pool).
    pub(crate) fn active(&self) -> Option<&Arc<TaskRecord>> {
        self.active.as_ref()
    }

    /// Tarea pendiente, si la hay. Nunca se encola hasta la promoción.
    pub(crate) fn pending(&self) -> Option<&Arc<TaskRecord>> {
        self.pending.as_ref()
    }

    /// `true` si hay una activa ocupando el slot (`SlotPhase::Exec`).
    pub(crate) fn is_exec(&self) -> bool {
        self.active.is_some()
    }

    /// Deadline más próximo entre activa y pendiente, para el temporizador del
    /// pool.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        [self.active.as_ref(), self.pending.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|record| record.deadline())
            .min()
    }
}

/// Estado del `Resource` que B-U2 mantiene bajo `L_write`.
///
/// Todas las consultas y mutaciones se hacen con `L_write` tomado. El target
/// garantiza que `restore_last_stable` deja el estado estable (nunca
/// `Loading`, B2) y que `open_loading_epoch` incrementa la época exactamente
/// una vez.
pub(crate) trait SlotTarget {
    /// Época actual, estrictamente monótona.
    fn epoch(&self) -> u64;

    /// Época del `Loading` actual, si el estado está `Loading`.
    fn loading_epoch(&self) -> Option<u64>;

    /// Restaura el último estado estable. Solo se llama si el `Loading`
    /// actual pertenece a la época del registro retirado.
    fn restore_last_stable(&mut self);

    /// Incrementa la época y publica `Loading` en una sola sección; devuelve
    /// la época abierta.
    fn open_loading_epoch(&mut self) -> u64;
}

/// Dónde quedó instalada una admisión.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotPlacement {
    /// Activa: el llamador debe encolarla después de soltar `L_write`.
    Active,
    /// Pendiente: **no** se encola hasta la promoción.
    Pending,
}

/// Resultado de [`admit_with_slot`].
pub(crate) struct SlotAdmission {
    /// Registro admitido. En un rechazo se devuelve para que el llamador
    /// compense su reserva sin cambio visible.
    pub(crate) record: Arc<TaskRecord>,
    /// `None` si la tarea ya no estaba `Queued` y la admisión se rechaza.
    pub(crate) placement: Option<SlotPlacement>,
    /// `true` solo si esta llamada ganó el CAS de la pendiente anterior.
    ///
    /// Si el CAS pierde (G-7), queda `false`: la admisión no reclama el retiro
    /// ajeno ni libera su reserva, aunque instale la nueva pendiente.
    pub(crate) replaced_pending: bool,
    /// Closures retirados que el llamador debe soltar fuera de locks.
    pub(crate) discarded: Vec<TaskJob>,
    /// `true` si el target cambió de estado o de época.
    pub(crate) state_changed: bool,
}

impl SlotAdmission {
    /// `true` si no se instaló la tarea y el llamador debe compensar.
    pub(crate) fn is_rejected(&self) -> bool {
        self.placement.is_none()
    }
}

/// Resultado de [`finish_active`].
#[derive(Default)]
pub(crate) struct SlotCompletion {
    /// Pendiente promovida que el llamador debe encolar fuera de `L_write`.
    pub(crate) promoted: Option<Arc<TaskRecord>>,
    /// Closures descartados (por ejemplo, una pendiente vencida).
    pub(crate) discarded: Vec<TaskJob>,
    /// `true` si se abrió época/`Loading` o se restauró `last_stable`.
    pub(crate) state_changed: bool,
    /// Fallo que explica por qué el recurso quedó estable y sin resultado.
    pub(crate) failure: Option<TaskFailure>,
}

/// Resultado de [`retire`] / [`retire_finish`].
#[derive(Default)]
pub(crate) struct RetireResult {
    /// `true` si esta llamada ganó `CAS Queued → Finished`.
    pub(crate) cas_won: bool,
    /// `true` si aplicó una cancelación lógica (CAS o rama `Running`).
    pub(crate) applied: bool,
    /// Pendiente promovida en la misma sección, a encolar fuera de `L_write`.
    pub(crate) promoted: Option<Arc<TaskRecord>>,
    /// Closures retirados que se sueltan fuera de locks.
    pub(crate) discarded: Vec<TaskJob>,
    /// `true` si se restauró `last_stable` o se abrió época/`Loading`.
    pub(crate) state_changed: bool,
    /// Fallo que explica por qué el recurso quedó estable y sin resultado.
    pub(crate) failure: Option<TaskFailure>,
}

/// Estado intermedio del retiro, producido **antes** de tomar `L_write`.
pub(crate) enum RetireStart {
    /// Ya estaba `Finished`: no-op.
    Noop,
    /// Estaba `Running`: la rama §3.1 se decide bajo `L_write`.
    Running,
    /// Ganó el CAS; el job se suelta fuera de locks.
    CasWon(TaskJob),
}

/// Admisión bajo `L_write` (paso (b), §7.2).
///
/// El llamador ya reservó la unidad de cola y registró el `TaskRecord`; aquí
/// solo se decide slot, época y `Loading`. Si el resultado es
/// [`SlotPlacement::Active`], la tarea debe encolarse **después** de soltar
/// `L_write`; una [`SlotPlacement::Pending`] nunca se encola.
pub(crate) fn admit_with_slot<T: SlotTarget + ?Sized>(
    slot: &mut Slot,
    target: &mut T,
    record: Arc<TaskRecord>,
) -> SlotAdmission {
    if record.phase() != TaskPhase::Queued {
        return SlotAdmission {
            record,
            placement: None,
            replaced_pending: false,
            discarded: Vec::new(),
            state_changed: false,
        };
    }

    let mut discarded = Vec::new();
    let mut state_changed = false;
    let mut replaced_pending = false;

    if let Some(active) = slot.active.as_ref().cloned() {
        if let Some(previous) = slot.pending.take() {
            let previous_epoch = previous.own_epoch();
            if let Some(job) =
                previous.try_retire_with(Interrupted::Cancelled(CancelReason::Superseded))
            {
                replaced_pending = true;
                discarded.push(job);
                if restore_by_epoch(target, &previous) {
                    state_changed = true;
                }
            } else if cancel_running_by_epoch(
                target,
                &previous,
                Interrupted::Cancelled(CancelReason::Superseded),
            ) {
                state_changed = true;
            }

            install_pending(
                slot,
                target,
                &active,
                &record,
                previous_epoch,
                &mut state_changed,
            );
            return SlotAdmission {
                record,
                placement: Some(SlotPlacement::Pending),
                replaced_pending,
                discarded,
                state_changed,
            };
        }

        if active_is_current(&active) {
            // La activa vigente ya tiene su `Loading`; la nueva espera sin
            // época propia.
            slot.pending = Some(Arc::clone(&record));
            slot.pending_epoch = target.epoch();
        } else {
            install_pending(slot, target, &active, &record, None, &mut state_changed);
        }

        return SlotAdmission {
            record,
            placement: Some(SlotPlacement::Pending),
            replaced_pending: false,
            discarded,
            state_changed,
        };
    }

    // Sin activa: cualquier pendiente residual es defensivo. Se retira antes
    // de instalar la nueva activa, sin dejar `Free + pendiente`.
    if let Some(previous) = slot.pending.take() {
        if let Some(job) =
            previous.try_retire_with(Interrupted::Cancelled(CancelReason::Superseded))
        {
            discarded.push(job);
            let _ = restore_by_epoch(target, &previous);
        } else {
            let _ = cancel_running_by_epoch(
                target,
                &previous,
                Interrupted::Cancelled(CancelReason::Superseded),
            );
        }
    }

    let epoch = target.open_loading_epoch();
    record.set_own_epoch(Some(epoch));
    slot.active = Some(Arc::clone(&record));
    SlotAdmission {
        record,
        placement: Some(SlotPlacement::Active),
        replaced_pending: false,
        discarded,
        state_changed: true,
    }
}

/// Inicia el retiro único de una tarea: CAS y bifurcación por fase observada.
///
/// Puede llamarse dentro o fuera de `L_write`; [`retire_finish`] necesita el lock.
/// El `Resource` llama a las dos en la misma sección. Si el CAS gana, el job viaja en
/// [`RetireStart::CasWon`] para soltarse fuera de locks.
pub(crate) fn retire_begin(record: &TaskRecord, interrupted: Interrupted) -> RetireStart {
    match record.phase() {
        TaskPhase::Finished => RetireStart::Noop,
        TaskPhase::Running => RetireStart::Running,
        TaskPhase::Queued => match record.try_retire_with(interrupted) {
            Some(job) => RetireStart::CasWon(job),
            None => match record.phase() {
                TaskPhase::Running => RetireStart::Running,
                TaskPhase::Queued | TaskPhase::Finished => RetireStart::Noop,
            },
        },
    }
}

/// Cierra el retiro bajo `L_write` (pasos 4 y 5 de §3.2).
///
/// Restaura por propiedad de época, limpia el slot y promueve la pendiente si
/// la retirada era la activa. Devuelve la promoción y los closures para
/// soltar/encolar fuera del lock.
pub(crate) fn retire_finish<T: SlotTarget + ?Sized>(
    slot: &mut Slot,
    target: &mut T,
    record: &TaskRecord,
    start: RetireStart,
    interrupted: Interrupted,
    now: Instant,
) -> RetireResult {
    let mut result = RetireResult::default();
    match start {
        RetireStart::Noop => {}
        RetireStart::Running => {
            if cancel_running_by_epoch(target, record, interrupted) {
                result.applied = true;
                result.state_changed = true;
                result.failure = failure_of(interrupted);
            }
        }
        RetireStart::CasWon(job) => {
            result.cas_won = true;
            result.applied = true;
            result.discarded.push(job);
            // El fallo es del recurso si sacó de `Loading` la época de este
            // registro.
            let mut failed = restore_by_epoch(target, record);
            result.state_changed = failed;

            let is_active = slot
                .active
                .as_ref()
                .is_some_and(|active| std::ptr::eq(active.as_ref(), record));
            let is_pending = slot
                .pending
                .as_ref()
                .is_some_and(|pending| std::ptr::eq(pending.as_ref(), record));

            if is_active {
                slot.active = None;
                let work = promote_pending(slot, target, now);
                result.promoted = work.promoted;
                result.discarded.extend(work.discarded);
                result.state_changed |= work.state_changed;
                result.failure = work.failure;
                failed &= result.promoted.is_none();
            } else if is_pending {
                slot.pending = None;
                // Esperaba detrás de una activa ya cancelada, sin `Loading`
                // propio: también es el último intento, salvo que otro vuelo se
                // haya abierto después.
                failed |= target.loading_epoch().is_none() && target.epoch() == slot.pending_epoch;
            }
            // Si ya no está en el slot, no se tocan sus estructuras; la
            // restauración por época ya se aplicó arriba.
            if failed && result.failure.is_none() {
                result.failure = failure_of(interrupted);
            }
        }
    }
    result
}

/// Retiro completo en una sola llamada, con `L_write` tomado. Es el camino del
/// `Resource`.
pub(crate) fn retire<T: SlotTarget + ?Sized>(
    slot: &mut Slot,
    target: &mut T,
    record: &TaskRecord,
    interrupted: Interrupted,
    now: Instant,
) -> RetireResult {
    let start = retire_begin(record, interrupted);
    retire_finish(slot, target, record, start, interrupted, now)
}

/// Promoción al retorno físico de la activa (paso único de §3.3/§7.2).
///
/// Solo promueve si la pendiente sigue `Queued`; si venció, la retira con el
/// mismo CAS. Escribe la época nueva en `own_epoch` salvo que ya sea una
/// pendiente-a-promover (F-3), y devuelve el registro a encolar después de
/// soltar `L_write`.
pub(crate) fn finish_active<T: SlotTarget + ?Sized>(
    slot: &mut Slot,
    target: &mut T,
    record: &TaskRecord,
    now: Instant,
) -> SlotCompletion {
    let is_active = slot
        .active
        .as_ref()
        .is_some_and(|active| std::ptr::eq(active.as_ref(), record));
    if !is_active || !record.is_finished() {
        return SlotCompletion::default();
    }

    slot.active = None;
    // Si la activa terminó sin publicar y su época sigue en `Loading`, se
    // restaura el último estable antes de promover (§3.3, C-2).
    let restored = restore_by_epoch(target, record);
    let work = promote_pending(slot, target, now);
    let failure = if restored && work.promoted.is_none() {
        work.failure.or_else(|| unpublished_failure(record))
    } else {
        work.failure
    };
    SlotCompletion {
        promoted: work.promoted,
        discarded: work.discarded,
        state_changed: restored | work.state_changed,
        failure,
    }
}

/// Fallo que corresponde a una interrupción. Una cancelación la pidió alguien: no
/// es un fallo.
fn failure_of(interrupted: Interrupted) -> Option<TaskFailure> {
    match interrupted {
        Interrupted::DeadlineExceeded => Some(TaskFailure::TimedOut),
        Interrupted::Cancelled(_) => None,
    }
}

/// Fallo de una activa que terminó dejando su `Loading` sin publicar.
fn unpublished_failure(record: &TaskRecord) -> Option<TaskFailure> {
    match record.outcome()? {
        TaskOutcome::Cancelled(interrupted) | TaskOutcome::Discarded(interrupted) => {
            failure_of(interrupted)
        }
        // `Failed` sin haber publicado el error solo sale de un unwind.
        TaskOutcome::Panicked(_) | TaskOutcome::Failed => Some(TaskFailure::Panicked),
        TaskOutcome::Completed => None,
    }
}

/// Retira la pendiente si su deadline absoluto ya venció (G-3).
///
/// El reloj es inyectable: el llamador pasa su `now`; no hay sleeps. El retiro
/// usa la misma secuencia CAS + restauración por época que [`retire`].
pub(crate) fn expire_pending<T: SlotTarget + ?Sized>(
    slot: &mut Slot,
    target: &mut T,
    now: Instant,
) -> RetireResult {
    let Some(pending) = slot.pending.as_ref().cloned() else {
        return RetireResult::default();
    };
    if pending.deadline().is_none_or(|deadline| now < deadline) {
        return RetireResult::default();
    }
    retire(slot, target, &pending, Interrupted::DeadlineExceeded, now)
}

/// Interrumpe todo lo que ocupa el slot, sin restaurar ni promover (lo usa
/// `Resource::reset`, bajo `L_write`).
///
/// * La pendiente y una activa todavía en cola se retiran con el mismo CAS que
///   [`retire`]; el slot queda libre de ellas.
/// * Una activa `Running` recibe la interrupción como outcome (su token la ve),
///   pero **sigue ocupando el slot** hasta su fin físico (§3.1): la limpieza la
///   hace [`finish_active`], igual que tras una cancelación.
/// * Una activa que ya terminó pero cuyo worker todavía no pasó por
///   [`finish_active`] libera el slot aquí: no queda nada suyo por correr, y esa
///   limpieza posterior será un no-op.
///
/// No mira la época ni el estado del target: el llamador ya abrió una época
/// nueva, de modo que ninguna de estas tareas puede publicar ni restaurar.
/// Devuelve los closures a soltar fuera de locks y si interrumpió alguna tarea.
pub(crate) fn interrupt_all(slot: &mut Slot, interrupted: Interrupted) -> (Vec<TaskJob>, bool) {
    let mut discarded = Vec::new();
    let mut applied = false;
    if let Some(pending) = slot.pending.take()
        && let Some(job) = pending.try_retire_with(interrupted)
    {
        discarded.push(job);
        applied = true;
    }
    if let Some(active) = slot.active.take() {
        if let Some(job) = active.try_retire_with(interrupted) {
            discarded.push(job);
            applied = true;
        } else if !active.is_finished() {
            // La reclamó un worker: el slot se libera en su retorno físico.
            applied |= active.cancel_running_with(interrupted);
            slot.active = Some(active);
        }
    }
    (discarded, applied)
}

/// Aplica lo que falta de las tareas cuya cancelación se decidió sin `L_write`
/// ([`TaskRecord::decide`]): lo mismo que [`retire_finish`], con el resultado ya fijado.
///
/// `record` se completa aunque ya no esté en el slot: su `Loading` pudo quedar vigente
/// si otra operación lo quitó justo cuando se decidía. Repetirlo no hace nada.
pub(crate) fn settle_decided<T: SlotTarget + ?Sized>(
    slot: &mut Slot,
    target: &mut T,
    record: Option<&TaskRecord>,
    now: Instant,
) -> SlotCompletion {
    let mut done = SlotCompletion::default();
    // Primero la pendiente: nunca se promueve una que ya tiene resultado.
    if let Some(pending) = slot.pending.take_if(|pending| pending.is_unpublished()) {
        done.state_changed |= publish_by_epoch(target, &pending);
    }
    if let Some(active) = slot.active.as_ref().cloned()
        && active.is_unpublished()
    {
        done.state_changed |= publish_by_epoch(target, &active);
        // Si corre, ocupa el slot hasta su fin físico (§3.1).
        if active.is_finished() {
            slot.active = None;
            let work = promote_pending(slot, target, now);
            done.promoted = work.promoted;
            done.discarded = work.discarded;
            done.state_changed |= work.state_changed;
            done.failure = work.failure;
        }
    }
    if let Some(record) = record
        && record.is_unpublished()
    {
        done.state_changed |= publish_by_epoch(target, record);
    }
    done
}

/// Saca al recurso del `Loading` de una tarea decidida y deja ver su resultado.
fn publish_by_epoch<T: SlotTarget + ?Sized>(target: &mut T, record: &TaskRecord) -> bool {
    let restored = restore_by_epoch(target, record);
    record.mark_published();
    restored
}

/// `true` si la activa sigue vigente a efectos de D-B-13/M2.
fn active_is_current(active: &TaskRecord) -> bool {
    active.phase() == TaskPhase::Running && active.outcome().is_none()
}

/// Instala la nueva tarea como pendiente decidiendo si necesita época/`Loading`
/// propio (G-6, §7.2(b)).
fn install_pending<T: SlotTarget + ?Sized>(
    slot: &mut Slot,
    target: &mut T,
    active: &Arc<TaskRecord>,
    record: &Arc<TaskRecord>,
    previous_pending_epoch: Option<u64>,
    state_changed: &mut bool,
) {
    let loading = target.loading_epoch();
    let active_owns_loading = active
        .own_epoch()
        .is_some_and(|epoch| loading == Some(epoch));

    if !active_owns_loading && (loading.is_some() || previous_pending_epoch.is_some()) {
        let epoch = target.open_loading_epoch();
        record.set_own_epoch(Some(epoch));
        *state_changed = true;
    }

    slot.pending = Some(Arc::clone(record));
    slot.pending_epoch = target.epoch();
}

/// Restaura `last_stable` solo si el `Loading` actual es de la época del
/// registro.
fn restore_by_epoch<T: SlotTarget + ?Sized>(target: &mut T, record: &TaskRecord) -> bool {
    let Some(epoch) = record.own_epoch() else {
        return false;
    };
    if target.loading_epoch() != Some(epoch) {
        return false;
    }
    target.restore_last_stable();
    true
}

/// Aplica la rama `Running` de §3.1 solo si el estado sigue `Loading` de la
/// época del registro.
fn cancel_running_by_epoch<T: SlotTarget + ?Sized>(
    target: &mut T,
    record: &TaskRecord,
    interrupted: Interrupted,
) -> bool {
    if record.phase() != TaskPhase::Running {
        return false;
    }
    let Some(epoch) = record.own_epoch() else {
        return false;
    };
    if target.loading_epoch() != Some(epoch) || record.outcome().is_some() {
        return false;
    }
    if !record.cancel_running_with(interrupted) {
        return false;
    }
    // Cancelar `Running` restaura inmediatamente `last_stable`; el cupo y el
    // slot siguen ocupados hasta el fin físico (§3.1, C-2).
    target.restore_last_stable();
    true
}

#[derive(Default)]
struct SlotWork {
    promoted: Option<Arc<TaskRecord>>,
    discarded: Vec<TaskJob>,
    state_changed: bool,
    /// `TimedOut` si la pendiente venció mientras esperaba.
    failure: Option<TaskFailure>,
}

/// Quita la pendiente y, si sigue `Queued`, la promueve; si venció, la retira.
fn promote_pending<T: SlotTarget + ?Sized>(
    slot: &mut Slot,
    target: &mut T,
    now: Instant,
) -> SlotWork {
    let mut work = SlotWork::default();
    let Some(pending) = slot.pending.take() else {
        return work;
    };

    if pending.phase() != TaskPhase::Queued {
        // Una pendiente ya `Finished` solo se quita: no se instala ni se
        // restaura por ella (F-4).
        return work;
    }

    if pending.deadline().is_some_and(|deadline| now >= deadline) {
        if let Some(job) = pending.try_retire_with(Interrupted::DeadlineExceeded) {
            work.discarded.push(job);
            if restore_by_epoch(target, &pending) {
                work.state_changed = true;
            }
            // Igual que en `retire_finish`: solo si nadie abrió otro vuelo.
            if target.loading_epoch().is_none() && target.epoch() == slot.pending_epoch {
                work.failure = failure_of(Interrupted::DeadlineExceeded);
            }
        }
        return work;
    }

    if pending.own_epoch().is_none() {
        let epoch = target.open_loading_epoch();
        pending.set_own_epoch(Some(epoch));
        work.state_changed = true;
    }
    slot.active = Some(Arc::clone(&pending));
    work.promoted = Some(pending);
    work
}

/// Adaptador de tests sobre `Slot` + `SlotTarget` para el retiro desde
/// `TaskRecord::cancel_with` (C-1). Reutilizable por los tests de `executor`.
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::time::Instant;

    use crate::state::signal::OnRelease;
    use crate::state::task::SlotOwner;

    use super::*;

    /// Estado falso del `Resource`.
    #[derive(Default)]
    pub(crate) struct TestTarget {
        pub(crate) epoch: u64,
        pub(crate) loading: Option<u64>,
        pub(crate) restores: usize,
    }

    impl TestTarget {
        pub(crate) fn new() -> Self {
            Self {
                epoch: 0,
                loading: None,
                restores: 0,
            }
        }
    }

    impl SlotTarget for TestTarget {
        fn epoch(&self) -> u64 {
            self.epoch
        }

        fn loading_epoch(&self) -> Option<u64> {
            self.loading
        }

        fn restore_last_stable(&mut self) {
            self.loading = None;
            self.restores += 1;
        }

        fn open_loading_epoch(&mut self) -> u64 {
            self.epoch += 1;
            self.loading = Some(self.epoch);
            self.epoch
        }
    }

    /// Slot y target bajo el mutex que representa `L_write`.
    #[derive(Default)]
    pub(crate) struct TestSlotState {
        pub(crate) slot: Slot,
        pub(crate) target: TestTarget,
    }

    /// Dueño de slot de prueba: ejecuta el retiro único completo.
    pub(crate) struct TestSlotOwner {
        state: Mutex<TestSlotState>,
    }

    impl TestSlotOwner {
        pub(crate) fn new() -> Self {
            Self {
                state: Mutex::new(TestSlotState::default()),
            }
        }

        pub(crate) fn lock(&self) -> MutexGuard<'_, TestSlotState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl SlotOwner for TestSlotOwner {
        fn retire_record(&self, record: &TaskRecord, interrupted: Interrupted) -> bool {
            let start = retire_begin(record, interrupted);
            let mut state = self.lock();
            let TestSlotState { slot, target } = &mut *state;
            let result = retire_finish(slot, target, record, start, interrupted, Instant::now());
            let applied = result.applied;
            drop(state);
            drop(result.discarded);
            applied
        }

        fn note_decided(&self) {}

        fn try_publish_decided(
            &self,
            record: &TaskRecord,
            _on_release: &dyn Fn() -> OnRelease,
        ) -> bool {
            let mut state = self.lock();
            let TestSlotState { slot, target } = &mut *state;
            let done = settle_decided(slot, target, Some(record), Instant::now());
            drop(state);
            if let Some(promoted) = &done.promoted {
                let _ = promoted.enqueue_self();
            }
            true
        }

        fn is_active(&self, record: &TaskRecord) -> bool {
            let state = self.lock();
            state
                .slot
                .active()
                .is_some_and(|active| std::ptr::eq(active.as_ref(), record))
        }

        fn finish_record(&self, record: &TaskRecord) {
            let completion = {
                let mut state = self.lock();
                let TestSlotState { slot, target } = &mut *state;
                finish_active(slot, target, record, Instant::now())
            };
            if let Some(promoted) = &completion.promoted {
                let _ = promoted.enqueue_self();
            }
            drop(completion.discarded);
        }

        fn is_sensitive(&self) -> bool {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Barrier, Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::state::executor::test_support::pool_serial_guard;
    use crate::state::executor::{self, PoolConfig};
    use crate::state::slot::test_support::{TestSlotOwner, TestSlotState};
    use crate::state::task::TaskWork;
    use crate::state::task::{ClaimOutcome, SlotOwner, TaskHandle, TaskOptions, TaskOutcome};

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn wait_until(label: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !condition() {
            assert!(Instant::now() < deadline, "timeout: {label}");
            thread::yield_now();
        }
    }

    fn accepted(admission: executor::Admission) -> TaskHandle {
        match admission {
            executor::Admission::Accepted(handle) | executor::Admission::Replaced(handle) => handle,
            executor::Admission::Rejected(reason) => panic!("admisión rechazada: {reason:?}"),
        }
    }

    static SLOT_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_guard() -> MutexGuard<'static, ()> {
        SLOT_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Estado falso del `Resource`, protegido por el mutex que representa
    /// `L_write` en los tests.
    struct FakeTarget {
        epoch: u64,
        loading: Option<u64>,
        restores: usize,
    }

    impl FakeTarget {
        fn new() -> Self {
            Self {
                epoch: 0,
                loading: None,
                restores: 0,
            }
        }

        fn is_stable(&self) -> bool {
            self.loading.is_none()
        }
    }

    impl SlotTarget for FakeTarget {
        fn epoch(&self) -> u64 {
            self.epoch
        }

        fn loading_epoch(&self) -> Option<u64> {
            self.loading
        }

        fn restore_last_stable(&mut self) {
            self.loading = None;
            self.restores += 1;
        }

        fn open_loading_epoch(&mut self) -> u64 {
            self.epoch += 1;
            self.loading = Some(self.epoch);
            self.epoch
        }
    }

    struct World {
        slot: Slot,
        target: FakeTarget,
    }

    impl World {
        fn new() -> Self {
            Self {
                slot: Slot::new(),
                target: FakeTarget::new(),
            }
        }

        fn lock(world: &Mutex<Self>) -> MutexGuard<'_, Self> {
            world.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn record(counter: Option<Arc<AtomicUsize>>) -> Arc<TaskRecord> {
        let guard = counter.map(DropCounter);
        let job: TaskWork = Box::new(move || {
            let _keep = guard;
            TaskOutcome::Completed
        });
        Arc::new(TaskRecord::new(job, TaskOptions::default(), Instant::now()))
    }

    fn record_with_deadline(deadline: Duration, counter: Arc<AtomicUsize>) -> Arc<TaskRecord> {
        let guard = DropCounter(counter);
        Arc::new(TaskRecord::new(
            Box::new(move || {
                let _keep = guard;
                TaskOutcome::Completed
            }),
            TaskOptions {
                deadline: Some(deadline),
            },
            Instant::now(),
        ))
    }

    /// Fuerza la fase `Running` sin ejecutar el closure; devuelve el job para
    /// soltarlo al final del test.
    fn claim(record: &Arc<TaskRecord>) -> TaskJob {
        match record.try_claim_running(Instant::now()) {
            ClaimOutcome::Running(Some(job)) => job,
            ClaimOutcome::Running(None) => panic!("el registro no tenía job"),
            ClaimOutcome::DeadlineExceeded(_) | ClaimOutcome::NotClaimed => {
                panic!("no se pudo reclamar la activa")
            }
        }
    }

    fn promote(world: &Mutex<World>, active: &Arc<TaskRecord>, now: Instant) -> SlotCompletion {
        let mut world = World::lock(world);
        let World { slot, target } = &mut *world;
        finish_active(slot, target, active, now)
    }

    /// 014-B1: entre el fin de una tarea y la limpieza de su worker hay una
    /// ventana. `interrupt_all` libera el slot en ella y la limpieza tardía no
    /// toca a la tarea nueva.
    #[test]
    fn interrupt_all_libera_el_slot_de_una_tarea_terminada() {
        let world = Mutex::new(World::new());
        let vieja = record(None);
        drop(claim(&vieja));
        World::lock(&world).slot.active = Some(Arc::clone(&vieja));
        vieja.finish(TaskOutcome::Completed);

        let motivo = Interrupted::Cancelled(CancelReason::Explicit);
        let (discarded, applied) = interrupt_all(&mut World::lock(&world).slot, motivo);
        assert!(
            discarded.is_empty() && !applied,
            "no había nada que cancelar"
        );
        assert!(!World::lock(&world).slot.is_exec());
        assert!(matches!(vieja.outcome(), Some(TaskOutcome::Completed)));

        let nueva = record(None);
        World::lock(&world).slot.active = Some(Arc::clone(&nueva));
        let tarde = promote(&world, &vieja, Instant::now());
        assert!(tarde.promoted.is_none() && !tarde.state_changed);
        let world = World::lock(&world);
        assert!(Arc::ptr_eq(world.slot.active.as_ref().unwrap(), &nueva));
    }

    /// 014-B1: una tarea que sigue corriendo conserva el slot (§3.1).
    #[test]
    fn interrupt_all_conserva_el_slot_de_una_tarea_en_curso() {
        let mut slot = Slot::new();
        let activa = record(None);
        drop(claim(&activa));
        slot.active = Some(Arc::clone(&activa));
        let motivo = Interrupted::Cancelled(CancelReason::Explicit);
        let (discarded, applied) = interrupt_all(&mut slot, motivo);
        assert!(discarded.is_empty() && applied);
        assert!(slot.is_exec());
        assert!(matches!(activa.outcome(), Some(TaskOutcome::Cancelled(_))));
    }

    /// b59 — con el `BoundedPool` real: la pendiente reservada no aparece en la
    /// cola del pool hasta la promoción, y tras promover se encola una sola vez.
    /// Nunca hay dos closures del mismo slot ejecutando (I-50).
    #[test]
    fn b59_pending_not_enqueued_until_promotion() {
        let _guard = test_guard();
        let _pool_guard = pool_serial_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let world = Mutex::new(World::new());
        let current = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let (active_started_tx, active_started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let active_current = Arc::clone(&current);
        let active_maximum = Arc::clone(&maximum);
        let active_reservation =
            executor::reserve_and_register(&session, TaskOptions::default(), move || {
                let now = active_current.fetch_add(1, Ordering::SeqCst) + 1;
                active_maximum.fetch_max(now, Ordering::SeqCst);
                let _ = active_started_tx.send(());
                let _ = release_rx.recv_timeout(TIMEOUT);
                active_current.fetch_sub(1, Ordering::SeqCst);
                TaskOutcome::Completed
            })
            .expect("reserva de la activa");
        let active = active_reservation.record();

        {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            let admission = admit_with_slot(slot, target, Arc::clone(&active));
            assert_eq!(admission.placement, Some(SlotPlacement::Active));
            assert!(admission.discarded.is_empty());
        }
        let active_handle = accepted(executor::enqueue(active_reservation));
        active_started_rx
            .recv_timeout(TIMEOUT)
            .expect("la activa arranca en el pool real");
        let counters = executor.counters();
        assert_eq!(
            counters.enqueued, 0,
            "la activa ya fue tomada por el worker"
        );
        assert_eq!(counters.enqueued_total, 1, "solo la activa se encoló");
        assert_eq!(counters.executing, 1);

        let pending_current = Arc::clone(&current);
        let pending_maximum = Arc::clone(&maximum);
        let pending_reservation =
            executor::reserve_and_register(&session, TaskOptions::default(), move || {
                let now = pending_current.fetch_add(1, Ordering::SeqCst) + 1;
                pending_maximum.fetch_max(now, Ordering::SeqCst);
                pending_current.fetch_sub(1, Ordering::SeqCst);
                TaskOutcome::Completed
            })
            .expect("reserva de la pendiente");
        let pending = pending_reservation.record();
        {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            let admission = admit_with_slot(slot, target, Arc::clone(&pending));
            assert_eq!(
                admission.placement,
                Some(SlotPlacement::Pending),
                "con activa, la nueva espera como pendiente"
            );
        }
        let counters = executor.counters();
        assert_eq!(
            counters.enqueued, 0,
            "la reserva sin encolar no aparece en la cola real"
        );
        assert_eq!(counters.enqueued_total, 1, "reservar no encola");
        assert_eq!(counters.queued, 1, "la reserva de la pendiente sí cuenta");
        assert_eq!(counters.executing, 1);
        assert_eq!(current.load(Ordering::SeqCst), 1);

        let _ = release_tx.send(());
        wait_until("la activa termina", || active_handle.is_finished());
        wait_until("la ejecución se libera", || {
            executor.counters().executing == 0
        });

        // Pausa entre promoción y encolado: la promovida aún no corre y la cola
        // real sigue sin su job.
        let promoted = {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            finish_active(slot, target, &active, Instant::now()).promoted
        };
        let promoted = promoted.expect("la pendiente se promueve");
        assert!(Arc::ptr_eq(&promoted, &pending));
        let counters = executor.counters();
        assert_eq!(
            counters.enqueued, 0,
            "la promoción no encola por sí sola (F-2)"
        );
        assert_eq!(counters.enqueued_total, 1, "aún no hay encolado nuevo");
        {
            let world = World::lock(&world);
            assert!(
                world
                    .slot
                    .active()
                    .is_some_and(|a| Arc::ptr_eq(a, &pending))
            );
            assert!(world.slot.pending().is_none());
        }

        let pending_handle = accepted(executor::enqueue(pending_reservation));
        let counters = executor.counters();
        assert_eq!(
            counters.enqueued_total, 2,
            "la promovida se encola exactamente una vez"
        );
        wait_until("la promovida termina", || pending_handle.is_finished());
        wait_until("contadores a cero", || {
            let counters = executor.counters();
            counters.queued == 0 && counters.enqueued == 0 && counters.executing == 0
        });
        assert_eq!(
            maximum.load(Ordering::SeqCst),
            1,
            "nunca dos closures del mismo slot a la vez"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// Dos `retire` concurrentes: solo uno gana el CAS; el otro es no-op.
    #[test]
    fn two_concurrent_retires_have_one_winner() {
        let _guard = test_guard();
        let dropped = Arc::new(AtomicUsize::new(0));
        let world = Arc::new(Mutex::new(World::new()));
        let active = record(Some(Arc::clone(&dropped)));
        {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            let admission = admit_with_slot(slot, target, Arc::clone(&active));
            assert_eq!(admission.placement, Some(SlotPlacement::Active));
        }

        let barrier = Arc::new(Barrier::new(2));
        let (results_tx, results_rx) = mpsc::channel();
        let mut joined = Vec::new();
        for _ in 0..2 {
            let barrier = Arc::clone(&barrier);
            let world = Arc::clone(&world);
            let active = Arc::clone(&active);
            let results_tx = results_tx.clone();
            joined.push(thread::spawn(move || {
                barrier.wait();
                let start = retire_begin(&active, Interrupted::Cancelled(CancelReason::Explicit));
                let mut world = World::lock(&world);
                let World { slot, target } = &mut *world;
                let result = retire_finish(
                    slot,
                    target,
                    &active,
                    start,
                    Interrupted::Cancelled(CancelReason::Explicit),
                    Instant::now(),
                );
                let cas_won = result.cas_won;
                drop(result.discarded);
                let _ = results_tx.send(cas_won);
            }));
        }
        drop(results_tx);
        for worker in joined {
            worker.join().expect("join retire");
        }
        let winners = results_rx.into_iter().filter(|won| *won).count();
        assert_eq!(winners, 1, "exactamente un retire gana el CAS");
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            1,
            "el job se libera una vez"
        );
        let world = World::lock(&world);
        assert!(world.slot.active().is_none());
        assert!(world.slot.pending().is_none());
    }

    /// La promoción no instala una pendiente ya `Finished`.
    #[test]
    fn promotion_does_not_install_finished_pending() {
        let _guard = test_guard();
        let world = Mutex::new(World::new());
        let active = record(None);
        let pending = record(None);
        {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            assert_eq!(
                admit_with_slot(slot, target, Arc::clone(&active)).placement,
                Some(SlotPlacement::Active)
            );
            assert_eq!(
                admit_with_slot(slot, target, Arc::clone(&pending)).placement,
                Some(SlotPlacement::Pending)
            );
        }

        // Simula el CAS ganador de un `retire` de la pendiente pausado antes
        // de su sección `L_write`: la pendiente queda `Finished` en el slot.
        let start = retire_begin(&pending, Interrupted::Cancelled(CancelReason::Superseded));
        assert!(matches!(start, RetireStart::CasWon(_)));
        let active_job = claim(&active);
        active.finish(TaskOutcome::Completed);
        drop(active_job);

        let completion = promote(&world, &active, Instant::now());
        assert!(
            completion.promoted.is_none(),
            "una pendiente Finished no se instala"
        );
        {
            let world = World::lock(&world);
            assert!(world.slot.active().is_none());
            assert!(world.slot.pending().is_none());
        }

        let mut world = World::lock(&world);
        let World { slot, target } = &mut *world;
        let result = retire_finish(
            slot,
            target,
            &pending,
            start,
            Interrupted::Cancelled(CancelReason::Superseded),
            Instant::now(),
        );
        assert!(result.cas_won);
        drop(result.discarded);
    }

    /// b60 — retiro de una pendiente-a-promover con pausa entre CAS y
    /// `L_write`, concurrente con el fin físico de la activa. El ganador
    /// restaura `last_stable` por su época aunque ya no esté en el slot.
    #[test]
    fn b60_retire_promoting_pending_restores_by_epoch() {
        let _guard = test_guard();
        let world = Arc::new(Mutex::new(World::new()));
        let active = record(None);
        let pending = record(None);
        let active_job;

        // Estado inicial: activa reclamada (Running) con época 1 y luego
        // cancelada; un vuelo manual/legacy abre la época 2. La nueva admisión
        // supersede ese vuelo (D-B-13) y queda como pendiente-a-promover con
        // `own_epoch = 3`.
        {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            let admission = admit_with_slot(slot, target, Arc::clone(&active));
            assert_eq!(admission.placement, Some(SlotPlacement::Active));
            assert_eq!(active.own_epoch(), Some(1));
            active_job = claim(&active);
            assert_eq!(active.phase(), TaskPhase::Running);
            assert!(active.cancel_with(CancelReason::Explicit));
            target.restore_last_stable();
            let legacy = target.open_loading_epoch();
            assert_eq!(legacy, 2);

            let admission = admit_with_slot(slot, target, Arc::clone(&pending));
            assert_eq!(admission.placement, Some(SlotPlacement::Pending));
            assert_eq!(pending.own_epoch(), Some(3));
            assert_eq!(target.loading_epoch(), Some(3));
        }
        let restores_before = World::lock(&world).target.restores;

        // El retiro de la pendiente gana el CAS y queda pausado antes de
        // `L_write`; el fin físico de la activa limpia el slot mientras tanto.
        let (start_tx, start_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let retire_world = Arc::clone(&world);
        let retire_pending = Arc::clone(&pending);
        let retire_thread = thread::spawn(move || {
            let start = retire_begin(&retire_pending, Interrupted::DeadlineExceeded);
            let cas_won = matches!(start, RetireStart::CasWon(_));
            let _ = start_tx.send(cas_won);
            let _ = release_rx.recv_timeout(TIMEOUT);
            let mut world = World::lock(&retire_world);
            let World { slot, target } = &mut *world;
            let result = retire_finish(
                slot,
                target,
                &retire_pending,
                start,
                Interrupted::DeadlineExceeded,
                Instant::now(),
            );
            let outcome = (result.cas_won, result.applied);
            drop(result.discarded);
            outcome
        });

        assert!(
            start_rx.recv_timeout(TIMEOUT).expect("CAS del retiro"),
            "el retiro gana el CAS de la pendiente"
        );
        active.finish(TaskOutcome::Completed);
        let completion = promote(&world, &active, Instant::now());
        assert!(completion.promoted.is_none());
        {
            let world = World::lock(&world);
            assert!(world.slot.active().is_none());
            assert!(world.slot.pending().is_none());
            assert_eq!(
                world.target.loading_epoch(),
                Some(3),
                "el fin físico no restaura por la época ajena"
            );
        }

        let _ = release_tx.send(());
        let (cas_won, applied) = retire_thread.join().expect("join retiro");
        assert!(cas_won);
        assert!(applied);
        let world = World::lock(&world);
        assert!(
            world.target.is_stable(),
            "el ganador del CAS restaura last_stable por su propia época"
        );
        assert_eq!(
            world.target.restores,
            restores_before + 1,
            "solo el ganador del CAS restaura"
        );
        assert!(world.slot.active().is_none());
        assert!(world.slot.pending().is_none());
        drop(active_job);
    }

    /// Variante `Replaced` de b60: la admisión gana el CAS de la pendiente,
    /// restaura su época y abre `Loading` propio para la nueva.
    #[test]
    fn b60_replaced_pending_restores_old_epoch_and_opens_new() {
        let _guard = test_guard();
        let world = Mutex::new(World::new());
        let active = record(None);
        let old_pending = record(None);
        let new_pending = record(None);

        {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            admit_with_slot(slot, target, Arc::clone(&active));
            let active_job = claim(&active);
            active.cancel_with(CancelReason::Explicit);
            target.restore_last_stable();
            assert_eq!(target.open_loading_epoch(), 2);
            drop(active_job);
            let admission = admit_with_slot(slot, target, Arc::clone(&old_pending));
            assert_eq!(admission.placement, Some(SlotPlacement::Pending));
            assert_eq!(old_pending.own_epoch(), Some(3));

            let admission = admit_with_slot(slot, target, Arc::clone(&new_pending));
            assert_eq!(admission.placement, Some(SlotPlacement::Pending));
            assert!(
                admission.replaced_pending,
                "la admisión ganó el CAS de la pendiente vieja"
            );
            assert_eq!(
                old_pending.phase(),
                TaskPhase::Finished,
                "la vieja queda retirada"
            );
            assert_eq!(target.loading_epoch(), Some(4));
            assert_eq!(new_pending.own_epoch(), Some(4));
            assert_eq!(target.restores, 2, "restaura la época vieja antes de abrir");
            assert!(
                world
                    .slot
                    .pending()
                    .is_some_and(|p| Arc::ptr_eq(p, &new_pending))
            );
        }

        // El retiro concurrente de la vieja llega después: ve Finished y no
        // restaura ni toca el slot.
        let mut world = World::lock(&world);
        let World { slot, target } = &mut *world;
        let result = retire(
            slot,
            target,
            &old_pending,
            Interrupted::Cancelled(CancelReason::Superseded),
            Instant::now(),
        );
        assert!(!result.cas_won);
        assert!(!result.applied);
        assert_eq!(
            target.loading_epoch(),
            Some(4),
            "la época nueva queda intacta"
        );
        assert_eq!(target.restores, 2);
    }

    /// G-7 — CAS perdido durante `Replaced`: no se libera la reserva ajena y
    /// la admisión no miente sobre haber reemplazado.
    #[test]
    fn replaced_with_lost_cas_does_not_release_foreign_reservation() {
        let _guard = test_guard();
        let dropped = Arc::new(AtomicUsize::new(0));
        let world = Mutex::new(World::new());
        let active = record(None);
        let old_pending = record(Some(Arc::clone(&dropped)));
        let new_pending = record(None);

        {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            admit_with_slot(slot, target, Arc::clone(&active));
            admit_with_slot(slot, target, Arc::clone(&old_pending));
        }

        let start = retire_begin(&old_pending, Interrupted::Cancelled(CancelReason::Explicit));
        assert!(matches!(start, RetireStart::CasWon(_)));
        assert_eq!(old_pending.phase(), TaskPhase::Finished);
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            0,
            "el ganador aún retiene el job"
        );

        let admission = {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            admit_with_slot(slot, target, Arc::clone(&new_pending))
        };
        assert_eq!(admission.placement, Some(SlotPlacement::Pending));
        assert!(
            !admission.replaced_pending,
            "el CAS perdido no se reporta como reemplazo propio"
        );
        assert!(
            admission.discarded.is_empty(),
            "la admisión no libera la reserva ajena"
        );
        assert_eq!(dropped.load(Ordering::SeqCst), 0);

        let mut world = World::lock(&world);
        let World { slot, target } = &mut *world;
        let result = retire_finish(
            slot,
            target,
            &old_pending,
            start,
            Interrupted::Cancelled(CancelReason::Explicit),
            Instant::now(),
        );
        assert!(result.cas_won);
        drop(result.discarded);
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            1,
            "el ganador libera la reserva exactamente una vez"
        );
    }

    /// b16/G-3 — el deadline de una pendiente no encolada la retira mientras
    /// la activa sigue en curso.
    #[test]
    fn b16_pending_deadline_while_active_running() {
        let _guard = test_guard();
        let dropped = Arc::new(AtomicUsize::new(0));
        let world = Mutex::new(World::new());
        let active = record(None);
        let pending = record_with_deadline(Duration::from_millis(10), Arc::clone(&dropped));
        let active_job;

        {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            admit_with_slot(slot, target, Arc::clone(&active));
            active_job = claim(&active);
            admit_with_slot(slot, target, Arc::clone(&pending));
            assert!(world.slot.pending().is_some());
        }

        // El reloj se toma del deadline absoluto del propio registro: con
        // `Instant::now()` previo a su creación el CAS podía no intentarse
        // (C-3).
        let deadline = pending.deadline().expect("la pendiente tiene deadline");
        let result = {
            let mut world = World::lock(&world);
            let World { slot, target } = &mut *world;
            expire_pending(slot, target, deadline)
        };
        assert!(result.cas_won);
        assert!(result.applied);
        drop(result.discarded);
        assert_eq!(pending.phase(), TaskPhase::Finished);
        assert_eq!(
            pending.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::DeadlineExceeded))
        );
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        let world = World::lock(&world);
        assert!(
            world.slot.active().is_some_and(|a| Arc::ptr_eq(a, &active)),
            "la activa sigue en curso"
        );
        assert_eq!(
            world.slot.active().map(|a| a.phase()),
            Some(TaskPhase::Running)
        );
        assert!(world.slot.pending().is_none());
        drop(active_job);
    }

    /// Un `Loading` de manual/legacy sin activa se supersede: la nueva pasa a
    /// activa con época nueva (D-B-13).
    #[test]
    fn admission_without_active_supersedes_manual_loading() {
        let _guard = test_guard();
        let world = Mutex::new(World::new());
        let new_active = record(None);
        let mut world = World::lock(&world);
        let World { slot, target } = &mut *world;
        assert_eq!(target.open_loading_epoch(), 1);

        let admission = admit_with_slot(slot, target, Arc::clone(&new_active));
        assert_eq!(admission.placement, Some(SlotPlacement::Active));
        assert!(admission.state_changed);
        assert_eq!(target.loading_epoch(), Some(2));
        assert_eq!(new_active.own_epoch(), Some(2));
        assert!(slot.active().is_some_and(|a| Arc::ptr_eq(a, &new_active)));
        assert!(slot.pending().is_none());
    }

    /// C-1 — `TaskHandle::cancel` de una activa enlazada delega en el dueño:
    /// retira el slot, restaura `last_stable` y promueve la pendiente.
    #[test]
    fn c1_task_handle_cancel_uses_owner_slot() {
        let _guard = test_guard();
        let owner = Arc::new(TestSlotOwner::new());
        let active = record(None);
        let pending = record(None);
        let owner_dyn: Arc<dyn SlotOwner> = owner.clone();
        let owner_ref = Arc::downgrade(&owner_dyn);
        active.set_owner(owner_ref.clone());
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
            assert_eq!(target.restores, 0);
        }

        let handle = TaskHandle::from_record(Arc::clone(&active));
        assert!(handle.cancel(), "el dueño ejecuta el retiro");
        assert!(active.is_finished());
        assert_eq!(
            active.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Explicit
            )))
        );

        let state = owner.lock();
        assert_eq!(state.target.restores, 1, "restaura last_stable una vez");
        assert!(
            state
                .slot
                .active()
                .is_some_and(|a| Arc::ptr_eq(a, &pending)),
            "la pendiente fue promovida en la misma sección"
        );
        assert!(state.slot.pending().is_none());
        assert_eq!(pending.own_epoch(), state.target.loading_epoch());
    }

    /// C-2 — cancelar una activa `Running` restaura el estado de inmediato y
    /// no promueve la pendiente hasta el retorno físico.
    #[test]
    fn c2_cancel_running_restores_and_defers_promotion() {
        let _guard = test_guard();
        let owner = Arc::new(TestSlotOwner::new());
        let active = record(None);
        let pending = record(None);
        let owner_dyn: Arc<dyn SlotOwner> = owner.clone();
        let owner_ref = Arc::downgrade(&owner_dyn);
        active.set_owner(owner_ref.clone());
        pending.set_owner(owner_ref);

        {
            let mut state = owner.lock();
            let TestSlotState { slot, target } = &mut *state;
            assert_eq!(
                admit_with_slot(slot, target, Arc::clone(&active)).placement,
                Some(SlotPlacement::Active)
            );
            assert_eq!(active.own_epoch(), Some(1));
        }
        let active_job = claim(&active);
        {
            let mut state = owner.lock();
            let TestSlotState { slot, target } = &mut *state;
            assert_eq!(
                admit_with_slot(slot, target, Arc::clone(&pending)).placement,
                Some(SlotPlacement::Pending)
            );
            assert_eq!(pending.own_epoch(), None, "pendiente normal sin época");
            assert_eq!(target.loading_epoch(), Some(1));
        }

        let handle = TaskHandle::from_record(Arc::clone(&active));
        assert!(handle.cancel(), "cancelar Running aplica");
        assert_eq!(active.phase(), TaskPhase::Running);
        assert!(!handle.is_finished(), "el fin físico aún no ocurrió");

        {
            let state = owner.lock();
            assert_eq!(state.target.restores, 1, "restaura inmediatamente");
            assert!(
                state.target.loading.is_none(),
                "el estado deja de estar Loading"
            );
            assert!(
                state.slot.active().is_some_and(|a| Arc::ptr_eq(a, &active)),
                "el slot activo sigue ocupado"
            );
            assert!(
                state
                    .slot
                    .pending()
                    .is_some_and(|p| Arc::ptr_eq(p, &pending)),
                "la pendiente no se promueve todavía"
            );
        }

        active.finish(TaskOutcome::Completed);
        {
            let mut state = owner.lock();
            let TestSlotState { slot, target } = &mut *state;
            let completion = finish_active(slot, target, &active, Instant::now());
            assert!(
                completion
                    .promoted
                    .is_some_and(|p| Arc::ptr_eq(&p, &pending)),
                "el fin físico promueve la pendiente"
            );
            assert_eq!(target.restores, 1, "no restaura dos veces");
            assert!(
                slot.active().is_some_and(|a| Arc::ptr_eq(a, &pending)),
                "la pendiente queda activa"
            );
            assert_eq!(pending.own_epoch(), target.loading_epoch());
        }
        drop(active_job);
    }
}
