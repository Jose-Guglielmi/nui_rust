//! R03-A / A-U1: aceptación del modelo de escritura (contrato rev. 4).
//!
//! Cubre E1-orden, E1-store, E1-carga, E1-get, la E1 histórica (ignorada) y
//! las reglas de escritura desde reductores (A1, A2, A3), operaciones
//! permitidas dentro del reductor (R-ops) y destrucción de valores fuera de
//! `L_write` (R-drop).
//!
//! Los tests usan `Signal::new()` / `Store::new()` / `StateRuntime::new()`
//! sobre el hub por defecto. El hub es compartido entre los tests de este
//! binario, así que las aserciones cuentan entregas con contadores propios y
//! nunca exigen que `drain()` sea globalmente `false`.
//!
//! Las sondas que pueden colgarse se ejecutan SIEMPRE en un subproceso
//! re-ejecutando este binario (`current_exe`) con un watchdog; el padre jamás
//! se bloquea.

use std::any::Any;
use std::cell::Cell;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{Signal, StateRuntime, Store};

/// Serializa los tests de este binario: todos comparten el hub por defecto y
/// varios drenan su cola, así que no deben solaparse entre sí.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock_tests() -> MutexGuard<'static, ()> {
    TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// Estado mínimo para E1-store: dos campos independientes en el mismo store.
#[derive(Clone, PartialEq, Debug)]
struct TwoFields {
    a: i32,
    b: i32,
}

/// Extrae el mensaje textual del payload de un panic (para comparar el
/// diagnóstico del contrato).
fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        String::from("<payload de panic no textual>")
    }
}

/// Afirma que `result` es el panic de rechazo de escritura desde un reductor.
fn expect_reducer_panic(result: Result<(), Box<dyn Any + Send>>) {
    match result {
        Ok(()) => panic!("la escritura desde un reductor debía paniquear"),
        Err(payload) => {
            let message = panic_message(payload);
            assert!(
                message.contains("escritura de señal desde un reductor"),
                "mensaje de panic inesperado: {message}"
            );
        }
    }
}

/// E1-orden: A entra al reductor y se detiene dentro de él; solo después de
/// que B avisa que va a escribir se libera A. B no puede ejecutar su reductor
/// antes de que A publique, así que A lee 0 y B lee 1.
#[test]
fn e1_orden() {
    let _guard = lock_tests();
    let signal = Signal::new(0_i32);
    let (a_read_tx, a_read_rx) = mpsc::channel::<i32>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (b_notice_tx, b_notice_rx) = mpsc::channel::<()>();
    let (b_read_tx, b_read_rx) = mpsc::channel::<i32>();

    // A primero: su aviso garantiza que ya tiene `L_write` y está detenido.
    let a_signal = signal.clone();
    let a = thread::spawn(move || {
        let result = a_signal.update(|value| {
            let read = *value;
            let _ = a_read_tx.send(read);
            let _ = release_rx.recv();
            *value += 1;
        });
        assert!(result.is_some(), "el update de A debía publicar");
    });

    assert_eq!(
        a_read_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("A debía avisar el valor leído desde el reductor"),
        0,
        "A leyó el valor previo antes de la escritura de B"
    );

    // B avisa justo antes de llamar a update y llama (queda esperando
    // `L_write` mientras A sigue dentro del reductor).
    let b_signal = signal.clone();
    let b = thread::spawn(move || {
        let _ = b_notice_tx.send(());
        let result = b_signal.update(|value| {
            let read = *value;
            let _ = b_read_tx.send(read);
            *value += 1;
        });
        assert!(result.is_some(), "el update de B debía publicar");
    });

    b_notice_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("B debía avisar antes de llamar a update");
    release_tx.send(()).expect("liberar a A");

    a.join().expect("A no debe paniquear");
    b.join().expect("B no debe paniquear");

    assert_eq!(b_read_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 1);
    assert_eq!(signal.get(), 2, "A publicó 1 y B publicó 2, en ese orden");
}

/// E1-store: igual que E1-orden con `Store::dispatch` sobre los campos `a` y
/// `b`; ambos incrementos se aplican (ninguno se pierde).
#[test]
fn e1_store() {
    let _guard = lock_tests();
    let store = Store::new(TwoFields { a: 0, b: 0 });
    let (a_read_tx, a_read_rx) = mpsc::channel::<i32>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (b_notice_tx, b_notice_rx) = mpsc::channel::<()>();
    let (b_read_tx, b_read_rx) = mpsc::channel::<(i32, i32)>();

    let a_store = store.clone();
    let a = thread::spawn(move || {
        assert!(a_store.dispatch(|state| {
            let read = state.a;
            let _ = a_read_tx.send(read);
            let _ = release_rx.recv();
            state.a += 1;
        }));
    });

    assert_eq!(
        a_read_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("A debía avisar el valor leído desde la acción"),
        0
    );

    let b_store = store.clone();
    let b = thread::spawn(move || {
        let _ = b_notice_tx.send(());
        assert!(b_store.dispatch(|state| {
            let _ = b_read_tx.send((state.a, state.b));
            state.b += 1;
        }));
    });

    b_notice_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("B debía avisar antes de dispatch");
    release_tx.send(()).expect("liberar a A");

    a.join().expect("A no debe paniquear");
    b.join().expect("B no debe paniquear");

    assert_eq!(
        b_read_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        (1, 0),
        "B ve la escritura de A (a = 1) y el campo b todavía intacto"
    );
    assert_eq!(
        store.get(),
        TwoFields { a: 1, b: 1 },
        "ambas acciones se serializaron sin perder cambios"
    );
}

/// E1-carga: 2 hilos × 10 000 `update(+1)` con la barrera FUERA del reductor.
/// No se pierde ningún incremento y la versión cuenta cada cambio real.
#[test]
fn e1_carga() {
    let _guard = lock_tests();
    let signal = Signal::new(0_i64);
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();

    for _ in 0..2 {
        let signal = signal.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            for _ in 0..10_000 {
                let _ = signal.update(|value| *value += 1);
            }
        }));
    }

    for handle in handles {
        handle.join().expect("los productores no deben paniquear");
    }

    assert_eq!(signal.get(), 20_000, "ningún incremento se pierde");
    assert_eq!(signal.version(), 20_000, "una versión por cambio real");
}

/// E1-get: un reductor detenido no bloquea `get()`; la lectura retorna de
/// inmediato con el valor ANTERIOR a la escritura en curso. El `get` corre en
/// un hilo con watchdog para que un bloqueo no cuelgue el test.
#[test]
fn e1_get() {
    let _guard = lock_tests();
    let signal = Signal::new(0_i32);
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();

    let a_signal = signal.clone();
    let a = thread::spawn(move || {
        let result = a_signal.update(|value| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            *value += 1;
        });
        assert!(result.is_some());
    });

    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("A debía entrar al reductor y detenerse");

    let getter_signal = signal.clone();
    let (get_tx, get_rx) = mpsc::channel::<i32>();
    let getter = thread::spawn(move || {
        let _ = get_tx.send(getter_signal.get());
    });

    let got = get_rx.recv_timeout(Duration::from_secs(5));

    // Liberar siempre a A antes de aseverar: si `get` se hubiera colgado, al
    // soltar `L_write` el hilo lector termina y el join no cuelga al padre.
    release_tx.send(()).expect("liberar a A");
    a.join().expect("A no debe paniquear");
    getter.join().expect("el lector no debe paniquear");

    assert_eq!(
        got.expect("get() debe retornar sin esperar al reductor"),
        0,
        "get() dentro/ante un reductor devuelve el valor previo"
    );
    assert_eq!(signal.get(), 1);
}

/// A1-signal: escribir OTRA señal desde un reductor entra en pánico con el
/// diagnóstico del contrato y no cambia ninguna de las dos señales.
#[test]
fn a1_signal() {
    let _guard = lock_tests();
    let a = Signal::new(0_i32);
    let b = Signal::new(0_i32);

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = a.update(|value| {
            *value = 1;
            let _ = b.set(5);
        });
    }));
    expect_reducer_panic(result);

    assert_eq!(a.get(), 0, "el candidato de A no se publica");
    assert_eq!(a.version(), 0);
    assert_eq!(
        b.get(),
        0,
        "la escritura sobre B se rechaza antes de aplicarse"
    );
    assert_eq!(b.version(), 0);

    assert!(a.set(7), "A queda usable tras el rechazo");
    assert!(b.set(8), "B queda usable tras el rechazo");
    assert_eq!((a.get(), b.get()), (7, 8));
}

/// A1-store: el mismo rechazo cuando la escritura a otra señal ocurre dentro
/// de una acción de `Store::dispatch`; ni el store ni la otra señal cambian.
#[test]
fn a1_store() {
    let _guard = lock_tests();
    let store = Store::new(TwoFields { a: 0, b: 0 });
    let other = Signal::new(0_i32);

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = store.dispatch(|state| {
            state.a = 1;
            let _ = other.set(5);
        });
    }));
    expect_reducer_panic(result);

    assert_eq!(store.get(), TwoFields { a: 0, b: 0 });
    assert_eq!(store.version(), 0);
    assert_eq!(other.get(), 0);
    assert_eq!(other.version(), 0);

    assert!(store.dispatch(|state| state.b = 1));
    assert!(other.set(1));
    assert_eq!(store.get(), TwoFields { a: 0, b: 1 });
    assert_eq!(other.get(), 1);
}

/// A2: `set` de la MISMA señal dentro de su reductor entra en pánico antes de
/// adquirir el siguiente `L_write` (sin deadlock), sin cambiar valor ni
/// versión; la señal queda usable.
#[test]
fn a2_same_signal_set_inside_reducer() {
    let _guard = lock_tests();
    let signal = Signal::new(0_i32);

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = signal.update(|value| {
            *value = 1;
            let _ = signal.set(9);
        });
    }));
    expect_reducer_panic(result);

    assert_eq!(signal.get(), 0, "la escritura anidada no se publica");
    assert_eq!(signal.version(), 0);
    assert!(signal.set(4), "sin deadlock y usable después");
    assert_eq!(signal.get(), 4);
}

/// A3: un panic propio en el reductor deja valor, versión y cola sin cambios;
/// un drenaje no entrega nada para esa señal y las operaciones posteriores
/// funcionan.
#[test]
fn a3_reducer_panic_leaves_state_untouched() {
    let _guard = lock_tests();
    let signal = Signal::new(0_i32);
    let deliveries = Arc::new(AtomicUsize::new(0));
    let deliveries_in = Arc::clone(&deliveries);
    let _keep = signal.subscribe(move |_: &i32| {
        deliveries_in.fetch_add(1, Ordering::SeqCst);
    });

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = signal.update(|value| {
            *value = 1;
            panic!("panic propio del reductor A3");
        });
    }));
    assert!(
        result.is_err(),
        "el panic propio debe propagarse al llamador"
    );
    assert_eq!(signal.get(), 0, "el candidato modificado no se publica");
    assert_eq!(signal.version(), 0);

    let runtime = StateRuntime::new();
    for _ in 0..64 {
        if !runtime.drain() {
            break;
        }
    }
    assert_eq!(
        deliveries.load(Ordering::SeqCst),
        0,
        "el panic no dejó ninguna entrega pendiente para la señal"
    );

    // Operaciones posteriores: set, get y una nueva suscripción funcionan.
    assert!(signal.set(3));
    assert_eq!(signal.get(), 3);
    let additional = Arc::new(AtomicUsize::new(0));
    let additional_in = Arc::clone(&additional);
    let _keep_additional = signal.subscribe(move |_: &i32| {
        additional_in.fetch_add(1, Ordering::SeqCst);
    });
    for _ in 0..64 {
        if !runtime.drain() {
            break;
        }
    }
    assert_eq!(additional.load(Ordering::SeqCst), 1);
    assert_eq!(deliveries.load(Ordering::SeqCst), 1);
}

/// R-ops: dentro del reductor se puede leer (misma y otra señal), suscribir y
/// cancelar en OTRA señal, y crear/soltar una `Signal` sin bloquearse.
#[test]
fn r_ops_read_subscribe_create_inside_reducer() {
    let _guard = lock_tests();
    let a = Signal::new(0_i32);
    let b = Signal::new(10_i32);

    let result = a.update(|value| {
        let same = a.get();
        let other = b.get();
        let mut subscription = b.subscribe(|_: &i32| {});
        assert!(
            subscription.cancel(),
            "cancelar la suscripción ajena es válido"
        );
        let temporary = Signal::new(5_i32);
        drop(temporary);
        *value += 1;
        (same, other, b.subscriber_count())
    });

    assert_eq!(result, Some((0, 10, 0)));
    assert_eq!(a.get(), 1);
}

/// Diagnósticos del Drop de la sonda R-drop.
#[derive(Default)]
struct DropState {
    /// Solo cuando está armado el Drop ejecuta la comprobación (evita ruido de
    /// clones temporales ajenos a la operación bajo prueba).
    armed: AtomicBool,
    checks: AtomicUsize,
    saw_panicking: AtomicBool,
    update_returned_none: AtomicBool,
    failures: Mutex<Vec<String>>,
}

/// Valor con `Drop` que verifica que `L_write` NO esté tomado ni la marca de
/// reductor activa: hace `get()` (no toma `L_write`) y `update(|_| {})` en el
/// MISMO hilo. Si el lock siguiera tomado, `update` se bloquearía (watchdog del
/// subproceso); si la marca siguiera activa, paniquearía con el diagnóstico de
/// R03 §A.2 (se registra como fallo).
struct DropProbe {
    id: u32,
    state: Arc<DropState>,
}

impl DropProbe {
    fn new(id: u32, state: Arc<DropState>) -> Self {
        Self { id, state }
    }

    fn push_failure(&self, message: impl Into<String>) {
        self.state
            .failures
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(message.into());
    }
}

impl Clone for DropProbe {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            state: Arc::clone(&self.state),
        }
    }
}

impl PartialEq for DropProbe {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

thread_local! {
    /// Evita recursión infinita: el `update` que corre dentro del `Drop` clona
    /// el valor, y ese clon no debe volver a ejecutar la comprobación.
    static DROP_REENTRY: Cell<bool> = const { Cell::new(false) };
}

/// Guard RAII por hilo de la comprobación en `Drop`.
struct DropReentry;

impl DropReentry {
    fn enter() -> Option<Self> {
        DROP_REENTRY.with(|flag| {
            if flag.get() {
                None
            } else {
                flag.set(true);
                Some(Self)
            }
        })
    }
}

impl Drop for DropReentry {
    fn drop(&mut self) {
        DROP_REENTRY.with(|flag| flag.set(false));
    }
}

/// Handle a la señal que se escribe en el escenario R-drop. Vive en el
/// subproceso de la sonda (un único escenario por proceso), así que no hay
/// ciclo entre el valor y la señal.
static DROP_SIGNAL: OnceLock<Signal<DropProbe>> = OnceLock::new();

impl Drop for DropProbe {
    fn drop(&mut self) {
        if !self.state.armed.load(Ordering::SeqCst) {
            return;
        }
        let Some(_reentry) = DropReentry::enter() else {
            return;
        };

        self.state
            .saw_panicking
            .store(thread::panicking(), Ordering::SeqCst);

        let Some(signal) = DROP_SIGNAL.get() else {
            self.push_failure("DROP_SIGNAL sin inicializar");
            self.state.checks.fetch_add(1, Ordering::SeqCst);
            return;
        };

        // No toma `L_write`: si el valor se libera bajo la sección, esto no
        // bloquea, pero el update siguiente sí lo delata.
        let _previous = signal.get();
        match catch_unwind(AssertUnwindSafe(|| signal.update(|_| {}))) {
            Ok(None) => self
                .state
                .update_returned_none
                .store(true, Ordering::SeqCst),
            Ok(Some(())) => self.push_failure("update en Drop cambió el valor"),
            Err(payload) => self.push_failure(format!(
                "update en Drop paniqueó: {}",
                panic_message(payload)
            )),
        }
        self.state.checks.fetch_add(1, Ordering::SeqCst);
    }
}

fn assert_drop_clean(state: &DropState) {
    let failures = state
        .failures
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    assert!(
        failures.is_empty(),
        "fallos detectados en Drop: {failures:?}"
    );
}

/// Cuerpo de la sonda R-drop normal (se ejecuta en el subproceso).
fn r_drop_normal_child() {
    let state = Arc::new(DropState::default());
    let signal = Signal::new(DropProbe::new(0, Arc::clone(&state)));
    assert!(
        DROP_SIGNAL.set(signal.clone()).is_ok(),
        "DROP_SIGNAL ya estaba inicializado"
    );

    state.armed.store(true, Ordering::SeqCst);

    // Valor reemplazado por set: se destruye una vez, sin panic y con
    // L_write libre (su update interna retorna None).
    assert!(signal.set(DropProbe::new(1, Arc::clone(&state))));
    assert_eq!(
        state.checks.load(Ordering::SeqCst),
        1,
        "el valor reemplazado por set debe destruirse una vez"
    );
    assert!(!state.saw_panicking.load(Ordering::SeqCst));
    assert!(state.update_returned_none.load(Ordering::SeqCst));
    state.update_returned_none.store(false, Ordering::SeqCst);

    // Candidato descartado por update sin cambio: misma comprobación.
    assert_eq!(signal.update(|_| {}), None);
    assert_eq!(
        state.checks.load(Ordering::SeqCst),
        2,
        "el candidato descartado por update sin cambio debe destruirse una vez"
    );
    assert!(!state.saw_panicking.load(Ordering::SeqCst));
    assert!(state.update_returned_none.load(Ordering::SeqCst));

    state.armed.store(false, Ordering::SeqCst);
    assert_drop_clean(&state);
    let _ = writeln!(std::io::stderr(), "R03A-RDROP normal OK");
}

/// Cuerpo de la sonda R-drop unwind (se ejecuta en el subproceso).
fn r_drop_unwind_child() {
    let state = Arc::new(DropState::default());
    let signal = Signal::new(DropProbe::new(0, Arc::clone(&state)));
    assert!(
        DROP_SIGNAL.set(signal.clone()).is_ok(),
        "DROP_SIGNAL ya estaba inicializado"
    );

    state.armed.store(true, Ordering::SeqCst);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = signal.update(|value| {
            value.id = 99;
            panic!("panic del reductor tras modificar el candidato (R-drop)");
        });
    }));
    assert!(result.is_err(), "el reductor debía paniquear");
    state.armed.store(false, Ordering::SeqCst);

    assert_eq!(
        state.checks.load(Ordering::SeqCst),
        1,
        "el candidato se destruye una vez durante el unwind"
    );
    assert!(
        state.saw_panicking.load(Ordering::SeqCst),
        "el Drop del candidato corre durante el unwind"
    );
    assert!(state.update_returned_none.load(Ordering::SeqCst));
    assert_drop_clean(&state);

    assert_eq!(signal.get().id, 0, "el candidato mutado no se publicó");
    assert_eq!(signal.version(), 0);
    let _ = writeln!(std::io::stderr(), "R03A-RDROP unwind OK");
}

/// Resultado de re-ejecutar este binario como subproceso.
#[derive(Debug)]
enum ChildOutcome {
    Finished { success: bool, output: String },
    TimedOut { output: String },
}

/// Lanza `current_exe` con `--exact <test_name>` y espera como máximo
/// `timeout`, matando al hijo si no termina (watchdog del padre).
fn run_self(
    test_name: &str,
    child_env: &str,
    extra_args: &[&str],
    timeout: Duration,
) -> ChildOutcome {
    let exe = std::env::current_exe().expect("ruta del binario de tests");
    let mut command = Command::new(exe);
    command
        .arg("--exact")
        .arg(test_name)
        .arg("--nocapture")
        .arg("--test-threads=1");
    for arg in extra_args {
        command.arg(arg);
    }
    command.env(child_env, "1");
    command.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = command.spawn().expect("lanzar el subproceso de prueba");
    let deadline = Instant::now() + timeout;
    loop {
        match child
            .try_wait()
            .expect("consultar el estado del subproceso")
        {
            Some(status) => {
                let output = collect_output(child);
                return ChildOutcome::Finished {
                    success: status.success(),
                    output,
                };
            }
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let output = collect_output(child);
                    return ChildOutcome::TimedOut { output };
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn collect_output(child: Child) -> String {
    match child.wait_with_output() {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            format!("{stdout}{stderr}")
        }
        Err(error) => format!("<no se pudo leer la salida del hijo: {error}>"),
    }
}

/// R-drop: el valor reemplazado por `set` y el candidato descartado por un
/// `update` sin cambio se destruyen con `L_write` libre. Corre en subproceso
/// con watchdog porque un lock aún tomado se manifestaría como cuelgue.
#[test]
fn r_drop_normal() {
    let _guard = lock_tests();
    if std::env::var_os("R03A_RDROP_NORMAL_CHILD").is_some() {
        r_drop_normal_child();
        return;
    }

    let outcome = run_self(
        "r_drop_normal",
        "R03A_RDROP_NORMAL_CHILD",
        &[],
        Duration::from_secs(5),
    );
    match outcome {
        ChildOutcome::Finished {
            success: true,
            output,
        } => {
            assert!(
                output.contains("R03A-RDROP normal OK"),
                "el subproceso no confirmó la sonda: {output}"
            );
        }
        other => panic!(
            "R-drop normal debe terminar sin cuelgue ni panic dentro del watchdog; \
             resultado: {other:?}"
        ),
    }
}

/// R-drop (unwind): un reductor que paniquea después de modificar el
/// candidato lo destruye fuera de la sección, también durante el unwind.
#[test]
fn r_drop_unwind() {
    let _guard = lock_tests();
    if std::env::var_os("R03A_RDROP_UNWIND_CHILD").is_some() {
        r_drop_unwind_child();
        return;
    }

    let outcome = run_self(
        "r_drop_unwind",
        "R03A_RDROP_UNWIND_CHILD",
        &[],
        Duration::from_secs(5),
    );
    match outcome {
        ChildOutcome::Finished {
            success: true,
            output,
        } => {
            assert!(
                output.contains("R03A-RDROP unwind OK"),
                "el subproceso no confirmó la sonda de unwind: {output}"
            );
        }
        other => panic!(
            "R-drop unwind debe terminar sin cuelgue ni panic dentro del watchdog; \
             resultado: {other:?}"
        ),
    }
}

/// Tipo cuyo `PartialEq` paniquea: la comparación `*snapshot != *candidate`
/// dentro de `update` es el único punto que lo invoca.
#[derive(Clone, Debug)]
struct PanicEqT {
    id: i32,
}

impl PartialEq for PanicEqT {
    fn eq(&self, _other: &Self) -> bool {
        panic!("PartialEq de PanicEqT paniquea a propósito (R-drop resultado)");
    }
}

/// Resultado del reductor de la sonda: escribe OTRA señal en su `Drop`. Debe
/// destruirse FUERA de la sección de escritura (`L_write` + marca de
/// reductor), o el `set` se rechazaría durante el unwind y abortaría el
/// proceso.
struct DropWriter {
    otra: Signal<i32>,
    value: i32,
}

impl Drop for DropWriter {
    fn drop(&mut self) {
        let _ = self.otra.set(self.value);
    }
}

/// Cuerpo de la sonda R-drop resultado (se ejecuta en el subproceso).
fn r_drop_resultado_con_partialeq_panic_child() {
    let otra = Signal::new(0_i32);
    let signal = Signal::new(PanicEqT { id: 0 });
    let otra_for_drop = otra.clone();

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = signal.update(move |value| {
            value.id = 1;
            DropWriter {
                otra: otra_for_drop,
                value: 7,
            }
        });
    }));
    assert!(
        result.is_err(),
        "el PartialEq del candidato debía paniquear"
    );
    assert_eq!(
        otra.get(),
        7,
        "el Drop del resultado debía escribir otra señal FUERA de la sección"
    );
    assert_eq!(signal.get().id, 0, "el candidato mutado no se publicó");
    assert_eq!(signal.version(), 0);
    let _ = writeln!(std::io::stderr(), "R03A-RDROP-PARTIALEQ OK");
}

/// R-drop (resultado): si el `PartialEq` paniquea, el valor `R` devuelto por el
/// reductor se destruye durante el unwind con la sección todavía tomada; su
/// `Drop` hace `otra.set(..)`. Si la destrucción ocurriera bajo `L_write` (o
/// con la marca de reductor activa), el `set` se rechazaría, el segundo panic
/// dentro del unwind abortaría el proceso y el hijo no terminaría OK. Corre en
/// subproceso con watchdog de 5 s (un abort no puede recuperarse en el padre).
#[test]
fn r_drop_resultado_con_partialeq_panic() {
    let _guard = lock_tests();
    if std::env::var_os("R03A_RDROP_PARTIALEQ_CHILD").is_some() {
        r_drop_resultado_con_partialeq_panic_child();
        return;
    }

    let outcome = run_self(
        "r_drop_resultado_con_partialeq_panic",
        "R03A_RDROP_PARTIALEQ_CHILD",
        &[],
        Duration::from_secs(5),
    );
    match outcome {
        ChildOutcome::Finished {
            success: true,
            output,
        } => {
            assert!(
                output.contains("R03A-RDROP-PARTIALEQ OK"),
                "el subproceso no confirmó la sonda: {output}"
            );
        }
        other => panic!(
            "el Drop del resultado del reductor no debe correr dentro de la \
             sección (ni abortar el proceso); resultado: {other:?}"
        ),
    }
}

/// Estado de la sonda de coalescencia (`r_drop_coalescencia_fuera_de_l_queue`).
#[derive(Default)]
struct CoalesceDropState {
    /// Solo cuando está armado, el `Drop` escribe la otra señal.
    armed: AtomicBool,
    /// Cantidad de valores destruidos con la sonda armada.
    drops: AtomicUsize,
    /// Fallos detectados en el `Drop` (p. ej. escritura rechazada).
    failures: Mutex<Vec<String>>,
}

/// Valor con `Drop` que escribe OTRA señal. Si el motor soltara el snapshot
/// desplazado por la coalescencia bajo `L_queue` (o bajo `L_write`), ese
/// `set` se bloquearía o sería rechazado como escritura desde un reductor
/// (§A.2): la sonda lo registra para que el test falle con diagnóstico.
struct CoalesceDropProbe {
    id: u32,
    other: Signal<i32>,
    state: Arc<CoalesceDropState>,
}

impl Clone for CoalesceDropProbe {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            other: self.other.clone(),
            state: Arc::clone(&self.state),
        }
    }
}

impl PartialEq for CoalesceDropProbe {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Drop for CoalesceDropProbe {
    fn drop(&mut self) {
        if !self.state.armed.load(Ordering::SeqCst) {
            return;
        }
        self.state.drops.fetch_add(1, Ordering::SeqCst);
        let other = self.other.clone();
        let id = self.id;
        let result = catch_unwind(AssertUnwindSafe(move || {
            let _ = other.set(id as i32 + 1_000);
        }));
        if let Err(payload) = result {
            self.state
                .failures
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(format!(
                    "el Drop de id={id} no pudo escribir otra señal: {}",
                    panic_message(payload)
                ));
        }
    }
}

/// Cuerpo de la sonda de coalescencia (se ejecuta en el subproceso).
///
/// Dos `set` seguidos SIN drenar la señal con `T` provocan la coalescencia de
/// la cola del hub: el segundo push reemplaza el snapshot del primero.
///
/// Limitación conocida de la API pública: dentro de `Signal::set` los locales
/// `snapshot` y `replaced` aún retienen el `Arc` viejo durante el encolado, así
/// que el snapshot que la cola desplaza NO es la última referencia en ese
/// instante y el caso "Drop bajo `L_queue`" no es forzable de forma
/// determinista desde aquí. Este test cubre el camino end-to-end (los valores
/// desplazados se destruyen sin colgarse ni ser rechazados) y el test interno
/// `versioned_coalescence_returns_displaced_snapshot` (notification.rs)
/// verifica que `push_versioned` devuelve el desplazado en vez de soltarlo.
fn r_drop_coalescencia_child() {
    let state = Arc::new(CoalesceDropState::default());
    let other = Signal::new(0_i32);
    let make = |id: u32| CoalesceDropProbe {
        id,
        other: other.clone(),
        state: Arc::clone(&state),
    };
    let signal = Signal::new(make(0));

    state.armed.store(true, Ordering::SeqCst);
    assert!(signal.set(make(1)), "primer set: debe cambiar");
    assert!(signal.set(make(2)), "segundo set: debe cambiar y coalescer");
    state.armed.store(false, Ordering::SeqCst);

    // Drenaje acotado: no debe quedar trabajo pendiente en el hub.
    let runtime = StateRuntime::new();
    for _ in 0..64 {
        if !runtime.drain() {
            break;
        }
    }

    assert_eq!(
        state.drops.load(Ordering::SeqCst),
        2,
        "los dos valores reemplazados por set deben destruirse"
    );
    let failures = state
        .failures
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    assert!(
        failures.is_empty(),
        "la destrucción de los snapshots desplazados no debe correr bajo L_queue/L_write: {failures:?}"
    );
    drop(signal);
    let _ = writeln!(std::io::stderr(), "R03A-RDROP-COALESCE OK");
}

/// R-drop (coalescencia): `set(a); set(b)` sin drenar coalescen en `L_queue`;
/// el snapshot desplazado debe soltarse FUERA de `L_queue` y de `L_write`. El
/// `Drop` de `T` escribe otra señal (un `set` bajo `L_queue`/`L_write` se
/// colgaría o paniquearía). Corre en subproceso con watchdog de 5 s.
#[test]
fn r_drop_coalescencia_fuera_de_l_queue() {
    let _guard = lock_tests();
    if std::env::var_os("R03A_RDROP_COALESCE_CHILD").is_some() {
        r_drop_coalescencia_child();
        return;
    }

    let outcome = run_self(
        "r_drop_coalescencia_fuera_de_l_queue",
        "R03A_RDROP_COALESCE_CHILD",
        &[],
        Duration::from_secs(5),
    );
    match outcome {
        ChildOutcome::Finished {
            success: true,
            output,
        } => {
            assert!(
                output.contains("R03A-RDROP-COALESCE OK"),
                "el subproceso no confirmó la sonda: {output}"
            );
        }
        other => panic!(
            "la coalescencia no debe colgar ni paniquear dentro del watchdog; \
             resultado: {other:?}"
        ),
    }
}

/// E1 histórica: barrera DENTRO de dos reductores. Bajo R03-A la
/// serialización de `L_write` impide que el segundo entre: se cuelga por
/// diseño, que es exactamente lo que se documenta. Sobre `9bef68c` terminaba
/// perdiendo una escritura.
#[test]
#[ignore = "histórica: reproduce H03 sobre 9bef68c; bajo R03-A se bloquea por diseño"]
fn e1_hist() {
    let _guard = lock_tests();
    if std::env::var_os("R03A_E1HIST_CHILD").is_some() {
        e1_hist_child();
        return;
    }

    let outcome = run_self(
        "e1_hist",
        "R03A_E1HIST_CHILD",
        &["--ignored"],
        Duration::from_secs(3),
    );
    let (colgado, detail) = match outcome {
        ChildOutcome::TimedOut { output } => (true, output),
        ChildOutcome::Finished { success, output } => (
            false,
            format!("el hijo terminó (success={success}): {output}"),
        ),
    };
    let _ = writeln!(std::io::stderr(), "R03-HIST E1 colgado={colgado}");
    assert!(
        colgado,
        "bajo R03-A la E1 histórica debe quedar colgada por la serialización \
         de L_write; {detail}"
    );
}

/// Cuerpo de la E1 histórica (subproceso). Bajo el contrato no retorna: el
/// primer reductor espera en la barrera y el segundo nunca puede entrar.
fn e1_hist_child() {
    let signal = Signal::new(0_i32);
    let barrier = Arc::new(Barrier::new(2));

    let first = {
        let signal = signal.clone();
        let barrier = Arc::clone(&barrier);
        thread::spawn(move || {
            let _ = signal.update(|value| {
                barrier.wait();
                *value += 1;
            });
        })
    };
    let second = {
        let signal = signal.clone();
        let barrier = Arc::clone(&barrier);
        thread::spawn(move || {
            let _ = signal.update(|value| {
                barrier.wait();
                *value += 1;
            });
        })
    };

    let _ = first.join();
    let _ = second.join();

    // Solo se alcanza sobre una base sin serialización de escritores: el
    // proceso termina rápido y el padre observa `colgado = false`.
    std::process::exit(0);
}
