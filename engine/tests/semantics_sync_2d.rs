//! U3 (contrato 2D §4/§11): sincronización y asociación del `SemanticStore`.
//!
//! Solo API pública. Los casos que necesitan estado interno (saturación de la
//! época, contador de podas completas) viven en `src/semantics.rs`.

use engine::semantics::{
    ForeignSemanticTree, SemanticInfo, SemanticRole, SemanticStore, SemanticsHandle,
};
use engine::taffy::prelude::Style;
use engine::tree::{Paint, WidgetTree};

fn tree_with_root() -> (WidgetTree, engine::tree::WidgetId) {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    (tree, root)
}

fn info(role: SemanticRole, label: &str) -> SemanticInfo {
    SemanticInfo::new(role, label)
}

#[test]
fn caso_exigido_borrar_sync_insertar_muerto_sync_poda() {
    let (mut tree, root) = tree_with_root();
    let dead = tree.create_widget(Some(root), Style::default(), Paint::None);
    let mut store = SemanticStore::new();
    store.set_semantic(dead, info(SemanticRole::Button, "Dead"));

    tree.remove(dead);
    assert_eq!(store.sync_removals(&tree), Ok(1), "poda el nodo borrado");
    assert!(store.semantic(dead).is_none());

    // Insertar un id ya muerto marca `dirty`; la sync sin borrados lo poda.
    store.set_semantic(dead, info(SemanticRole::Button, "Dead again"));
    assert_eq!(store.sync_removals(&tree), Ok(1));
    assert!(store.semantic(dead).is_none());
    assert!(store.is_empty());
}

#[test]
fn primera_sincronizacion_poda_muertos_y_conserva_vivos() {
    let (mut tree, root) = tree_with_root();
    let live = tree.create_widget(Some(root), Style::default(), Paint::None);
    let dead = tree.create_widget(Some(root), Style::default(), Paint::None);
    let (mut other_tree, other_root) = tree_with_root();
    // El tercer hijo ocupa el slot 3, inexistente en `tree`: así `foreign` no
    // coincide numéricamente con ningún id vivo y la sync lo poda.
    let _foreign_slot1 = other_tree.create_widget(Some(other_root), Style::default(), Paint::None);
    let _foreign_slot2 = other_tree.create_widget(Some(other_root), Style::default(), Paint::None);
    let foreign = other_tree.create_widget(Some(other_root), Style::default(), Paint::None);

    let mut store = SemanticStore::new();
    store.set_semantic(root, info(SemanticRole::Container, "Root"));
    store.set_semantic(live, info(SemanticRole::Text, "Live"));
    store.set_semantic(dead, info(SemanticRole::Text, "Dead"));
    store.set_semantic(foreign, info(SemanticRole::Text, "Foreign"));

    tree.remove(dead);
    // Primera sync: asocia a `tree` y poda todo lo que no contiene (muerto y
    // la entrada poblada desde otro árbol).
    assert_eq!(store.sync_removals(&tree), Ok(2));
    assert_eq!(store.association(), Some(tree.id()));
    assert_eq!(store.len(), 2);
    assert!(store.semantic(root).is_some());
    assert!(store.semantic(live).is_some());
    assert!(store.semantic(dead).is_none());
    assert!(store.semantic(foreign).is_none());
}

// Límite del contrato §4.1: la asociación es por `WidgetId` crudo (slot), no
// por identidad de árbol. Un id de otro árbol numéricamente igual a uno vivo
// de `tree` se trata como de `tree` y se conserva tras la primera sync.
#[test]
fn primera_sincronizacion_no_distingue_id_crudo_coincidente() {
    let (mut tree, root) = tree_with_root();
    let live = tree.create_widget(Some(root), Style::default(), Paint::None); // slot 1
    let (mut other_tree, other_root) = tree_with_root();
    let foreign = other_tree.create_widget(Some(other_root), Style::default(), Paint::None); // slot 1

    assert_eq!(
        live, foreign,
        "los primeros hijos comparten WidgetId numérico"
    );

    let mut store = SemanticStore::new();
    store.set_semantic(live, info(SemanticRole::Text, "Live"));
    // Mismo id crudo: reemplaza la entrada de `live`.
    store.set_semantic(foreign, info(SemanticRole::Text, "Foreign"));

    assert_eq!(
        store.sync_removals(&tree),
        Ok(0),
        "se considera vivo en `tree`"
    );
    assert_eq!(store.len(), 1);
    assert!(
        store.semantic(live).is_some(),
        "el id coincidente se conserva"
    );
}

#[test]
fn sync_sin_cambios_es_cero_y_reemplazo_no_invalida() {
    let (mut tree, root) = tree_with_root();
    let child = tree.create_widget(Some(root), Style::default(), Paint::None);
    let mut store = SemanticStore::new();
    store.set_semantic(root, info(SemanticRole::Container, "Root"));
    store.set_semantic(child, info(SemanticRole::Text, "Child"));

    assert_eq!(store.sync_removals(&tree), Ok(0));
    assert_eq!(store.sync_removals(&tree), Ok(0));

    let node_id = store.node_id(child).expect("NodeId estable");
    store.set_semantic(child, info(SemanticRole::Button, "Child2"));
    assert_eq!(store.node_id(child), Some(node_id));
    assert_eq!(store.sync_removals(&tree), Ok(0), "reemplazo no invalida");
}

#[test]
fn sync_conserva_detached_keep_alive() {
    let (mut tree, root) = tree_with_root();
    let root_child = tree.create_widget(Some(root), Style::default(), Paint::None);
    let detached = tree.create_widget(Some(root), Style::default(), Paint::None);
    let detached_child = tree.create_widget(Some(detached), Style::default(), Paint::None);
    tree.set_children(root, &[root_child]);
    assert_eq!(tree.parent(detached), None);

    let mut store = SemanticStore::new();
    store.set_semantic(root, info(SemanticRole::Container, "Root"));
    store.set_semantic(root_child, info(SemanticRole::Text, "Child"));
    store.set_semantic(detached, info(SemanticRole::Dialog, "Detached"));
    store.set_semantic(detached_child, info(SemanticRole::Text, "DetachedChild"));

    tree.remove(root);
    assert_eq!(
        store.sync_removals(&tree),
        Ok(2),
        "solo los ids del árbol caído"
    );
    assert!(store.semantic(detached).is_some());
    assert!(store.semantic(detached_child).is_some());
}

#[test]
fn arbol_ajeno_con_widget_id_coincidente_no_tiene_efectos() {
    let (tree_a, root_a) = tree_with_root();
    let (tree_b, root_b) = tree_with_root();
    assert_eq!(
        root_a, root_b,
        "dos árboles recién creados comparten WidgetId numérico"
    );

    let mut store = SemanticStore::new();
    store.set_semantic(root_a, info(SemanticRole::Container, "A"));
    assert_eq!(store.sync_removals(&tree_a), Ok(0));
    assert_eq!(store.association(), Some(tree_a.id()));

    let expected = ForeignSemanticTree {
        store: tree_a.id(),
        tree: tree_b.id(),
    };
    assert_eq!(store.sync_removals(&tree_b), Err(expected));
    assert_eq!(store.try_retain_live(&tree_b), Err(expected));
    assert_eq!(store.retain_live(&tree_b), 0, "0 ambiguo, sin podar");
    assert_eq!(store.len(), 1, "ninguna entrada borrada");
    assert!(store.semantic(root_a).is_some());
    assert!(tree_b.contains(root_b), "el árbol ajeno sigue intacto");
    assert_eq!(store.association(), Some(tree_a.id()));
}

#[test]
fn reset_for_borra_entradas_y_conserva_el_contador_de_node_id() {
    let (mut tree, root) = tree_with_root();
    let child = tree.create_widget(Some(root), Style::default(), Paint::None);
    let mut store = SemanticStore::new();
    store.set_semantic(root, info(SemanticRole::Container, "Root"));
    store.set_semantic(child, info(SemanticRole::Text, "Child"));
    let old_node = store.node_id(child).expect("NodeId previo");

    store.reset_for(&tree);
    assert_eq!(store.len(), 0);
    assert_eq!(store.association(), Some(tree.id()));

    store.set_semantic(child, info(SemanticRole::Text, "Child"));
    let new_node = store.node_id(child).expect("NodeId nuevo");
    assert_ne!(new_node, old_node, "reset_for no reinicia el contador");
    assert!(new_node > old_node);
}

#[test]
fn handle_try_sync_removals_con_store_prestado_es_none_y_luego_poda() {
    let (mut tree, root) = tree_with_root();
    let child = tree.create_widget(Some(root), Style::default(), Paint::None);
    let handle = SemanticsHandle::new();
    handle.with_store_mut(|store| {
        store.set_semantic(child, info(SemanticRole::Text, "Child"));
    });

    tree.remove(child);
    let inside = handle.with_store_mut(|_store| handle.try_sync_removals(&tree));
    assert!(inside.is_none(), "store prestado: se omite sin panic");

    assert_eq!(handle.try_sync_removals(&tree), Some(Ok(1)));
    assert_eq!(handle.with_store(SemanticStore::len), 0);
}

#[test]
fn cien_ciclos_crear_borrar_mantienen_len_acotado() {
    let (mut tree, root) = tree_with_root();
    let mut store = SemanticStore::new();
    store.set_semantic(root, info(SemanticRole::Container, "Root"));
    assert_eq!(store.sync_removals(&tree), Ok(0));

    for _ in 0..100 {
        let child = tree.create_widget(Some(root), Style::default(), Paint::None);
        store.set_semantic(child, info(SemanticRole::Text, "Ephemeral"));
        tree.remove(child);
        assert_eq!(store.sync_removals(&tree), Ok(1));
        assert!(store.len() <= 1, "solo la entrada viva de la raíz");
    }
    assert_eq!(store.len(), 1);
    assert!(store.semantic(root).is_some());
}

/// Corrida prolongada acotada (2D): sin crecimiento del store tras muchos
/// ciclos de creación/semántica/borrado/sync.
#[test]
#[ignore = "prolongada: ejecutar explícitamente con --ignored LIFECYCLE_2D_SECS"]
fn prolongada_semantics_2d() {
    use std::time::{Duration, Instant};

    let secs = std::env::var("LIFECYCLE_2D_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30)
        .max(1);
    let limite = Duration::from_secs(secs);
    let inicio = Instant::now();

    let (mut tree, root) = tree_with_root();
    let mut store = SemanticStore::new();
    let mut ciclos = 0usize;
    let mut max_len = 0usize;

    while inicio.elapsed() < limite {
        let a = tree.create_widget(Some(root), Style::default(), Paint::None);
        let b = tree.create_widget(Some(root), Style::default(), Paint::None);
        let c = tree.create_widget(Some(root), Style::default(), Paint::None);
        store.set_semantic(a, info(SemanticRole::Text, "A"));
        store.set_semantic(b, info(SemanticRole::Text, "B"));
        store.set_semantic(c, info(SemanticRole::Text, "C"));
        max_len = max_len.max(store.len());

        tree.remove(a);
        tree.remove(b);
        tree.remove(c);
        assert_eq!(store.sync_removals(&tree), Ok(3), "ciclo {ciclos}");
        assert_eq!(store.len(), 0, "ciclo {ciclos}");
        ciclos += 1;
    }

    // Acotado por los nodos vivos (3 hijos por ciclo), sin crecimiento.
    assert!(max_len <= 3, "max_len={max_len} excede el acotado");
    // Al cierre de cada ciclo no queda ningún nodo semántico vivo.
    assert_eq!(store.len(), 0, "len final != nodos semánticos vivos");

    println!(
        "METRIC escenario=prolongada_semantics_2d ciclos={ciclos} dur_ms={} max_len={max_len} len_final={}",
        inicio.elapsed().as_millis(),
        store.len()
    );
}
