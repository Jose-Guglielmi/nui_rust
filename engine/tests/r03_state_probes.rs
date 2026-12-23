//! Sondas R03.1 — estado reactivo y reentrada.
//!
//! Caracterizan el comportamiento ACTUAL de `Signal` / `Store` / `Computed` y
//! del drenaje (`StateRuntime::drain`). No corrigen defectos: las aserciones
//! fijan lo que hoy ocurre (incluidos los casos que se cuelgan) y cada sonda
//! imprime una línea `R03-SONDA ...` visible con `--nocapture`.
//!
//! Los escenarios que pueden colgarse corren en un SUBPROCESO re-ejecutando
//! este mismo binario (mismo patrón que `diagnostics_2d.rs`): el padre hace de
//! watchdog (`try_wait` en bucle + `kill`) y jamás se bloquea. El límite es
//! 3 s salvo en E10, que usa 15 s para que el watchdog no sea su criterio de
//! éxito (allí el bucle acotado es el que termina).
//!
//! Solo se usa API pública (`engine::state::...`). Como `Signal::new` y
//! `StateRuntime::new` comparten el hub por defecto del proceso, las sondas se
//! ejecutan con `--test-threads=1` y vacían la cola al empezar.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{Computed, Signal, StateRuntime, Store, Subscription};

/// Variable de entorno que selecciona el escenario del subproceso.
const HIJO_ENV: &str = "R03_STATE_HIJO";

/// Límite de drains de la sonda de livelock E10 (el bucle acotado, no el
/// watchdog, es lo que demuestra que el hop no crece).
const LIMITE_DRAINS_E10: usize = 1_000;

/// Pair mínimo para los `Store` de las sondas E1/E8.
#[derive(Clone, PartialEq, Debug)]
struct Par {
    a: u64,
    b: u64,
}

/// Vacía la cola del hub por defecto antes de empezar una sonda: los tests de
/// este binario son secuenciales, pero quedan items huérfanos de sondas
/// anteriores que no deben contaminar los contadores.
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

/// Ejecuta el hijo con watchdog de `limite`. Devuelve
/// `(colgado, exito, stdout)`; al vencer mata el proceso y `colgado = true`.
fn ejecutar_con_watchdog(nombre: &str, escenario: &str, limite: Duration) -> (bool, bool, String) {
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
        .expect("spawn del hijo R03");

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
        match child.try_wait().expect("try_wait del hijo R03") {
            Some(estado) => {
                exito = estado.success();
                break;
            }
            None => {
                if comienzo.elapsed() >= limite {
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

// ---------------------------------------------------------------------------
// E1 — read-modify-write perdido (Barrier DENTRO del closure de update).
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e1_rmw_perdido_signal() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let senal = Signal::new(0u64);
    let barrera = Arc::new(Barrier::new(2));

    let b1 = Arc::clone(&barrera);
    let s1 = senal.clone();
    let h1 = thread::spawn(move || {
        s1.update(|v| {
            b1.wait();
            *v += 1;
        })
        .is_some()
    });

    let b2 = Arc::clone(&barrera);
    let s2 = senal.clone();
    let h2 = thread::spawn(move || {
        s2.update(|v| {
            b2.wait();
            *v += 1;
        })
        .is_some()
    });

    let e1 = h1.join().expect("join hilo 1");
    let e2 = h2.join().expect("join hilo 2");

    let final_v = senal.get();
    let version = senal.version();
    let exitos = usize::from(e1) + usize::from(e2);
    let perdidos = 2u64.saturating_sub(final_v);
    println!(
        "R03-SONDA E1-signal final={final_v} esperado=2 perdidos={perdidos} version={version} exitos={exitos}"
    );

    assert_eq!(
        final_v, 1,
        "dos update(+1) concurrentes pierden un incremento"
    );
    assert_eq!(perdidos, 1);
    assert_eq!(
        version, 1,
        "solo la primera escritura publica (la segunda ve el mismo candidato)"
    );
    assert_eq!(exitos, 1);
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e1_rmw_perdido_store() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let store = Store::new(Par { a: 0, b: 0 });
    let barrera = Arc::new(Barrier::new(2));

    let b1 = Arc::clone(&barrera);
    let st1 = store.clone();
    let h1 = thread::spawn(move || {
        st1.dispatch(|s| {
            b1.wait();
            s.a += 1;
        })
    });

    let b2 = Arc::clone(&barrera);
    let st2 = store.clone();
    let h2 = thread::spawn(move || {
        st2.dispatch(|s| {
            b2.wait();
            s.b += 1;
        })
    });

    let e1 = h1.join().expect("join hilo 1");
    let e2 = h2.join().expect("join hilo 2");
    let final_s = store.get();
    let version = store.version();
    let exitos = usize::from(e1) + usize::from(e2);
    let perdidos = 2u64.saturating_sub(final_s.a + final_s.b);
    println!(
        "R03-SONDA E1-store final_a={} final_b={} perdidos={perdidos} version={version} exitos={exitos}",
        final_s.a, final_s.b
    );

    assert_eq!(
        final_s.a + final_s.b,
        1,
        "las dos acciones RMW sobre campos distintos se pisan (last-writer-wins)"
    );
    assert_eq!(perdidos, 1);
    assert_eq!(
        version, 2,
        "ambos estados candidatos difieren del vigente al escribir"
    );
    assert_eq!(exitos, 2);
}

// ---------------------------------------------------------------------------
// E2 — coherencia snapshot / get() / version() con escrituras intercaladas.
// ---------------------------------------------------------------------------

const RONDAS_E2: usize = 1_000;

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e2_coherencia_valor_version_snapshot() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let senal = Signal::new(0u64);
    let registro = Arc::new(Mutex::new(Vec::<(u64, u64, u64)>::new()));
    let reg = Arc::clone(&registro);
    let sc = senal.clone();
    let _keep = senal.subscribe(move |snap: &u64| {
        let actual = sc.get();
        let version = sc.version();
        reg.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((*snap, actual, version));
    });

    // Barrera de 3: los dos escritores y el hilo que drena. En cada ronda los
    // dos `set` ocurren antes del drain y ningún escritor avanza a la
    // siguiente ronda hasta que el drain terminó.
    let barrera = Arc::new(Barrier::new(3));

    let ba = Arc::clone(&barrera);
    let sa = senal.clone();
    let ta = thread::spawn(move || {
        for r in 0..RONDAS_E2 {
            ba.wait();
            let _ = sa.set(2 * (r as u64) + 1);
            ba.wait();
            ba.wait();
        }
    });

    let bb = Arc::clone(&barrera);
    let sb = senal.clone();
    let tb = thread::spawn(move || {
        for r in 0..RONDAS_E2 {
            bb.wait();
            let _ = sb.set(2 * (r as u64) + 2);
            bb.wait();
            bb.wait();
        }
    });

    for _ in 0..RONDAS_E2 {
        barrera.wait(); // ambos escritores hicieron `set`
        barrera.wait(); // barrera intermedia: sets completos
        let _ = runtime.drain();
        barrera.wait(); // nadie escribe durante/al drain siguiente
    }

    ta.join().expect("join escritor A");
    tb.join().expect("join escritor B");

    let datos = registro
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let mut mal_valor = 0usize;
    let mut mal_pertenece = 0usize;
    let mut mal_version = 0usize;
    for (indice, (snap, actual, version)) in datos.iter().enumerate() {
        if snap != actual {
            mal_valor += 1;
        }
        let base = 2 * (indice as u64);
        if *snap != base + 1 && *snap != base + 2 {
            mal_pertenece += 1;
        }
        let esperada = 2 * (indice as u64 + 1);
        if *version != esperada {
            mal_version += 1;
        }
    }

    println!(
        "R03-SONDA E2 entregas={} mismatch_valor={mal_valor} mismatch_pertenece={mal_pertenece} mismatch_version={mal_version}",
        datos.len()
    );

    // Aserciones SOLO de lo garantizado. `signal.rs` incrementa `version` y
    // hace `hub.push` FUERA del write lock del valor, así que dos escritores
    // pueden reordenarse: el snapshot entregado puede ser el de A mientras
    // `get()` ya devuelve el de B (`mismatch_valor`) y el contador de versión
    // puede no reflejar exactamente 2 por ronda (`mismatch_version`). Ambos se
    // reportan como datos observados, sin aseverar 0.
    assert_eq!(
        datos.len(),
        RONDAS_E2,
        "una entrega por ronda (dedup de la ráfaga)"
    );
    assert_eq!(
        mal_pertenece, 0,
        "el snapshot siempre pertenece a las escrituras de su ronda"
    );
}

// ---------------------------------------------------------------------------
// E3 — orden FIFO y coalescencia de sets.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e3_orden_y_coalescencia() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    // Diez sets del mismo token antes de un drain: UNA entrega con el último.
    let senal = Signal::new(0u64);
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let vistos_cb = Arc::clone(&vistos);
    let _keep = senal.subscribe(move |valor: &u64| {
        vistos_cb
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(*valor);
    });
    for n in 1..=10u64 {
        let _ = senal.set(n);
    }
    let hubo = runtime.drain();
    let valores = vistos
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();

    assert!(hubo, "había una notificación pendiente");
    assert_eq!(
        valores,
        vec![10],
        "N sets ⇒ una entrega con el último valor"
    );

    // Dos señales encoladas: se entregan en orden de primera aparición (FIFO).
    let a = Signal::new(0u64);
    let b = Signal::new(0u64);
    let orden = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let oa = Arc::clone(&orden);
    let _keep_a = a.subscribe(move |_: &u64| {
        oa.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push("A");
    });
    let ob = Arc::clone(&orden);
    let _keep_b = b.subscribe(move |_: &u64| {
        ob.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push("B");
    });
    let _ = a.set(1);
    let _ = b.set(1);
    assert!(runtime.drain(), "lote con dos señales");
    let orden_visto = orden
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();

    println!(
        "R03-SONDA E3 sets=10 entregas={} valor={} orden={orden_visto:?}",
        valores.len(),
        valores[0]
    );

    assert_eq!(
        orden_visto,
        vec!["A", "B"],
        "orden FIFO por primera aparición"
    );
}

// ---------------------------------------------------------------------------
// E4 — (subproceso) cancelar la PROPIA suscripción dentro del callback.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e4_hijo_cancela_propia() {
    if !es_hijo("e4") {
        return;
    }
    let runtime = StateRuntime::new();
    let senal = Signal::new(0u64);
    let slot: Arc<Mutex<Option<Subscription>>> = Arc::new(Mutex::new(None));
    let slot_cb = Arc::clone(&slot);
    let sub = senal.subscribe(move |_: &u64| {
        anunciar("R03-SONDA E4 entered=true");
        let tomada = slot_cb
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(mut sub) = tomada {
            let _ = sub.cancel();
        }
    });
    *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(sub);

    let _ = senal.set(1);
    let _ = runtime.drain();
    println!("R03-SONDA E4 colgado=false");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e4_padre_cancela_propia() {
    let (colgado, _exito, salida) =
        ejecutar_con_watchdog("e4_hijo_cancela_propia", "e4", Duration::from_secs(3));
    let entro = salida.contains("E4 entered=true");
    println!("R03-SONDA E4 colgado={colgado} entro={entro}");
    assert!(
        colgado,
        "hoy cancelar la propia suscripción dentro del callback se cuelga"
    );
    assert!(
        entro,
        "el callback debía entrar antes del deadlock; salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// E5 — (subproceso) cancelar OTRA suscripción de la misma señal.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e5_hijo_cancela_ajena() {
    if !es_hijo("e5") {
        return;
    }
    let runtime = StateRuntime::new();
    let senal = Signal::new(0u64);
    let slot: Arc<Mutex<Option<Subscription>>> = Arc::new(Mutex::new(None));
    let slot_cb = Arc::clone(&slot);
    let _keep = senal.subscribe(move |_: &u64| {
        anunciar("R03-SONDA E5 entered=true");
        let tomada = slot_cb
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(mut sub) = tomada {
            let _ = sub.cancel();
        }
    });
    let sub2 = senal.subscribe(|_: &u64| {});
    *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(sub2);

    let _ = senal.set(1);
    let _ = runtime.drain();
    println!("R03-SONDA E5 colgado=false");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e5_padre_cancela_ajena() {
    let (colgado, _exito, salida) =
        ejecutar_con_watchdog("e5_hijo_cancela_ajena", "e5", Duration::from_secs(3));
    let entro = salida.contains("E5 entered=true");
    println!("R03-SONDA E5 colgado={colgado} entro={entro}");
    assert!(
        colgado,
        "hoy cancelar otra suscripción de la misma señal dentro del callback se cuelga"
    );
    assert!(
        entro,
        "el callback debía entrar antes del deadlock; salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// E6 — (subproceso) suscribirse a la MISMA señal durante la entrega.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e6_hijo_suscribe_misma() {
    if !es_hijo("e6") {
        return;
    }
    let runtime = StateRuntime::new();
    let senal = Signal::new(0u64);
    let senal_cb = senal.clone();
    let _keep = senal.subscribe(move |_: &u64| {
        anunciar("R03-SONDA E6 entered=true");
        let _extra = senal_cb.subscribe(|_: &u64| {});
    });

    let _ = senal.set(1);
    let _ = runtime.drain();
    println!("R03-SONDA E6 colgado=false");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e6_padre_suscribe_misma() {
    let (colgado, _exito, salida) =
        ejecutar_con_watchdog("e6_hijo_suscribe_misma", "e6", Duration::from_secs(3));
    let entro = salida.contains("E6 entered=true");
    println!("R03-SONDA E6 colgado={colgado} entro={entro}");
    assert!(
        colgado,
        "hoy suscribirse a la misma señal desde su callback se cuelga"
    );
    assert!(
        entro,
        "el callback debía entrar antes del deadlock; salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// E7 — (subproceso) suscribirse a OTRA señal durante la entrega.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e7_hijo_suscribe_otra() {
    if !es_hijo("e7") {
        return;
    }
    let runtime = StateRuntime::new();
    let a = Signal::new(0u64);
    let b = Signal::new(0u64);
    let guardadas: Arc<Mutex<Vec<Subscription>>> = Arc::new(Mutex::new(Vec::new()));
    let b_cb = b.clone();
    let g = Arc::clone(&guardadas);
    let _keep = a.subscribe(move |_: &u64| {
        let sub = b_cb.subscribe(|_: &u64| {});
        g.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(sub);
    });

    let _ = a.set(1);
    assert!(runtime.drain());
    println!("R03-SONDA E7 colgado=false ok=true");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e7_padre_suscribe_otra() {
    let (colgado, exito, salida) =
        ejecutar_con_watchdog("e7_hijo_suscribe_otra", "e7", Duration::from_secs(3));
    println!("R03-SONDA E7 colgado={colgado} exito={exito}");
    assert!(
        !colgado,
        "suscribirse a OTRA señal dentro del callback no se cuelga"
    );
    assert!(exito, "el hijo debía terminar bien; salida: {salida}");
    assert!(
        salida.contains("E7 colgado=false ok=true"),
        "salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// E8 — set/dispatch anidado dentro de un callback: drain siguiente.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e8_set_dispatch_anidado() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let senal = Signal::new(0u64);
    let valores = Arc::new(Mutex::new(Vec::new()));
    let anidado = Arc::new(AtomicBool::new(false));
    let sc = senal.clone();
    let vc = Arc::clone(&valores);
    let ac = Arc::clone(&anidado);
    let _keep = senal.subscribe(move |valor: &u64| {
        vc.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(*valor);
        if *valor == 1 && !ac.swap(true, Ordering::SeqCst) {
            let _ = sc.set(2);
        }
    });
    let _ = senal.set(1);
    let d1 = runtime.drain();
    let d2 = runtime.drain();
    let d3 = runtime.drain();
    let vals = valores
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();

    // Misma mecánica sobre un Store: dispatch anidado en el callback.
    let store = Store::new(Par { a: 0, b: 0 });
    let entregas_store = Arc::new(AtomicUsize::new(0));
    let anidado_store = Arc::new(AtomicBool::new(false));
    let st = store.clone();
    let es = Arc::clone(&entregas_store);
    let ast = Arc::clone(&anidado_store);
    let _keep_store = store.signal().subscribe(move |s: &Par| {
        es.fetch_add(1, Ordering::SeqCst);
        if s.a == 1 && !ast.swap(true, Ordering::SeqCst) {
            let _ = st.dispatch(|s| s.a = 2);
        }
    });
    let _ = store.dispatch(|s| s.a = 1);
    let s1 = runtime.drain();
    let s2 = runtime.drain();
    let s3 = runtime.drain();

    println!(
        "R03-SONDA E8 signal_drains=2 signal_entregas={} store_drains=2 store_entregas={} valores={vals:?}",
        vals.len(),
        entregas_store.load(Ordering::SeqCst)
    );

    assert!(
        d1 && d2 && !d3,
        "el set anidado se entrega en el drain siguiente"
    );
    assert_eq!(vals, vec![1, 2]);
    assert!(
        s1 && s2 && !s3,
        "el dispatch anidado se entrega en el drain siguiente"
    );
    assert_eq!(entregas_store.load(Ordering::SeqCst), 2);
}

// ---------------------------------------------------------------------------
// E9 — panic en un callback: ¿se entrega la segunda señal? ¿poison?
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e9_panic_en_callback() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let a = Signal::new(0u64);
    let b = Signal::new(0u64);

    let sanos = Arc::new(AtomicUsize::new(0));
    let sanos_cb = Arc::clone(&sanos);
    let _keep_sano = a.subscribe(move |_: &u64| {
        sanos_cb.fetch_add(1, Ordering::SeqCst);
    });
    let mut keep_panico = a.subscribe(|_: &u64| panic!("E9: boom deliberado"));

    let entregas_b = Arc::new(AtomicUsize::new(0));
    let b_cb = Arc::clone(&entregas_b);
    let _keep_b = b.subscribe(move |_: &u64| {
        b_cb.fetch_add(1, Ordering::SeqCst);
    });

    // El lote tiene A y B (en ese orden). El callback de A paniquea.
    let _ = a.set(1);
    let _ = b.set(1);

    let hook_previo = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.drain();
    }));
    std::panic::set_hook(hook_previo);

    let b_tras_panico = entregas_b.load(Ordering::SeqCst);

    // La lista de A quedó envenenada por el unwind; cancelar el callback que
    // paniquea recupera el poison (el módulo usa `into_inner`).
    let _ = keep_panico.cancel();

    let _ = b.set(2);
    let b_ok = runtime.drain();
    let _ = a.set(2);
    let a_ok = runtime.drain();
    let sanos_total = sanos.load(Ordering::SeqCst);
    let b_total = entregas_b.load(Ordering::SeqCst);

    println!(
        "R03-SONDA E9 panico_capturado={} segunda_entregada={b_tras_panico} b_ok={b_ok} a_ok={a_ok} sanos_a={sanos_total} b_total={b_total}",
        resultado.is_err()
    );

    assert!(resultado.is_err(), "el panic del callback escapa del drain");
    assert_eq!(
        b_tras_panico, 0,
        "el resto del lote se descarta al desenrollar (B no se entrega)"
    );
    assert!(b_ok, "B sigue funcionando después del panic");
    assert!(a_ok, "A sigue funcionando después del poison");
    assert_eq!(sanos_total, 2, "el suscriptor sano corre antes y después");
    assert_eq!(b_total, 1, "B se entrega una vez, al re-encolarse");
}

// ---------------------------------------------------------------------------
// E10 — (subproceso) livelock: callback que hace set sobre su propia señal.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e10_hijo_livelock() {
    if !es_hijo("e10") {
        return;
    }
    let runtime = StateRuntime::new();
    let senal = Signal::new(0u64);
    let sc = senal.clone();
    let _keep = senal.subscribe(move |valor: &u64| {
        let _ = sc.set(*valor + 1);
    });

    let _ = senal.set(1);
    let mut drains = 0usize;
    let mut cortado = false;
    for _ in 0..LIMITE_DRAINS_E10 {
        if runtime.drain() {
            drains += 1;
        } else {
            cortado = true;
            break;
        }
    }
    let alcanzo_limite = !cortado && drains == LIMITE_DRAINS_E10;
    println!("R03-SONDA E10 drains={drains} alcanzo_limite={alcanzo_limite} cortado_hop={cortado}");
    assert!(
        alcanzo_limite,
        "un Signal que se re-setea no incrementa el hop: el límite es el del bucle"
    );
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e10_padre_livelock() {
    // Watchdog amplio SOLO para E10: el criterio de éxito es que el bucle
    // acotado del hijo termine y llegue al límite, no que el watchdog corte.
    let (colgado, exito, salida) =
        ejecutar_con_watchdog("e10_hijo_livelock", "e10", Duration::from_secs(15));
    let alcanzo = salida.contains("alcanzo_limite=true");
    println!("R03-SONDA E10 colgado={colgado} exito={exito} alcanzo_limite={alcanzo}");
    assert!(!colgado, "el bucle acotado del hijo debe terminar");
    assert!(exito, "el hijo debía terminar bien; salida: {salida}");
    assert!(
        alcanzo,
        "la sonda debe llegar al límite de drains; salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// E11a — (subproceso) refresh() desde el callback de su fuente.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e11a_hijo_refresh() {
    if !es_hijo("e11a") {
        return;
    }
    let runtime = StateRuntime::new();
    let fuente = Signal::new(0u64);
    let f_cb = fuente.clone();
    let computed = Computed::new(move || f_cb.get());
    let c_cb = computed.clone();
    let _keep = fuente.subscribe(move |_: &u64| {
        let valor = c_cb.refresh();
        assert_eq!(valor, 1, "refresh ve el valor de la fuente");
    });

    let _ = fuente.set(1);
    assert!(runtime.drain());
    println!("R03-SONDA E11A colgado=false refresh_ok=true");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e11a_padre_refresh() {
    let (colgado, exito, salida) =
        ejecutar_con_watchdog("e11a_hijo_refresh", "e11a", Duration::from_secs(3));
    println!("R03-SONDA E11A colgado={colgado} exito={exito}");
    assert!(
        !colgado,
        "refresh() desde el callback de la fuente no se cuelga (deps sin cambios)"
    );
    assert!(exito, "el hijo debía terminar bien; salida: {salida}");
    assert!(
        salida.contains("E11A colgado=false refresh_ok=true"),
        "salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// E11b — (subproceso) dispose() desde el callback de su fuente.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e11b_hijo_dispose() {
    if !es_hijo("e11b") {
        return;
    }
    let runtime = StateRuntime::new();
    let fuente = Signal::new(0u64);
    let f_cb = fuente.clone();
    let computed = Computed::new(move || f_cb.get());
    let c_cb = computed.clone();
    let _keep = fuente.subscribe(move |_: &u64| {
        anunciar("R03-SONDA E11B entered=true");
        c_cb.dispose();
    });

    let _ = fuente.set(1);
    let _ = runtime.drain();
    println!("R03-SONDA E11B colgado=false");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e11b_padre_dispose() {
    let (colgado, _exito, salida) =
        ejecutar_con_watchdog("e11b_hijo_dispose", "e11b", Duration::from_secs(3));
    let entro = salida.contains("E11B entered=true");
    println!("R03-SONDA E11B colgado={colgado} entro={entro}");
    assert!(
        colgado,
        "hoy dispose() desde el callback de la fuente se cuelga (cancela bajo el lock de la lista)"
    );
    assert!(
        entro,
        "el callback debía entrar antes del deadlock; salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// E11C-cancel-bajo-lista — (subproceso) dispose mientras una entrega sostiene
// la lista de la fuente.
//
// NO es un ABBA: el hilo A está dentro de `compute` durante la entrega, que
// mantiene tomado el lock de la LISTA de suscriptores de la fuente. El hilo B
// llama `dispose` → toma el lock de `deps` y luego cancela cada suscripción
// (`computed.rs:600-619`), lo que intenta tomar ese MISMO lock de la lista de
// la fuente. A ya lo tiene; B espera. A, al salir de `compute`, sigue dentro
// de la entrega (no necesita `deps` para volver), así que no hay ciclo de dos
// locks: el cuelgue es dispose→cancel esperando la lista de la fuente mientras
// la entrega la sostiene. Se conserva la aserción de cuelgue porque el orden
// es determinista.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e11c_hijo_cancel_bajo_lista() {
    if !es_hijo("e11c") {
        return;
    }
    let fuente = Signal::new(0u64);
    let f_cb = fuente.clone();
    let llamadas = Arc::new(AtomicUsize::new(0));
    let inicio = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let llamadas_cb = Arc::clone(&llamadas);
    let inicio_cb = Arc::clone(&inicio);
    let release_cb = Arc::clone(&release);

    let computed = Computed::new(move || {
        let valor = f_cb.get();
        // La evaluación eager es la llamada 0; la reevaluación dentro del
        // drain es la 1 y se bloquea sosteniendo el lock de la lista de la
        // fuente (el notify del drain está en curso).
        if llamadas_cb.fetch_add(1, Ordering::SeqCst) >= 1 {
            anunciar("R03-SONDA E11C-cancel-bajo-lista entered=true");
            inicio_cb.wait();
            release_cb.wait();
        }
        valor
    });

    let f_a = fuente.clone();
    let _hilo = thread::spawn(move || {
        let runtime = StateRuntime::new();
        let _ = f_a.set(1);
        let _ = runtime.drain();
    });

    inicio.wait();
    anunciar("R03-SONDA E11C-cancel-bajo-lista dispose=true");
    computed.dispose();
    println!("R03-SONDA E11C-cancel-bajo-lista colgado=false");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e11c_padre_cancel_bajo_lista() {
    let (colgado, _exito, salida) = ejecutar_con_watchdog(
        "e11c_hijo_cancel_bajo_lista",
        "e11c",
        Duration::from_secs(3),
    );
    let entro = salida.contains("E11C-cancel-bajo-lista entered=true");
    let dispuso = salida.contains("E11C-cancel-bajo-lista dispose=true");
    println!("R03-SONDA E11C-cancel-bajo-lista colgado={colgado} entro={entro} dispuso={dispuso}");
    assert!(
        colgado,
        "dispose→cancel espera el lock de la lista de la fuente que la entrega sostiene"
    );
    assert!(
        entro,
        "compute debía entrar antes del cuelgue; salida: {salida}"
    );
    assert!(
        dispuso,
        "el hilo B debía entrar a dispose; salida: {salida}"
    );
}

// ---------------------------------------------------------------------------
// E11D — (subproceso) intento de ABBA REAL con dependencias DINÁMICAS.
//
// Un `Computed` lee X o Y según un flag (AtomicBool capturado). El hilo A
// entrega X: durante la entrega sostiene el lock de la LISTA de X y, al
// reevaluar con el flag cambiado, el conjunto rastreado pasa de {X} a {Y}, así
// que `consolidate` toma el lock de `deps` (`computed.rs:400-430`; antes
// `apply_pending` toma pending→lista, `computed.rs:332-360`). A se detiene en
// una barrera DENTRO de `compute`. El hilo B llama `dispose`: toma `deps`
// (`computed.rs:603-607`) y, al cancelar la suscripción activa de X, intenta
// tomar la LISTA de X (`computed.rs:608-610`) que A sostiene.
//
// Orden buscado (ABBA): A sostiene lista(X) y pide deps; B sostiene deps y
// pide lista(X). El hilo principal cede CPU (`yield_now`, sin sleeps de orden)
// para que B llegue a bloquearse en lista(X) sosteniendo deps antes de liberar
// a A. Si el orden no se logra, la sonda NO asevera cuelgue: reporta
// `abba_forzable=false`. Si se logra, el hijo queda colgado y el padre lo
// reporta con `colgado=true`.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e11d_hijo_abba_dinamico() {
    if !es_hijo("e11d") {
        return;
    }

    let mut intentos = 0usize;
    for i in 0..50usize {
        intentos = i + 1;

        let x = Signal::new(0u64);
        let y = Signal::new(0u64);
        // flag=false → compute lee X (deps iniciales {X}); tras cambiarlo a
        // true, la siguiente reevaluación leerá Y (conjunto {Y}).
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
            // La evaluación eager es la llamada 0; la reevaluación dentro del
            // drain es la 1 y se bloquea sosteniendo lista(X).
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
            let _ = runtime.drain();
        });

        // A está dentro de compute: sostiene lista(X) y espera `liberar`.
        dentro.wait();
        if i == 0 {
            anunciar("R03-SONDA E11D entered=true");
        }

        let computed_b = computed.clone();
        let hilo_b = thread::spawn(move || {
            if i == 0 {
                anunciar("R03-SONDA E11D dispose=true");
            }
            computed_b.dispose();
        });

        // Cede CPU para que B tome `deps` y quede bloqueado en lista(X) antes
        // de liberar a A. No es un sleep de orden: solo reparte el CPU.
        for _ in 0..10_000 {
            thread::yield_now();
        }

        liberar.wait();
        hilo_a.join().expect("join A E11D");
        hilo_b.join().expect("join B E11D");
        while StateRuntime::new().drain() {}
    }

    println!("R03-SONDA E11D abba_forzable=false colgado=false intentos={intentos}");
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e11d_padre_abba_dinamico() {
    let (colgado, exito, salida) =
        ejecutar_con_watchdog("e11d_hijo_abba_dinamico", "e11d", Duration::from_secs(5));
    let entro = salida.contains("E11D entered=true");
    let dispuso = salida.contains("E11D dispose=true");
    // `colgado=true` implica que el orden ABBA se pudo forzar. Si el hijo
    // terminó, se reporta `abba_forzable=false` y NO se asevera cuelgue.
    let abba_forzable = colgado;
    println!(
        "R03-SONDA E11D colgado={colgado} abba_forzable={abba_forzable} exito={exito} entro={entro} dispuso={dispuso}"
    );
    assert!(
        entro,
        "el compute debía entrar antes de cualquier cuelgue; salida: {salida}"
    );
    // Sin aserción sobre `colgado`: la API pública no permite forzar el orden
    // de locks de forma determinista; la sonda solo caracteriza lo observado.
}

// ---------------------------------------------------------------------------
// E12-take-batch-atomico — dos drains simultáneos: el lote se extrae entero
// bajo lock, así que los callbacks del MISMO lote no se solapan.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e12_take_batch_atomico() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let a = Signal::new(0u64);
    let b = Signal::new(0u64);
    let en_vuelo = Arc::new(AtomicUsize::new(0));
    let maximo = Arc::new(AtomicUsize::new(0));

    // Ensancha la ventana del callback sin sleeps (la regla prohíbe sleeps de
    // orden): si dos drains pudieran ejecutar callbacks a la vez, se vería.
    let ev_a = Arc::clone(&en_vuelo);
    let max_a = Arc::clone(&maximo);
    let _keep_a = a.subscribe(move |valor: &u64| {
        let ahora = ev_a.fetch_add(1, Ordering::SeqCst) + 1;
        max_a.fetch_max(ahora, Ordering::SeqCst);
        let mut x = *valor;
        for i in 0..2_000u64 {
            x = x.wrapping_add(i);
        }
        std::hint::black_box(x);
        ev_a.fetch_sub(1, Ordering::SeqCst);
    });
    let ev_b = Arc::clone(&en_vuelo);
    let max_b = Arc::clone(&maximo);
    let _keep_b = b.subscribe(move |valor: &u64| {
        let ahora = ev_b.fetch_add(1, Ordering::SeqCst) + 1;
        max_b.fetch_max(ahora, Ordering::SeqCst);
        let mut x = *valor;
        for i in 0..2_000u64 {
            x = x.wrapping_add(i);
        }
        std::hint::black_box(x);
        ev_b.fetch_sub(1, Ordering::SeqCst);
    });

    let _ = a.set(1);
    let _ = b.set(1);

    let barrera = Arc::new(Barrier::new(2));
    let mut hilos = Vec::new();
    for _ in 0..2 {
        let barrera_hilo = Arc::clone(&barrera);
        hilos.push(thread::spawn(move || {
            let rt = StateRuntime::new();
            barrera_hilo.wait();
            rt.drain();
        }));
    }
    for hilo in hilos {
        hilo.join().expect("join drenador");
    }

    let max = maximo.load(Ordering::SeqCst);
    println!("R03-SONDA E12-take-batch-atomico max_concurrencia={max}");
    assert_eq!(
        max, 1,
        "take_batch extrae el lote completo bajo lock: los callbacks no se solapan"
    );
}

// ---------------------------------------------------------------------------
// E12B — solapamiento REAL entre drains distintos.
//
// El hilo 1 hace `set(A)+drain`: extrae el lote {A} y queda BLOQUEADO dentro
// del callback de A (que avisa por canal y espera una barrera). Entonces el
// principal hace `set(B)` y el hilo 2 drena: como el lote de A ya fue extraído
// por el hilo 1, el hilo 2 extrae {B} y ejecuta su callback mientras A sigue
// bloqueado. Si B corre en ese momento → `solapamiento=true` y, comparando los
// `ThreadId`, `hilos_distintos=true`. Después se libera A y se unen los hilos.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn e12b_solapamiento_entre_drains() {
    let runtime = StateRuntime::new();
    flush(&runtime);

    let a = Signal::new(0u64);
    let b = Signal::new(0u64);

    let (a_tx, a_rx) = std::sync::mpsc::channel::<()>();
    let (b_tx, b_rx) = std::sync::mpsc::channel::<()>();
    let liberar = Arc::new(Barrier::new(2));
    let tid_a = Arc::new(Mutex::new(None::<std::thread::ThreadId>));
    let tid_b = Arc::new(Mutex::new(None::<std::thread::ThreadId>));

    let liberar_a = Arc::clone(&liberar);
    let tid_a_cb = Arc::clone(&tid_a);
    let _keep_a = a.subscribe(move |_: &u64| {
        *tid_a_cb.lock().unwrap_or_else(|p| p.into_inner()) = Some(thread::current().id());
        let _ = a_tx.send(());
        liberar_a.wait();
    });

    let tid_b_cb = Arc::clone(&tid_b);
    let _keep_b = b.subscribe(move |_: &u64| {
        *tid_b_cb.lock().unwrap_or_else(|p| p.into_inner()) = Some(thread::current().id());
        let _ = b_tx.send(());
    });

    let _ = a.set(1);
    let hilo_1 = thread::spawn(move || {
        let rt = StateRuntime::new();
        rt.drain()
    });
    a_rx.recv_timeout(Duration::from_secs(3))
        .expect("el callback de A entra y queda bloqueado en la barrera");

    // A sigue bloqueado sosteniendo la lista de A; el hilo 1 ya extrajo {A}.
    let _ = b.set(1);
    let hilo_2 = thread::spawn(move || {
        let rt = StateRuntime::new();
        rt.drain()
    });

    let b_corrio = b_rx.recv_timeout(Duration::from_secs(3)).is_ok();
    let solapamiento = b_corrio;

    liberar.wait();
    let d1 = hilo_1.join().expect("join hilo 1");
    let d2 = hilo_2.join().expect("join hilo 2");

    let id_a = *tid_a.lock().unwrap_or_else(|p| p.into_inner());
    let id_b = *tid_b.lock().unwrap_or_else(|p| p.into_inner());
    let hilos_distintos = id_a.is_some() && id_b.is_some() && id_a != id_b;

    println!(
        "R03-SONDA E12B solapamiento={solapamiento} hilos_distintos={hilos_distintos} d1={d1} d2={d2}"
    );

    assert!(
        solapamiento,
        "el callback de B corre mientras A sigue bloqueado en el drain 1"
    );
    assert!(
        hilos_distintos,
        "A y B corren en hilos distintos (drains concurrentes)"
    );
}
