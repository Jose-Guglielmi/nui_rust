//! R03-A / A-U2: aceptación de entrega, admisión y cancelación (contrato
//! rev. 4, §A.4 y §A.9).
//!
//! Cubre las sondas históricas que hoy se cuelgan (E4, E5, E6, E11B, E11C,
//! E11D) y las garantías nuevas de admisión: C-adm-1, C-adm-2, C-sub y C-drop.
//!
//! Los escenarios que pueden colgarse corren en un SUBPROCESO re-ejecutando
//! este mismo binario (`current_exe`) con el nombre exacto del hijo y un
//! watchdog de 5 s: el padre nunca se bloquea y asevera que el hijo terminó
//! OK. Los hijos llevan `#[ignore]` (el padre pasa `--ignored`) y además
//! comprueban una variable de entorno para no ejecutarse nunca en proceso.
//!
//! Los tests que corren en este proceso usan `Signal::new` / `StateRuntime::new`
//! (hub por defecto compartido). Un mutex propio serializa los tests de este
//! binario: las aserciones se hacen siempre sobre contadores propios, nunca
//! sobre el estado global de la cola, y los drenajes son acotados.

use std::ffi::OsStr;
use std::io::Write as _;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{Computed, Signal, StateRuntime, Subscription};

/// Variable que marca al subproceso con el escenario que debe ejecutar.
const CHILD_ENV: &str = "R03A_DELIVERY_CHILD";

/// Límite del watchdog del padre.
const WATCHDOG: Duration = Duration::from_secs(5);

/// Serializa los tests de este binario: comparten el hub por defecto y así
/// ninguno observa entregas de otro a mitad de una aserción.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock_tests() -> MutexGuard<'static, ()> {
    TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// `true` si este proceso es el hijo del escenario pedido.
fn es_hijo(escenario: &str) -> bool {
    std::env::var_os(CHILD_ENV).as_deref() == Some(OsStr::new(escenario))
}

/// Drenaje acotado: máximo 16 lotes, y corta en el primer lote vacío.
fn drenar(runtime: &StateRuntime) {
    for _ in 0..16 {
        if !runtime.drain() {
            break;
        }
    }
}

/// Resultado de re-ejecutar este binario como subproceso.
#[derive(Debug)]
enum ChildOutcome {
    Finished { success: bool, output: String },
    TimedOut { output: String },
}

/// Lanza el hijo `test_name` con el escenario `escenario` y espera como máximo
/// [`WATCHDOG`], matándolo si no termina.
fn run_child(test_name: &str, escenario: &str) -> ChildOutcome {
    let exe = std::env::current_exe().expect("ruta del binario de tests");
    let mut command = Command::new(exe);
    command
        .arg("--exact")
        .arg(test_name)
        .arg("--ignored")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(CHILD_ENV, escenario)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().expect("lanzar el subproceso de prueba");
    let deadline = Instant::now() + WATCHDOG;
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
                // Único sleep permitido: cadencia del watchdog (no ordena).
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

/// Asevera que el hijo terminó OK y dejó la marca de confirmación.
fn assert_child_ok(test_name: &str, escenario: &str, marca: &str) {
    match run_child(test_name, escenario) {
        ChildOutcome::Finished {
            success: true,
            output,
        } => {
            assert!(
                output.contains(marca),
                "el hijo {test_name} terminó pero no confirmó `{marca}`; salida: {output}"
            );
        }
        ChildOutcome::Finished {
            success: false,
            output,
        } => panic!(
            "el hijo {test_name} terminó con fallo (¿cuelgue parcial o aserción rota?); \
             salida: {output}"
        ),
        ChildOutcome::TimedOut { output } => panic!(
            "el hijo {test_name} no terminó dentro de {WATCHDOG:?} (cuelgue); salida: {output}"
        ),
    }
}

// ---------------------------------------------------------------------------
// E4 — el callback cancela su PROPIA `Subscription`.
// ---------------------------------------------------------------------------

#[test]
fn e4_callback_cancela_su_propia_suscripcion() {
    let _serial = lock_tests();
    assert_child_ok("e4_child_cancela_propia", "e4", "R03A-DELIVERY E4 OK");
}

#[test]
#[ignore = "hijo del watchdog R03-A: lo lanza el padre"]
fn e4_child_cancela_propia() {
    if !es_hijo("e4") {
        return;
    }
    let runtime = StateRuntime::new();
    let senal = Signal::new(0_u64);
    let entregas = Arc::new(AtomicUsize::new(0));
    let slot: Arc<Mutex<Option<Subscription>>> = Arc::new(Mutex::new(None));

    let slot_cb = Arc::clone(&slot);
    let entregas_cb = Arc::clone(&entregas);
    let propia = senal.subscribe(move |_: &u64| {
        entregas_cb.fetch_add(1, Ordering::SeqCst);
        let tomada = slot_cb
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(mut sub) = tomada {
            let _ = sub.cancel();
        }
    });
    *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(propia);

    assert!(senal.set(1), "0 → 1 debe notificar");
    drenar(&runtime);
    assert_eq!(
        entregas.load(Ordering::SeqCst),
        1,
        "la invocación admitida termina normalmente"
    );

    assert!(senal.set(2), "1 → 2 debe notificar");
    drenar(&runtime);
    assert_eq!(
        entregas.load(Ordering::SeqCst),
        1,
        "la propia entrada cancelada no vuelve a invocarse"
    );
    let _ = writeln!(std::io::stderr(), "R03A-DELIVERY E4 OK");
}

// ---------------------------------------------------------------------------
// E5 — el callback cancela OTRA suscripción de la misma señal.
// ---------------------------------------------------------------------------

#[test]
fn e5_callback_cancela_otra_suscripcion() {
    let _serial = lock_tests();
    assert_child_ok("e5_child_cancela_ajena", "e5", "R03A-DELIVERY E5 OK");
}

#[test]
#[ignore = "hijo del watchdog R03-A: lo lanza el padre"]
fn e5_child_cancela_ajena() {
    if !es_hijo("e5") {
        return;
    }
    let runtime = StateRuntime::new();
    let senal = Signal::new(0_u64);
    let primera = Arc::new(AtomicUsize::new(0));
    let segunda = Arc::new(AtomicUsize::new(0));
    let slot: Arc<Mutex<Option<Subscription>>> = Arc::new(Mutex::new(None));

    let slot_cb = Arc::clone(&slot);
    let primera_cb = Arc::clone(&primera);
    let _keep_primera = senal.subscribe(move |_: &u64| {
        primera_cb.fetch_add(1, Ordering::SeqCst);
        let tomada = slot_cb
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(mut ajena) = tomada {
            let _ = ajena.cancel();
        }
    });

    let segunda_cb = Arc::clone(&segunda);
    let sub_ajena = senal.subscribe(move |_: &u64| {
        segunda_cb.fetch_add(1, Ordering::SeqCst);
    });
    *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(sub_ajena);

    assert!(senal.set(1), "0 → 1 debe notificar");
    drenar(&runtime);
    assert_eq!(
        primera.load(Ordering::SeqCst),
        1,
        "el primer callback (el que cancela) corre"
    );
    assert_eq!(
        segunda.load(Ordering::SeqCst),
        0,
        "la entrada cancelada no comienza en esa entrega"
    );

    assert!(senal.set(2), "1 → 2 debe notificar");
    drenar(&runtime);
    assert_eq!(primera.load(Ordering::SeqCst), 2);
    assert_eq!(
        segunda.load(Ordering::SeqCst),
        0,
        "tampoco en entregas posteriores"
    );
    let _ = writeln!(std::io::stderr(), "R03A-DELIVERY E5 OK");
}

// ---------------------------------------------------------------------------
// E6 — el callback se suscribe a la MISMA señal durante la entrega.
// ---------------------------------------------------------------------------

#[test]
fn e6_callback_se_suscribe_a_la_misma_senal() {
    let _serial = lock_tests();
    assert_child_ok("e6_child_suscribe_misma", "e6", "R03A-DELIVERY E6 OK");
}

#[test]
#[ignore = "hijo del watchdog R03-A: lo lanza el padre"]
fn e6_child_suscribe_misma() {
    if !es_hijo("e6") {
        return;
    }
    let runtime = StateRuntime::new();
    let senal = Signal::new(0_u64);
    let original = Arc::new(AtomicUsize::new(0));
    let nueva = Arc::new(AtomicUsize::new(0));
    let creada = Arc::new(AtomicBool::new(false));
    let guardadas: Arc<Mutex<Vec<Subscription>>> = Arc::new(Mutex::new(Vec::new()));

    let senal_cb = senal.clone();
    let original_cb = Arc::clone(&original);
    let nueva_cb = Arc::clone(&nueva);
    let creada_cb = Arc::clone(&creada);
    let guardadas_cb = Arc::clone(&guardadas);
    let _keep = senal.subscribe(move |_: &u64| {
        original_cb.fetch_add(1, Ordering::SeqCst);
        if !creada_cb.swap(true, Ordering::SeqCst) {
            let nueva_cb = Arc::clone(&nueva_cb);
            let sub = senal_cb.subscribe(move |_: &u64| {
                nueva_cb.fetch_add(1, Ordering::SeqCst);
            });
            // Handle vivo: la entrada nueva debe seguir registrada.
            guardadas_cb
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(sub);
        }
    });

    assert!(senal.set(1), "0 → 1 debe notificar");
    drenar(&runtime);
    assert_eq!(original.load(Ordering::SeqCst), 1);
    assert_eq!(
        nueva.load(Ordering::SeqCst),
        0,
        "la suscripción creada durante la entrega no recibe esa entrega"
    );

    assert!(senal.set(2), "1 → 2 debe notificar");
    drenar(&runtime);
    assert_eq!(original.load(Ordering::SeqCst), 2);
    assert_eq!(
        nueva.load(Ordering::SeqCst),
        1,
        "sí recibe la entrega siguiente"
    );
    let _ = writeln!(std::io::stderr(), "R03A-DELIVERY E6 OK");
}

// ---------------------------------------------------------------------------
// E11B — `Computed::dispose` desde el callback de su fuente.
// ---------------------------------------------------------------------------

#[test]
fn e11b_dispose_desde_callback_de_la_fuente() {
    let _serial = lock_tests();
    assert_child_ok("e11b_child_dispose", "e11b", "R03A-DELIVERY E11B OK");
}

#[test]
#[ignore = "hijo del watchdog R03-A: lo lanza el padre"]
fn e11b_child_dispose() {
    if !es_hijo("e11b") {
        return;
    }
    let runtime = StateRuntime::new();
    let fuente = Signal::new(0_u64);
    let f_cb = fuente.clone();
    let computed = Computed::new(move || f_cb.get());

    let c_cb = computed.clone();
    let _keep = fuente.subscribe(move |_: &u64| {
        c_cb.dispose();
    });

    assert!(fuente.set(1), "0 → 1 debe notificar");
    drenar(&runtime);
    assert_eq!(
        computed.get(),
        1,
        "la reevaluación anterior al dispose terminó y publicó su valor"
    );
    assert_eq!(
        computed.dependency_count(),
        0,
        "dispose retiró las dependencias"
    );

    assert!(fuente.set(2), "1 → 2 debe notificar");
    drenar(&runtime);
    assert_eq!(computed.get(), 1, "el computed desechado queda congelado");
    let _ = writeln!(std::io::stderr(), "R03A-DELIVERY E11B OK");
}

// ---------------------------------------------------------------------------
// E11C — dispose de un Computed en otro hilo mientras el hilo que drena está
// detenido dentro de un callback de la fuente; se libera después.
// ---------------------------------------------------------------------------

#[test]
fn e11c_dispose_cruzado_con_drenaje_detenido() {
    let _serial = lock_tests();
    assert_child_ok(
        "e11c_child_dispose_cruzado",
        "e11c",
        "R03A-DELIVERY E11C OK",
    );
}

#[test]
#[ignore = "hijo del watchdog R03-A: lo lanza el padre"]
fn e11c_child_dispose_cruzado() {
    if !es_hijo("e11c") {
        return;
    }
    let fuente = Signal::new(0_u64);
    let f_cb = fuente.clone();
    let llamadas = Arc::new(AtomicUsize::new(0));
    let dentro = Arc::new(Barrier::new(2));
    let liberar = Arc::new(Barrier::new(2));

    let llamadas_cb = Arc::clone(&llamadas);
    let dentro_cb = Arc::clone(&dentro);
    let liberar_cb = Arc::clone(&liberar);
    let computed = Computed::new(move || {
        let valor = f_cb.get();
        // Llamada 0: evaluación eager. Llamada ≥1: reevaluación dentro del
        // drenaje; se detiene con el callback de la fuente admitido.
        if llamadas_cb.fetch_add(1, Ordering::SeqCst) >= 1 {
            dentro_cb.wait();
            liberar_cb.wait();
        }
        valor
    });

    let f_a = fuente.clone();
    let hilo_d = thread::spawn(move || {
        let runtime = StateRuntime::new();
        let _ = f_a.set(1);
        drenar(&runtime);
    });

    // El hilo D está dentro de `compute`, sosteniendo la invocación admitida.
    dentro.wait();

    let (dispose_tx, dispose_rx) = mpsc::channel::<()>();
    let computed_c = computed.clone();
    let hilo_c = thread::spawn(move || {
        computed_c.dispose();
        let _ = dispose_tx.send(());
    });

    dispose_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("dispose no debe esperar al callback admitido de la fuente");

    // Recién ahora se libera el drenaje.
    liberar.wait();
    hilo_d.join().expect("el hilo que drena no debe paniquear");
    hilo_c
        .join()
        .expect("el hilo que dispone no debe paniquear");

    assert_eq!(
        computed.dependency_count(),
        0,
        "tras dispose no quedan dependencias activas"
    );
    let _ = writeln!(std::io::stderr(), "R03A-DELIVERY E11C OK");
}

// ---------------------------------------------------------------------------
// E11D — ABBA con dependencias dinámicas (réplica de la sonda histórica).
// ---------------------------------------------------------------------------

#[test]
fn e11d_abba_con_dependencias_dinamicas() {
    let _serial = lock_tests();
    assert_child_ok("e11d_child_abba_dinamico", "e11d", "R03A-DELIVERY E11D OK");
}

#[test]
#[ignore = "hijo del watchdog R03-A: lo lanza el padre"]
fn e11d_child_abba_dinamico() {
    if !es_hijo("e11d") {
        return;
    }

    let mut intentos = 0usize;
    for i in 0..50usize {
        intentos = i + 1;

        let x = Signal::new(0_u64);
        let y = Signal::new(0_u64);
        // flag=false → el compute lee X (deps {X}); tras cambiarlo a true, la
        // siguiente reevaluación lee Y (conjunto {Y}).
        let flag = Arc::new(AtomicBool::new(false));
        let llamadas = Arc::new(AtomicUsize::new(0));
        let dentro = Arc::new(Barrier::new(2));
        let liberar = Arc::new(Barrier::new(2));

        let flag_cb = Arc::clone(&flag);
        let llamadas_cb = Arc::clone(&llamadas);
        let x_cb = x.clone();
        let y_cb = y.clone();
        let dentro_cb = Arc::clone(&dentro);
        let liberar_cb = Arc::clone(&liberar);
        let computed = Computed::new(move || {
            let valor = if flag_cb.load(Ordering::SeqCst) {
                y_cb.get()
            } else {
                x_cb.get()
            };
            // Llamada 0: eager. Llamada ≥1: reevaluación dentro del drenaje
            // de X, detenida mientras el hilo B llama dispose.
            if llamadas_cb.fetch_add(1, Ordering::SeqCst) >= 1 {
                dentro_cb.wait();
                liberar_cb.wait();
            }
            valor
        });

        flag.store(true, Ordering::SeqCst);

        let x_a = x.clone();
        let hilo_a = thread::spawn(move || {
            let runtime = StateRuntime::new();
            let _ = x_a.set(1);
            drenar(&runtime);
        });

        // A está dentro de compute, sosteniendo el callback admitido de X.
        dentro.wait();

        let computed_b = computed.clone();
        let hilo_b = thread::spawn(move || {
            computed_b.dispose();
        });

        // Reparte CPU para que B intente el dispose antes de liberar a A;
        // no es un sleep de orden.
        for _ in 0..10_000 {
            thread::yield_now();
        }

        liberar.wait();
        hilo_a.join().expect("join del hilo A de E11D");
        hilo_b.join().expect("join del hilo B de E11D");
        drenar(&StateRuntime::new());
    }

    assert_eq!(
        intentos, 50,
        "se completaron todos los intentos sin cuelgue"
    );
    let _ = writeln!(
        std::io::stderr(),
        "R03A-DELIVERY E11D OK intentos={intentos}"
    );
}

// ---------------------------------------------------------------------------
// C-adm-1 — mismo hilo: el callback 1 de 3 cancela al 3.
// ---------------------------------------------------------------------------

#[test]
fn c_adm_1_callback_uno_cancela_al_tercero() {
    let _serial = lock_tests();
    let runtime = StateRuntime::new();
    let senal = Signal::new(0_u64);
    let orden: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let tercero = Arc::new(AtomicUsize::new(0));
    let slot_tercero: Arc<Mutex<Option<Subscription>>> = Arc::new(Mutex::new(None));

    let mut _keep: Vec<Subscription> = Vec::new();

    let orden_1 = Arc::clone(&orden);
    let slot_1 = Arc::clone(&slot_tercero);
    _keep.push(senal.subscribe(move |_: &u64| {
        orden_1
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(1);
        let tomada = slot_1
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(mut sub) = tomada {
            let _ = sub.cancel();
        }
    }));

    let orden_2 = Arc::clone(&orden);
    _keep.push(senal.subscribe(move |_: &u64| {
        orden_2
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(2);
    }));

    let orden_3 = Arc::clone(&orden);
    let tercero_cb = Arc::clone(&tercero);
    let sub_tercero = senal.subscribe(move |_: &u64| {
        orden_3
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(3);
        tercero_cb.fetch_add(1, Ordering::SeqCst);
    });
    *slot_tercero
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(sub_tercero);

    assert!(senal.set(1), "0 → 1 debe notificar");
    drenar(&runtime);
    assert_eq!(
        *orden.lock().unwrap_or_else(|poison| poison.into_inner()),
        vec![1, 2],
        "en esa entrega el 3 no se invoca"
    );
    assert_eq!(tercero.load(Ordering::SeqCst), 0);

    assert!(senal.set(2), "1 → 2 debe notificar");
    drenar(&runtime);
    assert_eq!(
        *orden.lock().unwrap_or_else(|poison| poison.into_inner()),
        vec![1, 2, 1, 2],
        "en una entrega posterior tampoco se invoca el 3"
    );
    assert_eq!(tercero.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------------------
// C-adm-2 — otro hilo: `cancel` retorna antes de liberar el callback admitido.
// ---------------------------------------------------------------------------

#[test]
fn c_adm_2_cancel_retorna_antes_del_callback_admitido() {
    let _serial = lock_tests();
    let senal = Signal::new(0_u64);
    let invocaciones = Arc::new(AtomicUsize::new(0));
    let (admitido_tx, admitido_rx) = mpsc::channel::<()>();
    let (liberar_tx, liberar_rx) = mpsc::channel::<()>();

    let invocaciones_cb = Arc::clone(&invocaciones);
    let mut sub = senal.subscribe(move |_: &u64| {
        invocaciones_cb.fetch_add(1, Ordering::SeqCst);
        let _ = admitido_tx.send(());
        // El callback admitido queda DETENIDO esperando que el test lo libere.
        let _ = liberar_rx.recv();
    });

    let senal_d = senal.clone();
    let hilo_d = thread::spawn(move || {
        let _ = senal_d.set(1);
        drenar(&StateRuntime::new());
    });

    admitido_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("el callback debía quedar admitido y detenido");

    let (retorno_tx, retorno_rx) = mpsc::channel::<bool>();
    let hilo_c = thread::spawn(move || {
        let cancelado = sub.cancel();
        let _ = retorno_tx.send(cancelado);
    });

    let cancelado = retorno_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("cancel debe retornar ANTES de liberar el callback");
    assert!(cancelado, "la suscripción estaba activa");
    assert_eq!(
        invocaciones.load(Ordering::SeqCst),
        1,
        "el callback sigue detenido (no fue interrumpido)"
    );

    // Recién ahora termina el callback admitido.
    liberar_tx.send(()).expect("liberar el callback admitido");
    hilo_d.join().expect("el hilo que drena no debe paniquear");
    hilo_c
        .join()
        .expect("el hilo que cancela no debe paniquear");

    assert!(senal.set(2), "1 → 2 debe notificar");
    drenar(&StateRuntime::new());
    assert_eq!(
        invocaciones.load(Ordering::SeqCst),
        1,
        "una entrega posterior no invoca la entrada cancelada"
    );
}

// ---------------------------------------------------------------------------
// C-sub — suscripción creada durante una entrega: no recibe esa entrega.
// ---------------------------------------------------------------------------

#[test]
fn c_sub_suscripcion_creada_durante_entrega() {
    let _serial = lock_tests();
    let runtime = StateRuntime::new();
    let senal = Signal::new(0_u64);
    let original = Arc::new(AtomicUsize::new(0));
    let nueva = Arc::new(AtomicUsize::new(0));
    let creada = Arc::new(AtomicBool::new(false));
    let _guardadas: Arc<Mutex<Vec<Subscription>>> = Arc::new(Mutex::new(Vec::new()));

    let senal_cb = senal.clone();
    let original_cb = Arc::clone(&original);
    let nueva_cb = Arc::clone(&nueva);
    let creada_cb = Arc::clone(&creada);
    let guardadas_cb = Arc::clone(&_guardadas);
    let _keep = senal.subscribe(move |_: &u64| {
        original_cb.fetch_add(1, Ordering::SeqCst);
        if !creada_cb.swap(true, Ordering::SeqCst) {
            let nueva_cb = Arc::clone(&nueva_cb);
            let sub = senal_cb.subscribe(move |_: &u64| {
                nueva_cb.fetch_add(1, Ordering::SeqCst);
            });
            guardadas_cb
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(sub);
        }
    });

    assert!(senal.set(1), "0 → 1 debe notificar");
    drenar(&runtime);
    assert_eq!(original.load(Ordering::SeqCst), 1);
    assert_eq!(
        nueva.load(Ordering::SeqCst),
        0,
        "la suscripción creada durante la entrega no recibe esa entrega"
    );

    assert!(senal.set(2), "1 → 2 debe notificar");
    drenar(&runtime);
    assert_eq!(original.load(Ordering::SeqCst), 2);
    assert_eq!(
        nueva.load(Ordering::SeqCst),
        1,
        "sí recibe la entrega siguiente"
    );
}

// ---------------------------------------------------------------------------
// C-drop — las capturas de un callback cancelado se destruyen fuera de
// `L_struct`: un `Drop` que se suscribe a la MISMA señal no se bloquea.
// ---------------------------------------------------------------------------

#[test]
fn c_drop_drop_que_resuscribe_no_cuelga() {
    let _serial = lock_tests();
    assert_child_ok(
        "c_drop_child_resuscribe",
        "c_drop",
        "R03A-DELIVERY C-DROP OK",
    );
}

/// Captura con `Drop` que se suscribe a la MISMA señal y suelta el handle.
struct ResubscribeOnDrop {
    senal: Signal<u64>,
    entregas: Arc<AtomicUsize>,
    activo: Arc<AtomicBool>,
}

impl Drop for ResubscribeOnDrop {
    fn drop(&mut self) {
        self.activo.store(false, Ordering::SeqCst);
        let senal = self.senal.clone();
        let entregas = Arc::clone(&self.entregas);
        // Si la cancelación sostuviera `L_struct`, este subscribe se colgaría.
        let _sub = senal.subscribe(move |_: &u64| {
            entregas.fetch_add(1, Ordering::SeqCst);
        });
    }
}

#[test]
#[ignore = "hijo del watchdog R03-A: lo lanza el padre"]
fn c_drop_child_resuscribe() {
    if !es_hijo("c_drop") {
        return;
    }
    let runtime = StateRuntime::new();
    let senal = Signal::new(0_u64);
    let entregas = Arc::new(AtomicUsize::new(0));
    let activo = Arc::new(AtomicBool::new(true));

    let guard = ResubscribeOnDrop {
        senal: senal.clone(),
        entregas: Arc::clone(&entregas),
        activo: Arc::clone(&activo),
    };
    let mut original = senal.subscribe(move |_: &u64| {
        // Mantiene viva la captura con `Drop` dentro del callback.
        let _ = &guard;
    });

    // Cancelación desde fuera: el drop de la captura intenta suscribirse a la
    // misma señal. No debe colgarse.
    assert!(original.cancel(), "la suscripción original estaba activa");
    assert!(
        !activo.load(Ordering::SeqCst),
        "el Drop de la captura corrió durante la cancelación"
    );

    assert_eq!(
        entregas.load(Ordering::SeqCst),
        0,
        "la suscripción creada y soltada por el Drop no recibe nada"
    );
    assert!(senal.set(1), "0 → 1 debe notificar");
    drenar(&runtime);
    assert_eq!(
        entregas.load(Ordering::SeqCst),
        0,
        "no quedó ninguna suscripción viva"
    );
    let _ = writeln!(std::io::stderr(), "R03A-DELIVERY C-DROP OK");
}
