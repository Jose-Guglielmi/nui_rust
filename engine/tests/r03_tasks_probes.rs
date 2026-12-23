//! Sondas R03.3 — máquina de tareas de `Resource` (caracterización, no fixes).
//!
//! Cada sonda imprime una línea `R03-SONDA <id> ...` y pasa con el
//! comportamiento ACTUAL del engine, incluidos sus defectos. Todas están
//! `#[ignore]` para no alterar la suite por defecto.
//!
//! Coordinación determinista: canales `mpsc` y `AtomicUsize`; ningún `sleep`
//! decide el orden. Los `wait_until` usan `yield_now` y un techo temporal que
//! solo actúa como watchdog (nunca como sincronización).
//!
//! Limitaciones de observabilidad (API pública únicamente):
//! * La época interna de `Resource` y el `Arc` de su señal son privados: no se
//!   puede medir `Arc::strong_count` de lo que retiene el worker.
//! * `load_with` no expone join ni cancelación; la finalización del hilo se
//!   infiere del estado publicado por el worker.

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{Resource, ResourceState, StateRuntime};

/// Valor con una señal de Drop: el worker lo publica al resolver; si su
/// resultado se descarta por época obsoleta, el `Drop` avisa de forma
/// determinista que el worker YA intentó publicar (sin sleeps ni joins).
struct FinishSignal {
    id: &'static str,
    done: Option<mpsc::Sender<()>>,
}

impl FinishSignal {
    fn new(id: &'static str, done: mpsc::Sender<()>) -> Self {
        Self {
            id,
            done: Some(done),
        }
    }

    fn silent(id: &'static str) -> Self {
        Self { id, done: None }
    }
}

impl Clone for FinishSignal {
    fn clone(&self) -> Self {
        // El clon NO hereda el emisor: solo la instancia original avisa una vez.
        Self::silent(self.id)
    }
}

impl PartialEq for FinishSignal {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl fmt::Debug for FinishSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FinishSignal")
            .field("id", &self.id)
            .finish()
    }
}

impl Drop for FinishSignal {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(());
        }
    }
}

/// Espera acotada a que `predicate` sea true. `yield_now` evita sleeps; el
/// techo solo impide que un defecto cuelgue el proceso padre.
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

/// T1 — ráfaga de 20 `load_with` con la primera carga bloqueada: ¿cuántas
/// arrancan y cuántos workers se lanzan?
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_t1_burst_load_with() {
    let resource = Resource::<&'static str, String>::new();
    let workers = Arc::new(AtomicUsize::new(0));
    let workers_worker = Arc::clone(&workers);

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();

    assert!(
        resource.load_with(move || {
            workers_worker.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok("A")
        }),
        "la primera carga arranca"
    );
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el worker de la primera carga debe entrar en task");
    assert!(resource.is_loading(), "la máquina queda en Loading");

    let mut accepted = 1usize;
    for _ in 0..19 {
        if resource.load_with(|| Ok("X")) {
            accepted += 1;
        }
    }

    assert_eq!(accepted, 1, "solo la primera llamada devuelve true");
    assert_eq!(
        workers.load(Ordering::SeqCst),
        1,
        "no se lanzó ningún worker adicional"
    );
    assert_eq!(
        resource.snapshot(),
        ResourceState::Loading,
        "la máquina sigue en Loading durante la ráfaga"
    );

    let _ = release_tx.send(());
    assert!(
        wait_until(|| !resource.is_loading(), Duration::from_secs(5)),
        "el worker liberado debe publicar"
    );
    assert_eq!(resource.snapshot(), ResourceState::Ready("A"));

    println!(
        "R03-SONDA T1 exitos={accepted} workers={} estado_final={:?}",
        workers.load(Ordering::SeqCst),
        resource.snapshot()
    );
}

/// T2 — contrato vigente (D-B-2): `start()` sobre una carga en vuelo no abre
/// época. Retorna `false`, la carga sigue siendo la vigente y publica su
/// resultado: la máquina no queda colgada en Loading.
#[test]
fn r03_t2_start_durante_loading_no_reemplaza_la_carga() {
    let resource = Resource::<&'static str, String>::new();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    assert!(resource.load_with(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        Ok("A")
    }));
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("A llega a task");

    for _ in 0..3 {
        assert!(!resource.start(), "ya estaba en Loading");
    }
    assert_eq!(resource.snapshot(), ResourceState::Loading);

    let _ = release_tx.send(());
    assert!(
        wait_until(|| !resource.is_loading(), Duration::from_secs(5)),
        "la carga en curso publica aunque se haya llamado a start"
    );
    assert_eq!(resource.snapshot(), ResourceState::Ready("A"));
    assert!(!resource.resolve("B"), "no quedó ningún vuelo abierto");
    assert_eq!(resource.value(), Some("A"));
}

/// T2 histórica — resultado obsoleto: `start()` sobre una carga en vuelo abre
/// época nueva; el resultado del primer worker se descarta y la máquina queda
/// colgada en Loading hasta que alguien publique manualmente.
///
/// Describe el motor ANTERIOR a la decisión D-B-2, que corrigió justamente ese
/// defecto. Se conserva sin cambios como evidencia de él. Hoy el valor de A se
/// publica en vez de descartarse, así que la espera de su `Drop` vence: es lo
/// que declara `should_panic`. El contrato vigente lo prueba
/// [`r03_t2_start_durante_loading_no_reemplaza_la_carga`].
#[test]
#[ignore = "sonda histórica: el contrato que describe se corrigió con D-B-2"]
#[should_panic(expected = "A intentó publicar y su valor fue descartado")]
fn r03_t2_stale_result_leaves_loading() {
    let resource = Resource::<FinishSignal, String>::new();

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (dropped_tx, dropped_rx) = mpsc::channel::<()>();

    assert!(
        resource.load_with(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok(FinishSignal::new("A", dropped_tx))
        }),
        "la carga A arranca"
    );
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("A llega a task");

    assert!(
        !resource.start(),
        "start sobre Loading no transita, pero abre época nueva"
    );

    let _ = release_tx.send(());
    dropped_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("A intentó publicar y su valor fue descartado");

    assert_eq!(
        resource.snapshot(),
        ResourceState::Loading,
        "el resultado obsoleto no pisa la máquina: queda colgada en Loading"
    );
    assert!(resource.is_loading());
    assert_eq!(resource.value(), None, "A no publicó ningún valor");

    assert!(
        resource.resolve(FinishSignal::silent("B")),
        "el vuelo vigente (post-start) sí puede publicar manualmente"
    );
    assert_eq!(
        resource.snapshot(),
        ResourceState::Ready(FinishSignal::silent("B"))
    );

    println!(
        "R03-SONDA T2 start_retorno=false resultado_obsoleto=descartado \
         estado_tras_liberar=Loading recuperacion_manual=Ready(B)"
    );
}

/// T3 — interés vs trabajo: se suelta la `Subscription` y el handle
/// `Resource` con el worker bloqueado. El worker corre igual hasta el final y
/// publica, pero el callback ya no se ejecuta.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_t3_drop_interest_keeps_work() {
    let resource = Resource::<&'static str, String>::new();
    let callback_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&callback_hits);
    let subscription = resource.state().subscribe(move |_state| {
        hits.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(
        resource.state().subscriber_count(),
        1,
        "la suscripción nace registrada"
    );

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (task_done_tx, task_done_rx) = mpsc::channel::<()>();

    assert!(resource.load_with(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        let _ = task_done_tx.send(());
        Ok("A")
    }));
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el worker llega a task");

    // Se cancela el interés y se suelta el handle principal: el worker sigue
    // vivo con su clon interno del Resource/señal.
    drop(subscription);
    assert_eq!(
        resource.state().subscriber_count(),
        0,
        "soltar la Subscription cancela el interés"
    );
    let state_signal = resource.state().clone();
    drop(resource);

    let _ = release_tx.send(());
    task_done_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el worker termina su task aunque no haya interés");
    assert!(
        wait_until(
            || matches!(state_signal.get(), ResourceState::Ready("A")),
            Duration::from_secs(5)
        ),
        "el worker publica el resultado aunque el Resource ya se soltó"
    );

    let runtime = StateRuntime::new();
    let _ = runtime.drain();
    assert_eq!(
        callback_hits.load(Ordering::SeqCst),
        0,
        "ningún callback corre después de soltar la Subscription"
    );

    println!(
        "R03-SONDA T3 worker_corre_hasta_final=true publica=true callbacks=0 \
         arc_strong_count=no_observable"
    );
}

/// T4 — error y pánico en el worker: estados y mensajes resultantes.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_t4_worker_error_and_panic() {
    let error_resource = Resource::<&'static str, String>::new();
    let (error_started_tx, error_started_rx) = mpsc::channel::<()>();
    let (error_release_tx, error_release_rx) = mpsc::channel::<()>();
    assert!(error_resource.load_with(move || {
        let _ = error_started_tx.send(());
        let _ = error_release_rx.recv();
        Err(String::from("boom"))
    }));
    error_started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("worker de error llega a task");
    let _ = error_release_tx.send(());
    assert!(wait_until(
        || !error_resource.is_loading(),
        Duration::from_secs(5)
    ));
    assert_eq!(
        error_resource.snapshot(),
        ResourceState::Failed(String::from("boom"))
    );

    let panic_resource = Resource::<&'static str, String>::new();
    let (panic_started_tx, panic_started_rx) = mpsc::channel::<()>();
    let (panic_release_tx, panic_release_rx) = mpsc::channel::<()>();
    assert!(
        panic_resource.load_with(move || -> Result<&'static str, String> {
            let _ = panic_started_tx.send(());
            let _ = panic_release_rx.recv();
            panic!("fallo simulado de la sonda R03");
        })
    );
    panic_started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("worker de pánico llega a task");
    let _ = panic_release_tx.send(());
    assert!(wait_until(
        || !panic_resource.is_loading(),
        Duration::from_secs(5)
    ));
    assert_eq!(
        panic_resource.snapshot(),
        ResourceState::Failed(String::from("worker panicked"))
    );

    println!(
        "R03-SONDA T4 error={:?} panic={:?}",
        error_resource.snapshot(),
        panic_resource.snapshot()
    );
}

/// T5 — no hay deadline: un worker que nunca termina salvo liberación deja la
/// máquina en Loading indefinidamente. La API no expone cancelación ni
/// timeout; se libera al final para no colgar la sonda.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_t5_no_deadline_no_cancel() {
    let resource = Resource::<&'static str, String>::new();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    assert!(resource.load_with(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        Ok("fin")
    }));
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el worker llega a task");

    // Barrido acotado (sin sleeps): no hay transición ni API que la provoque.
    let mut siguio_en_loading = true;
    for _ in 0..100_000 {
        if !resource.is_loading() {
            siguio_en_loading = false;
            break;
        }
        thread::yield_now();
    }
    assert!(
        siguio_en_loading,
        "sin liberación externa la máquina permanece en Loading"
    );

    let _ = release_tx.send(());
    assert!(wait_until(
        || !resource.is_loading(),
        Duration::from_secs(5)
    ));
    assert_eq!(resource.snapshot(), ResourceState::Ready("fin"));

    println!(
        "R03-SONDA T5 cancel_api=false timeout_api=false sin_deadline=Loading \
         tras_liberar=Ready"
    );
}

/// T6 — drop del runtime con worker vivo: el hilo no depende del runtime (el
/// hub sigue vivo por la señal); publica sin pánico y un runtime nuevo puede
/// drenar la notificación.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_t6_drop_runtime_with_live_worker() {
    let runtime = StateRuntime::new();
    let resource = Resource::<&'static str, String>::new();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (task_done_tx, task_done_rx) = mpsc::channel::<()>();

    assert!(resource.load_with(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        let _ = task_done_tx.send(());
        Ok("A")
    }));
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el worker llega a task");

    drop(runtime);
    let _ = release_tx.send(());
    task_done_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el worker termina su task tras soltar el runtime");
    assert!(
        wait_until(|| !resource.is_loading(), Duration::from_secs(5)),
        "el worker publica pese al runtime soltado"
    );
    assert_eq!(resource.snapshot(), ResourceState::Ready("A"));

    let runtime_nuevo = StateRuntime::new();
    assert!(
        runtime_nuevo.drain(),
        "la notificación encolada sigue drenable por un runtime nuevo"
    );

    println!(
        "R03-SONDA T6 runtime_soltado=no_panic worker_publica=true \
         hilo_join=no_observable estado=Ready"
    );
}
