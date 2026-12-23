//! R03-A / A-U3c: aceptación del drenaje cooperativo (contrato rev. 4,
//! §A.4 «Presupuesto y resultado del drenaje» y §A.9).
//!
//! Cubre los escenarios B-* del presupuesto por invocación (cursor de
//! continuación, coalescencia por versión, cancelación a mitad de instantánea,
//! altas con cursor pendiente, muerte de la señal, muchas señales FIFO,
//! propagación diferida, fusión y presupuesto de tiempo) y los D-* del
//! resultado del drenaje (vacío, `drain_ui` reentrante, Busy entre hilos y
//! drenaje reentrante desde un callback).
//!
//! El hub por defecto de proceso es COMPARTIDO por todo este binario: un
//! `Mutex` estático serializa los tests y un guard RAII restaura
//! `DrainBudget::default()` al terminar cada uno, drenando antes y después
//! hasta vacío con un bucle acotado. Todos los drenajes de cada test están
//! acotados; el único caso que puede colgarse históricamente (drenaje
//! reentrante) corre en un subproceso con watchdog de 5 s.

use std::ffi::OsStr;
use std::io::Write as _;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{DrainBudget, Signal, StateRuntime, Subscription, bind_text, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};

/// Variable que marca al subproceso con el escenario que debe ejecutar.
const CHILD_ENV: &str = "R03A_DRAIN_CHILD";

/// Límite del watchdog del padre (regla común para subprocesos).
const WATCHDOG: Duration = Duration::from_secs(5);

/// Serializa los tests de este binario: todos comparten el hub por defecto.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock_tests() -> MutexGuard<'static, ()> {
    TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// Drenaje acotado hasta vaciar la cola/cursor del hub.
fn drenar_hasta_vacio(runtime: &StateRuntime, max: usize) {
    for _ in 0..max {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
    }
}

/// Guard RAII: deja el hub por defecto con el presupuesto de fábrica y sin
/// trabajo pendiente, tanto al empezar como al terminar cada test.
struct HubGuard;

impl HubGuard {
    fn new() -> Self {
        let runtime = StateRuntime::new();
        runtime.set_drain_budget(DrainBudget::default());
        drenar_hasta_vacio(&runtime, 1000);
        Self
    }
}

impl Drop for HubGuard {
    fn drop(&mut self) {
        let runtime = StateRuntime::new();
        runtime.set_drain_budget(DrainBudget::default());
        drenar_hasta_vacio(&runtime, 1000);
    }
}

type LogIndices = Arc<Mutex<Vec<usize>>>;
type LogPares = Arc<Mutex<Vec<(usize, u64)>>>;
type LogPorIndice = Arc<Mutex<Vec<Vec<u64>>>>;

fn tomar<T: Clone>(log: &Arc<Mutex<Vec<T>>>) -> Vec<T> {
    log.lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

fn longitud<T>(log: &Arc<Mutex<Vec<T>>>) -> usize {
    log.lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .len()
}

/// Drena contando las invocaciones efectivas de cada drenaje (diferencia del
/// largo del log de callbacks). Solo registra los drenajes que retornan `true`.
fn drenar_contando(runtime: &StateRuntime, log: &LogIndices, max: usize) -> Vec<usize> {
    let mut counts = Vec::new();
    for _ in 0..max {
        if !runtime.has_pending() {
            break;
        }
        let antes = longitud(log);
        if runtime.drain() {
            counts.push(longitud(log) - antes);
        }
    }
    counts
}

// ---------------------------------------------------------------------------
// B-muchos-subs — 1 señal, 5000 suscriptores, presupuesto 1024 por drenaje.
// ---------------------------------------------------------------------------

#[test]
fn b_muchos_subs_presupuesto_por_invocaciones() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let signal = Signal::new(0_u64);
    let log: LogIndices = Arc::new(Mutex::new(Vec::new()));

    let _subs: Vec<Subscription> = (0..5000)
        .map(|indice| {
            let log = Arc::clone(&log);
            signal.subscribe(move |_value: &u64| {
                log.lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push(indice);
            })
        })
        .collect();

    runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(1024),
        max_duration: None,
    });
    assert!(signal.set(1_u64));

    let counts = drenar_contando(&runtime, &log, 20);
    assert_eq!(
        counts,
        vec![1024, 1024, 1024, 1024, 904],
        "5 drenajes con el presupuesto configurado"
    );
    assert_eq!(
        tomar(&log),
        (0..5000).collect::<Vec<usize>>(),
        "orden global de registro y cada suscriptor una sola vez"
    );
    assert!(
        !runtime.has_pending(),
        "la instantánea y la cola quedaron vacías"
    );
}

// ---------------------------------------------------------------------------
// B-cont-version — set(2) con el cursor de la versión 1 pendiente.
// ---------------------------------------------------------------------------

#[test]
fn b_cont_version_ninguna_version_salta_el_cursor() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let signal = Signal::new(0_u64);
    let log: LogPares = Arc::new(Mutex::new(Vec::new()));

    let _subs: Vec<Subscription> = (0..5000)
        .map(|indice| {
            let log = Arc::clone(&log);
            signal.subscribe(move |value: &u64| {
                log.lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push((indice, *value));
            })
        })
        .collect();

    runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(1024),
        max_duration: None,
    });
    assert!(signal.set(1_u64));
    assert!(runtime.drain(), "primer drenaje: 1024 invocaciones");
    assert!(runtime.has_pending(), "queda el cursor con 3976 entradas");
    assert_eq!(longitud(&log), 1024, "primer trozo del snapshot 1");

    // Nueva versión mientras el cursor de la 1 está pendiente.
    assert!(signal.set(2_u64));

    for _ in 0..100 {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
    }
    assert!(!runtime.has_pending(), "el drenaje convergió");

    let entradas = tomar(&log);
    assert_eq!(entradas.len(), 10_000, "5000 entregas de 1 y 5000 de 2");
    let primera_dos = entradas
        .iter()
        .position(|(_indice, valor)| *valor == 2)
        .expect("alguna entrega con 2");
    assert_eq!(
        primera_dos, 5000,
        "las 3976 entradas restantes reciben 1 antes que nadie reciba 2"
    );

    for (posicion, (indice, valor)) in entradas[..5000].iter().enumerate() {
        assert_eq!(*valor, 1, "snapshot 1 en la posición {posicion}");
        assert_eq!(*indice, posicion, "orden de registro en el snapshot 1");
    }
    for (posicion, (indice, valor)) in entradas[5000..].iter().enumerate() {
        assert_eq!(*valor, 2, "snapshot 2 en la posición {posicion}");
        assert_eq!(*indice, posicion, "orden de registro en el snapshot 2");
    }
}

// ---------------------------------------------------------------------------
// B-cont-cancel — cancelar 2000..3000 entre el primer y el segundo drenaje.
// ---------------------------------------------------------------------------

#[test]
fn b_cont_cancel_entradas_canceladas_no_se_invocan() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let signal = Signal::new(0_u64);
    let log: LogPares = Arc::new(Mutex::new(Vec::new()));

    let mut subs: Vec<Subscription> = (0..5000)
        .map(|indice| {
            let log = Arc::clone(&log);
            signal.subscribe(move |value: &u64| {
                log.lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push((indice, *value));
            })
        })
        .collect();

    runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(1024),
        max_duration: None,
    });
    assert!(signal.set(1_u64));
    assert!(runtime.drain(), "primer drenaje con cursor pendiente");
    assert!(runtime.has_pending());

    for sub in &mut subs[2000..3000] {
        assert!(sub.cancel(), "la suscripción estaba activa");
    }

    for _ in 0..100 {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
    }
    assert!(!runtime.has_pending(), "el drenaje convergió");

    let entradas = tomar(&log);
    let mut invocados = Vec::new();
    for (indice, valor) in &entradas {
        assert!(
            !(2000..3000).contains(indice),
            "la entrada cancelada {indice} no debe invocarse"
        );
        assert_eq!(
            *valor, 1,
            "la continuación del cursor entrega el snapshot 1"
        );
        invocados.push(*indice);
    }

    let esperados: Vec<usize> = (0..2000).chain(3000..5000).collect();
    assert_eq!(
        invocados, esperados,
        "todas las entradas activas reciben la continuación, en orden y una vez"
    );
    assert_eq!(entradas.len(), 4000, "1000 canceladas no se invocan");
}

// ---------------------------------------------------------------------------
// B-cont-sub — suscribir una entrada nueva con cursor pendiente.
// ---------------------------------------------------------------------------

#[test]
fn b_cont_sub_nueva_entrada_no_recibe_el_cursor() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let signal = Signal::new(0_u64);
    let vistos: LogPorIndice = Arc::new(Mutex::new(vec![Vec::new(); 5]));
    let nuevas: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));

    let _subs: Vec<Subscription> = (0..5)
        .map(|indice| {
            let vistos = Arc::clone(&vistos);
            signal.subscribe(move |value: &u64| {
                vistos.lock().unwrap_or_else(|poison| poison.into_inner())[indice].push(*value);
            })
        })
        .collect();

    runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(2),
        max_duration: None,
    });
    assert!(signal.set(1_u64));
    assert!(runtime.drain(), "primer drenaje: 2 invocaciones");
    assert!(
        runtime.has_pending(),
        "cursor pendiente sobre las 3 restantes"
    );

    let nuevas_cb = Arc::clone(&nuevas);
    let _nueva = signal.subscribe(move |value: &u64| {
        nuevas_cb
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(*value);
    });

    for _ in 0..20 {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
    }
    assert!(
        nuevas
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty(),
        "la entrada nueva no recibe el snapshot del cursor"
    );

    assert!(signal.set(2_u64));
    for _ in 0..20 {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
    }
    assert_eq!(
        *nuevas.lock().unwrap_or_else(|poison| poison.into_inner()),
        vec![2],
        "la entrada nueva recibe el siguiente set"
    );
    assert_eq!(
        *vistos.lock().unwrap_or_else(|poison| poison.into_inner()),
        vec![vec![1, 2]; 5],
        "las entradas originales ven 1 y luego 2"
    );
}

// ---------------------------------------------------------------------------
// B-cont-muerte — soltar la señal con cursor pendiente.
// ---------------------------------------------------------------------------

#[test]
fn b_cont_muerte_senal_soltada_descarta_el_cursor() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let signal = Signal::new(0_u64);
    let invocaciones = Arc::new(AtomicUsize::new(0));

    let subs: Vec<Subscription> = (0..10)
        .map(|_| {
            let invocaciones = Arc::clone(&invocaciones);
            signal.subscribe(move |_value: &u64| {
                invocaciones.fetch_add(1, Ordering::SeqCst);
            })
        })
        .collect();

    runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(2),
        max_duration: None,
    });
    assert!(signal.set(1_u64));
    assert!(runtime.drain(), "primer drenaje: 2 invocaciones");
    assert!(runtime.has_pending(), "queda cursor con 8 entradas");

    let antes = invocaciones.load(Ordering::SeqCst);
    assert_eq!(antes, 2);
    drop(subs);
    drop(signal);

    for _ in 0..20 {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
    }
    assert!(!runtime.has_pending(), "el cursor muerto se descartó");
    assert_eq!(
        invocaciones.load(Ordering::SeqCst),
        antes,
        "ninguna entrada de la señal muerta se invoca"
    );
}

// ---------------------------------------------------------------------------
// B-muchas-señales — 5000 señales con 1 suscriptor, FIFO por primera
// aparición.
// ---------------------------------------------------------------------------

#[test]
fn b_muchas_senales_fifo_por_primera_aparicion() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let log: LogIndices = Arc::new(Mutex::new(Vec::new()));

    let pares: Vec<(Signal<u64>, Subscription)> = (0..5000)
        .map(|indice| {
            let signal = Signal::new(0_u64);
            let log = Arc::clone(&log);
            let sub = signal.subscribe(move |_value: &u64| {
                log.lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push(indice);
            });
            (signal, sub)
        })
        .collect();

    for (indice, (signal, _sub)) in pares.iter().enumerate() {
        assert!(signal.set(1_u64), "la señal {indice} cambia 0 → 1");
    }

    runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(1024),
        max_duration: None,
    });

    let counts = drenar_contando(&runtime, &log, 20);
    assert_eq!(
        counts,
        vec![1024, 1024, 1024, 1024, 904],
        "5 drenajes con el presupuesto configurado"
    );
    assert_eq!(
        tomar(&log),
        (0..5000).collect::<Vec<usize>>(),
        "orden de invocación = orden del primer set (FIFO)"
    );
}

// ---------------------------------------------------------------------------
// B-diferida — la escritura hecha durante una entrega va al drenaje siguiente.
// ---------------------------------------------------------------------------

#[test]
fn b_diferida_escritura_en_callback_no_se_entrega_en_el_mismo_drenaje() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let x = Signal::new(0_u64);
    let y = Signal::new(0_u64);
    let y_entregas = Arc::new(AtomicUsize::new(0));

    let _y_sub = {
        let y_entregas = Arc::clone(&y_entregas);
        y.subscribe(move |_value: &u64| {
            y_entregas.fetch_add(1, Ordering::SeqCst);
        })
    };
    let _x_sub = {
        let y = y.clone();
        x.subscribe(move |value: &u64| {
            let _ = y.set(value.wrapping_add(10));
        })
    };

    runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(1024),
        max_duration: None,
    });
    assert!(x.set(1_u64));
    assert!(runtime.drain(), "el primer drenaje entrega X");
    assert_eq!(
        y_entregas.load(Ordering::SeqCst),
        0,
        "Y se encoló durante la entrega: no corre en ESTE drenaje"
    );
    assert!(runtime.has_pending(), "Y queda para el drenaje siguiente");

    assert!(runtime.drain(), "el segundo drenaje entrega Y");
    assert_eq!(
        y_entregas.load(Ordering::SeqCst),
        1,
        "Y sí se entrega después"
    );
    assert!(!runtime.has_pending(), "no queda nada pendiente");
}

// ---------------------------------------------------------------------------
// B-fusion — presupuesto 1, X sin empezar y reescrita durante el drenaje.
// ---------------------------------------------------------------------------

#[test]
fn b_fusion_x_reescrita_se_entrega_una_vez_con_el_valor_nuevo() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let a = Signal::new(0_u64);
    let x = Signal::new(0_u64);
    let a_log: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let x_log: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));

    let _a_sub = {
        let a_log = Arc::clone(&a_log);
        a.subscribe(move |value: &u64| {
            a_log
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(*value);
        })
    };
    let _x_sub = {
        let x_log = Arc::clone(&x_log);
        x.subscribe(move |value: &u64| {
            x_log
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(*value);
        })
    };

    runtime.set_drain_budget(DrainBudget {
        max_invocations: Some(1),
        max_duration: None,
    });
    assert!(a.set(10_u64));
    assert!(x.set(20_u64));

    assert!(runtime.drain(), "el primer drenaje invoca solo A");
    assert_eq!(
        *a_log.lock().unwrap_or_else(|poison| poison.into_inner()),
        vec![10]
    );
    assert!(
        x_log
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty(),
        "X no empezó"
    );
    assert!(runtime.has_pending(), "X quedó sin empezar");

    // Reescritura de X mientras su ítem sigue sin empezar: se fusiona en su
    // posición original con el snapshot de mayor versión.
    assert!(x.set(30_u64));

    assert!(runtime.drain(), "el segundo drenaje invoca X una vez");
    assert_eq!(
        *x_log.lock().unwrap_or_else(|poison| poison.into_inner()),
        vec![30],
        "X se entrega una sola vez con el valor nuevo"
    );
    assert!(!runtime.has_pending(), "no queda nada pendiente");
}

// ---------------------------------------------------------------------------
// B-tiempo — solo presupuesto de tiempo; el primer callback excede el plazo.
// ---------------------------------------------------------------------------

#[test]
fn b_tiempo_primer_drenaje_corta_tras_la_primera_invocacion() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let signal = Signal::new(0_u64);
    let orden: LogIndices = Arc::new(Mutex::new(Vec::new()));

    let _subs: Vec<Subscription> = (0..3)
        .map(|indice| {
            let orden = Arc::clone(&orden);
            signal.subscribe(move |_value: &u64| {
                if indice == 0 {
                    // Carga controlada: el plazo de 1 ms ya está superado al
                    // volver de esta invocación. No ordena nada del test.
                    thread::sleep(Duration::from_millis(5));
                }
                orden
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push(indice);
            })
        })
        .collect();

    runtime.set_drain_budget(DrainBudget {
        max_invocations: None,
        max_duration: Some(Duration::from_millis(1)),
    });
    assert!(signal.set(1_u64));

    assert!(runtime.drain(), "el primer drenaje invoca al menos una vez");
    assert_eq!(
        tomar(&orden),
        vec![0],
        "progreso mínimo de 1 invocación y corte tras la que excede el plazo"
    );

    for _ in 0..100 {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
    }
    assert!(
        !runtime.has_pending(),
        "el drenaje por tiempo termina (acotado)"
    );

    let invocados = tomar(&orden);
    assert_eq!(
        invocados,
        vec![0, 1, 2],
        "todos los suscriptores fueron invocados exactamente una vez"
    );
}

// ---------------------------------------------------------------------------
// B-hop — ciclo sobre la propia señal cortado por HOP_LIMIT.
// ---------------------------------------------------------------------------

#[test]
fn b_hop_cadena_se_corta_en_hop_limit() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let signal = Signal::new(0_u64);
    let invocaciones = Arc::new(AtomicUsize::new(0));

    let _keep = {
        let signal_cb = signal.clone();
        let invocaciones_cb = Arc::clone(&invocaciones);
        signal.subscribe(move |value: &u64| {
            invocaciones_cb.fetch_add(1, Ordering::SeqCst);
            // Valor siempre distinto: la cadena no se detiene por igualdad.
            let _ = signal_cb.set(value.wrapping_add(1));
        })
    };

    runtime.set_drain_budget(DrainBudget {
        max_invocations: None,
        max_duration: None,
    });
    assert!(signal.set(1_u64));

    let mut drenajes = 0usize;
    for _ in 0..80 {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
        drenajes += 1;
    }

    let observadas = invocaciones.load(Ordering::SeqCst);
    assert!(!runtime.has_pending(), "la cadena se cortó");
    assert!(drenajes <= 80, "convergió en {drenajes} drenajes");
    assert!(
        observadas <= 66,
        "el contador no supera 66 (HOP_LIMIT=64); observado {observadas}"
    );
    let _ = writeln!(
        std::io::stderr(),
        "R03A-DRAIN B-HOP invocaciones={observadas} drenajes={drenajes} HOP_LIMIT=64"
    );
}

// ---------------------------------------------------------------------------
// D-vacío — drenar sin nada.
// ---------------------------------------------------------------------------

#[test]
fn d_vacio_drain_falso_y_sin_pendientes() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    assert!(!runtime.drain(), "sin cola ni cursor: drain devuelve false");
    assert!(!runtime.has_pending(), "no queda nada pendiente");
}

// ---------------------------------------------------------------------------
// D-rechazado-ui — drain_ui dentro de un reductor no consume la cola del árbol.
// ---------------------------------------------------------------------------

fn texto(tree: &WidgetTree, id: WidgetId) -> String {
    match tree.paint(id) {
        Paint::Text { content, .. } => content.clone(),
        other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
    }
}

#[test]
fn d_rechazado_ui_no_aplica_dentro_de_reductor() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = StateRuntime::new();
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let label = tree.create_widget(Some(root), Style::default(), Paint::None);

    let texto_signal = Signal::new(0_i32);
    let _binding = bind_text(&mut tree, label, &texto_signal);
    assert_eq!(texto(&tree, label), "0", "valor inicial pintado al bindear");

    let otra = Signal::new(0_i32);

    // set + drain (sin drain_ui): entrega la notificación y ENCOLA el job en
    // la cola del árbol, sin aplicarlo todavía.
    assert!(texto_signal.set(1));
    assert!(runtime.drain(), "la entrega encola el job del binding");
    assert_eq!(texto(&tree, label), "0", "drain no aplica jobs al árbol");

    // DENTRO de un reductor: drain_ui se rechaza y no consume la cola.
    let mut dentro = None;
    let resultado = otra.update(|_valor| {
        dentro = Some(drain_ui(&runtime, &mut tree));
    });
    assert_eq!(resultado, None, "update sin cambio no produce resultado");
    assert_eq!(
        dentro,
        Some(false),
        "drain_ui dentro de un reductor devuelve false"
    );
    assert_eq!(
        texto(&tree, label),
        "0",
        "el rechazo no aplica el job pendiente"
    );

    // Fuera del reductor: el mismo drain_ui aplica el job y el widget cambia.
    assert!(
        drain_ui(&runtime, &mut tree),
        "el drenaje válido aplica el job pendiente"
    );
    assert_eq!(texto(&tree, label), "1", "el widget refleja el valor nuevo");
}

// ---------------------------------------------------------------------------
// D-busy — dos hilos drenando a la vez (headless): el segundo se rechaza.
// ---------------------------------------------------------------------------

#[test]
fn d_busy_segundo_drenaje_se_rechaza_sin_ejecutar_callbacks() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = Arc::new(StateRuntime::new());
    let signal = Signal::new(0_u64);
    let invocaciones = Arc::new(AtomicUsize::new(0));
    let (entrado_tx, entrado_rx) = mpsc::channel::<()>();
    let (liberar_tx, liberar_rx) = mpsc::channel::<()>();

    let _keep = {
        let invocaciones_cb = Arc::clone(&invocaciones);
        signal.subscribe(move |_value: &u64| {
            let numero = invocaciones_cb.fetch_add(1, Ordering::SeqCst);
            if numero == 0 {
                // Solo la PRIMERA invocación queda detenida: el resto del test
                // puede drenar sin volver a bloquearse.
                let _ = entrado_tx.send(());
                let _ = liberar_rx.recv();
            }
        })
    };

    assert!(signal.set(1_u64));
    let hilo1 = {
        let runtime = Arc::clone(&runtime);
        thread::spawn(move || runtime.drain())
    };

    entrado_rx
        .recv_timeout(WATCHDOG)
        .expect("el primer drenaje debía entrar al callback");

    // Encola otra notificación mientras el primer drenaje está dentro del
    // callback: la cola la refleja y el segundo drenaje no debe tocarla.
    assert!(signal.set(2_u64));

    let (resultado_tx, resultado_rx) = mpsc::channel::<bool>();
    let hilo2 = {
        let runtime = Arc::clone(&runtime);
        thread::spawn(move || {
            let _ = resultado_tx.send(runtime.drain());
        })
    };

    let resultado = resultado_rx.recv_timeout(WATCHDOG);
    let invocaciones_mientras = invocaciones.load(Ordering::SeqCst);
    let pendiente = runtime.has_pending();

    // Liberar SIEMPRE al primer drenaje, aun si el segundo no retornó.
    let _ = liberar_tx.send(());
    let primero = hilo1.join().expect("el primer drenaje no debe paniquear");
    hilo2.join().expect("el segundo drenaje no debe paniquear");

    assert!(primero, "el primer drenaje entregó la notificación");
    assert!(
        !resultado.expect("el segundo drain no retornó (¿bloqueó?)"),
        "el segundo drenaje se rechaza como Busy"
    );
    assert_eq!(
        invocaciones_mientras, 1,
        "el rechazo no ejecutó callbacks (contador sin cambios)"
    );
    assert!(
        pendiente,
        "has_pending refleja la notificación encolada durante el primer drenaje"
    );
}

// ---------------------------------------------------------------------------
// D-reentrante — drain desde un callback (subproceso con watchdog).
// ---------------------------------------------------------------------------

/// `true` si este proceso es el hijo del escenario pedido.
fn es_hijo(escenario: &str) -> bool {
    std::env::var_os(CHILD_ENV).as_deref() == Some(OsStr::new(escenario))
}

/// Resultado de re-ejecutar este binario como subproceso.
#[derive(Debug)]
enum ChildOutcome {
    Finished { success: bool, output: String },
    TimedOut { output: String },
}

/// Lanza el hijo `test_name` con el escenario y espera como máximo [`WATCHDOG`].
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
                // Cadencia del watchdog (no ordena nada del escenario).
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
        } => panic!("el hijo {test_name} terminó con fallo; salida: {output}"),
        ChildOutcome::TimedOut { output } => panic!(
            "el hijo {test_name} no terminó dentro de {WATCHDOG:?} (cuelgue); salida: {output}"
        ),
    }
}

#[test]
fn d_reentrante_callback_llama_drain() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();
    assert_child_ok(
        "d_reentrante_child",
        "d_reentrante",
        "R03A-DRAIN D-REENTRANTE OK",
    );
}

#[test]
#[ignore = "hijo del watchdog R03-A: lo lanza el padre"]
fn d_reentrante_child() {
    if !es_hijo("d_reentrante") {
        return;
    }
    let _serial = lock_tests();
    let _hub = HubGuard::new();

    let runtime = Arc::new(StateRuntime::new());
    let signal = Signal::new(0_u64);
    let invocaciones = Arc::new(AtomicUsize::new(0));
    let anidado: Arc<Mutex<Option<bool>>> = Arc::new(Mutex::new(None));

    let _keep = {
        let runtime_cb = Arc::clone(&runtime);
        let invocaciones_cb = Arc::clone(&invocaciones);
        let anidado_cb = Arc::clone(&anidado);
        signal.subscribe(move |_value: &u64| {
            invocaciones_cb.fetch_add(1, Ordering::SeqCst);
            let resultado = runtime_cb.drain();
            *anidado_cb
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(resultado);
        })
    };

    assert!(signal.set(1_u64));
    assert!(runtime.drain(), "el drenaje externo entrega la señal");
    assert_eq!(
        invocaciones.load(Ordering::SeqCst),
        1,
        "no hay entrega anidada duplicada"
    );
    assert_eq!(
        *anidado.lock().unwrap_or_else(|poison| poison.into_inner()),
        Some(false),
        "drain reentrante desde el callback devuelve false"
    );
    assert!(
        !runtime.has_pending(),
        "el rechazo no dejó trabajo pendiente"
    );

    let _ = writeln!(std::io::stderr(), "R03A-DRAIN D-REENTRANTE OK");
}
