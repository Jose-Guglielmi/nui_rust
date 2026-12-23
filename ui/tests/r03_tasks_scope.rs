//! Sonda R03.3 (capa ui) — HISTÓRICA: caracteriza el camino LEGADO
//! (`Resource::load_with` con hilo detached), NO una tarea registrada con
//! `Scope::own_task`.
//!
//! Bajo I-43 (§9 del contrato R03-B), un `Scope` que registra una tarea con
//! `own_task` marca su latch y la cancela al desmontar, de modo que ninguna
//! publicación posterior se aplica. Esta sonda NO registra la tarea: usa
//! `load_with`, que no produce `TaskHandle` ni participa del latch. Por eso la
//! publicación tardía que observa aquí sigue siendo válida y **no contradice
//! I-43**; el comportamiento con tareas registradas lo cubre
//! `r03_b_scope::b48_scope_dismount_cancels_tasks`.
//!
//! `#[ignore]` para no alterar la suite por defecto. Coordinación con canales
//! `mpsc`; ningún `sleep` decide el orden.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::{Computed, Resource, ResourceState, StateRuntime, bind_text, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::scope::Scope;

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

fn paint_text(tree: &WidgetTree, id: WidgetId) -> Option<String> {
    match tree.paint(id) {
        Paint::Text { content, .. } => Some(content.clone()),
        _ => None,
    }
}

/// Sonda HISTÓRICA UI — camino legado (`load_with`, sin `TaskHandle`):
/// * dismount con trabajo pendiente;
/// * el callback suscrito vía `own_subscription` NO corre;
/// * el nodo owned se remueve (su binding muere con él);
/// * un nodo externo con su propio binding sí recibe el resultado tras el
///   drain, aunque el scope esté `disposed`;
/// * `Scope::disposed()` queda en `true`.
///
/// No registra la tarea con `own_task`, así que no ejerce I-43: la publicación
/// tardía del hilo legado no contradice el contrato de tareas con scope.
#[test]
#[ignore = "sonda R03: ejecutar con --ignored"]
fn r03_scope_resource_pending_dismount() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);

    let mut scope = Scope::new();
    scope.bind(&tree).expect("scope vinculado al árbol");

    let owned = tree.create_widget(Some(root), Style::default(), Paint::None);
    let owned = scope.own_in(&tree, owned).expect("nodo owned del scope");
    // Nodo externo (NO owned): sobrevive al dismount; su binding es propiedad
    // del árbol, no del scope.
    let survivor = tree.create_widget(Some(root), Style::default(), Paint::None);

    let resource = Resource::<&'static str, String>::new();
    let resource_for_label = resource.clone();
    let label = Computed::new(move || match resource_for_label.snapshot() {
        ResourceState::Idle => String::from("idle"),
        ResourceState::Loading => String::from("loading"),
        ResourceState::Ready(value) => format!("ready:{value}"),
        ResourceState::Failed(error) => format!("failed:{error}"),
    });

    let _binding_owned = bind_text(&mut tree, owned, label.signal());
    let _binding_survivor = bind_text(&mut tree, survivor, label.signal());
    assert_eq!(paint_text(&tree, survivor).as_deref(), Some("idle"));

    let callback_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&callback_hits);
    let subscription = resource.state().subscribe(move |_state| {
        hits.fetch_add(1, Ordering::SeqCst);
    });
    scope.own_subscription(subscription);

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    assert!(resource.load_with(move || {
        let _ = started_tx.send(());
        let _ = release_rx.recv();
        Ok("A")
    }));
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("el worker llega a task");
    assert!(resource.is_loading());

    // Dismount con trabajo pendiente: cancela el interés del scope y remueve
    // el nodo owned (su binding se cancela con el nodo).
    scope.dismount(&mut tree);
    assert!(scope.disposed(), "el scope queda disposed");
    assert!(!tree.contains(owned), "el nodo owned se remueve");
    assert!(tree.contains(survivor), "el nodo externo sobrevive");
    assert_eq!(
        callback_hits.load(Ordering::SeqCst),
        0,
        "el callback no corre durante el dismount"
    );

    // El worker sigue: se libera y publica aunque ya no haya interés de scope.
    let _ = release_tx.send(());
    assert!(
        wait_until(|| !resource.is_loading(), Duration::from_secs(5)),
        "el worker publica tras el dismount"
    );

    let runtime = StateRuntime::new();
    for _ in 0..16 {
        if !drain_ui(&runtime, &mut tree) {
            break;
        }
    }

    assert_eq!(
        callback_hits.load(Ordering::SeqCst),
        0,
        "la Subscription del scope ya estaba cancelada"
    );
    assert!(!tree.contains(owned), "el nodo owned no reaparece");
    assert_eq!(
        paint_text(&tree, survivor).as_deref(),
        Some("ready:A"),
        "el binding del nodo externo sigue vivo y aplica el resultado"
    );

    println!(
        "R03-SONDA U1 scope_disposed=true owned_removido=true callback_hits=0 \
         arbol_nodo_owned=removido arbol_nodo_externo=ready:A"
    );
}
