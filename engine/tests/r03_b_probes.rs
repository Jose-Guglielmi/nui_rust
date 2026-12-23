//! Sondas R03-B — caracterización de `Resource` (b1–b4).
//!
//! `b1`/`b3`/`b4` documentan la semántica heredada vigente; `b2` verifica la
//! corrección D-B-2 (`start` en `Loading` es no-op y no abre época). Cada sonda
//! imprime una línea `R03-B-SONDA <id> ...`. Son exclusivas de test: no se
//! toca producción. No usan `sleep` para ordenar: canales `mpsc`, contadores
//! atómicos y `wait_until` con techo (solo watchdog). Un guard RAII libera al
//! worker aunque una aserción falle, para no dejar hilos bloqueados.
//!
//! Limitaciones de observabilidad (API pública):
//! * La época y el `Arc` de la señal interna son privados: la finalización del
//!   worker se infiere de la publicación y de canales enviados desde la task.
//! * `load_with` no expone join ni cancelación.

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{Resource, ResourceState, StateRuntime};

/// Techo de todas las esperas. Solo evita que un fallo cuelgue el binario.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Libera al worker bloqueado en `release_rx` al salir del test, incluso por
/// pánico de una aserción. `release()` permite liberarlo antes de tiempo.
struct WorkerRelease {
    release: Option<mpsc::Sender<()>>,
}

impl WorkerRelease {
    fn new(release: mpsc::Sender<()>) -> Self {
        Self {
            release: Some(release),
        }
    }

    fn release(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

impl Drop for WorkerRelease {
    fn drop(&mut self) {
        self.release();
    }
}

/// Avisa por canal cuando se destruye. Sirve para demostrar que el closure
/// rechazado por `load_with` se libera sin ejecutarse (b1) y que un valor
/// descartado por época obsoleta se destruye (b2).
struct DropNotice {
    id: &'static str,
    dropped: Option<mpsc::Sender<()>>,
}

impl DropNotice {
    fn new(id: &'static str, dropped: mpsc::Sender<()>) -> Self {
        Self {
            id,
            dropped: Some(dropped),
        }
    }

    fn silent(id: &'static str) -> Self {
        Self { id, dropped: None }
    }
}

impl Clone for DropNotice {
    fn clone(&self) -> Self {
        // El clon no hereda el emisor: solo la instancia original avisa.
        Self::silent(self.id)
    }
}

impl PartialEq for DropNotice {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl fmt::Debug for DropNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DropNotice").field("id", &self.id).finish()
    }
}

impl Drop for DropNotice {
    fn drop(&mut self) {
        if let Some(dropped) = self.dropped.take() {
            let _ = dropped.send(());
        }
    }
}

/// Espera acotada con `yield_now`; el techo es watchdog, nunca sincronización.
fn wait_until(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if predicate() {
            return true;
        }
        thread::yield_now();
    }
    predicate()
}

/// b1 — una segunda `load_with` con la primera carga en vuelo devuelve
/// `false`, no lanza un worker nuevo y libera las capturas del closure
/// rechazado sin ejecutarlo.
#[test]
fn b1_second_load_with_drops_captures() {
    let resource = Resource::<&'static str, String>::new();
    let workers = Arc::new(AtomicUsize::new(0));
    let executed = Arc::new(AtomicUsize::new(0));

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let mut release = WorkerRelease::new(release_tx);

    let workers_first = Arc::clone(&workers);
    assert!(
        resource.load_with(move || {
            workers_first.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok("A")
        }),
        "la primera carga arranca"
    );
    started_rx
        .recv_timeout(TIMEOUT)
        .expect("el primer worker entra en task");
    assert!(resource.is_loading(), "la máquina queda en Loading");
    assert_eq!(workers.load(Ordering::SeqCst), 1);

    let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
    let executed_rejected = Arc::clone(&executed);
    // La captura observable se crea ANTES del closure: si `load_with` rechaza
    // la llamada, el closure se destruye sin ejecutarse y el `DropNotice`
    // avisa igualmente de que sus capturas se liberaron.
    let notice = DropNotice::new("rechazado", dropped_tx);
    let accepted = resource.load_with(move || {
        executed_rejected.fetch_add(1, Ordering::SeqCst);
        let _keep = notice;
        Ok("B")
    });

    assert!(
        !accepted,
        "la segunda carga se rechaza: ya había una en vuelo"
    );
    assert_eq!(
        workers.load(Ordering::SeqCst),
        1,
        "no se lanzó un segundo worker"
    );
    assert_eq!(
        executed.load(Ordering::SeqCst),
        0,
        "el closure rechazado no se ejecutó"
    );
    dropped_rx
        .recv_timeout(TIMEOUT)
        .expect("las capturas del closure rechazado se liberaron al volver");

    release.release();
    assert!(
        wait_until(|| !resource.is_loading(), TIMEOUT),
        "el primer worker publica al liberarlo"
    );
    assert_eq!(resource.snapshot(), ResourceState::Ready("A"));

    println!(
        "R03-B-SONDA b1 segunda_aceptada=false workers={} closure_ejecutado={} \
         capturas_liberadas=true estado_final={:?}",
        workers.load(Ordering::SeqCst),
        executed.load(Ordering::SeqCst),
        resource.snapshot()
    );
}

/// b2 — `start()` durante una carga (D-B-2): no transita (devuelve `false`) y
/// **no** abre época nueva. El worker de A sigue siendo el vuelo vigente, así
/// que al liberarlo publica su resultado y la máquina no queda huérfana en
/// `Loading`.
#[test]
fn b2_start_while_loading_is_noop() {
    let resource = Resource::<DropNotice, String>::new();

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (dropped_tx, _dropped_rx) = mpsc::channel::<()>();
    let mut release = WorkerRelease::new(release_tx);

    assert!(
        resource.load_with(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok(DropNotice::new("A", dropped_tx))
        }),
        "la carga A arranca"
    );
    started_rx
        .recv_timeout(TIMEOUT)
        .expect("el worker de A entra en task");
    assert!(resource.is_loading());

    assert!(
        !resource.start(),
        "start sobre Loading no transita en la máquina"
    );
    assert_eq!(
        resource.snapshot(),
        ResourceState::Loading,
        "la máquina sigue en Loading tras start"
    );

    release.release();
    assert!(
        wait_until(|| !resource.is_loading(), TIMEOUT),
        "el vuelo de A sigue vigente y publica al liberarlo"
    );
    assert_eq!(
        resource.snapshot(),
        ResourceState::Ready(DropNotice::silent("A")),
        "start en Loading no invalida al worker ni deja Loading huérfano"
    );
    assert_eq!(resource.value(), Some(DropNotice::silent("A")));

    println!(
        "R03-B-SONDA b2 start_retorno=false epoca_abierta=false \
         estado_final=Ready(A) loading_huerfano=false"
    );
}

/// b3 — el worker no depende de los handles de usuario: soltar el `Resource`
/// y la `Subscription` no detiene el trabajo; el worker termina y publica en
/// la señal compartida, sin ejecutar callbacks.
#[test]
fn b3_worker_survives_all_user_handles() {
    let resource = Resource::<&'static str, String>::new();
    let callback_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&callback_hits);
    let subscription = resource.state().subscribe(move |_state| {
        hits.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(resource.state().subscriber_count(), 1);

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (task_done_tx, task_done_rx) = mpsc::channel::<()>();
    let mut release = WorkerRelease::new(release_tx);

    assert!(resource.load_with(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        let _ = task_done_tx.send(());
        Ok("A")
    }));
    started_rx
        .recv_timeout(TIMEOUT)
        .expect("el worker entra en task");

    // Se cancela el interés y se suelta el handle principal. El clon de la
    // señal queda solo para observar la publicación (la API pública no ofrece
    // otra forma de leer un Resource ya soltado).
    drop(subscription);
    assert_eq!(
        resource.state().subscriber_count(),
        0,
        "soltar la Subscription cancela el interés"
    );
    let state_signal = resource.state().clone();
    drop(resource);

    release.release();
    task_done_rx
        .recv_timeout(TIMEOUT)
        .expect("el worker termina su task aunque no queden handles Resource");
    assert!(
        wait_until(
            || matches!(state_signal.get(), ResourceState::Ready("A")),
            TIMEOUT
        ),
        "el worker publica aunque el Resource de usuario ya se soltó"
    );

    let runtime = StateRuntime::new();
    for _ in 0..16 {
        if !runtime.drain() {
            break;
        }
    }
    assert_eq!(
        callback_hits.load(Ordering::SeqCst),
        0,
        "ningún callback corre después de soltar la Subscription"
    );

    println!(
        "R03-B-SONDA b3 worker_corre_hasta_final=true publica=true callbacks=0 \
         resource_handle_soltado=true subscription_soltada=true"
    );
}

/// b4 — con `E` genérico, el panic del worker exige `E: From<String>`: se
/// publica `Failed(E::from("worker panicked"))` con UNA conversión y la
/// máquina sale de `Loading`. Caracteriza el único camino que puede construir
/// un `E` hoy (el heredado `load_with`).
#[test]
fn b4_panic_requires_from_string() {
    static PANIC_CONVERSIONS: AtomicUsize = AtomicUsize::new(0);

    #[derive(Clone, Debug, PartialEq)]
    struct CountingError {
        message: String,
    }

    impl From<String> for CountingError {
        fn from(message: String) -> Self {
            PANIC_CONVERSIONS.fetch_add(1, Ordering::SeqCst);
            Self { message }
        }
    }

    PANIC_CONVERSIONS.store(0, Ordering::SeqCst);
    let resource = Resource::<&'static str, CountingError>::new();

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let mut release = WorkerRelease::new(release_tx);

    assert!(
        resource.load_with(move || -> Result<&'static str, CountingError> {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            panic!("panic simulado de la sonda R03-B b4");
        }),
        "la carga con panic arranca"
    );
    started_rx
        .recv_timeout(TIMEOUT)
        .expect("el worker entra en task antes de paniquear");
    release.release();

    assert!(
        wait_until(|| !resource.is_loading(), TIMEOUT),
        "el supervisor de panic saca a la máquina de Loading"
    );
    match resource.snapshot() {
        ResourceState::Failed(error) => assert_eq!(
            error.message, "worker panicked",
            "el panic se publica con el mensaje heredado"
        ),
        other => panic!("se esperaba Failed, se observó {other:?}"),
    }
    assert_eq!(
        PANIC_CONVERSIONS.load(Ordering::SeqCst),
        1,
        "el motor construyó E exactamente una vez desde String"
    );

    println!(
        "R03-B-SONDA b4 panic=Failed(worker_panicked) conversiones_from_string={} \
         salida_de_loading=true",
        PANIC_CONVERSIONS.load(Ordering::SeqCst)
    );
}
