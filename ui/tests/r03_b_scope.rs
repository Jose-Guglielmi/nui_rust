//! R03-B §9 — tareas asíncronas dentro de un `Scope`.
//!
//! `b47` cubre I-42: `own_task` registra o rechaza sin ventana, y un registro
//! tardío (incluido el que llega desde un cleanup durante el desmonte) marca
//! el latch y cancela con `ScopeDismounted` sin retener el handle.
//!
//! `b48` cubre I-43: el desmontaje marca el latch de cada tarea bajo el
//! `L_write` del `Resource` antes de completar la cancelación. Se fuerza la
//! ventana entre el chequeo temprano del latch y la publicación con
//! `PausePoint::PublishAfterLatchCheck`, y se comprueba además el caso de
//! activa + pendiente en el mismo `Resource`.
//!
//! Los tests comparten el pool del proceso; `pool_serial_guard` serializa su
//! creación y uso. No hay sleeps que decidan orden: puertas y canales `mpsc`.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::executor::test_support::{self, PauseGate, PausePoint};
use engine::state::{
    Admission, CancelReason, ExecutorInstallError, Interrupted, PoolConfig, Resource,
    ResourceState, SessionHandle, TaskHandle, TaskOptions, TaskOutcome, TaskPhase,
    default_executor, install_default_executor,
};
use engine::tree::WidgetTree;
use ui::scope::Scope;

const TEST_POOL: PoolConfig = PoolConfig {
    workers: 2,
    queue_capacity: 16,
    legacy_threads: 0,
};

/// Instala (una sola vez) el pool de tests y abre una sesión.
fn test_session() -> SessionHandle {
    match install_default_executor(TEST_POOL) {
        Ok(()) | Err(ExecutorInstallError::AlreadyInstalled) => {}
        Err(other) => panic!("no se pudo instalar el pool de tests: {other:?}"),
    }
    let executor = default_executor().expect("pool de tests disponible");
    executor.open_session()
}

fn handle_from(admission: Admission) -> TaskHandle {
    match admission {
        Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
        Admission::Rejected(reason) => panic!("admisión rechazada: {reason:?}"),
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

fn assert_scope_dismounted(handle: &TaskHandle) {
    assert_eq!(
        handle.outcome(),
        Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
            CancelReason::ScopeDismounted
        ))),
        "la tarea debe quedar cancelada con ScopeDismounted"
    );
}

/// I-42 — `own_task` es atómico: registra en un scope vivo; tras el desmonte
/// rechaza sin retener y cancela en el acto (también desde un cleanup que
/// reentra durante el desmonte).
#[test]
fn b47_scope_own_task_atomic() {
    let _pool = test_support::pool_serial_guard();
    let session = test_session();
    let mut tree = WidgetTree::new();
    let mut scope = Scope::new();
    scope.bind(&tree).expect("scope vinculado al árbol");

    // Tarea 1: bloqueada en `Running` para poder observar la cancelación.
    let resource1 = Resource::<u32, String>::new();
    let (started1_tx, started1_rx) = mpsc::channel::<()>();
    let (release1_tx, release1_rx) = mpsc::channel::<()>();
    let task1 = handle_from(resource1.load_cancellable_in(
        &session,
        TaskOptions::default(),
        move |_token| {
            let _ = started1_tx.send(());
            let _ = release1_rx.recv();
            Ok(1)
        },
    ));
    started1_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("task1 arranca");
    assert!(scope.own_task(task1.clone()), "scope vivo: registra");
    assert_eq!(scope.stats().tasks, 1, "stats cuenta la tarea retenida");

    // Tarea 4: se admite y registra desde un cleanup que corre durante el
    // desmonte (el scope ya está disposed). Debe rechazarse y cancelarse.
    let resource_cleanup = Resource::<u32, String>::new();
    let (release4_tx, release4_rx) = mpsc::channel::<()>();
    let cleanup_slot: Arc<Mutex<Option<(bool, TaskHandle)>>> = Arc::new(Mutex::new(None));
    {
        let scope_cleanup = scope.clone();
        let session_cleanup = session.clone();
        let slot = Arc::clone(&cleanup_slot);
        scope.on_cleanup(move || {
            let admission = resource_cleanup.load_cancellable_in(
                &session_cleanup,
                TaskOptions::default(),
                move |_token| {
                    let _ = release4_rx.recv();
                    Ok(4)
                },
            );
            let handle = handle_from(admission);
            let probe = handle.clone();
            let accepted = scope_cleanup.own_task(handle);
            *slot.lock().expect("slot del cleanup") = Some((accepted, probe));
        });
    }

    scope.dismount(&mut tree);
    assert_eq!(scope.stats().tasks, 0, "el desmonte vacía las tareas");
    assert_scope_dismounted(&task1);
    let _ = release1_tx.send(());
    assert!(wait_until(|| task1.is_finished(), Duration::from_secs(5)));

    let (accepted, task4) = cleanup_slot
        .lock()
        .expect("slot del cleanup")
        .take()
        .expect("el cleanup registró una tarea");
    assert!(!accepted, "own_task desde un cleanup disposed se rechaza");
    assert_scope_dismounted(&task4);
    let _ = release4_tx.send(());
    assert!(wait_until(|| task4.is_finished(), Duration::from_secs(5)));

    // Tarea 2: `own_task` tardío tras el desmonte, sobre un scope ya disposed.
    let resource2 = Resource::<u32, String>::new();
    let (release2_tx, release2_rx) = mpsc::channel::<()>();
    let task2 = handle_from(resource2.load_cancellable_in(
        &session,
        TaskOptions::default(),
        move |_token| {
            let _ = release2_rx.recv();
            Ok(2)
        },
    ));
    assert!(
        !scope.own_task(task2.clone()),
        "own_task tardío devuelve false"
    );
    assert_scope_dismounted(&task2);
    assert_eq!(
        scope.stats().tasks,
        0,
        "la tarea rechazada no se cuenta en stats"
    );
    let _ = release2_tx.send(());
    assert!(wait_until(|| task2.is_finished(), Duration::from_secs(5)));
}

/// I-43 — desmontar el scope cancela sus tareas; la publicación que estaba en
/// la ventana latch-check/write no se aplica. Con activa y pendiente en el
/// mismo `Resource`, ambas se cancelan y se restaura el último estado estable.
#[test]
fn b48_scope_dismount_cancels_tasks() {
    let _pool = test_support::pool_serial_guard();
    struct ClearPauses;
    impl Drop for ClearPauses {
        fn drop(&mut self) {
            test_support::clear();
        }
    }
    let _pauses = ClearPauses;
    test_support::clear();

    let session = test_session();

    // --- Publicación en vuelo entre el chequeo temprano y el `L_write` ---
    let mut tree = WidgetTree::new();
    let mut scope = Scope::new();
    scope.bind(&tree).expect("scope vinculado al árbol");

    let resource = Resource::<u32, String>::new();
    let gate = PauseGate::new();
    test_support::install(PausePoint::PublishAfterLatchCheck, Arc::clone(&gate));

    let handle =
        handle_from(resource.load_cancellable_in(&session, TaskOptions::default(), |_token| Ok(7)));
    assert!(scope.own_task(handle.clone()));
    gate.wait_reached();
    // El worker está pausado tras comprobar el latch y antes de publicar.
    scope.dismount(&mut tree);
    gate.release();

    assert!(
        wait_until(|| handle.is_finished(), Duration::from_secs(5)),
        "la tarea termina físicamente tras liberar la puerta"
    );
    assert_scope_dismounted(&handle);
    assert_eq!(
        resource.snapshot(),
        ResourceState::Idle,
        "el resultado en vuelo no se aplica tras el desmonte"
    );

    // --- Activa + pendiente en el mismo `Resource` ---
    test_support::clear();
    let mut tree2 = WidgetTree::new();
    let mut scope2 = Scope::new();
    scope2.bind(&tree2).expect("segundo scope vinculado");

    let resource2 = Resource::<u32, String>::new();
    assert!(resource2.start());
    assert!(resource2.resolve(5), "estado estable previo Ready(5)");
    assert_eq!(resource2.snapshot(), ResourceState::Ready(5));

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let active = handle_from(resource2.load_cancellable_in(
        &session,
        TaskOptions::default(),
        move |_token| {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok(99)
        },
    ));
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("la activa arranca");
    assert!(scope2.own_task(active.clone()));

    let (release_pending_tx, release_pending_rx) = mpsc::channel::<()>();
    let pending = handle_from(resource2.load_cancellable_in(
        &session,
        TaskOptions::default(),
        move |_token| {
            let _ = release_pending_rx.recv();
            Ok(100)
        },
    ));
    assert_eq!(
        pending.phase(),
        TaskPhase::Queued,
        "la segunda carga queda pendiente de la activa"
    );
    assert!(scope2.own_task(pending.clone()));

    scope2.dismount(&mut tree2);
    assert_eq!(resource2.snapshot(), ResourceState::Ready(5));
    assert_scope_dismounted(&active);
    assert_scope_dismounted(&pending);

    let _ = release_tx.send(());
    let _ = release_pending_tx.send(());
    assert!(
        wait_until(
            || active.is_finished() && pending.is_finished(),
            Duration::from_secs(5)
        ),
        "activa y pendiente terminan"
    );
    assert_eq!(
        resource2.snapshot(),
        ResourceState::Ready(5),
        "el resultado de la activa no pisa el último estable"
    );
}

#[test]
fn long_lived_scope_bounds_completed_tasks_and_still_cancels_running_work() {
    let _pool = test_support::pool_serial_guard();
    let session = test_session();
    let tree = &mut WidgetTree::new();
    let mut scope = Scope::new();
    scope.bind(tree).unwrap();

    let slow = Resource::<u32, String>::new();
    let (started, ready) = mpsc::channel();
    let (release, blocked) = mpsc::channel::<()>();
    let active =
        handle_from(
            slow.load_cancellable_in(&session, TaskOptions::default(), move |_| {
                started.send(()).unwrap();
                let _ = blocked.recv();
                Ok(1)
            }),
        );
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(scope.own_task(active.clone()));

    for i in 0..1000 {
        let fast = Resource::<u32, String>::new();
        let handle =
            handle_from(fast.load_cancellable_in(&session, TaskOptions::default(), move |_| Ok(i)));
        assert!(scope.own_task(handle.clone()));
        assert!(wait_until(|| handle.is_finished(), Duration::from_secs(5)));
    }
    let retained = scope.stats().tasks;
    scope.dismount(tree);
    drop(release);
    assert_scope_dismounted(&active);
    assert!(wait_until(|| active.is_finished(), Duration::from_secs(5)));
    assert!(
        retained <= 64,
        "handles retenidos tras 1000 cargas: {retained}"
    );
}

#[test]
fn cleanup_panic_propagates_after_siblings_and_parent_are_cleaned() {
    use std::cell::RefCell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;

    let mut tree = WidgetTree::new();
    let mut scope = Scope::new();
    scope.bind(&tree).unwrap();
    let root = tree.create_widget(
        None,
        engine::taffy::Style::default(),
        engine::tree::Paint::None,
    );
    scope.own_in(&tree, root).unwrap();
    let first = scope.child();
    let second = scope.child();
    let log = Rc::new(RefCell::new(Vec::new()));
    for (owner, name) in [(&first, "hijo"), (&second, "hermano"), (&scope, "padre")] {
        let log = log.clone();
        owner.on_cleanup(move || log.borrow_mut().push(name));
    }
    first.on_cleanup(|| panic!("fallo original"));
    let err = catch_unwind(AssertUnwindSafe(|| scope.try_dismount(&mut tree))).unwrap_err();
    assert_eq!(err.downcast_ref::<&str>(), Some(&"fallo original"));
    scope.dismount(&mut tree);
    assert_eq!(*log.borrow(), ["hijo", "hermano", "padre"]);
    assert!(second.disposed());
    assert!(!tree.contains(root));
}
