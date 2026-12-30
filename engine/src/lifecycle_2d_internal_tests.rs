//! Tests internos de la fase 2D (U0/U4).
//!
//! Cada test construye un [`ReactiveHub`] propio y lo usa con
//! [`StateRuntime::with_hub`], de modo que la cola de bindings del árbol queda
//! aislada entre tests paralelos. No se usa el hub global (`default_hub`).
//!
//! Tras U4 los bindings y su cola de jobs son propiedad del ÁRBOL: borrar un
//! nodo los cancela, y destruir el árbol cancela todos y libera sus jobs.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use crate::state::binding::{
    BindingHandle, apply_bindings, bind_text, drain_ui, run_job, take_tree_batch,
};
use crate::state::runtime::{ReactiveHub, StateRuntime};
use crate::state::signal::Signal;
use crate::taffy::Style;
use crate::tree::{Paint, WidgetId, WidgetTree};
use crate::{WakeHandler, WakeSignal};

/// Hub aislado para un test (constructor canónico `ReactiveHub::new()`).
fn nuevo_hub() -> Arc<ReactiveHub> {
    Arc::new(ReactiveHub::new())
}

fn crear_raiz(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn crear_hijo(tree: &mut WidgetTree, parent: WidgetId) -> WidgetId {
    tree.create_widget(Some(parent), Style::default(), Paint::None)
}

fn handler_contador(hits: Arc<AtomicUsize>) -> WakeHandler {
    Box::new(
        move |_tree: &mut WidgetTree, _id: WidgetId, _signal: WakeSignal| {
            hits.fetch_add(1, Ordering::SeqCst);
        },
    )
}

fn texto(tree: &WidgetTree, id: WidgetId) -> String {
    match tree.paint(id) {
        Paint::Text { content, .. } => content.clone(),
        _ => panic!("se esperaba Paint::Text en el widget"),
    }
}

// ---------------------------------------------------------------------------
// W — wakes
// ---------------------------------------------------------------------------

#[test]
fn w1_wake_vencido_se_entrega_una_vez() {
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let hits = Arc::new(AtomicUsize::new(0));
    tree.set_on_wake(nodo, Some(handler_contador(Arc::clone(&hits))));

    let ahora = tree.now();
    tree.schedule_wake(nodo, ahora).ok().unwrap();
    assert_eq!(tree.pending_wakes(), 1);

    let entregados = tree.deliver_due_wakes(ahora);
    assert_eq!(entregados, 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(tree.pending_wakes(), 0);
    println!(
        "METRIC escenario=w1 inicial=0 final={}",
        hits.load(Ordering::SeqCst)
    );
}

#[test]
fn w2_wake_tras_remove_no_se_entrega() {
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let hits = Arc::new(AtomicUsize::new(0));
    tree.set_on_wake(nodo, Some(handler_contador(Arc::clone(&hits))));

    let ahora = tree.now();
    tree.schedule_wake(nodo, ahora).ok().unwrap();
    tree.remove(nodo);

    assert_eq!(
        tree.pending_wakes(),
        0,
        "remove debe purgar los wakes del subárbol"
    );
    assert_eq!(tree.deliver_due_wakes(ahora), 0);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    println!(
        "METRIC escenario=w2 inicial=1 final={}",
        tree.pending_wakes()
    );
}

#[test]
fn w3_wake_en_detach_no_se_entrega_ni_se_restaura_al_reattach() {
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let hits = Arc::new(AtomicUsize::new(0));
    tree.set_on_wake(nodo, Some(handler_contador(Arc::clone(&hits))));

    let ahora = tree.now();
    tree.schedule_wake(nodo, ahora).ok().unwrap();

    // Detach: el padre omite al nodo.
    tree.set_children(root, &[]);
    assert_eq!(tree.deliver_due_wakes(ahora), 0, "detached no recibe wake");
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // Reattach: el wake descartado NO se restaura.
    tree.set_children(root, &[nodo]);
    assert_eq!(
        tree.deliver_due_wakes(ahora),
        0,
        "no se restaura al reattach"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // Reprogramado tras reattach: sí se entrega.
    let ahora2 = tree.now();
    tree.schedule_wake(nodo, ahora2).ok().unwrap();
    assert_eq!(tree.deliver_due_wakes(ahora2), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    println!(
        "METRIC escenario=w3 inicial=0 final={}",
        hits.load(Ordering::SeqCst)
    );
}

#[test]
fn w4_100_ciclos_dueno_muerto_vs_dueno_vivo() {
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let muertos = Arc::new(AtomicUsize::new(0));
    let vivos = Arc::new(AtomicUsize::new(0));

    for ciclo in 0..100usize {
        let muerto = crear_hijo(&mut tree, root);
        let vivo = crear_hijo(&mut tree, root);
        tree.set_on_wake(muerto, Some(handler_contador(Arc::clone(&muertos))));
        tree.set_on_wake(vivo, Some(handler_contador(Arc::clone(&vivos))));

        let ahora = tree.now();
        tree.schedule_wake(muerto, ahora).ok().unwrap();
        tree.schedule_wake(vivo, ahora).ok().unwrap();

        // El dueño muere antes de vencer.
        tree.remove(muerto);

        assert_eq!(tree.deliver_due_wakes(ahora), 1, "ciclo {ciclo}");
        assert_eq!(muertos.load(Ordering::SeqCst), 0, "ciclo {ciclo}");
        assert_eq!(vivos.load(Ordering::SeqCst), ciclo + 1, "ciclo {ciclo}");
        assert_eq!(tree.pending_wakes(), 0, "ciclo {ciclo}");
    }

    println!(
        "METRIC escenario=w4 inicial=0 final_muertos={} final_vivos={}",
        muertos.load(Ordering::SeqCst),
        vivos.load(Ordering::SeqCst)
    );
}

// ---------------------------------------------------------------------------
// B — bindings
// ---------------------------------------------------------------------------

/// En Windows, crear 200 hilos puede tomar más de 10 s bajo carga. El
/// watchdog conserva el plazo de 10 s sin progreso entre ciclos completos.
/// En otros hosts sigue cubriendo la duración total del escenario.
fn con_watchdog(nombre: &str, escenario: impl FnOnce(&dyn Fn()) + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    let hilo = std::thread::spawn(move || {
        escenario(&|| {
            if cfg!(windows) {
                let _ = tx.send(());
            }
        });
        // Mantener el canal abierto hasta que termine el escenario.
        drop(tx);
    });
    loop {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(()) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("posible deadlock en {nombre}"),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    hilo.join().expect("el escenario no debe entrar en pánico");
}

/// Hilo cancelador: espera la barrera y cancela el handle, informando el
/// resultado de `cancel()` por canal.
fn cancelar_en_hilo(
    handle: BindingHandle,
    barrera: Arc<Barrier>,
    tx: mpsc::Sender<bool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        barrera.wait();
        let cancelado = handle.cancel();
        let _ = tx.send(cancelado);
    })
}

#[test]
fn regresion_b1_i_borrar_y_soltar_a_no_cancela_b() {
    let hub = nuevo_hub();
    let mut tree_a = WidgetTree::new();
    let mut tree_b = WidgetTree::new();

    let id_a = crear_raiz(&mut tree_a);
    let id_b = crear_raiz(&mut tree_b);
    assert_eq!(id_a, id_b, "mismo slot+versión en árboles distintos");

    let signal_a = Signal::new_in(String::from("A"), Arc::clone(&hub));
    let signal_b = Signal::new_in(String::from("B"), Arc::clone(&hub));
    let ha = bind_text(&mut tree_a, id_a, &signal_a);
    let _hb = bind_text(&mut tree_b, id_b, &signal_b);
    assert_eq!(signal_b.subscriber_count(), 1);

    // Borrar el nodo de A y soltar su handle: solo muere el binding de A.
    tree_a.remove(id_a);
    drop(ha);

    assert_eq!(
        signal_a.subscriber_count(),
        0,
        "el remove de A cancela su binding"
    );
    assert_eq!(
        signal_b.subscriber_count(),
        1,
        "el binding del árbol B sobrevive"
    );
    assert_eq!(tree_a.binding_count(), 0);
    assert_eq!(tree_b.binding_count(), 1);
    println!(
        "METRIC escenario=b1_i inicial=1 final={}",
        signal_b.subscriber_count()
    );
}

#[test]
fn regresion_b1_ii_drenar_b_no_aplica_ni_consume_el_job_de_a() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree_a = WidgetTree::new();
    let mut tree_b = WidgetTree::new();

    let id_a = crear_raiz(&mut tree_a);
    let id_b = crear_raiz(&mut tree_b);
    assert_eq!(id_a, id_b);

    let signal_a = Signal::new_in(String::from("A0"), Arc::clone(&hub));
    let signal_b = Signal::new_in(String::from("B0"), Arc::clone(&hub));
    let _ha = bind_text(&mut tree_a, id_a, &signal_a);
    let _hb = bind_text(&mut tree_b, id_b, &signal_b);
    assert_eq!(texto(&tree_b, id_b), "B0");

    signal_a.set(String::from("A1"));
    // El callback de A encola en la cola de SU árbol: drenar B ni lo aplica
    // al nodo homónimo de B ni lo consume.
    drain_ui(&runtime, &mut tree_b);
    assert_eq!(texto(&tree_b, id_b), "B0", "el job de A no toca el árbol B");
    assert_eq!(
        tree_a.bindings_mut().queued_len(),
        1,
        "el job de A sigue pendiente en su propia cola"
    );

    // Drenar A sí lo aplica.
    assert!(drain_ui(&runtime, &mut tree_a));
    assert_eq!(texto(&tree_a, id_a), "A1");
    println!(
        "METRIC escenario=b1_ii inicial=B0 final={}",
        texto(&tree_b, id_b)
    );
}

#[test]
fn regresion_b1_iii_drop_de_a_libera_su_cola() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree_a = WidgetTree::new();

    let id_a = crear_raiz(&mut tree_a);
    let signal_a = Signal::new_in(String::from("A0"), Arc::clone(&hub));
    let _ha = bind_text(&mut tree_a, id_a, &signal_a);
    let cola_debil = tree_a.bindings_mut().queue_weak();

    signal_a.set(String::from("A1"));
    assert!(
        runtime.drain(),
        "la notificación se entrega y encola el job"
    );
    assert_eq!(tree_a.bindings_mut().queued_len(), 1);

    // El Drop del árbol cancela sus bindings y libera su cola de jobs.
    drop(tree_a);
    assert_eq!(
        signal_a.subscriber_count(),
        0,
        "el Drop del árbol cancela el binding"
    );
    assert!(
        cola_debil.upgrade().is_none(),
        "la cola del árbol se liberó en su destrucción"
    );

    let mut tree_c = WidgetTree::new();
    let id_c = crear_raiz(&mut tree_c);
    assert_eq!(id_c, id_a, "slot+versión reutilizados por el árbol nuevo");
    drain_ui(&runtime, &mut tree_c);
    assert!(
        matches!(tree_c.paint(id_c), Paint::None),
        "el job pendiente de A no escribe en el árbol nuevo"
    );
    println!("METRIC escenario=b1_iii inicial=A0 final=discarded");
}

#[test]
fn b1_iv_intercaladas_ultimo_valor_por_binding() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo_a = crear_hijo(&mut tree, root);
    let nodo_b = crear_hijo(&mut tree, root);

    let a = Signal::new_in(0_i32, Arc::clone(&hub));
    let b = Signal::new_in(0_i32, Arc::clone(&hub));
    let _ha = bind_text(&mut tree, nodo_a, &a);
    let _hb = bind_text(&mut tree, nodo_b, &b);

    a.set(1);
    b.set(1);
    a.set(2);
    b.set(2);
    a.set(3);
    assert!(runtime.drain(), "ambas señales encolan su job");
    assert_eq!(
        tree.bindings_mut().queued_len(),
        2,
        "UN job por binding (coalescencia por token)"
    );

    // El lote del árbol sale en orden de primera aparición (A, B). Ejecutar
    // solo el job de B aplica su último valor (2), no el de A.
    let mut lote = take_tree_batch(&mut tree).into_iter();
    let job_a = lote.next().expect("job A");
    let job_b = lote.next().expect("job B");
    assert!(lote.next().is_none(), "un job por binding");

    run_job(job_b, &mut tree);
    assert_eq!(texto(&tree, nodo_b), "2");
    assert_eq!(texto(&tree, nodo_a), "0", "A aún no se aplicó");

    // El job de A conservó su último valor (3).
    run_job(job_a, &mut tree);
    assert_eq!(texto(&tree, nodo_a), "3");
    println!(
        "METRIC escenario=b1_iv inicial=0 final_b={} final_a={}",
        texto(&tree, nodo_b),
        texto(&tree, nodo_a)
    );
}

#[test]
fn b1_xiv_intercaladas_entre_dos_arboles() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree_a = WidgetTree::new();
    let mut tree_b = WidgetTree::new();

    let nodo_a = crear_raiz(&mut tree_a);
    let nodo_b = crear_raiz(&mut tree_b);

    let a = Signal::new_in(0_i32, Arc::clone(&hub));
    let b = Signal::new_in(0_i32, Arc::clone(&hub));
    let _ha = bind_text(&mut tree_a, nodo_a, &a);
    let _hb = bind_text(&mut tree_b, nodo_b, &b);

    a.set(1);
    b.set(1);
    a.set(2);
    b.set(2);
    a.set(3);
    assert!(runtime.drain(), "ambas señales encolan su job");

    assert_eq!(tree_a.bindings_mut().queued_len(), 1);
    assert_eq!(tree_b.bindings_mut().queued_len(), 1);

    // Aplicar B solo toca su árbol y consumir su job.
    assert!(apply_bindings(&runtime, &mut tree_b));
    assert_eq!(texto(&tree_b, nodo_b), "2");
    assert_eq!(texto(&tree_a, nodo_a), "0");
    assert_eq!(tree_a.bindings_mut().queued_len(), 1);

    // A conserva su último valor (3) y no queda nada tras aplicarlo.
    assert!(apply_bindings(&runtime, &mut tree_a));
    assert_eq!(texto(&tree_a, nodo_a), "3");
    assert!(
        !apply_bindings(&runtime, &mut tree_a),
        "segundo apply sin jobs"
    );

    println!(
        "METRIC escenario=b1_xiv inicial_b=0 final_b={} inicial_a=0 final_a={}",
        texto(&tree_b, nodo_b),
        texto(&tree_a, nodo_a)
    );
}

#[test]
fn b1_v_orden_primera_aparicion() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);

    let x = Signal::new_in(String::from("x0"), Arc::clone(&hub));
    let y = Signal::new_in(String::from("y0"), Arc::clone(&hub));
    let _hx = bind_text(&mut tree, nodo, &x);
    let _hy = bind_text(&mut tree, nodo, &y);

    // X, Y, X: la cola conserva el orden de primera aparición y el último
    // valor de X.
    x.set(String::from("x1"));
    y.set(String::from("y1"));
    x.set(String::from("x2"));
    assert!(runtime.drain());

    let lote = take_tree_batch(&mut tree);
    assert_eq!(lote.len(), 2, "dos bindings, dos jobs");
    // Primer job (X): su último valor. Segundo (Y): el suyo, que gana al
    // reemplazar el paint completo del mismo widget.
    let mut iter = lote.into_iter();
    run_job(iter.next().expect("job X"), &mut tree);
    assert_eq!(
        texto(&tree, nodo),
        "x2",
        "primer job = X con su último valor"
    );
    run_job(iter.next().expect("job Y"), &mut tree);
    assert_eq!(texto(&tree, nodo), "y1", "segundo job = Y (orden X, Y)");
    println!(
        "METRIC escenario=b1_v inicial=y0 final={}",
        texto(&tree, nodo)
    );
}

#[test]
fn b1_vi_apply_de_otro_arbol_no_toca_la_cola_ajena() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree_a = WidgetTree::new();
    let mut tree_b = WidgetTree::new();

    let id_a = crear_raiz(&mut tree_a);
    let _id_b = crear_raiz(&mut tree_b);
    let signal_a = Signal::new_in(String::from("A0"), Arc::clone(&hub));
    let _ha = bind_text(&mut tree_a, id_a, &signal_a);

    signal_a.set(String::from("A1"));
    assert!(runtime.drain());

    assert!(
        !apply_bindings(&runtime, &mut tree_b),
        "sin jobs propios no hay trabajo"
    );
    assert_eq!(
        tree_a.bindings_mut().queued_len(),
        1,
        "la cola ajena no se modifica"
    );
    assert_eq!(texto(&tree_a, id_a), "A0", "el job de A sigue sin aplicar");
    println!("METRIC escenario=b1_vi queued_a=1");
}

#[test]
fn b1_vii_cancelacion_con_job_en_cola() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
    let handle = bind_text(&mut tree, nodo, &signal);

    signal.set(String::from("v1"));
    assert!(runtime.drain());
    assert_eq!(tree.bindings_mut().queued_len(), 1);

    assert!(handle.cancel(), "la primera cancelación retira el binding");
    assert!(
        !apply_bindings(&runtime, &mut tree),
        "no hay job que aplicar"
    );
    assert_eq!(texto(&tree, nodo), "v0", "el job cancelado no se aplica");
    assert!(!handle.cancel(), "cancel es idempotente");
    println!("METRIC escenario=b1_vii cancel=true luego=false");
}

#[test]
fn b1_viii_cancelacion_con_lote_extraido() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
    let handle = bind_text(&mut tree, nodo, &signal);

    signal.set(String::from("v1"));
    assert!(runtime.drain());
    let lote = take_tree_batch(&mut tree);
    assert_eq!(lote.len(), 1);

    assert!(handle.cancel(), "transición Active → Cancelled");
    for job in lote {
        run_job(job, &mut tree);
    }
    assert_eq!(
        texto(&tree, nodo),
        "v0",
        "un lote ya extraído tampoco se aplica tras cancelar"
    );
    println!("METRIC escenario=b1_viii cancel=true aplicado=0");
}

#[test]
fn b1_ix_concurrencia_cancel_vs_apply() {
    con_watchdog("b1_ix_concurrencia_cancel_vs_apply", |avanzar| {
        let hub = nuevo_hub();
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));

        for ciclo in 0..100usize {
            // Variante 1: cancel compite con set+drain+apply.
            let mut tree = WidgetTree::new();
            let root = crear_raiz(&mut tree);
            let nodo = crear_hijo(&mut tree, root);
            let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
            let handle = bind_text(&mut tree, nodo, &signal);

            let barrera = Arc::new(Barrier::new(2));
            let (tx, rx) = mpsc::channel();
            let cancelador = cancelar_en_hilo(handle, Arc::clone(&barrera), tx);
            barrera.wait();

            signal.set(format!("v{}", ciclo + 1));
            let _ = drain_ui(&runtime, &mut tree);
            let cancelado = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("el cancelador respondió");
            cancelador.join().expect("sin panic en el cancelador");

            let tras = texto(&tree, nodo);
            if cancelado {
                assert_eq!(
                    signal.subscriber_count(),
                    0,
                    "cancel verdadero deja el binding muerto"
                );
            }
            // Ningún set_paint posterior: un set tardío no cambia el paint.
            signal.set(String::from("tardio"));
            let _ = drain_ui(&runtime, &mut tree);
            assert_eq!(texto(&tree, nodo), tras, "sin apply tras la cancelación");

            // Variante 2: lote YA EXTRAÍDO; la barrera garantiza que `cancel`
            // terminó antes de `run_job` (linealización determinista).
            let mut tree = WidgetTree::new();
            let root = crear_raiz(&mut tree);
            let nodo = crear_hijo(&mut tree, root);
            let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
            let handle = bind_text(&mut tree, nodo, &signal);

            signal.set(String::from("v1"));
            assert!(runtime.drain());
            let lote = take_tree_batch(&mut tree);
            assert_eq!(lote.len(), 1);

            let barrera = Arc::new(Barrier::new(2));
            let (tx, rx) = mpsc::channel();
            let cancelador = cancelar_en_hilo(handle, Arc::clone(&barrera), tx);
            barrera.wait();
            let cancelado = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("el cancelador respondió");
            cancelador.join().expect("sin panic en el cancelador");
            assert!(cancelado, "el binding seguía activo al cancelar");
            for job in lote {
                run_job(job, &mut tree);
            }
            assert_eq!(
                texto(&tree, nodo),
                "v0",
                "cancel antes de run_job ⇒ no se aplica (ciclo {ciclo})"
            );
            avanzar();
        }
        println!("METRIC escenario=b1_ix ciclos=100 cancel_before_apply=true");
    });
}

#[test]
fn b1_x_borrar_nodo_con_job_pendiente() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
    let handle = bind_text(&mut tree, nodo, &signal);

    signal.set(String::from("v1"));
    assert!(runtime.drain());
    assert_eq!(tree.bindings_mut().queued_len(), 1);

    tree.remove(nodo);
    assert_eq!(
        tree.bindings_mut().queued_len(),
        0,
        "remove retira el job pendiente de la cola"
    );
    assert!(!apply_bindings(&runtime, &mut tree), "nada que aplicar");
    assert!(!handle.cancel(), "el nodo borrado ya canceló el binding");
    println!("METRIC escenario=b1_x queued=0 cancel=false");
}

#[test]
fn b1_xi_handle_sobrevive_al_drop_del_arbol() {
    let hub = nuevo_hub();
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
    let handle = bind_text(&mut tree, nodo, &signal);
    let cola_debil = tree.bindings_mut().queue_weak();

    drop(tree);
    assert!(
        cola_debil.upgrade().is_none(),
        "el handle no mantiene vivo el árbol ni su cola"
    );
    assert!(!handle.cancel(), "árbol destruido: cancel es no-op");
    assert_eq!(signal.subscriber_count(), 0);
    println!("METRIC escenario=b1_xi cancel=false");
}

#[test]
fn b1_xii_ciclos_liberan_shared_y_suscriptor() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));

    // (a) cancel + drop(handle): el estado compartido se libera tras la
    // compactación del registro y no quedan suscriptores.
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
    let handle = bind_text(&mut tree, nodo, &signal);
    let shared_debil = handle.shared_weak();
    assert!(handle.cancel());
    // `cancel` difiere la compactación al siguiente apply del árbol.
    assert!(!apply_bindings(&runtime, &mut tree));
    drop(handle);
    assert_eq!(signal.subscriber_count(), 0);
    assert!(
        shared_debil.upgrade().is_none(),
        "BindingShared liberado tras cancelar y compactar"
    );

    // (b) tree.remove: el registro suelta el Arc de inmediato.
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
    let handle = bind_text(&mut tree, nodo, &signal);
    let shared_debil = handle.shared_weak();
    tree.remove(nodo);
    assert_eq!(signal.subscriber_count(), 0);
    drop(handle);
    assert!(
        shared_debil.upgrade().is_none(),
        "remove libera el BindingShared"
    );

    // (c) drop(tree): el Drop del registro cancela y suelta todo.
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
    let handle = bind_text(&mut tree, nodo, &signal);
    let shared_debil = handle.shared_weak();
    drop(tree);
    assert_eq!(signal.subscriber_count(), 0);
    drop(handle);
    assert!(
        shared_debil.upgrade().is_none(),
        "drop(tree) libera el BindingShared"
    );
    println!("METRIC escenario=b1_xii shared=liberado subscribers=0");
}

#[test]
fn b1_xiii_registro_acotado() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    let signal = Signal::new_in(0_i32, Arc::clone(&hub));

    // Con apply en cada ciclo: el registro vuelve a cero.
    for ciclo in 0..100 {
        let handle = bind_text(&mut tree, nodo, &signal);
        assert!(handle.cancel(), "ciclo {ciclo}");
        assert!(!apply_bindings(&runtime, &mut tree));
    }
    let con_apply = (
        tree.binding_count(),
        tree.bindings_mut().cancelled_retained(),
        tree.bindings_mut().pending_compaction_len(),
    );
    assert_eq!(con_apply, (0, 0, 0), "registro acotado con drenajes");

    // Sin apply entre ciclos: las cancelaciones quedan retenidas de forma
    // acotada hasta el próximo drenaje.
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);
    for ciclo in 0..100 {
        let handle = bind_text(&mut tree, nodo, &signal);
        assert!(handle.cancel(), "ciclo sin apply {ciclo}");
    }
    let retenidas = tree.bindings_mut().cancelled_retained();
    let pendientes = tree.bindings_mut().pending_compaction_len();
    assert!(retenidas <= 100, "retenidas={retenidas}");
    assert!(pendientes <= 100, "pendientes={pendientes}");

    assert!(!apply_bindings(&runtime, &mut tree));
    let tras_apply = (
        tree.binding_count(),
        tree.bindings_mut().cancelled_retained(),
        tree.bindings_mut().pending_compaction_len(),
    );
    assert_eq!(tras_apply, (0, 0, 0), "un drenaje compacta todo");
    println!(
        "METRIC escenario=b1_xiii con_apply={con_apply:?} retenidas={retenidas} pendientes={pendientes} tras_apply={tras_apply:?}"
    );
}

#[test]
fn regresion_b2_detach_conserva_y_aplica() {
    let hub = nuevo_hub();
    let runtime = StateRuntime::with_hub(Arc::clone(&hub));
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);

    let signal = Signal::new_in(String::from("v0"), Arc::clone(&hub));
    let _handle = bind_text(&mut tree, nodo, &signal);
    assert_eq!(texto(&tree, nodo), "v0");
    assert_eq!(signal.subscriber_count(), 1);

    tree.set_children(root, &[]);
    signal.set(String::from("v1"));
    drain_ui(&runtime, &mut tree);

    // El binding se conserva aunque el nodo esté detached.
    assert_eq!(texto(&tree, nodo), "v1");
    assert_eq!(signal.subscriber_count(), 1);

    tree.set_children(root, &[nodo]);
    assert_eq!(texto(&tree, nodo), "v1", "valor visible tras reattach");

    signal.set(String::from("v2"));
    drain_ui(&runtime, &mut tree);
    assert_eq!(texto(&tree, nodo), "v2");
    assert_eq!(signal.subscriber_count(), 1);
    println!(
        "METRIC escenario=b2 inicial=v0 final={} subscribers={}",
        texto(&tree, nodo),
        signal.subscriber_count()
    );
}

#[test]
fn regresion_b3_drop_del_arbol_cancela_bindings() {
    let hub = nuevo_hub();
    let mut tree = WidgetTree::new();
    let root = crear_raiz(&mut tree);
    let nodo = crear_hijo(&mut tree, root);

    let signal = Signal::new_in(String::from("vivo"), Arc::clone(&hub));
    let _handle = bind_text(&mut tree, nodo, &signal);
    assert_eq!(signal.subscriber_count(), 1);

    drop(tree);

    // U4: el Drop del registro del árbol cancela todos sus bindings (ya no
    // depende de un hook `on_remove` instalado por App).
    assert_eq!(
        signal.subscriber_count(),
        0,
        "el árbol cancela sus bindings al dropearse"
    );
    println!(
        "METRIC escenario=b3 inicial=1 final={}",
        signal.subscriber_count()
    );
}
