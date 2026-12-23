//! Superficie pública del núcleo de tareas R03-B (tramo 1).
//!
//! Los tests de comportamiento de las operaciones CAS internas viven en
//! `engine/src/state/task.rs` porque `TaskRecord` es `pub(crate)` y todavía no
//! existe una función pública de admisión. Este archivo fija los contratos
//! públicos: traits, variantes y valores por defecto.

use std::time::Duration;

use engine::state::{
    CancelReason, Interrupted, TaskHandle, TaskId, TaskOptions, TaskOutcome, TaskPanic, TaskPhase,
    TaskReport,
};

fn assert_send_sync_clone<T: Send + Sync + Clone>(_: Option<&T>) {}
fn assert_copy_eq_hash<T: Copy + Eq + std::hash::Hash>(_: Option<&T>) {}
fn assert_copy_eq<T: Copy + Eq>(_: Option<&T>) {}

#[test]
fn public_handle_and_id_traits() {
    assert_send_sync_clone::<TaskHandle>(None);
    assert_copy_eq_hash::<TaskId>(None);
    assert_copy_eq::<TaskPhase>(None);
}

/// C-5 — §12 exige `TaskHandle::report() -> Option<TaskReport>` (I-4).
#[test]
fn report_surface_matches_contract() {
    let _: fn(&TaskHandle) -> Option<TaskReport> = TaskHandle::report;
    assert_send_sync_clone::<TaskReport>(None);
}

#[test]
fn task_options_default_has_no_deadline() {
    assert_eq!(TaskOptions::default().deadline, None);
    let options = TaskOptions {
        deadline: Some(Duration::from_millis(25)),
    };
    assert_eq!(options.deadline, Some(Duration::from_millis(25)));
}

#[test]
fn outcome_variants_are_value_types() {
    let explicit = TaskOutcome::Cancelled(Interrupted::Cancelled(CancelReason::Explicit));
    let explicit_expected = TaskOutcome::Cancelled(Interrupted::Cancelled(CancelReason::Explicit));
    assert_eq!(explicit, explicit_expected);

    let deadline = TaskOutcome::Cancelled(Interrupted::DeadlineExceeded);
    let deadline_expected = TaskOutcome::Cancelled(Interrupted::DeadlineExceeded);
    assert_eq!(deadline, deadline_expected);

    let panicked = TaskOutcome::Panicked(TaskPanic {
        message: Some("boom".to_owned()),
    });
    let panicked_expected = TaskOutcome::Panicked(TaskPanic {
        message: Some("boom".to_owned()),
    });
    assert_eq!(panicked, panicked_expected);

    assert_ne!(TaskOutcome::Completed, TaskOutcome::Failed);

    let discarded = TaskOutcome::Discarded(Interrupted::Cancelled(CancelReason::Superseded));
    let discarded_expected =
        TaskOutcome::Discarded(Interrupted::Cancelled(CancelReason::Superseded));
    assert_eq!(discarded, discarded_expected);
}

#[test]
fn phase_values_are_distinct() {
    assert_ne!(TaskPhase::Queued, TaskPhase::Running);
    assert_ne!(TaskPhase::Running, TaskPhase::Finished);
    assert_ne!(TaskPhase::Queued, TaskPhase::Finished);
}
