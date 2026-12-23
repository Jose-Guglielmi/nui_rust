//! Sondas R03-B (capa ui) — caracterización del `Scope` actual frente a
//! registros tardíos tras el desmontaje (b5–b6).
//!
//! Caracteriza el comportamiento VIGENTE: `own_in`/`own_listener_in` fallan
//! con `ScopeBindError::Disposed` después de `dismount`; `own_subscription` y
//! `on_cleanup` se liquidan en el acto (no se retienen) porque el scope ya
//! está `disposed`.
//!
//! `Scope::own_task` existe desde B-U3b: estas sondas no lo ejercen (no hay
//! `TaskHandle`); el registro atómico y la cancelación con `ScopeDismounted`
//! (I-42/I-43) se cubren en `r03_b_scope`. Aquí no se afirma nada contrario a
//! esas invariantes.
//!
//! Son exclusivas de test; no tocan producción. No hay sleeps: todo es
//! síncrono en el hilo del test (el `Scope` no es `Send`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetTree};
use ui::scope::{Scope, ScopeBindError};

/// b5 — tras `dismount`, `own_in` se rechaza sin retener el nodo y
/// `own_subscription` cancela la suscripción en el acto (no la retiene).
#[test]
fn b5_scope_rejects_registration_after_dismount() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);

    let mut scope = Scope::new();
    scope.bind(&tree).expect("scope vinculado al árbol");

    let owned = tree.create_widget(Some(root), Style::default(), Paint::None);
    let owned = scope
        .own_in(&tree, owned)
        .expect("registro válido antes del desmontaje");

    scope.dismount(&mut tree);
    assert!(scope.disposed(), "el scope queda desmontado");
    assert!(!tree.contains(owned), "el nodo owned se removió");

    // Nodo creado fuera del scope después del desmontaje: el registro tardío
    // debe fallar sin apropiarse del nodo ni retenerlo.
    let late = tree.create_widget(Some(root), Style::default(), Paint::None);
    let result = scope.own_in(&tree, late);
    assert_eq!(
        result,
        Err(ScopeBindError::Disposed),
        "own_in sobre un scope desmontado se rechaza"
    );
    assert!(tree.contains(late), "el nodo tardío sigue siendo externo");
    assert_eq!(
        scope.stats().widgets,
        0,
        "el rechazo tardío no dejó nodos retenidos"
    );

    let signal = Signal::new(0_u32);
    let subscription = signal.subscribe(|_| {});
    assert_eq!(signal.subscriber_count(), 1);
    scope.own_subscription(subscription);
    assert_eq!(
        signal.subscriber_count(),
        0,
        "own_subscription tras el desmontaje cancela en el acto"
    );
    assert_eq!(
        scope.stats().subscriptions,
        0,
        "no se retuvo la suscripción"
    );

    println!(
        "R03-B-SONDA b5 own_in=Err(Disposed) nodo_tardio_retenido=false \
         own_subscription=cancelada_en_acto subscriptions_retenidas=0"
    );
}

/// b6 — un cleanup que corre después de marcar `disposed` no puede
/// re-registrar trabajo ni hacerlo escapar: `own_subscription` se cancela en
/// el acto y un `on_cleanup` anidado se ejecuta inmediatamente, sin quedar
/// retenido.
#[test]
fn b6_cleanup_after_dispose_cannot_register() {
    let mut tree = WidgetTree::new();

    let mut scope = Scope::new();
    scope.bind(&tree).expect("scope vinculado al árbol");

    let scope_from_cleanup = scope.clone();
    let signal = Signal::new(7_u32);
    let observed_subscribers = Arc::new(AtomicUsize::new(0));
    let nested_cleanups = Arc::new(AtomicUsize::new(0));

    let observed = Arc::clone(&observed_subscribers);
    let nested = Arc::clone(&nested_cleanups);
    scope.on_cleanup(move || {
        // El cleanup corre con disposed=true y el RefCell liberado. Intenta
        // re-registrar una suscripción: debe cancelarse en el acto.
        let subscription = signal.subscribe(|_| {});
        scope_from_cleanup.own_subscription(subscription);
        observed.store(signal.subscriber_count(), Ordering::SeqCst);

        // Un cleanup anidado tampoco queda retenido: se ejecuta ya.
        scope_from_cleanup.on_cleanup(move || {
            nested.fetch_add(1, Ordering::SeqCst);
        });
    });

    scope.dismount(&mut tree);

    assert!(scope.disposed(), "el scope queda desmontado");
    assert_eq!(
        observed_subscribers.load(Ordering::SeqCst),
        0,
        "la suscripción registrada desde el cleanup se canceló en el acto"
    );
    assert_eq!(
        nested_cleanups.load(Ordering::SeqCst),
        1,
        "el cleanup anidado se ejecutó inmediatamente, no se retuvo"
    );
    let stats = scope.stats();
    assert_eq!(
        stats.subscriptions, 0,
        "no quedaron suscripciones retenidas"
    );
    assert_eq!(stats.cleanups, 0, "no quedaron cleanups pendientes");

    println!(
        "R03-B-SONDA b6 cleanup_posterior=ejecutado own_subscription=cancelada_en_acto \
         cleanup_anidado=inmediato subscriptions_retenidas=0 cleanups_pendientes=0"
    );
}
