//! Presupuesto de hilos legacy de proceso (R03-B, tramo 3 / B-U1).
//!
//! `load_with` heredado abre un hilo por carga aceptada, sin sesión ni
//! `TaskHandle`. Este módulo implementa el contador global de proceso, el
//! guard RAII que se reserva **antes** del spawn y la función genérica de
//! spawn con inyección de fallo para tests.
//!
//! El cableado a `Resource::load_with` (reserva del permiso antes del spawn,
//! liberación RAII en rechazos y compensación de época tras un fallo de spawn)
//! vive en `resource.rs`; este módulo no conoce `Resource`, `L_write` ni el
//! estado de la señal.
#![allow(dead_code)]

use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(test)]
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
#[cfg(test)]
use std::time::{Duration, Instant};

/// Hilos legacy vivos en el proceso.
static ACTIVE_LEGACY_THREADS: AtomicUsize = AtomicUsize::new(0);

/// Serializa los tests que observan el contador global de hilos legacy,
/// incluido el cierre de proceso de `executor::b23`.
#[cfg(test)]
pub(crate) static LEGACY_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Aviso de "se liberó un permiso" para quien espera que el contador llegue a
/// cero (solo tests). El mutex sirve para no perder el aviso entre la lectura
/// del contador y la espera.
#[cfg(test)]
static LEGACY_RELEASED: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Plazo máximo para que un hilo legacy ya terminado suelte su permiso. Solo
/// acota el diagnóstico de una fuga real; un permiso que se libera no consume
/// plazo, porque la espera acaba con el aviso de la liberación.
#[cfg(test)]
const LEGACY_QUIESCENCE_LIMIT: Duration = Duration::from_secs(5);

/// Espera, sin sondeo, a que el contador legacy llegue a cero.
///
/// El hilo legacy publica su resultado (`Ready`/`Failed`) **antes** de soltar
/// el permiso (el `_permit` vive hasta el final del closure), así que un test
/// que solo espera la publicación puede devolver el guard mientras su hilo aún
/// retiene el permiso. Este cierre de ventana es el de P034.
#[cfg(test)]
pub(crate) fn wait_legacy_quiescent(limit: Duration) -> usize {
    let deadline = Instant::now() + limit;
    let (lock, released) = &LEGACY_RELEASED;
    let mut held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        let active = active_legacy_threads();
        let now = Instant::now();
        if active == 0 || now >= deadline {
            return active;
        }
        held = released
            .wait_timeout(held, deadline - now)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

/// Toma el cerrojo de los tests legacy. Antes de comprobar que el contador
/// parte en cero espera a que termine de soltar su permiso el hilo de un test
/// anterior (ver [`wait_legacy_quiescent`]); una fuga real sigue fallando.
#[cfg(test)]
pub(crate) fn legacy_test_guard() -> MutexGuard<'static, ()> {
    let guard = LEGACY_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        wait_legacy_quiescent(LEGACY_QUIESCENCE_LIMIT),
        0,
        "el contador legacy debe partir en cero"
    );
    guard
}

/// Fallo de una carga legacy antes o durante el spawn.
#[derive(Debug)]
pub(crate) enum LegacySpawnError {
    /// El límite es cero o no quedan cupos.
    LimitReached,
    /// El sistema no pudo crear el hilo.
    Spawn(io::Error),
}

/// Permit del cupo legacy.
///
/// Se adquiere antes de tocar `L_write` o de crear el hilo y se mueve al
/// closure. Su `Drop` libera el cupo exactamente una vez, también si
/// `Builder::spawn` destruye el closure al fallar (G-2).
pub(crate) struct LegacyPermit {
    released: AtomicBool,
}

impl LegacyPermit {
    fn new() -> Self {
        Self {
            released: AtomicBool::new(false),
        }
    }

    /// Libera el cupo de forma idempotente.
    pub(crate) fn release(&mut self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let previous = ACTIVE_LEGACY_THREADS.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous > 0, "el contador legacy nunca baja de cero");
        #[cfg(test)]
        {
            // Con el mutex tomado, el aviso no se pierde entre la lectura del
            // contador y la espera de `wait_legacy_quiescent`.
            let (lock, released) = &LEGACY_RELEASED;
            let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
            released.notify_all();
        }
    }
}

impl Drop for LegacyPermit {
    fn drop(&mut self) {
        self.release();
    }
}

/// Hilos legacy vivos ahora mismo.
pub(crate) fn active_legacy_threads() -> usize {
    ACTIVE_LEGACY_THREADS.load(Ordering::Acquire)
}

/// Reserva atómica de un cupo legacy.
///
/// `limit == 0` desactiva la API (D-B-8) y devuelve `None`. Sin cupo también
/// devuelve `None` sin tocar el contador.
pub(crate) fn try_acquire_legacy_permit(limit: usize) -> Option<LegacyPermit> {
    if limit == 0 {
        return None;
    }
    ACTIVE_LEGACY_THREADS
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
            (active < limit).then_some(active + 1)
        })
        .ok()
        .map(|_| LegacyPermit::new())
}

/// Crea un hilo legacy con el cupo reservado y el spawn inyectable.
///
/// El permit vive dentro del closure entregado al spawner:
///
/// - si el spawn tiene éxito, el closure (y el permit) pasan al hilo y se
///   liberan al terminar o al entrar en panic;
/// - si el spawn falla, el spawner destruye el closure y el `Drop` del permit
///   libera el cupo una sola vez;
/// - si el límite rechaza antes del spawn, el closure se destruye al salir sin
///   haber reservado nada.
pub(crate) fn spawn_legacy_with<F, S>(
    limit: usize,
    body: F,
    spawn: S,
) -> Result<(), LegacySpawnError>
where
    F: FnOnce() + Send + 'static,
    S: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> io::Result<()>,
{
    let Some(permit) = try_acquire_legacy_permit(limit) else {
        return Err(LegacySpawnError::LimitReached);
    };
    let guarded: Box<dyn FnOnce() + Send + 'static> = Box::new(move || {
        let _permit = permit;
        body();
    });
    spawn(guarded).map_err(LegacySpawnError::Spawn)
}

/// Crea un hilo legacy con nombre usando el spawn real del sistema.
pub(crate) fn spawn_legacy<F>(name: &str, limit: usize, body: F) -> Result<(), LegacySpawnError>
where
    F: FnOnce() + Send + 'static,
{
    spawn_legacy_with(limit, body, |job| {
        thread::Builder::new()
            .name(name.to_owned())
            .spawn(job)
            .map(|_| ())
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::sync::{Arc, MutexGuard};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn test_guard() -> MutexGuard<'static, ()> {
        super::legacy_test_guard()
    }

    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// El límite rechaza sin spawn y el closure se destruye al salir.
    #[test]
    fn limit_rejects_without_reserving() {
        let _guard = test_guard();
        let dropped = Arc::new(AtomicUsize::new(0));
        let counter = DropCounter(Arc::clone(&dropped));
        let result = spawn_legacy_with(
            0,
            move || {
                let _keep = counter;
            },
            |_job| panic!("no debe llamarse al spawner"),
        );
        assert!(matches!(result, Err(LegacySpawnError::LimitReached)));
        assert_eq!(active_legacy_threads(), 0);
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            1,
            "el body se libera al volver"
        );
    }

    /// El cupo se reserva antes del spawn y la liberación es idempotente.
    #[test]
    fn permit_limit_and_idempotent_release() {
        let _guard = test_guard();
        let mut first = try_acquire_legacy_permit(1).expect("primer cupo");
        assert_eq!(active_legacy_threads(), 1);
        assert!(
            try_acquire_legacy_permit(1).is_none(),
            "el límite de 1 rechaza el segundo cupo"
        );

        first.release();
        assert_eq!(active_legacy_threads(), 0);
        first.release();
        assert_eq!(active_legacy_threads(), 0, "release es idempotente");
        drop(first);
        assert_eq!(active_legacy_threads(), 0, "Drop no libera dos veces");
    }

    /// El hilo real libera el cupo al terminar y el límite se respeta mientras
    /// vive.
    #[test]
    fn spawned_thread_releases_permit_on_exit() {
        let _guard = test_guard();
        let (handle_tx, handle_rx) = mpsc::channel::<JoinHandle<()>>();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        spawn_legacy_with(
            1,
            move || {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(TIMEOUT);
            },
            move |job| {
                let handle = thread::spawn(job);
                let _ = handle_tx.send(handle);
                Ok(())
            },
        )
        .expect("spawn aceptado");

        let handle = handle_rx.recv_timeout(TIMEOUT).expect("join handle");
        started_rx.recv_timeout(TIMEOUT).expect("hilo arranca");
        assert_eq!(active_legacy_threads(), 1);
        assert!(
            try_acquire_legacy_permit(1).is_none(),
            "mientras el hilo vive no hay cupo"
        );

        let _ = release_tx.send(());
        handle.join().expect("join legacy");
        assert_eq!(active_legacy_threads(), 0);
    }

    /// Un panic en el hilo legacy libera el cupo una sola vez.
    #[test]
    fn panic_in_legacy_thread_releases_permit() {
        let _guard = test_guard();
        let (handle_tx, handle_rx) = mpsc::channel::<JoinHandle<()>>();
        let (started_tx, started_rx) = mpsc::channel();
        let (panic_tx, panic_rx) = mpsc::channel();

        spawn_legacy_with(
            1,
            move || {
                let _ = started_tx.send(());
                panic_rx
                    .recv_timeout(TIMEOUT)
                    .expect("el test habilita el panic");
                panic!("boom legacy");
            },
            move |job| {
                let handle = thread::spawn(job);
                let _ = handle_tx.send(handle);
                Ok(())
            },
        )
        .expect("spawn aceptado");

        let handle = handle_rx.recv_timeout(TIMEOUT).expect("join handle");
        started_rx.recv_timeout(TIMEOUT).expect("hilo arranca");
        assert_eq!(active_legacy_threads(), 1);
        panic_tx.send(()).expect("el hilo legacy espera");
        assert!(handle.join().is_err(), "el panic se observa en el join");
        assert_eq!(active_legacy_threads(), 0);
    }

    /// G-2 — fallo de spawn inyectado: el closure se destruye dentro del
    /// spawner y el permit se libera exactamente una vez.
    #[test]
    fn injected_spawn_failure_releases_once() {
        let _guard = test_guard();
        let dropped = Arc::new(AtomicUsize::new(0));
        let counter = DropCounter(Arc::clone(&dropped));
        let (spawn_called_tx, spawn_called_rx) = mpsc::channel();

        let result = spawn_legacy_with(
            1,
            move || {
                let _keep = counter;
            },
            move |job| {
                // `Builder::spawn` destruye el closure al fallar; el hook lo
                // imita explícitamente.
                drop(job);
                let _ = spawn_called_tx.send(());
                Err(io::Error::other("spawn legacy inyectado"))
            },
        );

        spawn_called_rx
            .recv_timeout(TIMEOUT)
            .expect("spawner llamado");
        assert!(matches!(result, Err(LegacySpawnError::Spawn(_))));
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "el closure se destruye");
        assert_eq!(
            active_legacy_threads(),
            0,
            "el permit se libera una sola vez"
        );
    }

    /// P034 — la publicación del resultado ocurre ANTES de soltar el permiso:
    /// hay una ventana en la que el resultado ya es visible y el contador sigue
    /// en uno. Es el orden por diseño del hilo legacy; un test que solo espera
    /// la publicación puede salir dentro de esa ventana.
    #[test]
    fn p034_published_result_still_holds_the_permit() {
        let _guard = test_guard();
        let (published_tx, published_rx) = mpsc::channel();
        let (proceed_tx, proceed_rx) = mpsc::channel::<()>();
        spawn_legacy("nui-legacy-p034", 1, move || {
            let _ = published_tx.send(());
            let _ = proceed_rx.recv();
        })
        .expect("spawn legacy aceptado");
        published_rx.recv_timeout(TIMEOUT).expect("publicado");
        assert_eq!(
            active_legacy_threads(),
            1,
            "resultado publicado y permiso todavía retenido"
        );
        proceed_tx.send(()).expect("continuar");
        assert_eq!(wait_legacy_quiescent(TIMEOUT), 0);
    }

    /// P034 — la espera de quiescencia no devuelve mientras el hilo retiene su
    /// permiso y devuelve cero en cuanto lo suelta, sin sondeo ni sleeps.
    #[test]
    fn p034_quiescence_waits_for_the_release_event() {
        let _guard = test_guard();
        let (published_tx, published_rx) = mpsc::channel();
        let (proceed_tx, proceed_rx) = mpsc::channel::<()>();
        spawn_legacy("nui-legacy-p034", 1, move || {
            let _ = published_tx.send(());
            let _ = proceed_rx.recv();
        })
        .expect("spawn legacy aceptado");
        published_rx.recv_timeout(TIMEOUT).expect("publicado");

        let (entered_tx, entered_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let _ = entered_tx.send(());
            let _ = done_tx.send(wait_legacy_quiescent(TIMEOUT));
        });
        entered_rx.recv_timeout(TIMEOUT).expect("espera iniciada");
        assert!(
            done_rx.try_recv().is_err(),
            "con el permiso retenido la espera no puede haber terminado"
        );
        proceed_tx.send(()).expect("continuar");
        assert_eq!(done_rx.recv_timeout(TIMEOUT).expect("termina"), 0);
        waiter.join().expect("join del esperador");
    }

    /// P034 — la espera no oculta una fuga real: con el permiso retenido el
    /// plazo vence y el valor devuelto es distinto de cero.
    #[test]
    fn p034_quiescence_still_reports_a_leaked_permit() {
        let _guard = test_guard();
        let mut leaked = try_acquire_legacy_permit(1).expect("cupo");
        assert_eq!(wait_legacy_quiescent(Duration::from_millis(50)), 1);
        leaked.release();
        assert_eq!(wait_legacy_quiescent(Duration::ZERO), 0);
    }

    /// P034 — un permiso liberado dos veces no avisa ni descuenta dos veces.
    #[test]
    fn p034_double_release_does_not_underflow_the_counter() {
        let _guard = test_guard();
        let mut permit = try_acquire_legacy_permit(2).expect("cupo");
        let _other = try_acquire_legacy_permit(2).expect("segundo cupo");
        permit.release();
        permit.release();
        drop(permit);
        assert_eq!(active_legacy_threads(), 1, "solo el primero se liberó");
    }
}
