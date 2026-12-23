//! Sondas de cierre del contrato R03-A (A1–A7).
//!
//! Caracterizan el comportamiento ACTUAL del núcleo reactivo en los bordes del
//! contrato: reductores que escriben otras señales o la suya, panics dentro de
//! reductores y de `compute`, drenaje reentrante y cancelación durante una
//! entrega en curso. No corrigen defectos: cada aserción fija lo observado y
//! cada sonda imprime una línea `R03-SONDA <id> clave=valor ...` visible con
//! `--nocapture`.
//!
//! Los escenarios que pueden colgarse (A2, A4-misma, A5) corren en un
//! SUBPROCESO re-ejecutando este mismo binario (patrón de
//! `r03_state_probes.rs`): el padre hace de watchdog (`try_wait` en bucle +
//! `kill`, límite 3 s) y jamás se bloquea.
//!
//! Solo se usa API pública (`engine::state::...`). Como `Signal::new` y
//! `StateRuntime::new` comparten el hub por defecto del proceso, las sondas se
//! ejecutan con `--test-threads=1` y vacían la cola al empezar.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{Computed, Effect, Signal, StateRuntime, Store};

/// Variable de entorno que selecciona el escenario del subproceso.
const HIJO_ENV: &str = "R03_CONTRACT_HIJO";

/// Cantidad de drains acotados de la sonda A7: supera `HOP_LIMIT` (64) para
/// demostrar si el bucle del Effect se corta o no por contador de saltos.
const DRAINS_A7: usize = 100;

/// Estado mínimo para las sondas de Store (A1/A3).
#[derive(Clone, PartialEq, Debug)]
struct Estado {
    n: u64,
}

/// Vacía la cola del hub por defecto antes de empezar una sonda.
fn flush(runtime: &StateRuntime) {
    while runtime.drain() {}
}

/// Imprime y fuerza el flush de stdout: los hijos que se cuelgan deben dejar
/// visible su marca antes del deadlock.
fn anunciar(linea: &str) {
    println!("{linea}");
    let _ = std::io::stdout().flush();
}

/// `true` si este proceso es el hijo del escenario pedido.
fn es_hijo(escenario: &str) -> bool {
    std::env::var_os(HIJO_ENV).as_deref() == Some(OsStr::new(escenario))
}

/// Ejecuta el hijo con watchdog de 3 s. Devuelve `(colgado, exito, stdout)`;
/// al vencer mata el proceso y `colgado = true`.
fn ejecutar_con_watchdog(nombre: &str, escenario: &str) -> (bool, bool, String) {
    let exe = std::env::current_exe().expect("current_exe del binario de test");
    let mut child = Command::new(exe)
        .args([
            "--exact",
            nombre,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HIJO_ENV, escenario)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn del hijo R03-A");

    let mut stdout = child.stdout.take().expect("stdout pipeado");
    let lector = thread::spawn(move || {
        let mut salida = String::new();
        let _ = stdout.read_to_string(&mut salida);
        salida
    });

    let comienzo = Instant::now();
    let mut colgado = false;
    let mut exito = false;
    loop {
        match child.try_wait().expect("try_wait del hijo R03-A") {
            Some(estado) => {
                exito = estado.success();
                break;
            }
            None => {
                if comienzo.elapsed() >= Duration::from_secs(3) {
                    let _ = child.kill();
                    let _ = child.wait();
                    colgado = true;
                    break;
                }
                // Único uso permitido del sleep: timeout del watchdog.
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    let salida = lector.join().unwrap_or_default();
    (colgado, exito, salida)
}

/// Imprime la línea de detalle que dejó el hijo (si llegó a emitirla) y la
/// línea de veredicto del watchdog.
fn reportar_hijo(id: &str, colgado: bool, exito: bool, salida: &str) {
    // El harness de test imprime `test <nombre> ... ` SIN salto antes de que
    // corra la sonda, así que la marca del hijo no empieza la línea: se busca
    // la subcadena y se recorta desde ahí hasta el fin de esa línea.
    let prefijo = format!("R03-SONDA {id} ");
    if let Some(posicion) = salida.find(&prefijo) {
        let resto = &salida[posicion..];
        let linea = resto.lines().next().unwrap_or(resto);
        println!("{}", linea.trim());
    }
    println!("R03-SONDA {id}-watchdog colgado={colgado} exito={exito}");
}

/// Ejecuta `accion` con el hook de panic silenciado y retorna `true` si el
/// panic escapó (fue capturado por `catch_unwind`).
fn capturar_sin_ruido(accion: impl FnOnce()) -> bool {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(accion));
    std::panic::set_hook(hook);
    resultado.is_err()
}

// ---------------------------------------------------------------------------
// A1 — reductor que escribe OTRA señal (`Signal::update` y `Store::dispatch`).
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a1_reductor_escribe_otra_senal() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let a = Signal::new(0u64);
    let b = Signal::new(0u64);
    let entregas_a = Arc::new(AtomicUsize::new(0));
    let entregas_b = Arc::new(AtomicUsize::new(0));
    let ea = Arc::clone(&entregas_a);
    let eb = Arc::clone(&entregas_b);
    let _keep_a = a.subscribe(move |_: &u64| {
        ea.fetch_add(1, Ordering::SeqCst);
    });
    let _keep_b = b.subscribe(move |_: &u64| {
        eb.fetch_add(1, Ordering::SeqCst);
    });

    let cambio = a.update(|valor| {
        b.set(1);
        *valor += 1;
    });
    let d1 = runtime.drain();
    let d2 = runtime.drain();

    println!(
        "R03-SONDA A1-signal colgado=false cambio={} a={} b={} entregas_a={} entregas_b={} drain1={d1} drain2={d2}",
        cambio.is_some(),
        a.get(),
        b.get(),
        entregas_a.load(Ordering::SeqCst),
        entregas_b.load(Ordering::SeqCst)
    );

    assert!(cambio.is_some(), "el update publica su candidato");
    assert_eq!(a.get(), 1);
    assert_eq!(b.get(), 1, "la señal escrita dentro del closure cambia");
    assert_eq!(entregas_a.load(Ordering::SeqCst), 1);
    assert_eq!(entregas_b.load(Ordering::SeqCst), 1);
    assert!(d1, "el primer drain entrega ambas señales");
    assert!(!d2, "no queda nada pendiente");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a1_dispatch_escribe_otra_senal() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let store = Store::new(Estado { n: 0 });
    let otra = Signal::new(0u64);
    let entregas_store = Arc::new(AtomicUsize::new(0));
    let entregas_otra = Arc::new(AtomicUsize::new(0));
    let es = Arc::clone(&entregas_store);
    let eo = Arc::clone(&entregas_otra);
    let _keep_store = store.signal().subscribe(move |_: &Estado| {
        es.fetch_add(1, Ordering::SeqCst);
    });
    let _keep_otra = otra.subscribe(move |_: &u64| {
        eo.fetch_add(1, Ordering::SeqCst);
    });

    let cambio = store.dispatch(|estado| {
        otra.set(1);
        estado.n += 1;
    });
    let d1 = runtime.drain();
    let d2 = runtime.drain();

    println!(
        "R03-SONDA A1-store colgado=false cambio={cambio} n={} otra={} entregas_store={} entregas_otra={} drain1={d1} drain2={d2}",
        store.get().n,
        otra.get(),
        entregas_store.load(Ordering::SeqCst),
        entregas_otra.load(Ordering::SeqCst)
    );

    assert!(cambio, "la acción publica un estado distinto");
    assert_eq!(store.get().n, 1);
    assert_eq!(otra.get(), 1);
    assert_eq!(entregas_store.load(Ordering::SeqCst), 1);
    assert_eq!(entregas_otra.load(Ordering::SeqCst), 1);
    assert!(d1);
    assert!(!d2);
}

// ---------------------------------------------------------------------------
// A2 — (subproceso) reductor que escribe la MISMA señal dentro del closure.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a2_hijo_autoset() {
    if !es_hijo("a2") {
        return;
    }
    let runtime = StateRuntime::new();
    let a = Signal::new(0u64);
    let entregas = Arc::new(AtomicUsize::new(0));
    let valores: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let e = Arc::clone(&entregas);
    let v = Arc::clone(&valores);
    let _keep = a.subscribe(move |valor: &u64| {
        e.fetch_add(1, Ordering::SeqCst);
        v.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(*valor);
    });

    let a_cb = a.clone();
    let cambio = a.update(|valor| {
        a_cb.set(5);
        *valor += 1;
    });
    let d1 = runtime.drain();
    let d2 = runtime.drain();
    let valores_vistos = valores
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();

    anunciar(&format!(
        "R03-SONDA A2 colgado=false cambio={} final={} version={} entregas={} valores={valores_vistos:?} drain1={d1} drain2={d2}",
        cambio.is_some(),
        a.get(),
        a.version(),
        entregas.load(Ordering::SeqCst)
    ));

    assert_eq!(
        a.get(),
        1,
        "el update publica su candidato y pisa el set interno (0→5→1)"
    );
    assert_eq!(a.version(), 2, "set interno + publicación del update");
    assert_eq!(entregas.load(Ordering::SeqCst), 1);
    assert_eq!(
        valores_vistos,
        vec![1],
        "entrega deduplicada con el último push"
    );
    assert!(d1);
    assert!(!d2);
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a2_padre_autoset() {
    let (colgado, exito, salida) = ejecutar_con_watchdog("a2_hijo_autoset", "a2");
    reportar_hijo("A2", colgado, exito, &salida);
    assert!(
        !colgado,
        "el update que escribe su propia señal no se cuelga"
    );
    assert!(exito, "el hijo debía terminar bien; salida: {salida}");
    assert!(salida.contains("R03-SONDA A2 "), "salida: {salida}");
}

// ---------------------------------------------------------------------------
// A3 — panic dentro del reductor (`update` y `dispatch`).
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a3_panico_en_update() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let a = Signal::new(1u64);
    let entregas = Arc::new(AtomicUsize::new(0));
    let e = Arc::clone(&entregas);
    let _keep = a.subscribe(move |_: &u64| {
        e.fetch_add(1, Ordering::SeqCst);
    });

    let panico = capturar_sin_ruido(|| {
        let _ = a.update(|_| panic!("A3: boom en update"));
    });
    let d_panico = runtime.drain();
    let valor_tras_panico = a.get();
    let version_tras_panico = a.version();
    let entregas_tras_panico = entregas.load(Ordering::SeqCst);

    let set_ok = a.set(2);
    let mut extra = a.subscribe(|_: &u64| {});
    let subscribe_ok = a.subscriber_count() >= 2;
    let _ = extra.cancel();
    let d_uso = runtime.drain();
    let entregas_totales = entregas.load(Ordering::SeqCst);

    println!(
        "R03-SONDA A3-update colgado=false panico={panico} valor_cambio={} valor={valor_tras_panico} version={version_tras_panico} drain_entrega={d_panico} entregas_tras_panico={entregas_tras_panico} set_ok={set_ok} get_ok={} subscribe_ok={subscribe_ok} drain_uso={d_uso} entregas_totales={entregas_totales}",
        valor_tras_panico != 1,
        a.get() == 2
    );

    assert!(panico, "el panic del reductor escapa de update");
    assert_eq!(valor_tras_panico, 1, "el valor no cambió (no hubo write)");
    assert_eq!(version_tras_panico, 0, "sin cambio real no sube la versión");
    assert!(!d_panico, "no se encoló ninguna notificación");
    assert_eq!(entregas_tras_panico, 0);
    assert!(set_ok, "la señal sigue usable: set");
    assert_eq!(a.get(), 2, "la señal sigue usable: get");
    assert!(subscribe_ok, "la señal sigue usable: subscribe");
    assert!(d_uso, "la entrega posterior funciona");
    assert_eq!(entregas_totales, 1);
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a3_panico_en_dispatch() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let store = Store::new(Estado { n: 1 });
    let entregas = Arc::new(AtomicUsize::new(0));
    let e = Arc::clone(&entregas);
    let _keep = store.signal().subscribe(move |_: &Estado| {
        e.fetch_add(1, Ordering::SeqCst);
    });

    let panico = capturar_sin_ruido(|| {
        store.dispatch(|_| panic!("A3: boom en dispatch"));
    });
    let d_panico = runtime.drain();
    let valor_tras_panico = store.get().n;
    let version_tras_panico = store.version();
    let entregas_tras_panico = entregas.load(Ordering::SeqCst);

    let set_ok = store.dispatch(|estado| estado.n = 2);
    let mut extra = store.signal().subscribe(|_: &Estado| {});
    let subscribe_ok = store.signal().subscriber_count() >= 2;
    let _ = extra.cancel();
    let d_uso = runtime.drain();
    let entregas_totales = entregas.load(Ordering::SeqCst);

    println!(
        "R03-SONDA A3-dispatch colgado=false panico={panico} valor_cambio={} valor={valor_tras_panico} version={version_tras_panico} drain_entrega={d_panico} entregas_tras_panico={entregas_tras_panico} set_ok={set_ok} get_ok={} subscribe_ok={subscribe_ok} drain_uso={d_uso} entregas_totales={entregas_totales}",
        valor_tras_panico != 1,
        store.get().n == 2
    );

    assert!(panico, "el panic de la acción escapa de dispatch");
    assert_eq!(valor_tras_panico, 1, "el estado no cambió (no hubo write)");
    assert_eq!(version_tras_panico, 0);
    assert!(!d_panico, "no se encoló ninguna notificación");
    assert_eq!(entregas_tras_panico, 0);
    assert!(set_ok, "el store sigue usable: dispatch");
    assert_eq!(store.get().n, 2, "el store sigue usable: get");
    assert!(subscribe_ok, "el store sigue usable: subscribe");
    assert!(d_uso);
    assert_eq!(entregas_totales, 1);
}

// ---------------------------------------------------------------------------
// A4 — (subproceso) `drain` reentrante desde un callback de suscripción.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a4_hijo_drain_otra() {
    if !es_hijo("a4-otra") {
        return;
    }
    let runtime = StateRuntime::new();
    let a = Signal::new(0u64);
    let b = Signal::new(0u64);
    let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let entregas_b = Arc::new(AtomicUsize::new(0));

    let eb = Arc::clone(&entregas_b);
    let lb = Arc::clone(&log);
    let _keep_b = b.subscribe(move |_: &u64| {
        eb.fetch_add(1, Ordering::SeqCst);
        lb.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push("b");
    });

    let b_cb = b.clone();
    let la = Arc::clone(&log);
    let eb2 = Arc::clone(&entregas_b);
    let _keep_a = a.subscribe(move |_: &u64| {
        la.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push("a_enter");
        let rt = StateRuntime::new();
        let vacio = rt.drain();
        la.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(if vacio { "vacio=true" } else { "vacio=false" });
        let _ = b_cb.set(1);
        let anidado = rt.drain();
        let b_vistas = eb2.load(Ordering::SeqCst);
        let mut guard = la.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.push(if anidado { "otra=true" } else { "otra=false" });
        guard.push(if b_vistas == 1 {
            "b_anidada=true"
        } else {
            "b_anidada=false"
        });
        guard.push("a_exit");
    });

    let _ = a.set(1);
    let d1 = runtime.drain();
    let d2 = runtime.drain();
    let log_visto = log
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();

    println!(
        "R03-SONDA A4-otra colgado=false drain1={d1} drain2={d2} entregas_b={} log={log_visto:?}",
        entregas_b.load(Ordering::SeqCst)
    );

    assert!(d1);
    assert!(!d2);
    assert_eq!(entregas_b.load(Ordering::SeqCst), 1, "b se entrega anidada");
    assert_eq!(
        log_visto,
        vec![
            "a_enter",
            "vacio=false",
            "b",
            "otra=true",
            "b_anidada=true",
            "a_exit"
        ],
        "el drain vacío no cuelga y el de otra señal entrega anidado"
    );
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a4_hijo_drain_misma() {
    if !es_hijo("a4-misma") {
        return;
    }
    let runtime = StateRuntime::new();
    let a = Signal::new(0u64);
    let a_cb = a.clone();
    let _keep = a.subscribe(move |valor: &u64| {
        anunciar("R03-SONDA A4-misma entered=true");
        let _ = a_cb.set(*valor + 1);
        let rt = StateRuntime::new();
        let _ = rt.drain();
    });

    let _ = a.set(1);
    let _ = runtime.drain();
    println!("R03-SONDA A4-misma colgado=false");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a4_padre_drain_otra() {
    let (colgado, exito, salida) = ejecutar_con_watchdog("a4_hijo_drain_otra", "a4-otra");
    reportar_hijo("A4-otra", colgado, exito, &salida);
    assert!(
        !colgado,
        "el drain reentrante sobre OTRA señal no se cuelga"
    );
    assert!(exito, "el hijo debía terminar bien; salida: {salida}");
    assert!(salida.contains("R03-SONDA A4-otra "), "salida: {salida}");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a4_padre_drain_misma() {
    let (colgado, _exito, salida) = ejecutar_con_watchdog("a4_hijo_drain_misma", "a4-misma");
    reportar_hijo("A4-misma", colgado, _exito, &salida);
    let entro = salida.contains("A4-misma entered=true");
    assert!(
        colgado,
        "hoy el drain reentrante sobre la MISMA señal se cuelga en el lock de la lista"
    );
    assert!(
        entro,
        "el callback debía entrar antes del deadlock; salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// A5 — (subproceso) cancelación mientras una entrega está en curso.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a5_hijo_cancel_en_vuelo() {
    if !es_hijo("a5") {
        return;
    }
    let a = Signal::new(0u64);

    let (entrado_tx, entrado_rx) = mpsc::channel::<()>();
    let (liberar_tx, liberar_rx) = mpsc::channel::<()>();
    let _keep_bloqueante = a.subscribe(move |_: &u64| {
        let _ = entrado_tx.send(());
        let _ = liberar_rx.recv();
    });
    let mut sub2 = a.subscribe(|_: &u64| {});

    let _ = a.set(1);
    let hilo_drain = thread::spawn(move || {
        let rt = StateRuntime::new();
        rt.drain()
    });
    entrado_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el callback bloqueante entra y sostiene la lista");

    let (inicio_tx, inicio_rx) = mpsc::channel::<()>();
    let (fin_tx, fin_rx) = mpsc::channel::<bool>();
    let hilo_cancel = thread::spawn(move || {
        let _ = inicio_tx.send(());
        let cancelado = sub2.cancel();
        let _ = fin_tx.send(cancelado);
    });
    inicio_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el hilo de cancelación arranca");

    let temprano = fin_rx.recv_timeout(Duration::from_millis(300));
    let cancel_espera = temprano.is_err();
    let _ = liberar_tx.send(());
    let cancelado = match temprano {
        Ok(valor) => valor,
        Err(_) => fin_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("cancel retorna después de liberar el callback"),
    };
    let drenado = hilo_drain.join().expect("join drain A5");
    hilo_cancel.join().expect("join cancel A5");

    println!(
        "R03-SONDA A5 colgado=false cancel_espera={cancel_espera} cancelado={cancelado} drain={drenado} retorno_antes_de_liberar={}",
        !cancel_espera
    );

    assert!(
        cancel_espera,
        "cancel espera el lock de la lista que la entrega sostiene"
    );
    assert!(cancelado, "tras liberar el callback, cancel retorna true");
    assert!(drenado, "el drain en vuelo termina normalmente");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a5_padre_cancel_en_vuelo() {
    let (colgado, exito, salida) = ejecutar_con_watchdog("a5_hijo_cancel_en_vuelo", "a5");
    reportar_hijo("A5", colgado, exito, &salida);
    assert!(
        !colgado,
        "la cancelación espera y luego completa; no se cuelga"
    );
    assert!(exito, "el hijo debía terminar bien; salida: {salida}");
    assert!(salida.contains("cancel_espera=true"), "salida: {salida}");
}

// ---------------------------------------------------------------------------
// A6 — panic en el `compute` de un Computed durante una entrega.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a6_panico_en_computed() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let s = Signal::new(1u64);
    let s_cb = s.clone();
    let c = Computed::new(move || {
        let valor = s_cb.get();
        if valor == 2 {
            panic!("A6: boom en compute");
        }
        valor
    });
    assert_eq!(c.get(), 1);

    let entregas_c = Arc::new(AtomicUsize::new(0));
    let ec = Arc::clone(&entregas_c);
    let _keep_c = c.subscribe(move |_: &u64| {
        ec.fetch_add(1, Ordering::SeqCst);
    });

    let panico = capturar_sin_ruido(|| {
        let _ = s.set(2);
        runtime.drain();
    });
    let valor_tras_panico = c.get();
    let version_tras_panico = c.version();
    let deps_tras_panico = c.dependency_count();
    let entregas_tras_panico = entregas_c.load(Ordering::SeqCst);

    let _ = s.set(3);
    let d1 = runtime.drain();
    let valor_recuperado = c.get();
    let d2 = runtime.drain();
    let d3 = runtime.drain();
    let entregas_totales = entregas_c.load(Ordering::SeqCst);

    println!(
        "R03-SONDA A6 colgado=false panico_escapa={panico} valor_tras_panico={valor_tras_panico} version_tras_panico={version_tras_panico} deps_tras_panico={deps_tras_panico} entregas_tras_panico={entregas_tras_panico} recupera={} valor_recuperado={valor_recuperado} drain1={d1} drain2={d2} drain3={d3} entregas_totales={entregas_totales}",
        valor_recuperado == 3
    );

    assert!(panico, "el panic del compute escapa del drain");
    assert_eq!(valor_tras_panico, 1, "el output queda stale (no hubo set)");
    assert_eq!(version_tras_panico, 0);
    assert_eq!(
        deps_tras_panico, 1,
        "la suscripción interna sigue instalada"
    );
    assert_eq!(entregas_tras_panico, 0);
    assert_eq!(
        valor_recuperado, 3,
        "el computed se recupera en el siguiente drain"
    );
    assert!(d1, "la fuente se entrega y reevalúa el computed");
    assert!(d2, "el output recuperado se entrega downstream");
    assert!(!d3);
    assert_eq!(
        entregas_totales, 1,
        "el downstream recibe el valor recuperado"
    );
}

// ---------------------------------------------------------------------------
// A7 — Effect que escribe OTRA señal y su propia fuente durante la entrega.
//
// Cada re-ejecución del efecto vuelve a encolar su fuente con el hop de la
// entrega en curso; el bucle acotado a 100 drains (> HOP_LIMIT = 64) muestra
// si el contador de saltos corta el ciclo o no.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a7_effect_escribe_otra_y_fuente() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let s = Signal::new(0u64);
    let otra = Signal::new(0u64);
    let runs = Arc::new(AtomicUsize::new(0));
    let entregas_otra = Arc::new(AtomicUsize::new(0));

    let eo = Arc::clone(&entregas_otra);
    let _keep_otra = otra.subscribe(move |_: &u64| {
        eo.fetch_add(1, Ordering::SeqCst);
    });

    let s_cb = s.clone();
    let otra_cb = otra.clone();
    let runs_cb = Arc::clone(&runs);
    let effect = Effect::new(move || {
        let valor = s_cb.get();
        runs_cb.fetch_add(1, Ordering::SeqCst);
        let _ = otra_cb.set(valor + 100);
        let _ = s_cb.set(valor + 1);
    });

    let mut con_entrega = 0usize;
    let mut cortado = false;
    for _ in 0..DRAINS_A7 {
        if runtime.drain() {
            con_entrega += 1;
        } else {
            cortado = true;
            break;
        }
    }

    println!(
        "R03-SONDA A7 colgado=false drains={DRAINS_A7} con_entrega={con_entrega} cortado={cortado} runs={} s={} otra={} entregas_otra={}",
        runs.load(Ordering::SeqCst),
        s.get(),
        otra.get(),
        entregas_otra.load(Ordering::SeqCst)
    );

    assert!(
        !cortado,
        "el bucle del Effect no se corta por hop en 100 drains"
    );
    assert_eq!(con_entrega, DRAINS_A7, "cada drain vuelve a entregar");
    assert_eq!(
        runs.load(Ordering::SeqCst),
        DRAINS_A7 + 1,
        "eager + 100 re-ejecuciones"
    );
    assert_eq!(
        s.get(),
        (DRAINS_A7 + 1) as u64,
        "la fuente sube en cada pasada"
    );
    assert_eq!(otra.get(), (DRAINS_A7 + 100) as u64);
    assert_eq!(entregas_otra.load(Ordering::SeqCst), DRAINS_A7);

    drop(effect);
    flush(&runtime);
}

// ---------------------------------------------------------------------------
// A8 — una sola señal con MUCHOS suscriptores (fan-out) y coalescencia.
//
// Un único `Signal<u64>` con 5000 suscriptores: cada callback incrementa un
// contador propio por índice y uno global, y anota su índice en un `Vec` bajo
// mutex para verificar el orden de registro. `set(1)` + drenaje mide cuántos
// drenajes entregan (hoy: 1), las invocaciones del primer drenaje (5000) y su
// tiempo (informativo, sin aserción). La variante `set(1)` y, sin drenar,
// `set(2)` fija la coalescencia: una sola entrega por suscriptor con el último
// valor (2).
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn a8_una_senal_muchos_suscriptores() {
    const SUBS: usize = 5000;

    let runtime = StateRuntime::new();
    flush(&runtime);

    let s = Signal::new(0u64);
    let por_indice: Arc<Vec<AtomicUsize>> =
        Arc::new((0..SUBS).map(|_| AtomicUsize::new(0)).collect());
    let global = Arc::new(AtomicUsize::new(0));
    let orden: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    let valores: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));

    let mut _keep: Vec<engine::state::Subscription> = Vec::with_capacity(SUBS);
    for indice in 0..SUBS {
        let por = Arc::clone(&por_indice);
        let g = Arc::clone(&global);
        let o = Arc::clone(&orden);
        let v = Arc::clone(&valores);
        _keep.push(s.subscribe(move |valor: &u64| {
            por[indice].fetch_add(1, Ordering::SeqCst);
            g.fetch_add(1, Ordering::SeqCst);
            o.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(indice);
            v.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(*valor);
        }));
    }
    assert_eq!(
        s.subscriber_count(),
        SUBS,
        "los 5000 suscriptores quedan activos"
    );

    // Fase 1: un set, medir el primer drenaje y agotar la cola.
    assert!(s.set(1));
    let inicio = Instant::now();
    let primer_drain_entrego = runtime.drain();
    let t_drain1_us = inicio.elapsed().as_micros();
    let invocaciones_drain1 = global.load(Ordering::SeqCst);
    let mut drains = if primer_drain_entrego { 1 } else { 0 };
    let mut pendiente = primer_drain_entrego;
    while pendiente {
        pendiente = runtime.drain();
        if pendiente {
            drains += 1;
        }
    }
    let orden_visto = orden
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let orden_registro =
        orden_visto.len() == SUBS && orden_visto.iter().enumerate().all(|(i, v)| i == *v);

    // Fase 2: coalescencia. `set(1)` sobre el valor vigente (1) es no-op; el
    // `set(2)` sin drenar debe entregar UNA vez por suscriptor con el 2.
    for contador in por_indice.iter() {
        contador.store(0, Ordering::SeqCst);
    }
    global.store(0, Ordering::SeqCst);
    orden
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clear();
    valores
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clear();

    let _ = s.set(1);
    assert!(s.set(2));
    let mut drenado = true;
    while drenado {
        drenado = runtime.drain();
    }

    let entregas_por_subs: Vec<usize> = por_indice
        .iter()
        .map(|contador| contador.load(Ordering::SeqCst))
        .collect();
    let coalescencia_entregas = entregas_por_subs.iter().copied().max().unwrap_or(0);
    let valores_vistos = valores
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let valor = valores_vistos.first().copied().unwrap_or(0);

    println!(
        "R03-SONDA A8 subs={SUBS} drains={drains} invocaciones_drain1={invocaciones_drain1} orden_registro={orden_registro} t_drain1_us={t_drain1_us} coalescencia_entregas={coalescencia_entregas} valor={valor}"
    );

    assert!(
        primer_drain_entrego,
        "el primer drenaje entrega la notificación"
    );
    assert_eq!(drains, 1, "un solo drenaje entrega a los 5000 suscriptores");
    assert_eq!(
        invocaciones_drain1, SUBS,
        "los 5000 callbacks corren en el primer drenaje"
    );
    assert!(orden_registro, "la invocación respeta el orden de registro");
    assert!(
        entregas_por_subs.iter().all(|entregas| *entregas == 1),
        "cada suscriptor recibe UNA sola entrega tras la coalescencia: {entregas_por_subs:?}"
    );
    assert_eq!(coalescencia_entregas, 1);
    assert_eq!(valores_vistos.len(), SUBS, "una entrega por suscriptor");
    assert!(
        valores_vistos.iter().all(|visto| *visto == 2),
        "todas las entregas llevan el ÚLTIMO valor"
    );
    assert_eq!(valor, 2, "el valor entregado es el último escrito");
}
