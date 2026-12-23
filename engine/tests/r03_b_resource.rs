//! R03-B — tramo 1 del núcleo de `Resource`: apertura atómica de vuelo, época
//! monótona y `ManualFlight` con época capturada (D-B-2, D-B-12, H-3).
//!
//! Todas las esperas son deterministas (barreras, `Condvar` y `yield_now`);
//! `TIMEOUT` es solo watchdog para no colgar el binario si una aserción falla.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex, MutexGuard, Once, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{
    Admission, PoolConfig, RejectReason, Resource, ResourceState, StateRuntime, TaskHandle,
    TaskOptions, TaskOutcome, TaskPhase, default_executor, install_default_executor,
};

const TIMEOUT: Duration = Duration::from_secs(5);

/// Serializa estos tests: comparten el ejecutor por defecto del proceso.
static SERIAL: Mutex<()> = Mutex::new(());
static INIT: Once = Once::new();

fn setup() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    INIT.call_once(|| {
        let _ = install_default_executor(PoolConfig {
            workers: 4,
            queue_capacity: 64,
            legacy_threads: 8,
        });
    });
    guard
}

fn admitted(admission: Admission) -> TaskHandle {
    match admission {
        Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
        Admission::Rejected(reason) => panic!("admisión rechazada: {reason:?}"),
    }
}

/// Puerta compartida por closures; se abre en el `Drop` del guard aunque el
/// test paniquee (evita workers colgados entre tests).
struct Gate {
    open: Mutex<bool>,
    wake: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(false),
            wake: Condvar::new(),
        })
    }

    fn wait(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        while !*open {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "Gate: timeout");
            let (guard, _) = self
                .wake
                .wait_timeout(open, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            open = guard;
        }
    }

    fn open(&self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        *open = true;
        self.wake.notify_all();
    }
}

struct GateGuard(Arc<Gate>);

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.0.open();
    }
}

struct Counter {
    current: AtomicUsize,
    maximum: AtomicUsize,
}

impl Counter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            current: AtomicUsize::new(0),
            maximum: AtomicUsize::new(0),
        })
    }

    fn enter(&self) -> usize {
        let now = self.current.fetch_add(1, Ordering::SeqCst) + 1;
        self.maximum.fetch_max(now, Ordering::SeqCst);
        now
    }

    fn leave(&self) {
        self.current.fetch_sub(1, Ordering::SeqCst);
    }
}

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

/// b44 — `begin_load` (vía `load_with`) concurrente es atómico: exactamente un
/// llamador abre el vuelo y el resto no incrementa la época. La prueba lo
/// observa de forma externa: si un perdedor avanzara la época, el resultado del
/// ganador se descartaría y la máquina quedaría `Loading` (huérfana).
#[test]
fn b44_begin_load_concurrent_single_flight() {
    const CALLERS: usize = 8;

    let resource = Arc::new(Resource::<usize, String>::new());
    let start = Arc::new(Barrier::new(CALLERS + 1));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let accepted_value = Arc::new(Mutex::new(None::<usize>));

    let mut callers = Vec::with_capacity(CALLERS);
    for index in 0..CALLERS {
        let resource = Arc::clone(&resource);
        let start = Arc::clone(&start);
        let gate = Arc::clone(&gate);
        let accepted_value = Arc::clone(&accepted_value);
        callers.push(thread::spawn(move || {
            start.wait();
            let task_gate = Arc::clone(&gate);
            let accepted = resource.load_with(move || {
                // El ganador retiene su vuelo hasta que TODOS los llamadores
                // hayan intentado abrir: sin esto el estado podría volver a
                // estable y aceptar una segunda carga secuencial.
                let (lock, cvar) = &*task_gate;
                let mut open = lock.lock().unwrap_or_else(|poison| poison.into_inner());
                while !*open {
                    open = cvar.wait(open).unwrap_or_else(|poison| poison.into_inner());
                }
                Ok(index)
            });
            if accepted {
                *accepted_value
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(index);
            }
            accepted
        }));
    }

    // Todos los llamadores intentan abrir a la vez; el ganador mantiene
    // `Loading` mientras los demás pasan por `begin_load`.
    start.wait();
    let mut accepted_count = 0;
    for caller in callers {
        if caller.join().expect("join del llamador") {
            accepted_count += 1;
        }
    }
    assert_eq!(
        accepted_count, 1,
        "exactamente un begin_load gana; el resto no abre época"
    );

    // Libera al worker ganador y comprueba que su resultado publica.
    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap_or_else(|poison| poison.into_inner()) = true;
        cvar.notify_all();
    }
    assert!(
        wait_until(|| !resource.is_loading(), TIMEOUT),
        "el ganador publica: el perdedor no dejó un Loading huérfano"
    );
    let winner = accepted_value
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .expect("hubo un llamador aceptado");
    assert_eq!(resource.snapshot(), ResourceState::Ready(winner));
}

/// b51 — un `ManualFlight` obsoleto no publica: si otra apertura avanzó la
/// época, `resolve`/`fail` devuelven `false` sin tocar el estado. El `Drop` sin
/// publicar tampoco cambia nada.
#[test]
fn b51_manual_flight_stale_epoch() {
    fn assert_send<T: Send>(_: &T) {}

    let resource = Resource::<&'static str, String>::new();

    let stale = resource.start_flight().expect("abre el primer vuelo");
    assert_send(&stale);
    assert!(resource.is_loading());
    assert!(
        resource.start_flight().is_none(),
        "en Loading no se abre otro vuelo"
    );

    // Publicación histórica: deja el estado estable sin consumir la época del
    // vuelo; luego una apertura nueva la avanza.
    assert!(resource.resolve("historico"));
    assert_eq!(resource.snapshot(), ResourceState::Ready("historico"));
    let current = resource.start_flight().expect("abre el vuelo vigente");

    assert!(
        !stale.resolve("viejo"),
        "ManualFlight obsoleto no publica el valor"
    );
    assert_eq!(
        resource.snapshot(),
        ResourceState::Loading,
        "el vuelo obsoleto no tocó el estado"
    );
    assert!(current.resolve("nuevo"), "el vuelo vigente sí publica");
    assert_eq!(resource.snapshot(), ResourceState::Ready("nuevo"));

    // Misma regla en el camino de error.
    let stale_fail = resource.start_flight().expect("abre otro vuelo");
    assert!(resource.resolve("estable"));
    let current_fail = resource.start_flight().expect("abre el vigente");
    assert!(
        !stale_fail.fail(String::from("viejo")),
        "ManualFlight obsoleto no publica el error"
    );
    assert!(current_fail.fail(String::from("actual")));
    assert_eq!(
        resource.snapshot(),
        ResourceState::Failed(String::from("actual"))
    );

    // El Drop sin publicar no cambia nada.
    let dropped = resource.start_flight().expect("abre un vuelo");
    drop(dropped);
    assert_eq!(resource.snapshot(), ResourceState::Loading);
    assert!(resource.resolve("fin"));
}

/// b52 — la época es estrictamente monótona: cada apertura nueva deja
/// obsoletos a todos los vuelos anteriores y nunca se reutiliza una época
/// previa. Se dejan vivos varios vuelos para comprobar que solo el más
/// reciente publica.
#[test]
fn b52_epoch_is_monotonic() {
    let resource = Resource::<u32, String>::new();

    // Tres aperturas sucesivas: las publicaciones históricas solo estabilizan
    // el estado, no consumen la época de los vuelos vivos.
    let first = resource.start_flight().expect("época 1");
    assert!(resource.resolve(0), "publicación histórica 1");
    let second = resource.start_flight().expect("época 2");
    assert!(resource.resolve(1), "publicación histórica 2");
    let third = resource.start_flight().expect("época 3");

    assert!(!first.resolve(10), "la época 1 quedó atrás");
    assert!(!second.resolve(20), "la época 2 quedó atrás");
    assert!(resource.is_loading(), "los obsoletos no cambian el estado");
    assert!(third.resolve(30), "solo la época vigente publica");
    assert_eq!(resource.snapshot(), ResourceState::Ready(30));

    // Una apertura posterior sigue avanzando; no se vuelve a una época previa.
    let fourth = resource.start_flight().expect("época 4");
    assert!(resource.resolve(40), "publicación histórica 3");
    let fifth = resource.start_flight().expect("época 5");
    assert!(!fourth.resolve(44), "la época 4 no revive");
    assert!(fifth.resolve(50), "la época 5 es la vigente");
    assert_eq!(resource.snapshot(), ResourceState::Ready(50));
}

/// Admisión: una activa, una pendiente sin encolar y `Replaced` al llegar una
/// tercera. La pendiente reemplazada nunca corre.
#[test]
fn admission_active_pending_replaced() {
    let _guard = setup();
    let resource = Resource::<u32, String>::new();
    let executed = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let active = admitted(resource.load_cancellable(TaskOptions::default(), {
        let executed = Arc::clone(&executed);
        move |_| {
            executed.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(TIMEOUT);
            Ok(1)
        }
    }));
    started_rx.recv_timeout(TIMEOUT).expect("la activa arranca");
    assert_eq!(active.phase(), TaskPhase::Running);

    let pending = match resource.load_cancellable(TaskOptions::default(), {
        let executed = Arc::clone(&executed);
        move |_| {
            executed.fetch_add(1, Ordering::SeqCst);
            Ok(2)
        }
    }) {
        Admission::Accepted(handle) => handle,
        other => panic!("la segunda debía quedar pendiente: {other:?}"),
    };
    assert_eq!(pending.phase(), TaskPhase::Queued, "pendiente sin encolar");

    let replaced = match resource.load_cancellable(TaskOptions::default(), {
        let executed = Arc::clone(&executed);
        move |_| {
            executed.fetch_add(1, Ordering::SeqCst);
            Ok(3)
        }
    }) {
        Admission::Replaced(handle) => handle,
        other => panic!("la tercera debía reemplazar la pendiente: {other:?}"),
    };
    assert_eq!(
        pending.phase(),
        TaskPhase::Finished,
        "la pendiente reemplazada se retira"
    );
    assert_eq!(
        pending.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Superseded)
        ))
    );

    let _ = release_tx.send(());
    for handle in [&active, &pending, &replaced] {
        assert!(
            wait_until(|| handle.is_finished(), TIMEOUT),
            "la tarea termina"
        );
    }
    assert_eq!(
        executed.load(Ordering::SeqCst),
        2,
        "solo activa y última pendiente"
    );
    assert!(
        wait_until(
            || matches!(resource.snapshot(), ResourceState::Ready(3)),
            TIMEOUT
        ),
        "la pendiente promovida publica su resultado"
    );
}

/// Ráfaga de 100 admisiones sobre un `Resource`: ≤1 closure activo, como mucho
/// una pendiente y cupos recuperados tras terminar.
#[test]
fn burst_100_on_one_resource() {
    let _guard = setup();
    let resource = Resource::<u32, String>::new();
    let counter = Counter::new();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (started_tx, started_rx) = mpsc::channel();

    let mut handles = Vec::new();
    handles.push(admitted(resource.load_cancellable(
        TaskOptions::default(),
        {
            let counter = Arc::clone(&counter);
            let gate = Arc::clone(&gate);
            move |_| {
                counter.enter();
                let _ = started_tx.send(());
                gate.wait();
                counter.leave();
                Ok(0)
            }
        },
    )));
    started_rx.recv_timeout(TIMEOUT).expect("la activa arranca");

    let mut accepted = 1usize;
    let mut replaced = 0usize;
    for index in 0..100u32 {
        let admission = resource.load_cancellable(TaskOptions::default(), {
            let counter = Arc::clone(&counter);
            move |_| {
                counter.enter();
                counter.leave();
                Ok(index + 1)
            }
        });
        match admission {
            Admission::Accepted(handle) => {
                accepted += 1;
                handles.push(handle);
            }
            Admission::Replaced(handle) => {
                replaced += 1;
                handles.push(handle);
            }
            Admission::Rejected(reason) => panic!("no cabía esperar rechazo: {reason:?}"),
        }
    }
    assert_eq!(accepted, 2, "activa + una pendiente");
    assert_eq!(replaced, 99, "el resto reemplaza la pendiente");

    gate.open();
    for handle in &handles {
        assert!(
            wait_until(|| handle.is_finished(), TIMEOUT),
            "ráfaga termina"
        );
    }
    assert!(
        counter.maximum.load(Ordering::SeqCst) <= 1,
        "nunca dos closures del mismo Resource"
    );
    assert_eq!(
        counter.current.load(Ordering::SeqCst),
        0,
        "los cupos de ejecución se recuperan"
    );

    // Cupos de cola recuperados: una nueva tanda no debe dar QueueFull.
    let mut later = Vec::new();
    for index in 0..20u32 {
        later.push(admitted(
            resource.load_cancellable(TaskOptions::default(), move |_| Ok(1000 + index)),
        ));
    }
    for handle in &later {
        assert!(wait_until(|| handle.is_finished(), TIMEOUT));
    }
}

/// Ráfaga de 100 admisiones repartidas sobre 10 `Resource`: ≤1 closure por
/// Resource y ≤workers en total.
#[test]
fn burst_100_on_ten_resources_respects_workers() {
    let _guard = setup();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let global = Counter::new();
    let per_resource: Vec<_> = (0..10).map(|_| Counter::new()).collect();
    let resources: Vec<_> = (0..10).map(|_| Resource::<u32, String>::new()).collect();
    let mut handles = Vec::new();

    for (index, resource) in resources.iter().enumerate() {
        let per = Arc::clone(&per_resource[index]);
        let global_task = Arc::clone(&global);
        let gate_task = Arc::clone(&gate);
        handles.push(admitted(resource.load_cancellable(
            TaskOptions::default(),
            move |_| {
                let depth = per.enter();
                assert!(depth <= 1, "dos closures del mismo Resource");
                global_task.enter();
                gate_task.wait();
                global_task.leave();
                per.leave();
                Ok(0)
            },
        )));
        for slot in 0..9u32 {
            let per = Arc::clone(&per_resource[index]);
            let global_task = Arc::clone(&global);
            let value = (index as u32) * 100 + slot;
            match resource.load_cancellable(TaskOptions::default(), move |_| {
                let depth = per.enter();
                assert!(depth <= 1, "dos closures del mismo Resource");
                global_task.enter();
                global_task.leave();
                per.leave();
                Ok(value)
            }) {
                Admission::Accepted(handle) | Admission::Replaced(handle) => handles.push(handle),
                Admission::Rejected(reason) => panic!("rechazo inesperado: {reason:?}"),
            }
        }
    }

    gate.open();
    for handle in &handles {
        assert!(
            wait_until(|| handle.is_finished(), Duration::from_secs(10)),
            "la ráfaga de 10 recursos termina"
        );
    }
    assert!(
        global.maximum.load(Ordering::SeqCst) <= 4,
        "nunca más closures que workers"
    );
}

/// Cancelar una activa `Queued` libera su reserva y restaura el estado.
#[test]
fn cancel_queued_releases_and_restores() {
    let _guard = setup();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let mut blockers = Vec::new();
    for _ in 0..4 {
        let resource = Resource::<u32, String>::new();
        let (started_tx, started_rx) = mpsc::channel();
        let task_gate = Arc::clone(&gate);
        let handle = admitted(resource.load_cancellable(TaskOptions::default(), move |_| {
            let _ = started_tx.send(());
            task_gate.wait();
            Ok(0)
        }));
        started_rx.recv_timeout(TIMEOUT).expect("blocker arranca");
        blockers.push((resource, handle));
    }

    let victim = Resource::<u32, String>::new();
    let active = admitted(victim.load_cancellable(TaskOptions::default(), |_| Ok(1)));
    let pending = admitted(victim.load_cancellable(TaskOptions::default(), |_| Ok(2)));
    assert_eq!(active.phase(), TaskPhase::Queued, "sin worker libre");
    assert_eq!(pending.phase(), TaskPhase::Queued);

    assert!(victim.cancel(), "cancela la activa en cola y la pendiente");
    assert!(active.is_finished());
    assert!(pending.is_finished());
    assert_eq!(
        active.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Explicit)
        ))
    );
    assert_eq!(
        pending.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Superseded)
        ))
    );
    assert_eq!(victim.snapshot(), ResourceState::Idle);

    gate.open();
    for (_, handle) in &blockers {
        assert!(wait_until(|| handle.is_finished(), TIMEOUT));
    }
}

/// Cancelar `Running` no cooperativa restaura el estado ya, retira la
/// pendiente y no promueve nada hasta el retorno físico.
#[test]
fn cancel_running_restores_and_retires_pending() {
    let _guard = setup();
    let resource = Resource::<u32, String>::new();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (started_tx, started_rx) = mpsc::channel();

    let active = admitted(resource.load_cancellable(TaskOptions::default(), {
        let gate = Arc::clone(&gate);
        move |_| {
            let _ = started_tx.send(());
            gate.wait();
            Ok(1)
        }
    }));
    started_rx.recv_timeout(TIMEOUT).expect("activa arranca");
    let pending = admitted(resource.load_cancellable(TaskOptions::default(), |_| Ok(2)));
    assert_eq!(pending.phase(), TaskPhase::Queued);

    assert!(resource.cancel(), "cancela activa y pendiente");
    assert_eq!(
        resource.snapshot(),
        ResourceState::Idle,
        "restaura el último estable"
    );
    assert_eq!(active.phase(), TaskPhase::Running, "fin físico pendiente");
    assert!(!active.is_finished());
    assert_eq!(
        active.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Explicit)
        ))
    );
    assert!(pending.is_finished(), "la pendiente se retira en el acto");
    assert_eq!(
        pending.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Superseded)
        ))
    );

    gate.open();
    assert!(wait_until(|| active.is_finished(), TIMEOUT));
    assert_eq!(
        resource.snapshot(),
        ResourceState::Idle,
        "la publicación tardía se descarta"
    );
}

/// Cancelar solo la activa no promueve la pendiente hasta el retorno físico.
#[test]
fn pending_promoted_only_after_physical_return() {
    let _guard = setup();
    let resource = Resource::<u32, String>::new();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (started_tx, started_rx) = mpsc::channel();
    let (pending_started_tx, pending_started_rx) = mpsc::channel();

    let active = admitted(resource.load_cancellable(TaskOptions::default(), {
        let gate = Arc::clone(&gate);
        move |_| {
            let _ = started_tx.send(());
            gate.wait();
            Ok(1)
        }
    }));
    started_rx.recv_timeout(TIMEOUT).expect("activa arranca");
    let pending = admitted(resource.load_cancellable(TaskOptions::default(), move |_| {
        let _ = pending_started_tx.send(());
        Ok(2)
    }));
    assert_eq!(pending.phase(), TaskPhase::Queued);

    assert!(active.cancel(), "cancela solo la activa");
    assert_eq!(
        pending.phase(),
        TaskPhase::Queued,
        "no se promueve hasta el fin físico"
    );
    assert!(
        pending_started_rx.try_recv().is_err(),
        "la pendiente aún no corre"
    );

    gate.open();
    assert!(wait_until(|| active.is_finished(), TIMEOUT));
    pending_started_rx
        .recv_timeout(TIMEOUT)
        .expect("la pendiente se promueve y corre");
    assert!(wait_until(|| pending.is_finished(), TIMEOUT));
    assert!(
        wait_until(
            || matches!(resource.snapshot(), ResourceState::Ready(2)),
            TIMEOUT
        ),
        "la promovida publica"
    );
}

/// `start`/`start_flight`/`resolve`/`fail` respetan el slot `Exec` (§2.2,
/// §3.5).
#[test]
fn manual_apis_blocked_by_executor_slot() {
    let _guard = setup();
    let resource = Resource::<u32, String>::new();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (started_tx, started_rx) = mpsc::channel();
    let active = admitted(resource.load_cancellable(TaskOptions::default(), {
        let gate = Arc::clone(&gate);
        move |_| {
            let _ = started_tx.send(());
            gate.wait();
            Ok(1)
        }
    }));
    started_rx.recv_timeout(TIMEOUT).expect("activa arranca");

    assert!(!resource.start(), "start espera el fin físico");
    assert!(resource.start_flight().is_none(), "start_flight espera");
    assert!(!resource.resolve(9), "resolve no publica sobre el ejecutor");
    assert!(!resource.fail(String::from("x")), "fail tampoco");
    assert_eq!(resource.snapshot(), ResourceState::Loading);

    gate.open();
    assert!(wait_until(|| active.is_finished(), TIMEOUT));
    assert!(
        wait_until(|| resource.start(), TIMEOUT),
        "al liberar el slot start vuelve a abrir"
    );
}

/// Deadline en cola: vence con todos los workers ocupados, no ejecuta el closure
/// y restaura el estado.
#[test]
fn deadline_in_queue_never_runs() {
    let _guard = setup();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let mut blockers = Vec::new();
    let mut resources = Vec::new();
    for _ in 0..4 {
        let resource = Resource::<u32, String>::new();
        let (started_tx, started_rx) = mpsc::channel();
        let task_gate = Arc::clone(&gate);
        let handle = admitted(resource.load_cancellable(TaskOptions::default(), move |_| {
            let _ = started_tx.send(());
            task_gate.wait();
            Ok(0)
        }));
        started_rx.recv_timeout(TIMEOUT).expect("blocker arranca");
        blockers.push(handle);
        resources.push(resource);
    }

    let victim_resource = Resource::<u32, String>::new();
    let executed = Arc::new(AtomicUsize::new(0));
    let victim = admitted(victim_resource.load_cancellable(
        TaskOptions {
            deadline: Some(Duration::from_millis(20)),
        },
        {
            let executed = Arc::clone(&executed);
            move |_| {
                executed.fetch_add(1, Ordering::SeqCst);
                Ok(7)
            }
        },
    ));
    let deadline = Instant::now() + Duration::from_millis(25);
    while Instant::now() < deadline {
        thread::yield_now();
    }
    // Hasta 014-B2 esta prueba exigía aquí que siguiera `Queued`: nadie la
    // retiraba hasta que se liberaba un worker (ASYNC-003).
    assert!(
        wait_until(|| victim.is_finished(), TIMEOUT),
        "vence sin esperar a un worker"
    );
    assert!(
        blockers.iter().all(|handle| !handle.is_finished()),
        "los cuatro workers siguen ocupados"
    );

    gate.open();
    for handle in &blockers {
        assert!(wait_until(|| handle.is_finished(), TIMEOUT));
    }
    assert!(wait_until(|| victim.is_finished(), TIMEOUT));
    assert_eq!(executed.load(Ordering::SeqCst), 0, "no ejecuta");
    assert_eq!(
        victim.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::DeadlineExceeded
        ))
    );
    assert!(
        wait_until(
            || victim_resource.snapshot() == ResourceState::Idle,
            TIMEOUT
        ),
        "restaura Idle tras cancelar en cola"
    );
}

/// Deadline en ejecución: el resultado tardío se descarta y se restaura el
/// último estable.
#[test]
fn deadline_in_execution_discards_result() {
    let _guard = setup();
    let resource = Resource::<u32, String>::new();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let handle = admitted(resource.load_cancellable(
        TaskOptions {
            deadline: Some(Duration::from_millis(20)),
        },
        move |_| {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(TIMEOUT);
            Ok(5)
        },
    ));
    started_rx.recv_timeout(TIMEOUT).expect("arranca");
    let deadline = Instant::now() + Duration::from_millis(25);
    while Instant::now() < deadline {
        thread::yield_now();
    }
    let _ = release_tx.send(());
    assert!(wait_until(|| handle.is_finished(), TIMEOUT));
    assert_eq!(
        handle.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::DeadlineExceeded
        ))
    );
    assert_eq!(
        resource.snapshot(),
        ResourceState::Idle,
        "no publica el resultado tardío"
    );
}

/// Panic: se reporta `Panicked` y se restaura el último estable.
#[test]
fn panic_reports_and_restores_last_stable() {
    let _guard = setup();
    let resource = Resource::<&'static str, String>::new();
    let ok = admitted(resource.load_cancellable(TaskOptions::default(), |_| Ok("estable")));
    assert!(wait_until(|| ok.is_finished(), TIMEOUT));
    assert_eq!(resource.snapshot(), ResourceState::Ready("estable"));

    let boom = admitted(resource.load_cancellable(
        TaskOptions::default(),
        |_| -> Result<&'static str, String> { panic!("boom de prueba") },
    ));
    assert!(wait_until(|| boom.is_finished(), TIMEOUT));
    assert!(matches!(boom.outcome(), Some(TaskOutcome::Panicked(_))));
    assert_eq!(
        resource.snapshot(),
        ResourceState::Ready("estable"),
        "el panic no pisa el último estable"
    );
}

/// `OwnerDropped` con activa no cooperativa y pendiente.
#[test]
fn owner_dropped_running_and_pending() {
    let _guard = setup();
    let resource = Resource::<u32, String>::new();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (started_tx, started_rx) = mpsc::channel();

    let active = admitted(resource.load_cancellable(TaskOptions::default(), {
        let gate = Arc::clone(&gate);
        move |_| {
            let _ = started_tx.send(());
            gate.wait();
            Ok(1)
        }
    }));
    started_rx.recv_timeout(TIMEOUT).expect("activa arranca");
    let pending = admitted(resource.load_cancellable(TaskOptions::default(), |_| Ok(2)));

    drop(resource);
    assert!(wait_until(|| pending.is_finished(), TIMEOUT));
    assert_eq!(
        pending.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::OwnerDropped)
        ))
    );
    assert_eq!(active.phase(), TaskPhase::Running);
    assert_eq!(
        active.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::OwnerDropped)
        ))
    );

    gate.open();
    assert!(wait_until(|| active.is_finished(), TIMEOUT));
    assert_eq!(
        active.report().map(|report| report.outcome),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::OwnerDropped)
        ))
    );
}

/// `OwnerDropped` con activa `Queued` y pendiente: ambas se retiran sin
/// ejecutarse.
#[test]
fn owner_dropped_queued_and_pending() {
    let _guard = setup();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let mut blockers = Vec::new();
    for _ in 0..4 {
        let resource = Resource::<u32, String>::new();
        let (started_tx, started_rx) = mpsc::channel();
        let task_gate = Arc::clone(&gate);
        let handle = admitted(resource.load_cancellable(TaskOptions::default(), move |_| {
            let _ = started_tx.send(());
            task_gate.wait();
            Ok(0)
        }));
        started_rx.recv_timeout(TIMEOUT).expect("blocker arranca");
        blockers.push((resource, handle));
    }

    let victim = Resource::<u32, String>::new();
    let active = admitted(victim.load_cancellable(TaskOptions::default(), |_| Ok(1)));
    let pending = admitted(victim.load_cancellable(TaskOptions::default(), |_| Ok(2)));
    assert_eq!(active.phase(), TaskPhase::Queued);
    drop(victim);
    assert!(wait_until(
        || active.is_finished() && pending.is_finished(),
        TIMEOUT
    ));
    for handle in [&active, &pending] {
        assert_eq!(
            handle.outcome(),
            Some(TaskOutcome::Cancelled(
                engine::state::Interrupted::Cancelled(engine::state::CancelReason::OwnerDropped)
            ))
        );
    }
    drop(blockers);
}

/// b58 — una admisión supersede un vuelo legacy vivo; el legacy ya no publica
/// cuando intenta hacerlo.
#[derive(Clone, Debug)]
struct Probe {
    id: &'static str,
    drops: Arc<AtomicUsize>,
}

impl PartialEq for Probe {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn b58_admission_supersedes_live_legacy() {
    let _guard = setup();
    let resource = Resource::<Probe, String>::new();
    let drops = Arc::new(AtomicUsize::new(0));
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (legacy_started_tx, legacy_started_rx) = mpsc::channel();
    let (legacy_release_tx, legacy_release_rx) = mpsc::channel();

    let legacy_drops = Arc::clone(&drops);
    assert!(resource.load_with(move || {
        let _ = legacy_started_tx.send(());
        let _ = legacy_release_rx.recv_timeout(TIMEOUT);
        Ok(Probe {
            id: "legacy",
            drops: legacy_drops,
        })
    }));
    legacy_started_rx
        .recv_timeout(TIMEOUT)
        .expect("legacy arranca");

    let (executor_started_tx, executor_started_rx) = mpsc::channel();
    let executor_drops = Arc::clone(&drops);
    let active = admitted(resource.load_cancellable(TaskOptions::default(), {
        let gate = Arc::clone(&gate);
        move |_| {
            let _ = executor_started_tx.send(());
            gate.wait();
            Ok(Probe {
                id: "nuevo",
                drops: executor_drops,
            })
        }
    }));
    executor_started_rx
        .recv_timeout(TIMEOUT)
        .expect("la admisión supersede y arranca");

    let _ = legacy_release_tx.send(());
    assert!(
        wait_until(|| drops.load(Ordering::SeqCst) >= 1, TIMEOUT),
        "el resultado legacy se descarta"
    );
    assert_eq!(
        resource.snapshot(),
        ResourceState::Loading,
        "el legacy no publica sobre la época nueva"
    );

    gate.open();
    assert!(wait_until(|| active.is_finished(), TIMEOUT));
    assert!(
        wait_until(
            || matches!(resource.snapshot(), ResourceState::Ready(Probe { id, .. }) if id == "nuevo"),
            TIMEOUT
        ),
        "el vuelo vigente publica"
    );
}

/// b60 — pendiente-a-promover retirada con la activa cancelada aún viva:
/// restaura por su propia época y no deja `Loading` huérfano.
#[test]
fn b60_pending_promoted_epoch_restored_via_resource() {
    let _guard = setup();
    let resource = Resource::<Probe, String>::new();
    let drops = Arc::new(AtomicUsize::new(0));
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (started_tx, started_rx) = mpsc::channel();

    let active = admitted(resource.load_cancellable(TaskOptions::default(), {
        let gate = Arc::clone(&gate);
        move |_| {
            let _ = started_tx.send(());
            gate.wait();
            Ok(Probe {
                id: "activa",
                drops: Arc::new(AtomicUsize::new(0)),
            })
        }
    }));
    started_rx.recv_timeout(TIMEOUT).expect("activa arranca");
    assert!(active.cancel(), "cancela la activa Running");
    assert_eq!(resource.snapshot(), ResourceState::Idle);

    let (legacy_started_tx, legacy_started_rx) = mpsc::channel();
    let (legacy_release_tx, legacy_release_rx) = mpsc::channel();
    let legacy_drops = Arc::clone(&drops);
    assert!(resource.load_with(move || {
        let _ = legacy_started_tx.send(());
        let _ = legacy_release_rx.recv_timeout(TIMEOUT);
        Ok(Probe {
            id: "legacy",
            drops: legacy_drops,
        })
    }));
    legacy_started_rx
        .recv_timeout(TIMEOUT)
        .expect("legacy abre con slot ocupado (D-B-7)");

    let pending = admitted(resource.load_cancellable(TaskOptions::default(), |_| {
        Ok(Probe {
            id: "pendiente",
            drops: Arc::new(AtomicUsize::new(0)),
        })
    }));
    assert_eq!(pending.phase(), TaskPhase::Queued);
    assert_eq!(resource.snapshot(), ResourceState::Loading);

    assert!(resource.cancel(), "retira la pendiente-a-promover");
    assert!(pending.is_finished());
    assert_eq!(
        pending.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Superseded)
        ))
    );
    assert_eq!(
        resource.snapshot(),
        ResourceState::Idle,
        "restaura last_stable por la época de la pendiente"
    );

    let _ = legacy_release_tx.send(());
    assert!(wait_until(|| drops.load(Ordering::SeqCst) >= 1, TIMEOUT));
    assert_eq!(
        resource.snapshot(),
        ResourceState::Idle,
        "el legacy no reintroduce Loading"
    );

    gate.open();
    assert!(wait_until(|| active.is_finished(), TIMEOUT));
    assert_eq!(resource.snapshot(), ResourceState::Idle);
}

/// Cierre de sesión con activa no cooperativa y pendiente.
#[test]
fn close_session_with_active_and_pending() {
    let _guard = setup();
    let executor = default_executor().expect("ejecutor por defecto");
    let session = executor.open_session();
    let resource = Resource::<u32, String>::new();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (started_tx, started_rx) = mpsc::channel();

    let active = admitted(
        resource.load_cancellable_in(&session, TaskOptions::default(), {
            let gate = Arc::clone(&gate);
            move |_| {
                let _ = started_tx.send(());
                gate.wait();
                Ok(1)
            }
        }),
    );
    started_rx.recv_timeout(TIMEOUT).expect("activa arranca");
    let pending =
        admitted(resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(2)));

    let report = session.close(Duration::from_millis(50));
    assert!(session.is_closed());
    assert!(pending.is_finished(), "la pendiente se retira al cerrar");
    assert_eq!(
        pending.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Shutdown)
        ))
    );
    assert_eq!(active.phase(), TaskPhase::Running);
    assert_eq!(
        active.outcome(),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Shutdown)
        ))
    );
    assert_eq!(report.still_running, 1, "la activa no coopera");

    gate.open();
    assert!(wait_until(|| active.is_finished(), TIMEOUT));
    assert_eq!(
        active.report().map(|report| report.outcome),
        Some(TaskOutcome::Cancelled(
            engine::state::Interrupted::Cancelled(engine::state::CancelReason::Shutdown)
        ))
    );
}

/// Una sesión cerrada rechaza sin cambio visible.
#[test]
fn closed_session_rejects_cancellable() {
    let _guard = setup();
    let executor = default_executor().expect("ejecutor por defecto");
    let session = executor.open_session();
    let _ = session.close(Duration::ZERO);
    let resource = Resource::<u32, String>::new();
    match resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(1)) {
        Admission::Rejected(RejectReason::ShuttingDown) => {}
        other => panic!("esperaba ShuttingDown: {other:?}"),
    }
    assert_eq!(resource.snapshot(), ResourceState::Idle);
}

/// Valor publicado por `b57`.
#[derive(Clone, Debug, PartialEq)]
struct Published {
    id: u32,
}

/// Retira el hook de despertar aunque la prueba falle.
struct ClearWake(StateRuntime);

impl Drop for ClearWake {
    fn drop(&mut self) {
        self.0.clear_wake();
    }
}

/// b57 — cancelar una activa cuyo resultado YA se publicó devuelve `false` y
/// no revierte el `Ready` (§3.1, R-5).
#[test]
fn b57_cancel_running_after_publish_is_false() {
    let _guard = setup();
    let resource = Resource::<Published, String>::new();
    let gate = Gate::new();
    let _gate_guard = GateGuard(Arc::clone(&gate));
    let (publishing_tx, publishing_rx) = mpsc::channel();

    // Ventana publicar→fin físico: el hook de despertar corre en el worker,
    // después de publicar y fuera de `L_write`. Solo se invoca cuando la cola
    // pasa de vacía a pendiente, así que `Loading` se drena antes.
    let start = Gate::new();
    let _start_guard = GateGuard(Arc::clone(&start));
    let handle = admitted(resource.load_cancellable(TaskOptions::default(), {
        let start = Arc::clone(&start);
        move |_| {
            start.wait();
            Ok(Published { id: 42 })
        }
    }));
    let runtime = ClearWake(StateRuntime::new());
    while runtime.0.drain() {}
    runtime.0.set_wake({
        let gate = Arc::clone(&gate);
        Arc::new(move || {
            let _ = publishing_tx.send(());
            gate.wait();
        })
    });
    start.open();
    publishing_rx
        .recv_timeout(TIMEOUT)
        .expect("el resultado ya se publicó");
    assert!(!handle.is_finished(), "la tarea sigue en su fin físico");

    let (result_tx, result_rx) = mpsc::channel();
    let cancel_handle = handle.clone();
    let canceler = thread::spawn(move || {
        let _ = result_tx.send(cancel_handle.cancel());
    });
    gate.open();
    assert!(
        !result_rx.recv_timeout(TIMEOUT).expect("cancel responde"),
        "cancelar tras publicar no aplica"
    );
    canceler.join().expect("join cancel");
    assert!(wait_until(|| handle.is_finished(), TIMEOUT));
    match resource.snapshot() {
        ResourceState::Ready(value) => assert_eq!(value.id, 42, "el Ready vigente queda intacto"),
        other => panic!("esperaba Ready: {other:?}"),
    }
}

/// `cancel` tras un vuelo manual ya publicado devuelve `false`.
#[test]
fn cancel_after_manual_publish_is_false() {
    let _guard = setup();
    let resource = Resource::<u32, String>::new();
    assert!(resource.start());
    assert!(resource.resolve(1));
    assert_eq!(resource.snapshot(), ResourceState::Ready(1));
    assert!(!resource.cancel(), "no queda vuelo ni tarea que cancelar");
}
