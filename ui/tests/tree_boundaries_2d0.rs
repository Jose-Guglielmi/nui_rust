//! 2D.0 — Fronteras con estado: `Show`, `Dialog` y `Portal`.
//!
//! Reproducciones (PASO 1) del contrato `docs/phase-02/2d0/audit.md` §5.2–5.5:
//! un componente creado/vinculado en el árbol A, operado con `&mut B` (árbol
//! nuevo con las MISMAS inserciones, por tanto ids que colisionan), debe
//! rechazar la operación SIN EFECTOS: no corre la closure, no crea nodos ni
//! subscopes en A ni en B, no cambia el foco ni el estado lógico, no re-parenta
//! ni extrae contenido, y no desmonta nada.
//!
//! * `#[cfg(debug_assertions)]`: la operación diagnostica con panic; el test
//!   lo captura con `catch_unwind` y verifica que A y B quedaron intactos.
//! * `#[cfg(not(debug_assertions))]`: no-op total; después se repite la misma
//!   operación con el árbol correcto (A) y se comprueba que sí funciona.
//!
//! Estas fronteras SÍ validan el `TreeId` antes de sus efectos (2D.0
//! §5.2-5.5): el diagnóstico es un `debug_assert!` y la release es un no-op.

use std::cell::Cell;
#[cfg(debug_assertions)]
use std::panic::{AssertUnwindSafe, catch_unwind};

use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
#[cfg(not(debug_assertions))]
use ui::UiContextError;
use ui::compose::{self, ContainerProps};
use ui::controls::button::{ButtonProps, mount_button};
use ui::controls::dialog::{Dialog, DialogProps};
use ui::controls::menu::{AnchoredMenu, MenuCloser};
use ui::fragment::Fragment;
use ui::list::KeyedList;
use ui::overlay::OverlayHost;
use ui::portal::Portal;
use ui::scope::Scope;
use ui::show::Show;
use ui::theme::Variant;
use ui::virtual_list::{VirtualList, VirtualListOptions, VirtualViewport};
use ui::{ContextStore, UiContext, UiMountError};

// ---------------------------------------------------------------------------
// Helpers mínimos.
// ---------------------------------------------------------------------------

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn node(tree: &mut WidgetTree, parent: WidgetId) -> WidgetId {
    tree.create_widget(Some(parent), Style::default(), Paint::None)
}

fn dialog_props() -> DialogProps {
    DialogProps {
        title: String::from("Confirmar"),
        dismiss_on_escape: true,
        close_on_backdrop: true,
        initial_focus: None,
    }
}

/// Cuerpo del diálogo: crea un nodo bajo el panel. Registra con `own_in` pero
/// no paniquea si el árbol es ajeno (el test debe observar el rechazo, no el
/// panic del `expect`).
fn dialog_body(tree: &mut WidgetTree, scope: &Scope, parent: WidgetId) -> WidgetId {
    let id = node(tree, parent);
    let _ = scope.own_in(tree, id);
    id
}

#[derive(Debug, PartialEq)]
struct NodeSnapshot {
    id: WidgetId,
    parent: Option<WidgetId>,
    children: Vec<WidgetId>,
    paint: Paint,
    style: Style,
}

#[derive(Debug, PartialEq)]
struct TreeSnapshot {
    len: usize,
    focused: Option<WidgetId>,
    nodes: Vec<NodeSnapshot>,
}

/// Snapshot observable del árbol completo (todos los nodos alcanzables desde la
/// raíz): identidad, padre, hijos, paint y estilo.
fn snapshot(tree: &WidgetTree) -> TreeSnapshot {
    let mut nodes = Vec::new();
    if let Some(root) = tree.root() {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            nodes.push(NodeSnapshot {
                id,
                parent: tree.parent(id),
                children: tree.children(id).to_vec(),
                paint: tree.paint(id).clone(),
                style: tree.style(id).clone(),
            });
            stack.extend(tree.children(id).iter().copied());
        }
    }
    TreeSnapshot {
        len: tree.len(),
        focused: tree.focused(),
        nodes,
    }
}

fn assert_tree_intact(tree: &WidgetTree, before: &TreeSnapshot, label: &str) {
    let after = snapshot(tree);
    assert_eq!(
        after.len, before.len,
        "{label}: len cambió ({} → {})",
        before.len, after.len
    );
    assert_eq!(
        after.focused, before.focused,
        "{label}: el foco cambió ({:?} → {:?})",
        before.focused, after.focused
    );
    assert_eq!(
        after.nodes, before.nodes,
        "{label}: cambió algún nodo homólogo (parent, children, paint o style)"
    );
}

// ---------------------------------------------------------------------------
// 1. Show — montar con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_show_true_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_scope = Scope::new();
    parent_scope.bind(&a).expect("Show de A");
    let mut show = Show::new(&parent_scope);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar en ids");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| {
        show.set_visible(&mut b, true, |tree, scope, _| {
            let content = node(tree, root_b);
            let _ = scope.own_in(tree, content);
            content
        });
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(!show.is_visible(), "el Show de A no debe quedar visible");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_show_true_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_scope = Scope::new();
    parent_scope.bind(&a).expect("Show de A");
    let mut show = Show::new(&parent_scope);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar en ids");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let calls = Cell::new(0_usize);

    show.set_visible(&mut b, true, |tree, scope, _| {
        calls.set(calls.get() + 1);
        let content = node(tree, root_b);
        let _ = scope.own_in(tree, content);
        content
    });

    assert_eq!(calls.get(), 0, "closure ejecutada con un árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(!show.is_visible(), "el Show de A quedó visible");
    assert_eq!(show.content(), None, "el Show de A registró contenido");

    // Con el árbol correcto la misma operación sí monta.
    show.set_visible(&mut a, true, |tree, scope, _| {
        let content = node(tree, root_a);
        scope.own_in(tree, content).expect("Show de A")
    });
    assert!(show.is_visible(), "con A el Show debe montar");
    let content = show.content().expect("contenido montado en A");
    assert!(a.contains(content), "el contenido vive en A");
}

// ---------------------------------------------------------------------------
// 2. Show — ocultar con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_show_false_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_scope = Scope::new();
    parent_scope.bind(&a).expect("Show de A");
    let mut show = Show::new(&parent_scope);
    show.set_visible(&mut a, true, |tree, scope, _| {
        let content = node(tree, root_a);
        scope.own_in(tree, content).expect("Show de A")
    });
    let content = show.content().expect("Show visible en A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let content_b = node(&mut b, root_b);
    assert_eq!(content, content_b, "setup: A y B deben colisionar en ids");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| {
        show.set_visible(&mut b, false, |_, _, _| unreachable!());
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(show.is_visible(), "el Show de A no debe ocultarse");
    assert_eq!(
        show.content(),
        Some(content),
        "el contenido de A sigue vivo"
    );
    assert!(a.contains(content));
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_show_false_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_scope = Scope::new();
    parent_scope.bind(&a).expect("Show de A");
    let mut show = Show::new(&parent_scope);
    show.set_visible(&mut a, true, |tree, scope, _| {
        let content = node(tree, root_a);
        scope.own_in(tree, content).expect("Show de A")
    });
    let content_a = show.content().expect("Show visible en A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let content_b = node(&mut b, root_b);
    assert_eq!(content_a, content_b, "setup: A y B deben colisionar en ids");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);

    show.set_visible(&mut b, false, |_, _, _| {
        unreachable!("mount no debe correr al ocultar")
    });

    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(show.is_visible(), "el Show de A dejó de estar visible");
    assert_eq!(
        show.content(),
        Some(content_a),
        "el Show de A perdió su contenido"
    );
    assert!(a.contains(content_a), "el contenido de A se desmontó");

    // Con el árbol correcto sí desmonta.
    show.set_visible(&mut a, false, |_, _, _| unreachable!());
    assert!(!show.is_visible(), "con A el Show debe ocultarse");
    assert!(!a.contains(content_a), "el contenido de A se desmonta");
}

// ---------------------------------------------------------------------------
// 3. Dialog — abrir con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_dialog_open_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope = Scope::new();
    scope.bind(&a).expect("Diálogo de A");
    let mut dialog = Dialog::new(&scope, &mut a, dialog_props(), dialog_body);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar en ids");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| dialog.open(&mut b)));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(!dialog.is_open(), "el diálogo de A no debe abrirse");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_dialog_open_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope = Scope::new();
    scope.bind(&a).expect("Diálogo de A");
    let mut dialog = Dialog::new(&scope, &mut a, dialog_props(), dialog_body);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar en ids");

    let len_a = a.len();
    let len_b = b.len();
    let focus_a = a.focused();
    let focus_b = b.focused();
    let before_a = snapshot(&a);
    let before_b = snapshot(&b);

    dialog.open(&mut b);

    assert_eq!(a.len(), len_a, "nodos creados en A: {}", a.len() - len_a);
    assert_eq!(b.len(), len_b, "nodos creados en B: {}", b.len() - len_b);
    assert_eq!(
        a.focused(),
        focus_a,
        "foco de A cambiado: {:?}",
        a.focused()
    );
    assert_eq!(
        b.focused(),
        focus_b,
        "foco de B cambiado: {:?}",
        b.focused()
    );
    assert_eq!(
        scope.stats().children,
        0,
        "subscopes creados en el owner de A: {}",
        scope.stats().children
    );
    assert!(!dialog.is_open(), "el diálogo se abrió con un árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con el árbol correcto sí abre y monta sus nodos.
    dialog.open(&mut a);
    assert!(dialog.is_open(), "con A el diálogo debe abrir");
    let panel = dialog.panel().expect("panel montado en A");
    assert!(a.contains(panel), "el panel vive en A");
}

// ---------------------------------------------------------------------------
// 4. Dialog — cerrar con árbol ajeno.
// ---------------------------------------------------------------------------

/// Prepara B con las MISMAS inserciones que A tras abrir el diálogo:
/// root, external, layer, panel, title, body.
fn dialog_twin(b: &mut WidgetTree) -> (WidgetId, WidgetId, WidgetId, WidgetId) {
    let root_b = root(b);
    let external_b = node(b, root_b);
    b.set_focusable(external_b, true);
    let layer_b = node(b, root_b);
    let panel_b = node(b, layer_b);
    let _title_b = node(b, panel_b);
    let body_b = node(b, panel_b);
    (external_b, layer_b, panel_b, body_b)
}

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_dialog_close_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let external = node(&mut a, root_a);
    a.set_focusable(external, true);
    a.set_focus(Some(external));

    let scope = Scope::new();
    scope.bind(&a).expect("Diálogo de A");
    let mut dialog = Dialog::new(&scope, &mut a, dialog_props(), dialog_body);
    dialog.open(&mut a);
    let layer = dialog.layer().expect("layer en A");

    let mut b = WidgetTree::new();
    let (external_b, _layer_b, _panel_b, _body_b) = dialog_twin(&mut b);
    assert_eq!(external, external_b, "setup: A y B deben colisionar en ids");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| dialog.close(&mut b)));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(dialog.is_open(), "el diálogo de A no debe cerrarse");
    assert!(a.contains(layer), "el contenido de A sigue vivo");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_dialog_close_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let external = node(&mut a, root_a);
    a.set_focusable(external, true);
    a.set_focus(Some(external));

    let scope = Scope::new();
    scope.bind(&a).expect("Diálogo de A");
    let mut dialog = Dialog::new(&scope, &mut a, dialog_props(), dialog_body);
    dialog.open(&mut a);

    let layer = dialog.layer().expect("layer en A");
    let panel = dialog.panel().expect("panel en A");
    let body = dialog.body().expect("body en A");

    let mut b = WidgetTree::new();
    let (external_b, layer_b, panel_b, body_b) = dialog_twin(&mut b);
    assert_eq!(external, external_b, "setup: A y B deben colisionar");
    assert_eq!(layer, layer_b, "setup: A y B deben colisionar");
    assert_eq!(panel, panel_b, "setup: A y B deben colisionar");
    assert_eq!(body, body_b, "setup: body homólogo");

    let len_a = a.len();
    let len_b = b.len();
    let focus_a = a.focused();
    let focus_b = b.focused();
    let before_a = snapshot(&a);
    let before_b = snapshot(&b);

    dialog.close(&mut b);

    assert_eq!(a.len(), len_a, "nodos eliminados de A: {}", len_a - a.len());
    assert_eq!(b.len(), len_b, "nodos eliminados de B: {}", len_b - b.len());
    assert_eq!(
        a.focused(),
        focus_a,
        "foco de A cambiado: {:?}",
        a.focused()
    );
    assert_eq!(
        b.focused(),
        focus_b,
        "foco de B cambiado: {:?}",
        b.focused()
    );
    assert!(
        dialog.is_open(),
        "el diálogo de A se cerró con un árbol ajeno"
    );
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(a.contains(layer) && a.contains(panel) && a.contains(body));

    // Con el árbol correcto sí cierra, desmonta su contenido y restaura foco.
    dialog.close(&mut a);
    assert!(!dialog.is_open(), "con A el diálogo debe cerrar");
    assert!(!a.contains(layer) && !a.contains(panel) && !a.contains(body));
    assert_eq!(
        a.focused(),
        Some(external),
        "se restaura el foco previo de A"
    );
}

// ---------------------------------------------------------------------------
// 5. Portal — move_to con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_portal_move_to_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let layer_a = node(&mut a, root_a);
    let owner = Scope::new();
    let mut portal = Portal::new(&owner, &mut a, |tree, scope| {
        let content = node(tree, layer_a);
        scope.own_in(tree, content).expect("Portal de A")
    });
    let content = portal.content();

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let layer_b = node(&mut b, root_b);
    let content_b = node(&mut b, layer_b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");
    assert_eq!(layer_a, layer_b);
    assert_eq!(content, content_b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| portal.move_to(&mut b, root_b)));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert_eq!(a.parent(content), Some(layer_a), "A no se re-parentó");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_portal_move_to_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let layer_a = node(&mut a, root_a);
    let owner = Scope::new();
    let mut portal = Portal::new(&owner, &mut a, |tree, scope| {
        let content = node(tree, layer_a);
        scope.own_in(tree, content).expect("Portal de A")
    });
    let content = portal.content();

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let layer_b = node(&mut b, root_b);
    let content_b = node(&mut b, layer_b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");
    assert_eq!(layer_a, layer_b);
    assert_eq!(content, content_b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);

    portal.move_to(&mut b, root_b);

    assert_eq!(portal.content(), content, "la identidad del portal cambió");
    assert_eq!(
        a.parent(content),
        Some(layer_a),
        "A re-parentó el contenido"
    );
    assert_eq!(
        a.children(layer_a),
        &[content][..],
        "A extrajo el contenido"
    );
    assert_eq!(
        b.parent(content),
        Some(layer_b),
        "B re-parentó el contenido (debía ser no-op)"
    );
    assert_eq!(
        b.children(layer_b),
        &[content][..],
        "B extrajo el contenido (debía ser no-op)"
    );
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con el árbol correcto sí mueve el contenido.
    portal.move_to(&mut a, root_a);
    assert_eq!(a.parent(content), Some(root_a), "con A el portal mueve");
    assert!(a.children(root_a).contains(&content));
}

// ---------------------------------------------------------------------------
// 6. Portal — detach con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_portal_detach_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let layer_a = node(&mut a, root_a);
    let owner = Scope::new();
    let mut portal = Portal::new(&owner, &mut a, |tree, scope| {
        let content = node(tree, layer_a);
        scope.own_in(tree, content).expect("Portal de A")
    });
    let content = portal.content();

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let layer_b = node(&mut b, root_b);
    let content_b = node(&mut b, layer_b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");
    assert_eq!(layer_a, layer_b);
    assert_eq!(content, content_b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| portal.detach(&mut b)));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert_eq!(a.parent(content), Some(layer_a), "A no se descolgó");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_portal_detach_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let layer_a = node(&mut a, root_a);
    let owner = Scope::new();
    let mut portal = Portal::new(&owner, &mut a, |tree, scope| {
        let content = node(tree, layer_a);
        scope.own_in(tree, content).expect("Portal de A")
    });
    let content = portal.content();

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let layer_b = node(&mut b, root_b);
    let content_b = node(&mut b, layer_b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");
    assert_eq!(layer_a, layer_b);
    assert_eq!(content, content_b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);

    portal.detach(&mut b);

    assert_eq!(portal.content(), content, "la identidad del portal cambió");
    assert_eq!(a.parent(content), Some(layer_a), "A descolgó el contenido");
    assert_eq!(
        a.children(layer_a),
        &[content][..],
        "A extrajo el contenido"
    );
    assert_eq!(
        b.parent(content),
        Some(layer_b),
        "B descolgó el contenido (debía ser no-op)"
    );
    assert_eq!(
        b.children(layer_b),
        &[content][..],
        "B extrajo el contenido (debía ser no-op)"
    );
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con el árbol correcto sí descolga (keep-alive: sigue vivo).
    portal.detach(&mut a);
    assert_eq!(a.parent(content), None, "con A el contenido queda detached");
    assert!(a.contains(content), "keep-alive: el contenido sigue vivo");
}

// ---------------------------------------------------------------------------
// Helpers compartidos por Menu / Fragment / KeyedList / VirtualList.
// ---------------------------------------------------------------------------

/// Ítem de menú: crea un nodo bajo el host del portal y lo registra.
fn mount_menu_item(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    _closer: MenuCloser,
) -> WidgetId {
    let parent = parent.expect("el menú ofrece un host");
    let item = node(tree, parent);
    scope
        .own_in(tree, item)
        .expect("scope del menú vinculado al árbol")
}

/// Fila de lista: nodo bajo el contenedor de items.
fn mount_row(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    _key: &String,
    _value: &String,
) -> WidgetId {
    let parent = parent.expect("la lista ofrece un contenedor");
    let row = node(tree, parent);
    scope
        .own_in(tree, row)
        .expect("scope del item vinculado al árbol")
}

/// Update de fila sin efecto (la identidad es lo que se prueba).
fn update_row(_tree: &mut WidgetTree, _handle: &mut WidgetId, _value: &String) {}

// ---------------------------------------------------------------------------
// 7. Menu — abrir con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_menu_open_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let anchor_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("menú de A");
    let mut host = OverlayHost::new();
    let mut menu = AnchoredMenu::new(&owner, &mut a, &mut host, anchor_a, mount_menu_item);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let anchor_b = node(&mut b, root_b);
    assert_eq!(anchor_a, anchor_b, "setup: A y B deben colisionar");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| menu.open(&mut b, &mut host)));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(!menu.is_open(), "el menú de A no debe abrirse");
    assert!(host.is_empty(), "el host no debe registrar el overlay");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_menu_open_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let anchor_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("menú de A");
    let mut host = OverlayHost::new();
    let mut menu = AnchoredMenu::new(&owner, &mut a, &mut host, anchor_a, mount_menu_item);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let anchor_b = node(&mut b, root_b);
    assert_eq!(anchor_a, anchor_b, "setup: A y B deben colisionar");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    menu.open(&mut b, &mut host);

    assert!(!menu.is_open(), "el menú de A se abrió con B");
    assert!(menu.menu().is_none(), "el menú registró contenido ajeno");
    assert!(host.is_empty(), "el host registró un overlay con B");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con A sí abre y monta su contenido.
    menu.open(&mut a, &mut host);
    assert!(menu.is_open(), "con A el menú debe abrir");
    let menu_id = menu.menu().expect("menú montado en A");
    assert!(a.contains(menu_id), "el menú vive en A");
    assert!(!host.is_empty(), "el host registró el overlay de A");
}

// ---------------------------------------------------------------------------
// 8. Menu — cerrar con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_menu_close_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let anchor_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("menú de A");
    let mut host = OverlayHost::new();
    let mut menu = AnchoredMenu::new(&owner, &mut a, &mut host, anchor_a, mount_menu_item);
    menu.open(&mut a, &mut host);
    let menu_id = menu.menu().expect("menú en A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let _anchor_b = node(&mut b, root_b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let host_len = host.len();
    let result = catch_unwind(AssertUnwindSafe(|| menu.close(&mut b, &mut host)));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(menu.is_open(), "el menú de A no debe cerrarse");
    assert_eq!(host.len(), host_len, "el host conserva el overlay de A");
    assert!(a.contains(menu_id));
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_menu_close_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let anchor_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("menú de A");
    let mut host = OverlayHost::new();
    let mut menu = AnchoredMenu::new(&owner, &mut a, &mut host, anchor_a, mount_menu_item);
    menu.open(&mut a, &mut host);
    let menu_id = menu.menu().expect("menú en A");

    // B espejo: root, ancla y menú homólogos.
    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let anchor_b = node(&mut b, root_b);
    let menu_b = node(&mut b, root_b);
    let _item_b = node(&mut b, menu_b);
    assert_eq!(anchor_a, anchor_b, "setup: ancla homóloga");
    assert_eq!(menu_id, menu_b, "setup: menú homólogo");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let host_len = host.len();
    menu.close(&mut b, &mut host);

    assert!(menu.is_open(), "el menú de A se cerró con B");
    assert_eq!(host.len(), host_len, "el host perdió el overlay de A");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con A sí cierra y desregistra.
    menu.close(&mut a, &mut host);
    assert!(!menu.is_open(), "con A el menú debe cerrar");
    assert!(host.is_empty(), "el overlay de A se desregistró");
}

// ---------------------------------------------------------------------------
// 9. Fragment — set_content con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_fragment_set_content_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("fragmento de A");
    let mut fragment = Fragment::new(&owner, parent_a);
    let first = node(&mut a, parent_a);
    fragment.set_content(&mut a, vec![first]);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let parent_b = node(&mut b, root_b);
    let ghost = node(&mut b, parent_b);
    assert_eq!(parent_a, parent_b, "setup: padres homólogos");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| {
        fragment.set_content(&mut b, vec![ghost]);
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_eq!(fragment.ids(), &[first][..], "el fragmento no cambió");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(b.contains(ghost), "B conserva su nodo");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_fragment_set_content_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("fragmento de A");
    let mut fragment = Fragment::new(&owner, parent_a);
    let first = node(&mut a, parent_a);
    fragment.set_content(&mut a, vec![first]);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let parent_b = node(&mut b, root_b);
    let ghost = node(&mut b, parent_b);
    assert_eq!(parent_a, parent_b, "setup: padres homólogos");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    fragment.set_content(&mut b, vec![ghost]);

    assert_eq!(
        fragment.ids(),
        &[first][..],
        "el fragmento cambió de contenido"
    );
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(b.contains(ghost), "B perdió el nodo ajeno");

    // Con A sí sustituye contenido.
    let second = node(&mut a, parent_a);
    fragment.set_content(&mut a, vec![second]);
    assert_eq!(fragment.ids(), &[second][..]);
    assert!(!a.contains(first), "el contenido viejo de A se desmontó");
    assert!(a.contains(second), "el contenido nuevo vive en A");
}

// ---------------------------------------------------------------------------
// 10. Fragment — clear con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_fragment_clear_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("fragmento de A");
    let mut fragment = Fragment::new(&owner, parent_a);
    let content = node(&mut a, parent_a);
    fragment.set_content(&mut a, vec![content]);

    let mut b = WidgetTree::new();
    let _root_b = root(&mut b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| fragment.clear(&mut b)));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_eq!(fragment.ids(), &[content][..], "el fragmento no se vació");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(a.contains(content), "el contenido de A sigue vivo");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_fragment_clear_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("fragmento de A");
    let mut fragment = Fragment::new(&owner, parent_a);
    let content = node(&mut a, parent_a);
    fragment.set_content(&mut a, vec![content]);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let parent_b = node(&mut b, root_b);
    let ghost = node(&mut b, parent_b);
    assert_eq!(parent_a, parent_b, "setup: padres homólogos");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    fragment.clear(&mut b);

    assert_eq!(
        fragment.ids(),
        &[content][..],
        "el fragmento se vació con B"
    );
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
    assert!(b.contains(ghost), "B perdió su nodo");

    // Con A sí desmonta el contenido.
    fragment.clear(&mut a);
    assert!(fragment.is_empty());
    assert!(!a.contains(content), "el contenido de A se desmontó");
}

// ---------------------------------------------------------------------------
// 11. KeyedList — set_items con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_keyed_list_set_items_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let container_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista de A");
    let mut list: KeyedList<String, WidgetId> = KeyedList::new(&owner);
    list.set_items(
        &mut a,
        container_a,
        &[String::from("a")],
        |key: &String| key.clone(),
        mount_row,
        update_row,
    );

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let container_b = node(&mut b, root_b);
    assert_eq!(container_a, container_b, "setup: contenedores homólogos");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let key_calls = Cell::new(0_usize);
    let result = catch_unwind(AssertUnwindSafe(|| {
        list.set_items(
            &mut b,
            container_b,
            &[String::from("b")],
            |key: &String| {
                key_calls.set(key_calls.get() + 1);
                key.clone()
            },
            mount_row,
            update_row,
        );
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_eq!(key_calls.get(), 0, "key_of corrió con un árbol ajeno");
    assert_eq!(list.len(), 1, "la lista conserva su item de A");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_keyed_list_set_items_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let container_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista de A");
    let mut list: KeyedList<String, WidgetId> = KeyedList::new(&owner);
    list.set_items(
        &mut a,
        container_a,
        &[String::from("a")],
        |key: &String| key.clone(),
        mount_row,
        update_row,
    );
    assert_eq!(list.len(), 1);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let container_b = node(&mut b, root_b);
    assert_eq!(container_a, container_b, "setup: contenedores homólogos");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let key_calls = Cell::new(0_usize);
    list.set_items(
        &mut b,
        container_b,
        &[String::from("b")],
        |key: &String| {
            key_calls.set(key_calls.get() + 1);
            key.clone()
        },
        mount_row,
        update_row,
    );

    assert_eq!(key_calls.get(), 0, "key_of corrió con un árbol ajeno");
    assert_eq!(list.len(), 1, "la lista cambió con un árbol ajeno");
    assert!(
        list.item_roots(&String::from("a")).is_some(),
        "la lista perdió su item de A"
    );
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con A sí reconcilia (reutiliza "a" y monta "c").
    list.set_items(
        &mut a,
        container_a,
        &[String::from("a"), String::from("c")],
        |key: &String| key.clone(),
        mount_row,
        update_row,
    );
    assert_eq!(list.len(), 2, "con A la lista se reconcilia");
}

// ---------------------------------------------------------------------------
// 12. VirtualList — sync con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_virtual_list_sync_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scroll_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista virtual de A");
    let mut list: VirtualList<String, WidgetId> = VirtualList::mount(
        &mut a,
        &owner,
        scroll_a,
        VirtualListOptions::new(20.0, 0.0, 1),
    );
    let items = vec![String::from("a"), String::from("b")];
    let viewport = VirtualViewport::new(0.0, 100.0, 300.0);
    let _ = list.sync(
        &mut a,
        &items,
        |key: &String| key.clone(),
        mount_row,
        update_row,
        viewport,
    );

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let _scroll_b = node(&mut b, root_b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let key_calls = Cell::new(0_usize);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = list.sync(
            &mut b,
            &items,
            |key: &String| {
                key_calls.set(key_calls.get() + 1);
                key.clone()
            },
            mount_row,
            update_row,
            viewport,
        );
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_eq!(key_calls.get(), 0, "key_of corrió con un árbol ajeno");
    assert_eq!(list.model_len(), 2, "la lista conserva su modelo de A");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_virtual_list_sync_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scroll_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista virtual de A");
    let mut list: VirtualList<String, WidgetId> = VirtualList::mount(
        &mut a,
        &owner,
        scroll_a,
        VirtualListOptions::new(20.0, 0.0, 1),
    );
    let items = vec![String::from("a"), String::from("b")];
    let viewport = VirtualViewport::new(0.0, 100.0, 300.0);
    let _ = list.sync(
        &mut a,
        &items,
        |key: &String| key.clone(),
        mount_row,
        update_row,
        viewport,
    );
    assert_eq!(list.model_len(), 2);

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let scroll_b = node(&mut b, root_b);
    assert_eq!(scroll_a, scroll_b, "setup: B replica la raíz/scroll de A");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let key_calls = Cell::new(0_usize);
    let _ = list.sync(
        &mut b,
        &items,
        |key: &String| {
            key_calls.set(key_calls.get() + 1);
            key.clone()
        },
        mount_row,
        update_row,
        viewport,
    );

    assert_eq!(key_calls.get(), 0, "key_of corrió con un árbol ajeno");
    assert_eq!(list.model_len(), 2, "la lista cambió con un árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con A sí reconcilia el modelo nuevo.
    let items2 = vec![String::from("c")];
    let _ = list.sync(
        &mut a,
        &items2,
        |key: &String| key.clone(),
        mount_row,
        update_row,
        viewport,
    );
    assert_eq!(list.model_len(), 1, "con A la lista se reconcilia");
}

// ---------------------------------------------------------------------------
// 13. Portal — crear con owner de otro árbol.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_portal_new_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let owner = Scope::new();
    owner.bind(&a).expect("owner de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let calls = Cell::new(0_usize);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _portal = Portal::new(&owner, &mut b, |tree, scope| {
            calls.set(calls.get() + 1);
            let content = node(tree, root_b);
            scope.own_in(tree, content).expect("Portal de B")
        });
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_eq!(calls.get(), 0, "la closure de montaje no debe correr");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_portal_new_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let owner = Scope::new();
    owner.bind(&a).expect("owner de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let calls = Cell::new(0_usize);
    let mut portal = Portal::new(&owner, &mut b, |tree, scope| {
        calls.set(calls.get() + 1);
        let content = node(tree, root_b);
        scope.own_in(tree, content).expect("Portal de B")
    });

    assert_eq!(calls.get(), 0, "la closure de montaje no debe correr");
    assert_eq!(portal.content(), WidgetId::dangling());
    assert_eq!(
        portal.scope().tree(),
        None,
        "el portal muerto no se vincula"
    );
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Un portal muerto no vincula su scope ni toca ningún árbol.
    portal.move_to(&mut b, root_b);
    portal.detach(&mut b);
    assert_eq!(portal.scope().tree(), None, "move_to/detach no vinculan");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con el árbol correcto el portal sí monta.
    let portal_ok = Portal::new(&owner, &mut a, |tree, scope| {
        let content = node(tree, root_a);
        scope.own_in(tree, content).expect("Portal de A")
    });
    assert!(a.contains(portal_ok.content()));
}

// ---------------------------------------------------------------------------
// 14. VirtualList — mount con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_virtual_list_mount_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scroll_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista virtual de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let scroll_b = node(&mut b, root_b);
    assert_eq!(scroll_a, scroll_b, "setup: scroll homólogo");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = VirtualList::<String, WidgetId>::mount(
            &mut b,
            &owner,
            scroll_b,
            VirtualListOptions::new(20.0, 0.0, 1),
        );
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_virtual_list_mount_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scroll_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista virtual de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let scroll_b = node(&mut b, root_b);
    assert_eq!(scroll_a, scroll_b, "setup: scroll homólogo");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let dead = VirtualList::<String, WidgetId>::mount(
        &mut b,
        &owner,
        scroll_b,
        VirtualListOptions::new(20.0, 0.0, 1),
    );

    assert!(dead.content().is_none(), "la lista muerta no monta nodos");
    assert_eq!(dead.model_len(), 0);
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con A la misma operación sí monta la estructura.
    let live = VirtualList::<String, WidgetId>::mount(
        &mut a,
        &owner,
        scroll_a,
        VirtualListOptions::new(20.0, 0.0, 1),
    );
    let content = live.content().expect("estructura montada en A");
    assert!(a.contains(content));
}

// ---------------------------------------------------------------------------
// 15. VirtualList — dismount con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_virtual_list_dismount_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scroll_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista virtual de A");
    let mut list = VirtualList::<String, WidgetId>::mount(
        &mut a,
        &owner,
        scroll_a,
        VirtualListOptions::new(20.0, 0.0, 1),
    );

    let mut b = WidgetTree::new();
    let _root_b = root(&mut b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| list.dismount(&mut b)));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert!(list.content().is_some(), "la lista de A sigue viva");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_virtual_list_dismount_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scroll_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista virtual de A");
    let mut list = VirtualList::<String, WidgetId>::mount(
        &mut a,
        &owner,
        scroll_a,
        VirtualListOptions::new(20.0, 0.0, 1),
    );
    let content = list.content().expect("lista viva en A");

    let mut b = WidgetTree::new();
    let _root_b = root(&mut b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    list.dismount(&mut b);

    assert_eq!(list.content(), Some(content), "la lista de A sigue viva");
    assert!(a.contains(content));
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con A sí desmonta su estructura.
    list.dismount(&mut a);
    assert!(list.content().is_none());
    assert!(!a.contains(content));
}

// ---------------------------------------------------------------------------
// 16. VirtualList — refine con árbol ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_virtual_list_refine_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scroll_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista virtual de A");
    let mut list = VirtualList::<String, WidgetId>::mount(
        &mut a,
        &owner,
        scroll_a,
        VirtualListOptions::new(20.0, 0.0, 1),
    );

    let mut b = WidgetTree::new();
    let _root_b = root(&mut b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = list.refine(&mut b);
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de árbol ajeno");
    assert!(list.content().is_some(), "la lista de A sigue viva");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_virtual_list_refine_foreign_tree_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scroll_a = node(&mut a, root_a);
    let owner = Scope::new();
    owner.bind(&a).expect("lista virtual de A");
    let mut list = VirtualList::<String, WidgetId>::mount(
        &mut a,
        &owner,
        scroll_a,
        VirtualListOptions::new(20.0, 0.0, 1),
    );

    let mut b = WidgetTree::new();
    let _root_b = root(&mut b);

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let _ = list.refine(&mut b);

    assert!(list.content().is_some(), "la lista de A sigue viva");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con A sí refina.
    let _ = list.refine(&mut a);
    assert!(list.content().is_some());
}

// ---------------------------------------------------------------------------
// 17. UiContext — with_scope con scope ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_with_scope_foreign_scope_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope_a = Scope::new();
    let mut cx = UiContext::new(&mut a, &scope_a, root_a).expect("contexto de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let foreign = Scope::new();
    foreign.bind(&b).expect("scope de B");
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(cx.tree());
    let before_b = snapshot(&b);
    let ran = Cell::new(false);
    let result = catch_unwind(AssertUnwindSafe(|| {
        cx.with_scope(&foreign, |_| ran.set(true))
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de scope ajeno");
    assert!(!ran.get(), "la closure no debe ejecutarse");
    assert_tree_intact(cx.tree(), &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_with_scope_foreign_scope_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope_a = Scope::new();
    let mut cx = UiContext::new(&mut a, &scope_a, root_a).expect("contexto de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let foreign = Scope::new();
    foreign.bind(&b).expect("scope de B");
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(cx.tree());
    let before_b = snapshot(&b);
    let ran = Cell::new(false);
    let result = cx.with_scope(&foreign, |_| ran.set(true));

    assert_eq!(result, Err(UiContextError::ParentNotFound(root_a)));
    assert!(!ran.get(), "la closure no debe ejecutarse");
    assert_tree_intact(cx.tree(), &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con un scope fresco del árbol A sí ejecuta y monta.
    let fresh = Scope::new();
    let text = cx
        .with_scope(&fresh, |inner| {
            inner.mount_text("ok", Style::default(), Paint::None)
        })
        .expect("scope fresco vinculable");
    assert!(cx.tree().contains(text.id()));
}

// ---------------------------------------------------------------------------
// 18. UiContext — try_with_scope con scope ajeno (sin panic).
// ---------------------------------------------------------------------------

#[test]
fn tree_boundaries_2d0_try_with_scope_foreign_scope_reports_tree_mismatch() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope_a = Scope::new();
    let mut cx = UiContext::new(&mut a, &scope_a, root_a).expect("contexto de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let b_id = b.id();
    let foreign = Scope::new();
    foreign.bind(&b).expect("scope de B");
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(cx.tree());
    let before_b = snapshot(&b);
    let ran = Cell::new(false);
    let result = cx.try_with_scope(&foreign, |_| {
        ran.set(true);
        0_u8
    });

    match result {
        Err(UiMountError::TreeMismatch { expected, found }) => {
            assert_eq!(expected, b_id);
            assert_eq!(found, cx.tree().id());
        }
        other => panic!("se esperaba TreeMismatch, llegó {other:?}"),
    }
    assert!(!ran.get(), "la closure no debe ejecutarse");
    assert_tree_intact(cx.tree(), &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con un scope fresco del árbol A sí ejecuta y monta.
    let fresh = Scope::new();
    let text = cx
        .try_with_scope(&fresh, |inner| {
            inner.mount_text("ok", Style::default(), Paint::None)
        })
        .expect("scope fresco vinculable");
    assert!(cx.tree().contains(text.id()));
}

// ---------------------------------------------------------------------------
// 19. mount_button directo con scope ajeno.
// ---------------------------------------------------------------------------

fn button_props() -> ButtonProps {
    ButtonProps {
        label: String::from("Botón"),
        variant: Variant::Primary,
        disabled: false,
        on_activate: None,
    }
}

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_mount_button_foreign_scope_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope = Scope::new();
    scope.bind(&a).expect("botón de A");
    let store = ContextStore::new();

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = mount_button(&mut b, &scope, &store, Some(root_b), button_props());
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de scope ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_mount_button_foreign_scope_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope = Scope::new();
    scope.bind(&a).expect("botón de A");
    let store = ContextStore::new();

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let dead = mount_button(&mut b, &scope, &store, Some(root_b), button_props());

    assert_eq!(dead.id(), WidgetId::dangling());
    assert!(!b.contains(dead.id()));
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con el árbol correcto el botón sí monta.
    let live = mount_button(&mut a, &scope, &store, Some(root_a), button_props());
    assert!(a.contains(live.id()));
}

// ---------------------------------------------------------------------------
// 20. compose::mount_container directo con scope ajeno.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn tree_boundaries_2d0_compose_mount_container_foreign_scope_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope = Scope::new();
    scope.bind(&a).expect("contenedor de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = compose::mount_container(
            &mut b,
            &scope,
            Some(root_b),
            ContainerProps::new(Style::default()),
        );
    }));

    assert!(result.is_err(), "se esperaba el diagnóstico de scope ajeno");
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_boundaries_2d0_compose_mount_container_foreign_scope_is_rejected_release() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope = Scope::new();
    scope.bind(&a).expect("contenedor de A");

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    assert_eq!(root_a, root_b, "setup: A y B deben colisionar");

    let before_a = snapshot(&a);
    let before_b = snapshot(&b);
    let dead = compose::mount_container(
        &mut b,
        &scope,
        Some(root_b),
        ContainerProps::new(Style::default()),
    );

    assert_eq!(dead.id(), WidgetId::dangling());
    assert!(!b.contains(dead.id()));
    assert_tree_intact(&a, &before_a, "A");
    assert_tree_intact(&b, &before_b, "B");

    // Con el árbol correcto el contenedor sí monta.
    let live = compose::mount_container(
        &mut a,
        &scope,
        Some(root_a),
        ContainerProps::new(Style::default()),
    );
    assert!(a.contains(live.id()));
}
