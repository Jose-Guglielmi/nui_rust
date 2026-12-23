//! 2D.0 — Identidad de árbol en los handles de `ui`.
//!
//! Dos árboles A y B producen las mismas claves de `WidgetId` en el mismo
//! orden de montaje. Los handles de A deben recordar su `TreeId`: `alive(&B)`
//! es `false`, y las mutaciones heredadas con `&mut B` son:
//!
//! * en debug: `panic` con el diagnóstico `"handle de otro árbol"`;
//! * en release: no-op total, sin leer ni escribir el nodo.
//!
//! Con `&mut A` los mismos métodos siguen funcionando.

use engine::semantics::SemanticStore;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::compose::{
    ContainerHandle, ContainerProps, TextHandle, mount_container, mount_text, text_paint,
};
use ui::context::ContextStore;
use ui::controls::button::{ButtonProps, mount_button};
use ui::controls::checkbox::mount_checkbox_uncontrolled;
use ui::controls::selectable_text::{SelectableTextProps, mount_selectable_text};
use ui::controls::text_area::{TextAreaProps, mount_text_area};
use ui::controls::text_field::{TextFieldProps, mount_text_field};
use ui::scope::Scope;

const COLOR: [f32; 4] = [0.1, 0.1, 0.12, 1.0];

/// Monta el mismo handle en dos árboles nuevos, en el mismo orden, para que
/// los `WidgetId` colisionen.
fn mount_pair<H>(
    mount: impl Fn(&mut WidgetTree, &Scope) -> H,
) -> (WidgetTree, Scope, H, WidgetTree, Scope, H) {
    let mut a = WidgetTree::new();
    let scope_a = Scope::new();
    let handle_a = mount(&mut a, &scope_a);
    let mut b = WidgetTree::new();
    let scope_b = Scope::new();
    let handle_b = mount(&mut b, &scope_b);
    (a, scope_a, handle_a, b, scope_b, handle_b)
}

/// Snapshot observable del árbol completo (ids, paint y estilo) para probar
/// que un no-op no tocó ningún nodo.
#[allow(dead_code)]
fn snapshot(tree: &WidgetTree) -> Vec<(WidgetId, Paint, String)> {
    let mut out = Vec::new();
    let Some(root) = tree.root() else {
        return out;
    };
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        out.push((id, tree.paint(id).clone(), format!("{:?}", tree.style(id))));
        stack.extend(tree.children(id).iter().copied());
    }
    out
}

fn container_mount(tree: &mut WidgetTree, scope: &Scope) -> ContainerHandle {
    mount_container(tree, scope, None, ContainerProps::new(Style::default()))
}

fn text_mount(tree: &mut WidgetTree, scope: &Scope) -> TextHandle {
    mount_text(
        tree,
        scope,
        None,
        "A",
        Style::default(),
        text_paint("A", 14.0, COLOR),
    )
}

fn text_field_mount(
    tree: &mut WidgetTree,
    scope: &Scope,
) -> ui::controls::text_field::TextFieldHandle {
    let ctx = ContextStore::new();
    mount_text_field(
        tree,
        scope,
        &ctx,
        None,
        TextFieldProps {
            initial_value: "A".to_owned(),
            ..Default::default()
        },
    )
}

fn text_area_mount(
    tree: &mut WidgetTree,
    scope: &Scope,
) -> ui::controls::text_area::TextAreaHandle {
    let ctx = ContextStore::new();
    mount_text_area(tree, scope, &ctx, None, TextAreaProps::new("A"))
}

#[test]
fn tree_identity_2d0_alive_rejects_foreign_tree() {
    let (a, _scope_a, handle_a, b, _scope_b, handle_b) = mount_pair(container_mount);
    assert_eq!(handle_a.id(), handle_b.id(), "los ids deben colisionar");
    assert!(handle_a.alive(&a));
    assert!(!handle_a.alive(&b), "un handle de A no está vivo en B");

    let (a, _scope_a, handle_a, b, _scope_b, handle_b) = mount_pair(text_mount);
    assert_eq!(handle_a.id(), handle_b.id(), "los ids deben colisionar");
    assert!(handle_a.alive(&a));
    assert!(!handle_a.alive(&b));

    let (a, _scope_a, handle_a, b, _scope_b, handle_b) = mount_pair(|tree, scope| {
        let ctx = ContextStore::new();
        mount_selectable_text(
            tree,
            scope,
            &ctx,
            None,
            SelectableTextProps {
                text: "A".to_owned(),
                ..Default::default()
            },
        )
    });
    assert_eq!(handle_a.id(), handle_b.id(), "los ids deben colisionar");
    assert!(handle_a.alive(&a));
    assert!(!handle_a.alive(&b));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "handle de otro árbol")]
fn tree_identity_2d0_container_foreign_tree_panics_debug() {
    let (_a, _scope_a, handle_a, mut b, _scope_b, _handle_b) = mount_pair(container_mount);
    handle_a.set_style(
        &mut b,
        Style {
            flex_grow: 1.5,
            ..Style::default()
        },
    );
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "handle de otro árbol")]
fn tree_identity_2d0_text_foreign_tree_panics_debug() {
    let (_a, _scope_a, handle_a, mut b, _scope_b, _handle_b) = mount_pair(text_mount);
    handle_a.set_text(&mut b, "ajeno");
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "handle de otro árbol")]
fn tree_identity_2d0_text_field_foreign_tree_panics_debug() {
    let (_a, _scope_a, mut handle_a, mut b, _scope_b, _handle_b) = mount_pair(text_field_mount);
    handle_a.set_value(&mut b, "ajeno");
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "handle de otro árbol")]
fn tree_identity_2d0_text_area_foreign_tree_panics_debug() {
    let (_a, _scope_a, handle_a, mut b, _scope_b, _handle_b) = mount_pair(text_area_mount);
    handle_a.set_value(&mut b, "ajeno");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_container_foreign_tree_is_noop_release() {
    let (mut a, _scope_a, handle_a, mut b, _scope_b, handle_b) = mount_pair(container_mount);
    let before_b = snapshot(&b);
    handle_a.set_style(
        &mut b,
        Style {
            flex_grow: 1.5,
            ..Style::default()
        },
    );
    assert_eq!(snapshot(&b), before_b, "B no debe mutar");
    assert!(handle_b.alive(&b));

    let before_a = snapshot(&a);
    handle_a.set_style(
        &mut a,
        Style {
            flex_grow: 1.5,
            ..Style::default()
        },
    );
    assert_ne!(snapshot(&a), before_a, "con A el setter sí debe aplicarse");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_text_foreign_tree_is_noop_release() {
    let (mut a, _scope_a, handle_a, mut b, _scope_b, handle_b) = mount_pair(text_mount);
    let before_b = snapshot(&b);
    handle_a.set_text(&mut b, "ajeno");
    assert_eq!(snapshot(&b), before_b, "B no debe mutar");
    assert!(handle_b.alive(&b));

    let before_a = snapshot(&a);
    handle_a.set_text(&mut a, "propio");
    assert_ne!(snapshot(&a), before_a, "con A el setter sí debe aplicarse");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_text_field_foreign_tree_is_noop_release() {
    let (mut a, _scope_a, mut handle_a, mut b, _scope_b, handle_b) = mount_pair(text_field_mount);
    let before_b = snapshot(&b);
    handle_a.set_value(&mut b, "ajeno");
    assert_eq!(snapshot(&b), before_b, "B no debe mutar");
    assert_eq!(handle_b.value(&b), "A", "el valor de B sigue intacto");

    let before_a = snapshot(&a);
    handle_a.set_value(&mut a, "propio");
    assert_eq!(handle_a.value(&a), "propio");
    assert_ne!(snapshot(&a), before_a, "con A el setter sí debe aplicarse");
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_text_area_foreign_tree_is_noop_release() {
    let (mut a, _scope_a, handle_a, mut b, _scope_b, handle_b) = mount_pair(text_area_mount);
    let before_b = snapshot(&b);
    handle_a.set_value(&mut b, "ajeno");
    assert_eq!(snapshot(&b), before_b, "B no debe mutar");
    assert_eq!(handle_b.value(&b), "A", "el valor de B sigue intacto");

    let before_a = snapshot(&a);
    handle_a.set_value(&mut a, "propio");
    assert_eq!(handle_a.value(&a), "propio");
    assert_ne!(snapshot(&a), before_a, "con A el setter sí debe aplicarse");
}

#[test]
fn tree_identity_2d0_sizes() {
    println!(
        "size_of: ContainerHandle={} TextHandle={} TextFieldHandle={} TextAreaHandle={}",
        std::mem::size_of::<ContainerHandle>(),
        std::mem::size_of::<TextHandle>(),
        std::mem::size_of::<ui::controls::text_field::TextFieldHandle>(),
        std::mem::size_of::<ui::controls::text_area::TextAreaHandle>(),
    );
}

// ---------------------------------------------------------------------------
// I3a — vínculo de familia, bind/own_in/try_dismount y montajes directos.
// ---------------------------------------------------------------------------

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn node(tree: &mut WidgetTree, parent: WidgetId) -> WidgetId {
    tree.create_widget(Some(parent), Style::default(), Paint::None)
}

#[test]
fn tree_identity_2d0_scope_bind_is_idempotent_and_rejects_other_tree() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let root_a = root(&mut a);
    let _root_b = root(&mut b);
    let scope = Scope::new();

    assert_eq!(scope.tree(), None);
    scope.bind(&a).expect("primer bind");
    assert_eq!(scope.tree(), Some(a.id()));
    scope.bind(&a).expect("bind idempotente al mismo árbol");

    let error = scope.bind(&b).expect_err("otro árbol");
    assert_eq!(
        error,
        ui::ScopeBindError::TreeMismatch {
            expected: a.id(),
            found: b.id()
        }
    );
    assert_eq!(scope.tree(), Some(a.id()), "el vínculo no cambia");
    assert_eq!(scope.rejected_tree_operations(), 1);

    // Se puede seguir registrando en A.
    let id = node(&mut a, root_a);
    assert_eq!(scope.own_in(&a, id), Ok(id));
    assert_eq!(scope.stats().widgets, 1);
}

#[test]
fn tree_identity_2d0_scope_bind_disposed_is_rejected() {
    let mut a = WidgetTree::new();
    let _root_a = root(&mut a);
    let mut scope = Scope::new();
    scope.bind(&a).unwrap();
    scope.dismount(&mut a);
    assert_eq!(scope.bind(&a), Err(ui::ScopeBindError::Disposed));
    assert!(
        scope.tree().is_some(),
        "conserva el vínculo aunque esté muerto"
    );
    assert_eq!(scope.rejected_tree_operations(), 0);
}

#[test]
fn tree_identity_2d0_scope_child_binding_binds_parent_family() {
    let mut a = WidgetTree::new();
    let _root_a = root(&mut a);
    let parent = Scope::new();
    let child = parent.child();
    child.bind(&a).expect("el hijo vincula la familia");
    assert_eq!(parent.tree(), Some(a.id()));
    assert_eq!(child.tree(), Some(a.id()));

    let mut parent_mut = parent.clone();
    parent_mut.dismount(&mut a);
    assert!(child.disposed(), "desmontar el padre alcanza al hijo");
}

#[test]
fn tree_identity_2d0_scope_child_own_in_foreign_tree_does_not_register() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let _root_a = root(&mut a);
    let root_b = root(&mut b);
    let parent = Scope::new();
    parent.bind(&a).unwrap();
    let child = parent.child();
    let id_b = node(&mut b, root_b);

    let error = child.own_in(&b, id_b).expect_err("familia en A");
    assert_eq!(
        error,
        ui::ScopeBindError::TreeMismatch {
            expected: a.id(),
            found: b.id()
        }
    );
    assert_eq!(child.stats().widgets, 0, "no registra el nodo ajeno");
    assert_eq!(child.rejected_tree_operations(), 1);

    // El nodo sigue vivo en B y el desmonte de la familia no lo toca.
    let mut parent_mut = parent.clone();
    parent_mut.dismount(&mut a);
    assert!(b.contains(id_b));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_scope_dismount_foreign_tree_panics_debug() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let _root_a = root(&mut a);
    let _root_b = root(&mut b);
    let mut scope = Scope::new();
    scope.bind(&a).unwrap();
    scope.dismount(&mut b);
}

#[cfg(not(debug_assertions))]
#[test]
#[allow(deprecated)] // `own` a propósito: el test necesita un scope SIN vínculo.
fn tree_identity_2d0_scope_dismount_foreign_tree_is_noop_release() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let root_a = root(&mut a);
    let root_b = root(&mut b);
    let mut scope = Scope::new();
    scope.bind(&a).unwrap();
    let child = scope.child();
    let a_id = node(&mut a, root_a);
    let _ = scope.own(a_id);
    let b_id = node(&mut b, root_b);
    let runs = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let counter = runs.clone();
    scope.on_cleanup(move || counter.set(counter.get() + 1));

    scope.dismount(&mut b);

    assert!(a.contains(a_id), "A intacto");
    assert!(b.contains(b_id), "B intacto");
    assert!(scope.is_mounted(), "el scope sigue montado");
    assert!(!child.disposed(), "el subscope no se desmonta");
    assert_eq!(runs.get(), 0, "los cleanups no corren");
    assert_eq!(scope.rejected_tree_operations(), 1);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "scope sin procedencia")]
fn tree_identity_2d0_scope_dismount_unbound_panics_debug() {
    let mut tree = WidgetTree::new();
    let _root = root(&mut tree);
    let mut scope = Scope::new();
    scope.dismount(&mut tree);
}

#[cfg(not(debug_assertions))]
#[test]
#[allow(deprecated)] // `own` a propósito: el test necesita un scope SIN vínculo.
fn tree_identity_2d0_scope_dismount_unbound_is_noop_release() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    let id = node(&mut tree, root);
    let _ = scope.own(id);
    let runs = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let counter = runs.clone();
    scope.on_cleanup(move || counter.set(counter.get() + 1));

    scope.dismount(&mut tree);

    assert!(tree.contains(id));
    assert!(scope.is_mounted());
    assert_eq!(runs.get(), 0);
    assert_eq!(scope.rejected_tree_operations(), 1);
    assert_eq!(scope.tree(), None, "dismount no vincula");
}

#[test]
#[allow(deprecated)] // `own` a propósito: el test necesita un scope SIN vínculo.
fn tree_identity_2d0_scope_try_dismount_unbound_has_no_effects() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    let id = node(&mut tree, root);
    let _ = scope.own(id);
    let runs = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let counter = runs.clone();
    scope.on_cleanup(move || counter.set(counter.get() + 1));

    assert_eq!(
        scope.try_dismount(&mut tree),
        Err(ui::ScopeTreeError::Unbound)
    );
    assert!(tree.contains(id));
    assert!(scope.is_mounted());
    assert_eq!(runs.get(), 0);
    assert_eq!(scope.rejected_tree_operations(), 0);
    assert_eq!(scope.tree(), None);
}

#[test]
#[allow(deprecated)] // `own` a propósito: el test necesita un scope SIN vínculo.
fn tree_identity_2d0_scope_try_dismount_other_tree_has_no_effects() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let root_a = root(&mut a);
    let _root_b = root(&mut b);
    let mut scope = Scope::new();
    scope.bind(&a).unwrap();
    let id = node(&mut a, root_a);
    let _ = scope.own(id);

    assert_eq!(
        scope.try_dismount(&mut b),
        Err(ui::ScopeTreeError::TreeMismatch {
            expected: a.id(),
            found: b.id()
        })
    );
    assert!(a.contains(id));
    assert!(scope.is_mounted());
    assert_eq!(scope.rejected_tree_operations(), 0);
}

#[test]
fn tree_identity_2d0_scope_dismount_already_disposed_is_idempotent() {
    let mut a = WidgetTree::new();
    let _root_a = root(&mut a);
    let mut scope = Scope::new();
    scope.bind(&a).unwrap();
    scope.dismount(&mut a);
    scope.dismount(&mut a);
    assert_eq!(scope.try_dismount(&mut a), Ok(()));
    assert_eq!(scope.rejected_tree_operations(), 0);

    // Un árbol ajeno tampoco produce diagnóstico una vez desmontado.
    let mut b = WidgetTree::new();
    let _root_b = root(&mut b);
    scope.dismount(&mut b);
    assert_eq!(scope.try_dismount(&mut b), Ok(()));
    assert_eq!(scope.rejected_tree_operations(), 0);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_ui_context_foreign_scope_panics_debug() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let root_a = root(&mut a);
    let root_b = root(&mut b);
    let scope = Scope::new();
    scope.bind(&a).unwrap();
    let _ = ui::UiContext::new(&mut b, &scope, root_b);
    let _ = root_a;
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_ui_context_foreign_scope_returns_parent_not_found_release() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let root_a = root(&mut a);
    let root_b = root(&mut b);
    let scope = Scope::new();
    scope.bind(&a).unwrap();
    let len_a = a.len();
    let len_b = b.len();

    let result = ui::UiContext::new(&mut b, &scope, root_b);
    assert_eq!(
        result.err(),
        Some(ui::UiContextError::ParentNotFound(root_b))
    );
    assert_eq!(a.len(), len_a, "no crea nodos en A");
    assert_eq!(b.len(), len_b, "no crea nodos en B");
    let _ = root_a;
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_mount_container_foreign_scope_panics_debug() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let _root_a = root(&mut a);
    let _root_b = root(&mut b);
    let scope = Scope::new();
    scope.bind(&a).unwrap();
    let _ = mount_container(&mut b, &scope, None, ContainerProps::new(Style::default()));
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_mount_container_foreign_scope_is_dead_release() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let _root_a = root(&mut a);
    let _root_b = root(&mut b);
    let scope = Scope::new();
    scope.bind(&a).unwrap();
    let len_a = a.len();
    let len_b = b.len();

    let handle = mount_container(&mut b, &scope, None, ContainerProps::new(Style::default()));
    assert!(!handle.alive(&b));
    assert_eq!(a.len(), len_a, "A intacto");
    assert_eq!(b.len(), len_b, "B intacto");
    assert_eq!(scope.rejected_tree_operations(), 1);
}

// ---------------------------------------------------------------------------
// I3b — UiContext::try_new/try_root y UiMountError.
// ---------------------------------------------------------------------------

#[test]
fn tree_identity_2d0_mount_try_new_foreign_scope_reports_tree_mismatch() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let _root_a = root(&mut a);
    let root_b = root(&mut b);
    let scope = Scope::new();
    scope.bind(&a).unwrap();
    let len_a = a.len();
    let len_b = b.len();

    let result = ui::UiContext::try_new(&mut b, &scope, root_b);

    assert_eq!(
        result.err(),
        Some(ui::UiMountError::TreeMismatch {
            expected: a.id(),
            found: b.id()
        })
    );
    assert_eq!(a.len(), len_a, "no crea nodos en A");
    assert_eq!(b.len(), len_b, "no crea nodos en B");
    assert_eq!(scope.stats().widgets, 0, "no registra widgets en el scope");
    assert_eq!(scope.tree(), Some(a.id()), "el vínculo no cambia");
}

#[test]
fn tree_identity_2d0_mount_try_root_foreign_scope_reports_tree_mismatch() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let _root_a = root(&mut a);
    let _root_b = root(&mut b);
    let scope = Scope::new();
    scope.bind(&a).unwrap();
    let len_a = a.len();
    let len_b = b.len();

    let result = ui::UiContext::try_root(&mut b, &scope);

    assert_eq!(
        result.err(),
        Some(ui::UiMountError::TreeMismatch {
            expected: a.id(),
            found: b.id()
        })
    );
    assert_eq!(a.len(), len_a, "no crea nodos en A");
    assert_eq!(b.len(), len_b, "no crea nodos en B");
    assert_eq!(scope.stats().widgets, 0, "no registra widgets en el scope");
    assert_eq!(scope.tree(), Some(a.id()), "el vínculo no cambia");
}

#[test]
fn tree_identity_2d0_mount_disposed_scope_reports_scope_disposed() {
    let mut a = WidgetTree::new();
    let mut b = WidgetTree::new();
    let _root_a = root(&mut a);
    let root_b = root(&mut b);
    let mut scope = Scope::new();
    scope.bind(&a).unwrap();
    scope.dismount(&mut a);
    let len_b = b.len();

    let result = ui::UiContext::try_new(&mut b, &scope, root_b);
    assert_eq!(
        result.err(),
        Some(ui::UiMountError::Context(ui::UiContextError::ScopeDisposed))
    );
    assert_eq!(b.len(), len_b, "no crea nodos en B");

    let result = ui::UiContext::try_root(&mut b, &scope);
    assert_eq!(
        result.err(),
        Some(ui::UiMountError::Context(ui::UiContextError::ScopeDisposed))
    );
    assert_eq!(b.len(), len_b, "no crea nodos en B");
}

#[test]
fn tree_identity_2d0_mount_invalid_parent_reports_parent_not_found() {
    let mut tree = WidgetTree::new();
    let _root = root(&mut tree);
    let scope = Scope::new();
    let dangling = WidgetId::dangling();
    let len = tree.len();

    let result = ui::UiContext::try_new(&mut tree, &scope, dangling);

    assert_eq!(
        result.err(),
        Some(ui::UiMountError::Context(
            ui::UiContextError::ParentNotFound(dangling)
        ))
    );
    assert_eq!(tree.len(), len, "no crea nodos");
    assert_eq!(scope.tree(), None, "el fallo de padre no vincula");
}

#[test]
fn tree_identity_2d0_mount_try_root_without_root_reports_no_root() {
    let mut tree = WidgetTree::new();
    let scope = Scope::new();

    let result = ui::UiContext::try_root(&mut tree, &scope);

    assert_eq!(
        result.err(),
        Some(ui::UiMountError::Context(ui::UiContextError::NoRoot))
    );
    assert_eq!(tree.len(), 0, "no crea raíz");
    assert_eq!(scope.tree(), None, "el fallo de raíz no vincula");
}

#[test]
fn tree_identity_2d0_mount_try_new_ok_binds_scope() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    assert_eq!(scope.tree(), None, "scope sin vínculo antes del montaje");

    let cx = ui::UiContext::try_new(&mut tree, &scope, root).expect("contexto válido");
    assert_eq!(cx.parent(), root);
    drop(cx);

    assert_eq!(scope.tree(), Some(tree.id()), "try_new vincula el scope");
}

#[test]
fn tree_identity_2d0_mount_try_root_ok_binds_scope() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    assert_eq!(scope.tree(), None, "scope sin vínculo antes del montaje");

    let cx = ui::UiContext::try_root(&mut tree, &scope).expect("árbol con raíz");
    assert_eq!(cx.parent(), root);
    drop(cx);

    assert_eq!(scope.tree(), Some(tree.id()), "try_root vincula el scope");
}

// ---------------------------------------------------------------------------
// I4 — children_handles, ForeignTree y validación previa a set_children.
// ---------------------------------------------------------------------------

use ui::{ContainerMountError, TreeHandle};

#[test]
fn tree_identity_2d0_children_valid_handles_mount_in_order() {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let scope = Scope::new();
    let (one, two, container) = {
        let mut cx = ui::UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let one = cx.mount_text("uno", Style::default(), text_paint("uno", 14.0, COLOR));
        let two = cx.mount_text("dos", Style::default(), text_paint("dos", 14.0, COLOR));
        let container = cx.column().children_handles(&[&one, &two]).mount();
        (one, two, container)
    };

    assert!(container.alive(&tree));
    assert_eq!(
        tree.children(container.id()).to_vec(),
        vec![one.id(), two.id()],
        "los hijos conservan el orden de la lista"
    );
    assert_eq!(tree.parent(one.id()), Some(container.id()));
    assert_eq!(tree.parent(two.id()), Some(container.id()));
}

#[test]
fn tree_identity_2d0_children_foreign_handle_rejected_without_effects() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope_a = Scope::new();
    let (one, two) = {
        let mut cx = ui::UiContext::new(&mut a, &scope_a, root_a).expect("contexto válido");
        let one = cx.mount_text("uno", Style::default(), text_paint("uno", 14.0, COLOR));
        let two = cx.mount_text("dos", Style::default(), text_paint("dos", 14.0, COLOR));
        (one, two)
    };

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let scope_b = Scope::new();
    let foreign = {
        let mut cx = ui::UiContext::new(&mut b, &scope_b, root_b).expect("contexto válido");
        cx.mount_text("ajeno", Style::default(), text_paint("ajeno", 14.0, COLOR))
    };

    let len_a = a.len();
    let len_b = b.len();
    let parent_one = a.parent(one.id());
    let children_root = a.children(root_a).to_vec();

    let error = {
        let mut cx = ui::UiContext::new(&mut a, &scope_a, root_a).expect("contexto válido");
        match cx
            .column()
            .children_handles(&[&one, &foreign, &two])
            .try_mount_checked()
        {
            Ok(_) => panic!("un handle de B no debe montarse en A"),
            Err(error) => error,
        }
    };

    let ContainerMountError::ForeignTree(foreign_error) = error else {
        panic!("se esperaba ForeignTree, obtuve {error:?}");
    };
    assert_eq!(foreign_error.expected, a.id());
    assert_eq!(foreign_error.found, b.id());
    assert_eq!(foreign_error.index, 1);
    assert_eq!(a.len(), len_a, "A no crea nodos");
    assert_eq!(b.len(), len_b, "B no crea nodos");
    assert_eq!(
        a.parent(one.id()),
        parent_one,
        "el hijo válido no se re-parenta"
    );
    assert_eq!(a.children(root_a), children_root.as_slice());
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "hijo de otro árbol")]
fn tree_identity_2d0_children_foreign_handle_inherited_panics_debug() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope_a = Scope::new();
    let one = {
        let mut cx = ui::UiContext::new(&mut a, &scope_a, root_a).expect("contexto válido");
        cx.mount_text("uno", Style::default(), text_paint("uno", 14.0, COLOR))
    };

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let scope_b = Scope::new();
    let foreign = {
        let mut cx = ui::UiContext::new(&mut b, &scope_b, root_b).expect("contexto válido");
        cx.mount_text("ajeno", Style::default(), text_paint("ajeno", 14.0, COLOR))
    };

    let mut cx = ui::UiContext::new(&mut a, &scope_a, root_a).expect("contexto válido");
    let _ = cx.column().children_handles(&[&one, &foreign]).try_mount();
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_children_foreign_handle_inherited_is_rejected_release() {
    use std::cell::Cell;

    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope_a = Scope::new();
    let one = {
        let mut cx = ui::UiContext::new(&mut a, &scope_a, root_a).expect("contexto válido");
        cx.mount_text("uno", Style::default(), text_paint("uno", 14.0, COLOR))
    };

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let scope_b = Scope::new();
    let foreign = {
        let mut cx = ui::UiContext::new(&mut b, &scope_b, root_b).expect("contexto válido");
        cx.mount_text("ajeno", Style::default(), text_paint("ajeno", 14.0, COLOR))
    };

    let len_a = a.len();
    let ran = Cell::new(false);
    let handle = {
        let mut cx = ui::UiContext::new(&mut a, &scope_a, root_a).expect("contexto válido");
        cx.column()
            .children_handles(&[&one, &foreign])
            .children(|_| ran.set(true))
    };
    assert!(!ran.get(), "la closure no corre");
    assert!(!handle.alive(&a));
    assert_eq!(a.len(), len_a, "no crea nodos");
    assert_eq!(a.parent(one.id()), Some(root_a), "hijo válido intacto");

    let error = {
        let mut cx = ui::UiContext::new(&mut a, &scope_a, root_a).expect("contexto válido");
        cx.column()
            .children_handles(&[&one, &foreign])
            .try_mount()
            .expect_err("el rechazo heredado no monta")
    };
    assert_eq!(error, ui::UiContextError::InvalidChildren);
}

#[test]
fn tree_identity_2d0_children_dead_handle_rejected_without_effects() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope = Scope::new();
    let valid = {
        let mut cx = ui::UiContext::new(&mut a, &scope, root_a).expect("contexto válido");
        cx.mount_text("vivo", Style::default(), text_paint("vivo", 14.0, COLOR))
    };

    let mut dead_scope = Scope::new();
    let dead = mount_container(
        &mut a,
        &dead_scope,
        Some(root_a),
        ContainerProps::new(Style::default()),
    );
    dead_scope.dismount(&mut a);
    assert!(!dead.alive(&a), "el handle debe estar muerto");
    assert_eq!(dead.tree_id(), a.id(), "pero nació en este árbol");

    let len = a.len();
    let parent_valid = a.parent(valid.id());
    let error = {
        let mut cx = ui::UiContext::new(&mut a, &scope, root_a).expect("contexto válido");
        match cx
            .column()
            .children_handles(&[&valid, &dead])
            .try_mount_checked()
        {
            Ok(_) => panic!("un handle muerto no debe montarse"),
            Err(error) => error,
        }
    };

    let ContainerMountError::DeadChild { index } = error else {
        panic!("se esperaba DeadChild, obtuve {error:?}");
    };
    assert_eq!(index, 1);
    assert_eq!(a.len(), len, "no crea nodos");
    assert_eq!(a.parent(valid.id()), parent_valid, "hijo válido intacto");
}

/// Fija la limitación de `children_ids` (§5.8): un id crudo de A puede
/// existir como homólogo en B y se enlaza SIN detección.
#[test]
fn tree_identity_2d0_children_ids_raw_homonym_links_other_tree_node_without_detection() {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let scope_a = Scope::new();
    let text_a = {
        let mut cx = ui::UiContext::new(&mut a, &scope_a, root_a).expect("contexto válido");
        cx.mount_text("A", Style::default(), text_paint("A", 14.0, COLOR))
    };

    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    let scope_b = Scope::new();
    let text_b = {
        let mut cx = ui::UiContext::new(&mut b, &scope_b, root_b).expect("contexto válido");
        cx.mount_text("B", Style::default(), text_paint("B", 14.0, COLOR))
    };

    assert_ne!(a.id(), b.id());
    assert_eq!(text_a.id(), text_b.id(), "los ids crudos colisionan");

    let container = {
        let mut cx = ui::UiContext::new(&mut b, &scope_b, root_b).expect("contexto válido");
        cx.column().children_ids(vec![text_a.id()]).mount()
    };

    assert_eq!(
        b.children(container.id()).to_vec(),
        vec![text_b.id()],
        "enlaza el homólogo de B, no el nodo de A"
    );
    assert_eq!(b.parent(text_b.id()), Some(container.id()));
    assert_eq!(a.parent(text_a.id()), Some(root_a), "A no se toca");
}

// ---------------------------------------------------------------------------
// I6 — destrucción y recreación (§5.10) y foco desde handles.
// ---------------------------------------------------------------------------

/// Árbol A destruido y árbol C nuevo montado con las mismas inserciones.
struct Recreated {
    tree_a_id: engine::tree::TreeId,
    scope_a: Scope,
    container_a: ContainerHandle,
    text_a: TextHandle,
    c: WidgetTree,
    scope_c: Scope,
    container_c: ContainerHandle,
    text_c: TextHandle,
}

fn recreated_tree() -> Recreated {
    let mut a = WidgetTree::new();
    let scope_a = Scope::new();
    let container_a = mount_container(
        &mut a,
        &scope_a,
        None,
        ContainerProps::new(Style::default()),
    );
    let text_a = mount_text(
        &mut a,
        &scope_a,
        Some(container_a.id()),
        "A",
        Style::default(),
        text_paint("A", 14.0, COLOR),
    );
    let tree_a_id = a.id();
    drop(a);

    let mut c = WidgetTree::new();
    let scope_c = Scope::new();
    let container_c = mount_container(
        &mut c,
        &scope_c,
        None,
        ContainerProps::new(Style::default()),
    );
    let text_c = mount_text(
        &mut c,
        &scope_c,
        Some(container_c.id()),
        "A",
        Style::default(),
        text_paint("A", 14.0, COLOR),
    );

    Recreated {
        tree_a_id,
        scope_a,
        container_a,
        text_a,
        c,
        scope_c,
        container_c,
        text_c,
    }
}

#[test]
fn tree_identity_2d0_recreate_handles_do_not_revive_in_new_tree() {
    let f = recreated_tree();
    assert_ne!(f.c.id(), f.tree_a_id, "C tiene un TreeId nuevo");
    assert_eq!(
        f.container_a.id(),
        f.container_c.id(),
        "las inserciones producen el mismo WidgetId crudo"
    );
    assert_eq!(f.text_a.id(), f.text_c.id());
    assert_eq!(f.scope_c.tree(), Some(f.c.id()));

    assert!(!f.container_a.alive(&f.c), "el handle de A no revive en C");
    assert!(!f.text_a.alive(&f.c));
    assert!(f.container_c.alive(&f.c), "el handle propio de C sí vive");
    assert!(f.text_c.alive(&f.c));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_recreate_scope_dismount_foreign_tree_panics_debug() {
    let mut f = recreated_tree();
    f.scope_a.dismount(&mut f.c);
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_recreate_scope_dismount_foreign_tree_is_noop_release() {
    use std::cell::Cell;
    use std::rc::Rc;

    let mut f = recreated_tree();
    let runs = Rc::new(Cell::new(0usize));
    let counter = Rc::clone(&runs);
    f.scope_a.on_cleanup(move || counter.set(counter.get() + 1));
    let before = snapshot(&f.c);
    let len_c = f.c.len();

    f.scope_a.dismount(&mut f.c);

    assert_eq!(snapshot(&f.c), before, "C no cambia");
    assert_eq!(f.c.len(), len_c);
    assert!(
        f.c.contains(f.container_a.id()),
        "el homólogo de C sigue vivo"
    );
    assert!(f.c.contains(f.text_a.id()));
    assert!(f.scope_a.is_mounted(), "el scope de A no se desmonta");
    assert_eq!(runs.get(), 0, "los cleanups no corren");
    assert_eq!(f.scope_a.rejected_tree_operations(), 1);
}

#[test]
fn tree_identity_2d0_recreate_scope_try_dismount_reports_tree_mismatch() {
    let mut f = recreated_tree();
    let c_id = f.c.id();
    let len_c = f.c.len();

    assert_eq!(
        f.scope_a.try_dismount(&mut f.c),
        Err(ui::ScopeTreeError::TreeMismatch {
            expected: f.tree_a_id,
            found: c_id
        })
    );
    assert_eq!(f.c.len(), len_c, "C no cambia");
    assert!(f.c.contains(f.container_a.id()));
    assert!(f.scope_a.is_mounted());
    assert_eq!(f.scope_a.rejected_tree_operations(), 0);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "handle de otro árbol")]
fn tree_identity_2d0_recreate_focus_foreign_tree_panics_debug() {
    let (_a, _scope_a, mut handle_a, mut b, _scope_b, _handle_b) = mount_pair(text_field_mount);
    handle_a.focus(&mut b);
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_recreate_focus_foreign_tree_is_noop_release() {
    let (mut a, _scope_a, mut handle_a, mut b, _scope_b, handle_b) = mount_pair(text_field_mount);
    assert_eq!(b.focused(), None);

    handle_a.focus(&mut b);

    assert_eq!(b.focused(), None, "B no se enfoca");
    assert_eq!(handle_b.value(&b), "A", "el campo de B sigue intacto");

    handle_a.focus(&mut a);
    assert_eq!(a.focused(), Some(handle_a.id()), "con A sí enfoca");
}

// ---------------------------------------------------------------------------
// 2D.0 §5.7 — montajes de editor rechazados por `TreeMismatch` (sin scratch).
// ---------------------------------------------------------------------------

/// Árbol A con un scope ya vinculado, árbol B ajeno y un parent de A distinto
/// del root (para cubrir ambas variantes de `parent`).
fn editor_foreign_scope() -> (WidgetTree, WidgetId, Scope, WidgetTree, WidgetId, WidgetId) {
    let mut a = WidgetTree::new();
    let root_a = root(&mut a);
    let parent_a = node(&mut a, root_a);
    let scope = Scope::new();
    scope.bind(&a).expect("vincular el scope a A");
    let mut b = WidgetTree::new();
    let root_b = root(&mut b);
    (a, root_a, scope, b, root_b, parent_a)
}

fn editor_field(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: WidgetId,
) -> ui::controls::text_field::TextFieldHandle {
    mount_text_field(
        tree,
        scope,
        ctx,
        Some(parent),
        TextFieldProps {
            initial_value: "A".to_owned(),
            ..Default::default()
        },
    )
}

fn editor_area(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: WidgetId,
) -> ui::controls::text_area::TextAreaHandle {
    mount_text_area(tree, scope, ctx, Some(parent), TextAreaProps::new("A"))
}

fn editor_selectable(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: WidgetId,
) -> ui::controls::selectable_text::SelectableTextHandle {
    mount_selectable_text(
        tree,
        scope,
        ctx,
        Some(parent),
        SelectableTextProps {
            text: "A".to_owned(),
            ..Default::default()
        },
    )
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_editor_rejected_mounts_are_dead_without_effects_release() {
    let (a, root_a, scope, mut b, root_b, parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let len_a = a.len();
    let len_b = b.len();
    let _ = root_a;

    for parent in [root_b, parent_a] {
        let mut field = editor_field(&mut b, &scope, &ctx, parent);
        assert_eq!(field.widget_id(), WidgetId::dangling());
        assert_eq!(field.tree_id(), b.id(), "conserva el TreeId recibido");
        assert_eq!(field.value(&b), "", "handle muerto sin valor");
        field.set_value(&mut b, "ajeno");
        field.focus(&mut b);
        assert_eq!(field.placeholder(), "");
        assert_eq!(field.selection(), None);
        assert_eq!(field.caret(), 0);
        assert!(!field.copy(&mut b));

        let area = editor_area(&mut b, &scope, &ctx, parent);
        assert_eq!(area.widget_id(), WidgetId::dangling());
        assert_eq!(area.tree_id(), b.id());
        assert_eq!(area.value(&b), "");
        area.set_value(&mut b, "ajeno");
        area.focus(&mut b);
        assert_eq!(area.placeholder(), "");
        assert_eq!(area.selection(), None);
        assert_eq!(area.caret(), 0);
        assert!(!area.copy(&mut b));

        let selectable = editor_selectable(&mut b, &scope, &ctx, parent);
        assert_eq!(selectable.widget_id(), WidgetId::dangling());
        assert_eq!(selectable.tree_id(), b.id());
        assert_eq!(selectable.text(), "");
        selectable.set_text(&mut b, "ajeno");
        selectable.clear_selection(&mut b);
        assert_eq!(selectable.selection(), None);
        assert_eq!(selectable.selected_text(), "");
        assert!(!selectable.alive(&b));
    }

    assert_eq!(a.len(), len_a, "A no crea nodos");
    assert_eq!(b.len(), len_b, "B no crea nodos");
    assert_eq!(scope.stats().widgets, 0, "el scope no registra widgets");
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_editor_text_field_foreign_parent_b_panics_debug() {
    let (_a, _root_a, scope, mut b, root_b, _parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let _ = editor_field(&mut b, &scope, &ctx, root_b);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_editor_text_field_foreign_parent_a_panics_debug() {
    let (_a, _root_a, scope, mut b, _root_b, parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let _ = editor_field(&mut b, &scope, &ctx, parent_a);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_editor_text_area_foreign_parent_b_panics_debug() {
    let (_a, _root_a, scope, mut b, root_b, _parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let _ = editor_area(&mut b, &scope, &ctx, root_b);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_editor_text_area_foreign_parent_a_panics_debug() {
    let (_a, _root_a, scope, mut b, _root_b, parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let _ = editor_area(&mut b, &scope, &ctx, parent_a);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_editor_selectable_foreign_parent_b_panics_debug() {
    let (_a, _root_a, scope, mut b, root_b, _parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let _ = editor_selectable(&mut b, &scope, &ctx, root_b);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_editor_selectable_foreign_parent_a_panics_debug() {
    let (_a, _root_a, scope, mut b, _root_b, parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let _ = editor_selectable(&mut b, &scope, &ctx, parent_a);
}

/// Árbol con un scope ya desmontado (terminal, caso legítimo 2A/2B).
fn editor_disposed_scope() -> (WidgetTree, WidgetId, Scope) {
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    scope.bind(&tree).expect("vincular el scope");
    scope.dismount(&mut tree);
    (tree, root, scope)
}

/// Scope desmontado: los tres editores devuelven un handle muerto sin crear
/// nodos ni recursos, en debug y release, con `parent` propio y `None`.
#[test]
fn tree_identity_2d0_editor_disposed_scope_mounts_are_dead() {
    let (mut tree, root, scope) = editor_disposed_scope();
    let ctx = ContextStore::new();
    let len = tree.len();
    let expected_tree = tree.id();

    for parent in [Some(root), None] {
        let mut field = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            parent,
            TextFieldProps {
                initial_value: "A".to_owned(),
                ..Default::default()
            },
        );
        assert_eq!(field.widget_id(), WidgetId::dangling());
        assert_eq!(field.tree_id(), expected_tree);
        assert!(!field.is_enabled(), "un handle muerto no está habilitado");
        assert!(!field.is_editable(), "un handle muerto no es editable");
        assert_eq!(field.value(&tree), "");
        field.set_value(&mut tree, "ajeno");
        field.focus(&mut tree);
        assert_eq!(field.selection(), None);
        assert!(!field.copy(&mut tree));

        let area = mount_text_area(&mut tree, &scope, &ctx, parent, TextAreaProps::new("A"));
        assert_eq!(area.widget_id(), WidgetId::dangling());
        assert_eq!(area.tree_id(), expected_tree);
        assert!(!area.is_enabled());
        assert!(!area.is_editable());
        assert_eq!(area.value(&tree), "");
        area.set_value(&mut tree, "ajeno");
        area.focus(&mut tree);
        assert_eq!(area.selection(), None);

        let selectable = mount_selectable_text(
            &mut tree,
            &scope,
            &ctx,
            parent,
            SelectableTextProps {
                text: "A".to_owned(),
                ..Default::default()
            },
        );
        assert_eq!(selectable.widget_id(), WidgetId::dangling());
        assert_eq!(selectable.tree_id(), expected_tree);
        assert_eq!(selectable.text(), "");
        selectable.set_text(&mut tree, "ajeno");
        selectable.clear_selection(&mut tree);
        assert_eq!(selectable.selection(), None);
        assert!(!selectable.alive(&tree));
    }

    assert_eq!(tree.len(), len, "el scope desmontado no crea nodos");
    assert_eq!(scope.stats().widgets, 0);
}

/// Un handle muerto usado con un TERCER árbol no debe disparar el
/// `debug_assert` de identidad: todos sus métodos son no-op silenciosos.
#[test]
fn tree_identity_2d0_editor_dead_handle_third_tree_is_noop_debug_and_release() {
    let (mut a, _root_a, scope) = editor_disposed_scope();
    let ctx = ContextStore::new();
    let mut third = WidgetTree::new();
    let third_root = root(&mut third);

    let mut field = mount_text_field(
        &mut a,
        &scope,
        &ctx,
        Some(third_root),
        TextFieldProps {
            initial_value: "A".to_owned(),
            ..Default::default()
        },
    );
    field.set_value(&mut third, "ajeno");
    field.focus(&mut third);
    field.set_enabled(&mut third, false);
    field.set_placeholder(&mut third, "x");
    field.set_selection(&mut third, 0, 1);
    assert_eq!(field.value(&third), "");
    assert!(!field.is_enabled());
    assert!(!field.is_editable());

    let area = mount_text_area(
        &mut a,
        &scope,
        &ctx,
        Some(third_root),
        TextAreaProps::new("A"),
    );
    area.set_value(&mut third, "ajeno");
    area.focus(&mut third);
    area.set_enabled(&mut third, false);
    area.set_placeholder(&mut third, "x");
    area.set_selection(&mut third, 0, 1);
    assert_eq!(area.value(&third), "");
    assert!(!area.is_enabled());
    assert!(!area.is_editable());

    let selectable = mount_selectable_text(
        &mut a,
        &scope,
        &ctx,
        Some(third_root),
        SelectableTextProps {
            text: "A".to_owned(),
            ..Default::default()
        },
    );
    selectable.set_text(&mut third, "ajeno");
    selectable.clear_selection(&mut third);
    assert_eq!(selectable.text(), "");
    assert_eq!(selectable.selection(), None);
}

fn control_button(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: WidgetId,
) -> ui::controls::button::ButtonHandle {
    mount_button(
        tree,
        scope,
        ctx,
        Some(parent),
        ButtonProps {
            label: "A".to_owned(),
            variant: Default::default(),
            disabled: false,
            on_activate: None,
        },
    )
}

fn control_checkbox(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: WidgetId,
) -> ui::controls::checkbox::CheckboxHandle {
    mount_checkbox_uncontrolled(tree, scope, ctx, Some(parent), "A", false, None)
}

/// Scope desmontado: botón y checkbox devuelven un handle muerto sin crear
/// nodos ni recursos, en debug y release, con `parent` propio y `None`.
#[test]
fn tree_identity_2d0_control_disposed_scope_mounts_are_dead() {
    let (mut tree, root, scope) = editor_disposed_scope();
    let ctx = ContextStore::new();
    let len = tree.len();
    let expected_tree = tree.id();

    for parent in [Some(root), None] {
        let mut button = mount_button(
            &mut tree,
            &scope,
            &ctx,
            parent,
            ButtonProps {
                label: "A".to_owned(),
                variant: Default::default(),
                disabled: false,
                on_activate: None,
            },
        );
        assert_eq!(button.widget_id(), WidgetId::dangling());
        assert_eq!(button.tree_id(), expected_tree);
        button.set_label(&mut tree, "B");
        button.set_disabled(&mut tree, true);
        button.activate();
        let mut store = SemanticStore::default();
        button.describe_semantics(&mut store);
        assert!(store.semantic(button.id()).is_none());

        let mut checkbox =
            mount_checkbox_uncontrolled(&mut tree, &scope, &ctx, parent, "A", false, None);
        assert_eq!(checkbox.widget_id(), WidgetId::dangling());
        assert_eq!(checkbox.tree_id(), expected_tree);
        checkbox.toggle();
        assert!(!checkbox.is_checked());
        checkbox.set_disabled(&mut tree, true);
        let mut store = SemanticStore::default();
        checkbox.describe_semantics(&mut store);
        assert!(store.semantic(checkbox.id()).is_none());
    }

    assert_eq!(tree.len(), len, "el scope desmontado no crea nodos");
    assert_eq!(scope.stats().widgets, 0);
}

/// Handles muertos de botón/checkbox usados con un TERCER árbol: no-op sin
/// `debug_assert` ni panic.
#[test]
fn tree_identity_2d0_control_dead_handle_third_tree_is_noop_debug_and_release() {
    let (mut a, _root_a, scope) = editor_disposed_scope();
    let ctx = ContextStore::new();
    let mut third = WidgetTree::new();
    let third_root = root(&mut third);

    let mut button = control_button(&mut a, &scope, &ctx, third_root);
    button.set_label(&mut third, "B");
    button.set_disabled(&mut third, true);
    button.set_hover(&mut third, true);
    button.set_pressed(&mut third, true);
    button.activate();
    let mut store = SemanticStore::default();
    button.describe_semantics(&mut store);
    assert!(store.semantic(button.id()).is_none());

    let mut checkbox = control_checkbox(&mut a, &scope, &ctx, third_root);
    checkbox.set_disabled(&mut third, true);
    checkbox.toggle();
    let mut store = SemanticStore::default();
    checkbox.describe_semantics(&mut store);
    assert!(store.semantic(checkbox.id()).is_none());
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_button_foreign_scope_panics_debug() {
    let (_a, _root_a, scope, mut b, root_b, _parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let _ = control_button(&mut b, &scope, &ctx, root_b);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "otro árbol")]
fn tree_identity_2d0_checkbox_foreign_scope_panics_debug() {
    let (_a, _root_a, scope, mut b, root_b, _parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let _ = control_checkbox(&mut b, &scope, &ctx, root_b);
}

#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_control_rejected_mounts_are_dead_without_effects_release() {
    let (a, _root_a, scope, mut b, root_b, parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();
    let len_a = a.len();
    let len_b = b.len();

    for parent in [root_b, parent_a] {
        let mut button = control_button(&mut b, &scope, &ctx, parent);
        assert_eq!(button.widget_id(), WidgetId::dangling());
        assert_eq!(button.tree_id(), b.id());
        button.set_label(&mut b, "B");
        button.activate();

        let mut checkbox = control_checkbox(&mut b, &scope, &ctx, parent);
        assert_eq!(checkbox.widget_id(), WidgetId::dangling());
        assert_eq!(checkbox.tree_id(), b.id());
        checkbox.toggle();
        checkbox.set_disabled(&mut b, true);
    }

    assert_eq!(a.len(), len_a, "A no crea nodos");
    assert_eq!(b.len(), len_b, "B no crea nodos");
}

/// El montaje rechazado NO debe consumir un `TreeId` (antes creaba un
/// `WidgetTree` scratch). Crear X, montar rechazado, crear Y: `Y == X + 1`.
///
/// El asignador de `TreeId` es de proceso y otros tests del mismo binario
/// pueden crear árboles en paralelo, así que este test está pensado para
/// ejecutarse con `--test-threads=1` (comando documentado en la revisión). Si
/// otro hilo interfiere, se reintenta mientras el salto sea > 1: un consumo
/// real del montaje produce salto 2 de forma persistente y falla.
#[cfg(not(debug_assertions))]
#[test]
fn tree_identity_2d0_editor_rejected_mount_does_not_consume_tree_id() {
    let (_a, _root_a, scope, mut b, root_b, parent_a) = editor_foreign_scope();
    let ctx = ContextStore::new();

    let mut last_gap = 0;
    for _ in 0..64 {
        let x = WidgetTree::new();
        let x_id = x.id().get();

        let _ = editor_field(&mut b, &scope, &ctx, root_b);
        let _ = editor_area(&mut b, &scope, &ctx, parent_a);
        let _ = editor_selectable(&mut b, &scope, &ctx, root_b);

        let y = WidgetTree::new();
        last_gap = y.id().get().saturating_sub(x_id);
        if last_gap == 1 {
            return;
        }
    }
    panic!("el montaje rechazado consumió TreeId(s): salto persistente {last_gap}, se esperaba 1");
}
