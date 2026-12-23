//! R02.2/2D — Caracterización del estado reactivo y de semántica (SOLO TESTS).
//!
//! Escenarios:
//! * R2 — tarea pendiente: soltar la `Subscription` del consumidor antes de
//!   liberar al worker. Caracteriza que «cancelar el interés» NO cancela el
//!   trabajo: el worker termina y publica, pero el callback ya no corre. El
//!   grupo de control (suscripción viva) demuestra que, tras drenar, sí corre.
//! * R4 — semántica: `SemanticStore` retiene la entrada de un nodo eliminado
//!   hasta que el dueño llama a `retain_live` (retención deliberada, KI-05).
//! * R5 — binding de texto sin hook de `App`: `tree.remove` no retira la
//!   suscripción del registro del hub; `BindingHandle::cancel` sí.
//!
//! Cada escenario normal corre `CICLOS` ciclos sobre el mismo árbol/store (o
//! señal, según el caso) e imprime una línea `METRIC`. El comportamiento ACTUAL
//! se afirma en tests `caracteriza_*` y un comentario `// CARACTERIZACIÓN:`. El
//! test `prolongada_lifecycle_2d_state` repite los escenarios automatizables
//! durante `LIFECYCLE_2D_SECS` (default 30 s).
//!
//! # Limitaciones de observabilidad
//!
//! * R2: `StateRuntime::new()` comparte el hub por defecto con el `Resource`;
//!   `StateRuntime::drain()` entrega lo encolado. Para probar la ausencia del
//!   callback del consumidor sin una espera fija, se registra una SUSCRIPCIÓN
//!   CENTINELA viva sobre la misma señal antes de liberar al worker: el mismo
//!   drenaje que entrega al centinela debe haber procesado la notificación, y
//!   aun así el callback del consumidor soltado no corre. Con la suscripción
//!   viva el mismo drenaje invoca el callback (grupo de control).
//! * R4: `retain_live` exige el árbol dueño de los `WidgetId`; se usa el mismo
//!   árbol headless que crea y elimina los nodos.
//! * R5: sin el hook `on_remove` de `App` (que no es API pública), el binding
//!   queda registrado tras `tree.remove`; solo se observa por
//!   `subscriber_count` y `BindingHandle::cancel`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore};
use engine::state::binding::bind_text;
use engine::state::resource::Resource;
use engine::state::runtime::StateRuntime;
use engine::state::signal::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetTree, WidgetTreeStats};

/// Ciclos de cada escenario normal.
const CICLOS: usize = 100;

/// Espera máxima para que el worker termine (R2).
const ESPERA_MAX: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Métricas e impresión.
// ---------------------------------------------------------------------------

/// R2: contadores agregados por ciclo.
#[derive(Clone, Debug, Default, PartialEq)]
struct MetricsR2 {
    suscripciones_creadas: usize,
    ciclos_con_1_antes_drop: usize,
    ciclos_con_0_tras_drop: usize,
    callbacks: usize,
    centinelas: usize,
    workers_done: usize,
}

/// R4: estado observable del árbol y del store semántico.
#[derive(Clone, Debug, PartialEq)]
struct MetricsR4 {
    stats: WidgetTreeStats,
    tree_len: usize,
    semantic_len: usize,
    retenidas: usize,
}

/// R5: suscriptores del binding antes/después de remover y cancelar.
#[derive(Clone, Debug, Default, PartialEq)]
struct MetricsR5 {
    ciclos: usize,
    ciclos_retenidos_tras_remove: usize,
    suscriptores_tras_bind: usize,
    suscriptores_tras_remove: usize,
    suscriptores_tras_cancel: usize,
}

/// Agregado del test prolongado.
#[derive(Clone, Debug, Default, PartialEq)]
struct MetricsProlongada {
    ciclos: usize,
    r2_workers_done: usize,
    r2_callbacks: usize,
    r2_centinelas: usize,
    r4_huerfanas_podadas: usize,
    r5_ciclos_retenidos: usize,
}

fn snapshot_r4(tree: &WidgetTree, store: &SemanticStore, retenidas: usize) -> MetricsR4 {
    MetricsR4 {
        stats: tree.stats(),
        tree_len: tree.len(),
        semantic_len: store.len(),
        retenidas,
    }
}

fn imprime_metric(
    escenario: &str,
    ciclos: usize,
    dur: Duration,
    inicial: &impl std::fmt::Debug,
    final_m: &impl std::fmt::Debug,
) {
    println!(
        "METRIC escenario={escenario} ciclos={ciclos} dur_ms={} inicial={inicial:?} final={final_m:?}",
        dur.as_millis()
    );
}

fn espera_acotada(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let inicio = Instant::now();
    while inicio.elapsed() < timeout {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    cond()
}

fn limite_prolongada() -> Duration {
    let secs = std::env::var("LIFECYCLE_2D_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30);
    Duration::from_secs(secs)
}

// ---------------------------------------------------------------------------
// R2 — tarea pendiente: cancelación de interés ≠ cancelación efectiva.
// ---------------------------------------------------------------------------

/// Un ciclo: worker bloqueado, suscripción soltada, worker liberado y esperado.
///
/// Antes de liberar al worker se suscribe un CENTINELA vivo a la misma señal.
/// Tras publicar se drena hasta que el centinela reciba: ese mismo drenaje
/// procesó la notificación y, aun así, el callback del consumidor soltado no
/// corre porque su token ya no tiene receptor.
fn r2_un_ciclo() -> MetricsR2 {
    let resource: Resource<u32, String> = Resource::new();
    // R2 usa el hub global (`StateRuntime::new`); en este binario no hay
    // interferencia porque cada test crea sus propias señales.
    let runtime = StateRuntime::new();
    let barrier = Arc::new(Barrier::new(2));
    let done = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let centinela = Arc::new(AtomicUsize::new(0));

    let barrier_worker = Arc::clone(&barrier);
    let done_worker = Arc::clone(&done);
    assert!(
        resource.load_with(move || {
            barrier_worker.wait();
            done_worker.store(true, Ordering::SeqCst);
            Ok(7u32)
        }),
        "R2: load_with debe arrancar la carga"
    );

    let calls_cb = Arc::clone(&calls);
    let subscription = resource.state().subscribe(move |_estado| {
        calls_cb.fetch_add(1, Ordering::SeqCst);
    });

    let antes = resource.state().subscriber_count();
    assert_eq!(antes, 1, "R2: la suscripción queda registrada");

    // Dismount simulado: el consumidor suelta la Subscription ANTES de que el
    // worker pueda publicar; al publicar ya no hay suscriptor al que entregar.
    // No es un "token sin receptor": el interés se retiró del registro.
    drop(subscription);
    let tras = resource.state().subscriber_count();
    assert_eq!(tras, 0, "R2: soltar la Subscription retira el interés");

    // Centinela vivo sobre la misma señal: prueba que el drenaje posterior
    // entrega la notificación, sin depender de una espera fija.
    let centinela_cb = Arc::clone(&centinela);
    let _centinela = resource.state().subscribe(move |_estado| {
        centinela_cb.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(
        resource.state().subscriber_count(),
        1,
        "R2: solo queda el centinela suscripto"
    );

    // Recién ahora se libera al worker.
    barrier.wait();
    assert!(
        espera_acotada(ESPERA_MAX, || done.load(Ordering::SeqCst)),
        "R2: el worker debe completar pese a perder el interés"
    );
    assert!(
        espera_acotada(ESPERA_MAX, || resource.value().is_some()),
        "R2: el resultado debe publicarse"
    );

    // El mismo drenaje que entrega al centinela no invoca al consumidor
    // soltado: su Subscription se liberó antes de la publicación, así que no
    // quedó suscriptor; el centinela prueba que el drenaje ocurrió.
    assert!(
        espera_acotada(ESPERA_MAX, || {
            let _ = runtime.drain();
            centinela.load(Ordering::SeqCst) >= 1
        }),
        "R2: el centinela debe recibir la notificación drenada"
    );
    let callbacks = calls.load(Ordering::SeqCst);
    assert_eq!(
        callbacks, 0,
        "R2: en el drenaje que entregó al centinela, el callback del consumidor soltado no corre"
    );

    MetricsR2 {
        suscripciones_creadas: 1,
        ciclos_con_1_antes_drop: if antes == 1 { 1 } else { 0 },
        ciclos_con_0_tras_drop: if tras == 0 { 1 } else { 0 },
        callbacks,
        centinelas: centinela.load(Ordering::SeqCst),
        workers_done: if done.load(Ordering::SeqCst) { 1 } else { 0 },
    }
}

/// GRUPO DE CONTROL: misma secuencia que [`r2_un_ciclo`] pero con la
/// `Subscription` VIVA. Tras drenar, el callback SÍ corre, lo que demuestra que
/// el drenaje entrega las notificaciones y que el 0 del caso soltado se debe a
/// la retirada del interés (Subscription soltada antes de publicar), no a una
/// falta de drenaje.
fn r2_control_ciclo() -> MetricsR2 {
    let resource: Resource<u32, String> = Resource::new();
    let runtime = StateRuntime::new();
    let barrier = Arc::new(Barrier::new(2));
    let done = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));

    let barrier_worker = Arc::clone(&barrier);
    let done_worker = Arc::clone(&done);
    assert!(
        resource.load_with(move || {
            barrier_worker.wait();
            done_worker.store(true, Ordering::SeqCst);
            Ok(7u32)
        }),
        "R2 control: load_with debe arrancar la carga"
    );

    let calls_cb = Arc::clone(&calls);
    let _suscripcion = resource.state().subscribe(move |_estado| {
        calls_cb.fetch_add(1, Ordering::SeqCst);
    });
    let antes = resource.state().subscriber_count();
    assert_eq!(antes, 1, "R2 control: la suscripción queda registrada");

    // La suscripción sigue VIVA: se libera al worker y se drena.
    barrier.wait();
    assert!(
        espera_acotada(ESPERA_MAX, || done.load(Ordering::SeqCst)),
        "R2 control: el worker debe completar"
    );
    assert!(
        espera_acotada(ESPERA_MAX, || resource.value().is_some()),
        "R2 control: el resultado debe publicarse"
    );
    assert!(
        espera_acotada(ESPERA_MAX, || runtime.drain()),
        "R2 control: el drenaje debe entregar la notificación viva"
    );

    let callbacks = calls.load(Ordering::SeqCst);
    assert_eq!(
        callbacks, 1,
        "R2 control: con suscripción viva el callback corre al drenar"
    );

    MetricsR2 {
        suscripciones_creadas: 1,
        ciclos_con_1_antes_drop: if antes == 1 { 1 } else { 0 },
        ciclos_con_0_tras_drop: 0,
        callbacks,
        centinelas: 0,
        workers_done: if done.load(Ordering::SeqCst) { 1 } else { 0 },
    }
}

#[test]
fn r2_tarea_pendiente_cancelacion_de_interes() {
    let inicio = Instant::now();
    let inicial = MetricsR2::default();
    let mut total = MetricsR2::default();
    for _ in 0..CICLOS {
        let m = r2_un_ciclo();
        total.suscripciones_creadas += m.suscripciones_creadas;
        total.ciclos_con_1_antes_drop += m.ciclos_con_1_antes_drop;
        total.ciclos_con_0_tras_drop += m.ciclos_con_0_tras_drop;
        total.callbacks += m.callbacks;
        total.centinelas += m.centinelas;
        total.workers_done += m.workers_done;
    }

    assert_eq!(total.suscripciones_creadas, CICLOS);
    assert_eq!(total.ciclos_con_1_antes_drop, CICLOS);
    assert_eq!(total.ciclos_con_0_tras_drop, CICLOS);
    assert_eq!(total.callbacks, 0);
    assert_eq!(
        total.centinelas, CICLOS,
        "R2: el centinela recibe en el mismo drenaje en que el consumidor no corre"
    );
    assert_eq!(
        total.workers_done, CICLOS,
        "R2: caracterización — cancelar el interés NO cancela el worker"
    );

    imprime_metric(
        "R2_tarea_pendiente_cancelacion_de_interes",
        CICLOS,
        inicio.elapsed(),
        &inicial,
        &total,
    );

    // GRUPO DE CONTROL: idéntica secuencia con la suscripción VIVA. El drenaje
    // entrega y el callback corre, validando que el 0 anterior es por la
    // retirada del interés y no por ausencia de drenaje.
    let control_inicial = MetricsR2::default();
    let mut control = MetricsR2::default();
    for _ in 0..CICLOS {
        let m = r2_control_ciclo();
        control.suscripciones_creadas += m.suscripciones_creadas;
        control.ciclos_con_1_antes_drop += m.ciclos_con_1_antes_drop;
        control.callbacks += m.callbacks;
        control.workers_done += m.workers_done;
    }
    assert_eq!(control.suscripciones_creadas, CICLOS);
    assert_eq!(
        control.callbacks, CICLOS,
        "R2 control: con suscripción viva el callback corre en cada drenaje"
    );
    assert_eq!(control.workers_done, CICLOS);

    imprime_metric(
        "R2_control_suscripcion_viva",
        CICLOS,
        inicio.elapsed(),
        &control_inicial,
        &control,
    );
}

// ---------------------------------------------------------------------------
// R4 — semántica retenida hasta retain_live (KI-05).
// ---------------------------------------------------------------------------

fn r4_un_ciclo(tree: &mut WidgetTree, store: &mut SemanticStore) -> usize {
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let nodo = tree.create_widget(Some(root), Style::default(), Paint::None);
    store.set_semantic(nodo, SemanticInfo::new(SemanticRole::Button, "R4"));
    tree.remove(nodo);
    tree.remove(root);
    store.len()
}

#[test]
fn caracteriza_semantica_retenida_hasta_retain_live() {
    let inicio = Instant::now();
    let mut tree = WidgetTree::new();
    let mut store = SemanticStore::new();
    let inicial = snapshot_r4(&tree, &store, 0);

    for ciclo in 0..CICLOS {
        let len = r4_un_ciclo(&mut tree, &mut store);
        assert_eq!(
            len,
            ciclo + 1,
            "R4: ciclo {ciclo}: la entrada huérfana crece una por ciclo"
        );
    }

    // CARACTERIZACIÓN (KI-05): retención DELIBERADA (semantics.rs:241-247,
    // 288-292) pero NO acotada si la app nunca llama retain_live; len() crece
    // +1 por ciclo hasta la poda explícita.
    let pico = snapshot_r4(&tree, &store, 0);
    assert_eq!(pico.semantic_len, inicial.semantic_len + CICLOS);
    assert_eq!(pico.tree_len, inicial.tree_len);
    assert_eq!(pico.stats, inicial.stats);

    imprime_metric(
        "R4_semantica_retenida_hasta_retain_live",
        CICLOS,
        inicio.elapsed(),
        &inicial,
        &pico,
    );

    let retiradas = store.retain_live(&tree);
    assert_eq!(
        retiradas, CICLOS,
        "R4: retain_live poda todas las huérfanas"
    );
    let final_m = snapshot_r4(&tree, &store, retiradas);
    assert_eq!(
        final_m.semantic_len, inicial.semantic_len,
        "R4: tras retain_live len vuelve al baseline"
    );
}

// ---------------------------------------------------------------------------
// R5 — binding sin App: remove/drop del árbol liberan la suscripción.
// ---------------------------------------------------------------------------

fn r5_un_ciclo(signal: &Signal<String>, tree: &mut WidgetTree) -> MetricsR5 {
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let nodo = tree.create_widget(Some(root), Style::default(), Paint::None);

    let antes_bind = signal.subscriber_count();
    assert_eq!(antes_bind, 0, "R5: la señal arranca sin suscriptores");

    let handle = bind_text(tree, nodo, signal);
    let tras_bind = signal.subscriber_count();
    assert_eq!(tras_bind, 1, "R5: bind_text registra una suscripción");

    // Headless, sin hook de App: el registro propio del árbol cancela el
    // binding al borrar el nodo (U4).
    tree.remove(nodo);
    let tras_remove = signal.subscriber_count();
    tree.remove(root);

    let cancelado = handle.cancel();
    let tras_cancel = signal.subscriber_count();
    assert_eq!(tras_cancel, 0, "R5: no quedan suscriptores tras el remove");
    assert!(
        !cancelado,
        "R5: remove ya canceló el binding; cancel es no-op"
    );

    MetricsR5 {
        ciclos: 1,
        ciclos_retenidos_tras_remove: if tras_remove == 1 { 1 } else { 0 },
        suscriptores_tras_bind: tras_bind,
        suscriptores_tras_remove: tras_remove,
        suscriptores_tras_cancel: tras_cancel,
    }
}

#[test]
fn regresion_binding_sin_app_se_libera_al_remove() {
    let inicio = Instant::now();
    let signal = Signal::new(String::from("inicial"));
    let mut tree = WidgetTree::new();
    let inicial = MetricsR5::default();
    let mut total = MetricsR5::default();

    for _ in 0..CICLOS {
        let m = r5_un_ciclo(&signal, &mut tree);
        total.ciclos += m.ciclos;
        total.ciclos_retenidos_tras_remove += m.ciclos_retenidos_tras_remove;
        total.suscriptores_tras_bind += m.suscriptores_tras_bind;
        total.suscriptores_tras_remove += m.suscriptores_tras_remove;
        total.suscriptores_tras_cancel += m.suscriptores_tras_cancel;
    }

    // U4: el árbol libera sus bindings sin depender de un hook de App; un
    // runner headless ya no retiene suscriptores tras `remove`.
    assert_eq!(total.ciclos_retenidos_tras_remove, 0);
    assert_eq!(total.suscriptores_tras_remove, 0);
    assert_eq!(total.suscriptores_tras_cancel, 0);
    assert_eq!(signal.subscriber_count(), 0);

    imprime_metric(
        "R5_binding_sin_app_se_libera_al_remove",
        CICLOS,
        inicio.elapsed(),
        &inicial,
        &total,
    );
}

// ---------------------------------------------------------------------------
// Prolongada.
// ---------------------------------------------------------------------------

#[test]
#[ignore = "prolongada: ejecutar explícitamente con --ignored LIFECYCLE_2D_SECS"]
fn prolongada_lifecycle_2d_state() {
    let limite = limite_prolongada();
    let inicio = Instant::now();
    let inicial = MetricsProlongada::default();
    let mut final_m = MetricsProlongada::default();

    while inicio.elapsed() < limite {
        // R2: un ciclo con worker bloqueado y suscripción soltada.
        let r2 = r2_un_ciclo();
        final_m.r2_workers_done += r2.workers_done;
        final_m.r2_callbacks += r2.callbacks;
        final_m.r2_centinelas += r2.centinelas;

        // R4: un nodo semántico eliminado y podado explícitamente.
        let mut tree = WidgetTree::new();
        let mut store = SemanticStore::new();
        let huerfanas = r4_un_ciclo(&mut tree, &mut store);
        assert_eq!(huerfanas, 1, "prolongada R4: una huérfana por ciclo");
        let podadas = store.retain_live(&tree);
        assert_eq!(podadas, 1, "prolongada R4: retain_live poda la huérfana");
        final_m.r4_huerfanas_podadas += podadas;

        // R5: binding liberado por el árbol al remove, sin App.
        let signal = Signal::new(String::from("prolongada"));
        let mut tree = WidgetTree::new();
        let r5 = r5_un_ciclo(&signal, &mut tree);
        assert_eq!(
            r5.ciclos_retenidos_tras_remove, 0,
            "prolongada R5: el binding se libera al remove"
        );
        final_m.r5_ciclos_retenidos += r5.ciclos_retenidos_tras_remove;

        final_m.ciclos += 3;
        std::thread::sleep(Duration::from_millis(1));
    }

    imprime_metric(
        "prolongada_lifecycle_2d_state",
        final_m.ciclos,
        inicio.elapsed(),
        &inicial,
        &final_m,
    );
}
