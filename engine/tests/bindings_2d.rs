//! Aceptación pública de bindings (fase 2D, U4): contrato §5 y §11.
//!
//! Sin `App`: el árbol es dueño de sus bindings y los libera al borrar el nodo
//! o al destruirse. No se usa el hub global de forma directa: cada test crea
//! sus propias señales.

use std::time::{Duration, Instant};

use engine::state::binding::{BindingHandle, bind_text};
use engine::state::signal::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetTree};

/// Contenido de texto del widget (falla si el paint es de otra variante).
fn texto(tree: &WidgetTree, id: engine::tree::WidgetId) -> String {
    match tree.paint(id) {
        Paint::Text { content, .. } => content.clone(),
        other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
    }
}

/// 15. Aserción de compilación: el handle es `Send + Sync + Debug` (puede
///     cancelarse desde cualquier hilo).
fn assert_traits<T: Send + Sync + std::fmt::Debug>() {}

#[test]
fn binding_handle_es_send_sync_debug() {
    assert_traits::<BindingHandle>();
}

/// 16. Sin App (R5): `remove` libera la suscripción y `drop(tree)` también.
#[test]
fn regresion_sin_app_se_libera_al_remove_y_al_drop() {
    // (a) remove del nodo.
    let signal = Signal::new(String::from("inicial"));
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let nodo = tree.create_widget(Some(root), Style::default(), Paint::None);
    let _handle = bind_text(&mut tree, nodo, &signal);
    assert_eq!(signal.subscriber_count(), 1);
    assert_eq!(texto(&tree, nodo), "inicial");

    tree.remove(nodo);
    assert_eq!(
        signal.subscriber_count(),
        0,
        "remove cancela el binding sin App"
    );
    assert_eq!(tree.binding_count(), 0);

    // (b) drop del árbol completo.
    let signal = Signal::new(String::from("otro"));
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let nodo = tree.create_widget(Some(root), Style::default(), Paint::None);
    let _handle = bind_text(&mut tree, nodo, &signal);
    assert_eq!(signal.subscriber_count(), 1);

    drop(tree);
    assert_eq!(
        signal.subscriber_count(),
        0,
        "drop(tree) cancela el binding sin App"
    );
}

/// 17. Cien ciclos crear/bind/remove: el registro vuelve a cero cada vez.
#[test]
fn cien_ciclos_bind_remove_sin_crecimiento() {
    let signal = Signal::new(0_i32);
    let mut tree = WidgetTree::new();

    for ciclo in 0..100 {
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let nodo = tree.create_widget(Some(root), Style::default(), Paint::None);

        let _handle = bind_text(&mut tree, nodo, &signal);
        assert_eq!(signal.subscriber_count(), 1, "ciclo {ciclo}");

        tree.remove(nodo);
        tree.remove(root);
        assert_eq!(signal.subscriber_count(), 0, "ciclo {ciclo}");
        assert_eq!(tree.binding_count(), 0, "ciclo {ciclo}");
    }
    assert_eq!(tree.len(), 0, "sin nodos vivos al final");
}

/// 18. Corrida prolongada acotada (U4): sin crecimiento tras muchos ciclos.
#[test]
#[ignore = "prolongada: ejecutar explícitamente con --ignored LIFECYCLE_2D_SECS"]
fn prolongada_bindings_2d() {
    let secs = std::env::var("LIFECYCLE_2D_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30);
    let limite = Duration::from_secs(secs);
    let inicio = Instant::now();

    let signal = Signal::new(String::from("prolongada"));
    let mut tree = WidgetTree::new();
    let mut ciclos = 0usize;

    while inicio.elapsed() < limite {
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let nodo = tree.create_widget(Some(root), Style::default(), Paint::None);
        let _handle = bind_text(&mut tree, nodo, &signal);

        tree.remove(nodo);
        tree.remove(root);
        assert_eq!(signal.subscriber_count(), 0);
        assert_eq!(tree.binding_count(), 0);
        ciclos += 1;
    }

    println!(
        "METRIC escenario=prolongada_bindings_2d ciclos={ciclos} dur_ms={} subscribers={} binding_count={}",
        inicio.elapsed().as_millis(),
        signal.subscriber_count(),
        tree.binding_count()
    );
}
