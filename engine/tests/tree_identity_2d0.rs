//! 2D.0 I6 — Identidad de árbol en la API cruda del engine.
//!
//! Cubre los límites y garantías de §5.8/§6:
//!
//! * dos árboles nuevos pueden producir las mismas claves de `WidgetId`, y
//!   `contains` NO detecta el id ajeno (límite documentado §5.8);
//! * cada `WidgetTree` tiene un `TreeId` distinto;
//! * reutilizar un slot en el mismo árbol invalida la generación anterior;
//! * `ListenerId` usa una clave global: el id de A no remueve el listener de B.

use engine::taffy::Style;
use engine::{Paint, WidgetId, WidgetTree};

/// Crea una raíz y un hijo, devolviendo `(raíz, hijo)`.
fn root_and_child(tree: &mut WidgetTree) -> (WidgetId, WidgetId) {
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let child = tree.create_widget(Some(root), Style::default(), Paint::None);
    (root, child)
}

/// Límite documentado §5.8: `WidgetId` es local al árbol y `contains` solo
/// comprueba que ESTE árbol tiene un slot vivo con esa clave. Un id crudo de
/// A con el mismo slot/versión es aceptado por B; la API cruda NO detecta.
#[test]
fn tree_identity_2d0_engine_raw_id_from_a_is_accepted_by_b_contains() {
    let mut a = WidgetTree::new();
    let id_a = a.create_widget(None, Style::default(), Paint::None);

    let mut b = WidgetTree::new();
    let id_b = b.create_widget(None, Style::default(), Paint::None);

    assert_eq!(id_a, id_b, "los ids crudos colisionan en el mismo orden");
    assert!(b.contains(id_a), "límite documentado §5.8: sin detección");
    assert!(a.contains(id_b), "el límite es simétrico");
}

/// Dos árboles nuevos siempre reciben `TreeId` distintos (§5.1).
#[test]
fn tree_identity_2d0_engine_new_trees_have_distinct_tree_ids() {
    let a = WidgetTree::new();
    let b = WidgetTree::new();
    let c = WidgetTree::try_new().expect("el asignador global no está agotado");

    assert_ne!(a.id(), b.id());
    assert_ne!(a.id(), c.id());
    assert_ne!(b.id(), c.id());
}

/// El `slotmap` reutiliza el índice de un nodo removido, pero la versión sube:
/// el `WidgetId` anterior deja de estar vivo en el mismo árbol.
#[test]
fn tree_identity_2d0_engine_reused_slot_invalidates_previous_generation() {
    let mut tree = WidgetTree::new();
    let (root, old) = root_and_child(&mut tree);
    assert!(tree.contains(old));

    tree.remove(old);
    let new = tree.create_widget(Some(root), Style::default(), Paint::None);

    assert_ne!(old, new, "la generación anterior no puede repetirse");
    assert!(!tree.contains(old), "el id viejo queda invalidado");
    assert!(tree.contains(new), "el slot reutilizado tiene id vivo");
}

/// `ListenerId` lleva una clave global: el listener de A no colisiona con el
/// de B aunque sus nodos compartan `WidgetId`, y no puede removerlo desde B.
#[test]
fn tree_identity_2d0_engine_listener_id_from_a_does_not_remove_b_listener() {
    let mut a = WidgetTree::new();
    let root_a = a.create_widget(None, Style::default(), Paint::None);

    let mut b = WidgetTree::new();
    let root_b = b.create_widget(None, Style::default(), Paint::None);
    assert_eq!(root_a, root_b, "los nodos comparten clave");

    let listener_a = a.add_click_listener(root_a, Box::new(|_: &mut WidgetTree, _: WidgetId| {}));
    let listener_b = b.add_click_listener(root_b, Box::new(|_: &mut WidgetTree, _: WidgetId| {}));

    assert_ne!(listener_a, listener_b, "la clave de listener es global");
    assert!(a.has_listener(listener_a));
    assert!(b.has_listener(listener_b));

    assert!(
        !b.remove_listener(listener_a),
        "el listener de A no existe en B"
    );
    assert!(b.has_listener(listener_b), "el listener de B sigue vivo");
    assert!(!b.has_listener(listener_a));
    assert!(a.has_listener(listener_a), "A conserva el suyo");

    assert!(a.remove_listener(listener_a));
    assert!(!a.has_listener(listener_a));
}
