//! Superficie pública del ejecutor y las sesiones R03-B (tramo 2).
//!
//! Los tests de comportamiento con admisión de bajo nivel viven en
//! `engine/src/state/executor.rs` porque `submit` es `pub(crate)`. Este archivo
//! fija los contratos públicos: configuración, tipos y ciclo de sesiones.

use std::hash::Hash;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use engine::state::{
    ExecutorHandle, ExecutorInstallError, PoolConfig, RejectReason, SessionHandle, SessionId,
    ShutdownReport, default_executor, install_default_executor, shutdown_default_executor,
};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn assert_send_sync_clone<T: Send + Sync + Clone>(_: Option<&T>) {}
fn assert_copy_eq_hash<T: Copy + Eq + Hash>(_: Option<&T>) {}

#[test]
fn pool_config_defaults_are_sane() {
    let config = PoolConfig::default();
    assert!(
        (1..=4).contains(&config.workers),
        "workers por defecto: {}",
        config.workers
    );
    assert_eq!(config.queue_capacity, 64);
    assert_eq!(config.legacy_threads, 16);
}

#[test]
fn public_executor_types_are_thread_safe() {
    assert_send_sync_clone::<ExecutorHandle>(None);
    assert_send_sync_clone::<SessionHandle>(None);
    assert_copy_eq_hash::<SessionId>(None);
}

/// C-5 — las firmas públicas coinciden con §12: `install` no devuelve handle,
/// `default_executor` expresa `ExecutorUnavailable` con `RejectReason` y el
/// error de instalación es `ExecutorInstallError`.
#[test]
fn install_and_default_executor_surface_matches_contract() {
    let _: fn(PoolConfig) -> Result<(), ExecutorInstallError> = install_default_executor;
    let _: fn() -> Result<ExecutorHandle, RejectReason> = default_executor;
    let _ = ExecutorInstallError::AlreadyInstalled;
    let _ = ExecutorInstallError::InUse;
}

#[test]
fn default_executor_opens_and_closes_isolated_sessions() {
    let _serial = serial();
    let executor = default_executor().expect("ejecutor por defecto");
    let session = executor.open_session();
    assert!(!session.is_closed());
    assert_eq!(session.id(), session.id());

    let report: ShutdownReport = session.close(Duration::from_millis(200));
    assert_eq!(report.cancelled, 0);
    assert_eq!(report.finished_in_time, 0);
    assert_eq!(report.still_running, 0);
    assert_eq!(report.legacy_still_running, 0);
    assert!(session.is_closed());

    let again = session.close(Duration::from_millis(200));
    assert_eq!(again.still_running, 0);
    assert!(again.elapsed < Duration::from_secs(5));

    let empty = shutdown_default_executor(Duration::from_secs(1));
    assert_eq!(empty.still_running, 0);
}
