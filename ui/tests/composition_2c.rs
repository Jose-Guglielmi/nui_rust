//! U2 — patrones de composición 2C usando SOLO la API pública existente.
//!
//! Cada componente es una función `fn(ui: &mut UiContext<'_>, props) -> H`.
//! Los tests verifican conteos exactos de nodos, padres, orden y ownership por
//! `Scope`, sin introducir APIs nuevas ni wrappers artificiales.

use std::cell::Cell;
use std::rc::Rc;

use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::compose::{ContainerHandle, TextHandle};
use ui::controls::text_field::TextFieldHandle;
use ui::{ContextStore, Scope, UiContext, UiContextError};

fn text_content(tree: &WidgetTree, id: WidgetId) -> String {
    match tree.paint(id) {
        Paint::Text { content, .. } => content.clone(),
        other => panic!("el nodo {id:?} no es un texto: {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 1. Props propias, prestadas, opcionales, Default y callback no clonable.
// ---------------------------------------------------------------------------

/// Props con campos prestados (`&str`), propios (`String`) y opcionales.
struct CardProps<'a> {
    title: &'a str,
    subtitle: Option<&'a str>,
    owned_note: String,
    padding: f32,
}

impl Default for CardProps<'_> {
    fn default() -> Self {
        Self {
            title: "por defecto",
            subtitle: None,
            owned_note: String::new(),
            padding: 4.0,
        }
    }
}

fn card<'a>(ui: &mut UiContext<'_>, props: CardProps<'a>) -> ContainerHandle {
    let CardProps {
        title,
        subtitle,
        owned_note,
        padding,
    } = props;
    ui.column().padding(padding).gap(4.0).children(|ui| {
        let _ = ui.text(title).bold().mount();
        if let Some(subtitle) = subtitle {
            let _ = ui.text(subtitle).mount();
        }
        if !owned_note.is_empty() {
            let _ = ui.text(owned_note).mount();
        }
    })
}

/// Valor capturado deliberadamente sin `Clone`.
struct NonClone(Rc<Cell<u32>>);

/// Botón con callback consumible (`FnMut`) y `'static`.
fn action_button(
    ui: &mut UiContext<'_>,
    label: &str,
    mut on_click: impl FnMut() + 'static,
) -> ContainerHandle {
    ui.row()
        .padding_x(12.0)
        .padding_y(6.0)
        .radius(6.0)
        .on_click(Box::new(move |_, _| on_click()))
        .children(|ui| {
            let _ = ui.text(label).mount();
        })
}

#[test]
fn props_owned_borrowed_optional_default_and_non_clone_callback() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let title = String::from("Título prestado");
    let subtitle = String::from("Subtítulo prestado");
    let hits = Rc::new(Cell::new(0_u32));

    let (full, defaulted, button) = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let full = card(
            &mut cx,
            CardProps {
                title: &title,
                subtitle: Some(&subtitle),
                owned_note: String::from("propia"),
                padding: 6.0,
            },
        );
        let defaulted = card(&mut cx, CardProps::default());
        let token = NonClone(Rc::clone(&hits));
        let button = action_button(&mut cx, "Pulsa", move || {
            token.0.set(token.0.get() + 1);
        });
        (full, defaulted, button)
    };

    assert_eq!(tree.len(), 9, "raíz + 3 raíces + 5 textos");
    assert_eq!(
        tree.children(full.id()).len(),
        3,
        "título + subtítulo + propia"
    );
    assert_eq!(
        text_content(&tree, tree.children(full.id())[0]),
        "Título prestado"
    );
    assert_eq!(
        text_content(&tree, tree.children(full.id())[1]),
        "Subtítulo prestado"
    );
    assert_eq!(text_content(&tree, tree.children(full.id())[2]), "propia");

    assert_eq!(
        tree.children(defaulted.id()).len(),
        1,
        "Default: sin opcional"
    );
    assert_eq!(
        text_content(&tree, tree.children(defaulted.id())[0]),
        "por defecto"
    );
    assert_eq!(tree.parent(button.id()), Some(root));

    assert_eq!(hits.get(), 0);
    assert!(
        tree.try_invoke_on_click(button.id()),
        "el callback está registrado"
    );
    assert_eq!(hits.get(), 1, "el FnMut no clonable se invocó");
    assert!(button.alive(&tree));
}

// ---------------------------------------------------------------------------
// 2. Variantes por enum + match en montaje.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Primary,
    Secondary,
    Danger,
}

fn tone_color(tone: Tone) -> [f32; 4] {
    match tone {
        Tone::Primary => [0.16, 0.45, 0.90, 1.0],
        Tone::Secondary => [0.35, 0.38, 0.45, 1.0],
        Tone::Danger => [0.85, 0.22, 0.20, 1.0],
    }
}

fn tag(ui: &mut UiContext<'_>, label: &str, tone: Tone) -> ContainerHandle {
    ui.container()
        .background(tone_color(tone))
        .padding_x(8.0)
        .padding_y(4.0)
        .radius(4.0)
        .children(|ui| {
            let _ = ui.text(label).color([1.0, 1.0, 1.0, 1.0]).mount();
        })
}

#[test]
fn variant_enum_selects_mount_branch() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let tones = [Tone::Primary, Tone::Secondary, Tone::Danger];
    let labels = ["primario", "secundario", "peligro"];

    let tags = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        [
            tag(&mut cx, labels[0], tones[0]),
            tag(&mut cx, labels[1], tones[1]),
            tag(&mut cx, labels[2], tones[2]),
        ]
    };

    assert_eq!(tree.children(root).len(), 3);
    assert_eq!(tree.len(), 7, "raíz + 3 tags + 3 textos");
    for (index, handle) in tags.iter().enumerate() {
        assert_eq!(tree.parent(handle.id()), Some(root));
        assert_eq!(
            tree.paint(handle.id()),
            &Paint::Solid {
                color: tone_color(tones[index])
            }
        );
        let children = tree.children(handle.id());
        assert_eq!(children.len(), 1, "cada variante monta un solo texto");
        assert_eq!(text_content(&tree, children[0]), labels[index]);
    }
}

// ---------------------------------------------------------------------------
// 3. Slots FnOnce: uno, múltiples, opcional y anidados.
// ---------------------------------------------------------------------------

fn panel<F>(ui: &mut UiContext<'_>, body: F) -> ContainerHandle
where
    F: FnOnce(&mut UiContext<'_>),
{
    ui.container().children(body)
}

fn section<H, B>(
    ui: &mut UiContext<'_>,
    header: impl FnOnce(&mut UiContext<'_>) -> H,
    body: impl FnOnce(&mut UiContext<'_>) -> B,
) -> Result<(ContainerHandle, (H, B)), UiContextError> {
    ui.column().gap(8.0).children_with(|ui| {
        let header = header(ui);
        let body = body(ui);
        (header, body)
    })
}

fn optional_panel<F>(ui: &mut UiContext<'_>, body: Option<F>) -> ContainerHandle
where
    F: FnOnce(&mut UiContext<'_>),
{
    ui.container().children(|ui| {
        if let Some(body) = body {
            body(ui);
        }
    })
}

fn nested_slots(ui: &mut UiContext<'_>) -> ContainerHandle {
    panel(ui, |ui| {
        let _ = panel(ui, |ui| {
            let _ = ui.text("A").mount();
        });
        let _ = panel(ui, |ui| {
            let _ = ui.text("B").mount();
            let _ = ui.text("C").mount();
        });
    })
}

#[test]
fn slots_single_multiple_optional_nested_parent_and_scope() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();

    let (single, multiple, opt_some, opt_none, nested) = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let single = panel(&mut cx, |ui| {
            let _ = ui.text("single").mount();
        });
        let (multiple, (header, body)) = section(
            &mut cx,
            |ui| ui.text("H").mount(),
            |ui| ui.text("B").mount(),
        )
        .expect("sección montada");
        assert_eq!(text_content(cx.tree(), header.id()), "H");
        assert_eq!(text_content(cx.tree(), body.id()), "B");
        let opt_some = optional_panel(
            &mut cx,
            Some(|ui: &mut UiContext<'_>| {
                let _ = ui.text("opt").mount();
            }),
        );
        let opt_none = optional_panel(&mut cx, None::<fn(&mut UiContext<'_>)>);
        let nested = nested_slots(&mut cx);
        (single, multiple, opt_some, opt_none, nested)
    };

    assert_eq!(tree.children(root).len(), 5, "cinco componentes hermanos");
    assert_eq!(
        tree.children(root),
        &[
            single.id(),
            multiple.id(),
            opt_some.id(),
            opt_none.id(),
            nested.id()
        ]
    );
    assert_eq!(tree.len(), 15, "raíz + 5 raíces + 9 nodos internos");

    let single_child = tree.children(single.id())[0];
    assert_eq!(tree.parent(single_child), Some(single.id()));
    assert_eq!(text_content(&tree, single_child), "single");

    let multi_children = tree.children(multiple.id());
    assert_eq!(multi_children.len(), 2, "header y body, sin nodos extra");
    assert_eq!(tree.parent(multi_children[0]), Some(multiple.id()));
    assert_eq!(tree.parent(multi_children[1]), Some(multiple.id()));

    assert_eq!(tree.children(opt_some.id()).len(), 1);
    assert_eq!(tree.children(opt_none.id()).len(), 0, "None no monta nodo");
    assert_eq!(
        tree.parent(tree.children(opt_some.id())[0]),
        Some(opt_some.id())
    );

    let nested_children = tree.children(nested.id());
    assert_eq!(nested_children.len(), 2, "dos paneles anidados");
    let first_panel = nested_children[0];
    let second_panel = nested_children[1];
    assert_eq!(tree.parent(first_panel), Some(nested.id()));
    assert_eq!(tree.parent(second_panel), Some(nested.id()));
    let first_text = tree.children(first_panel)[0];
    assert_eq!(tree.parent(first_text), Some(first_panel));
    assert_eq!(text_content(&tree, first_text), "A");
    let second_children = tree.children(second_panel);
    assert_eq!(second_children.len(), 2);
    assert_eq!(tree.parent(second_children[0]), Some(second_panel));
    assert_eq!(tree.parent(second_children[1]), Some(second_panel));
    assert_eq!(text_content(&tree, second_children[0]), "B");
    assert_eq!(text_content(&tree, second_children[1]), "C");

    scope.dismount(&mut tree);
    for handle in [&single, &multiple, &opt_some, &opt_none, &nested] {
        assert!(!handle.alive(&tree), "todos pertenecen al Scope vigente");
    }
    assert!(!tree.contains(first_panel) && !tree.contains(second_panel));
    assert!(tree.children(root).is_empty());
    assert_eq!(tree.len(), 1, "solo queda la raíz no owned");
}

// ---------------------------------------------------------------------------
// 4. Retorno de valores/handles y Result anidado.
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum SlotError {
    Empty,
}

fn try_section<T, E>(
    ui: &mut UiContext<'_>,
    slot: impl FnOnce(&mut UiContext<'_>) -> Result<T, E>,
) -> Result<(ContainerHandle, Result<T, E>), UiContextError> {
    ui.column().children_with(slot)
}

#[test]
fn children_with_returns_values_and_nested_result() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();

    let ok_result = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        try_section(&mut cx, |ui| Ok::<_, SlotError>(ui.text("ok").mount()))
    };
    let (ok_root, inner_ok) = ok_result.expect("el Result externo es Ok");
    let inner_ok = inner_ok.expect("el slot devolvió Ok");
    assert_eq!(tree.children(ok_root.id()).len(), 1);
    assert_eq!(text_content(&tree, inner_ok.id()), "ok");
    assert_eq!(tree.parent(inner_ok.id()), Some(ok_root.id()));

    let err_result = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        try_section(&mut cx, |_ui| {
            Err::<TextHandle, SlotError>(SlotError::Empty)
        })
    };
    let (err_root, inner_err) = err_result.expect("un error del slot NO es UiContextError");
    assert!(matches!(inner_err, Err(SlotError::Empty)));
    assert_eq!(tree.children(err_root.id()).len(), 0);
    assert!(
        tree.contains(err_root.id()),
        "el contenedor sí quedó montado"
    );

    assert_eq!(tree.len(), 4, "raíz + 2 contenedores + 1 texto");
}

// ---------------------------------------------------------------------------
// 5. Hermanos sin contenedor.
// ---------------------------------------------------------------------------

fn label_pair(ui: &mut UiContext<'_>, a: &str, b: &str) -> (TextHandle, TextHandle) {
    let first = ui.text(a).mount();
    let second = ui.text(b).mount();
    (first, second)
}

#[test]
fn siblings_without_container_add_exactly_two_children() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();

    let (first, second) = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        label_pair(&mut cx, "A", "B")
    };

    assert_eq!(tree.children(root).len(), 2, "exactamente dos hijos");
    assert_eq!(tree.children(root), &[first.id(), second.id()]);
    assert_eq!(tree.parent(first.id()), Some(root));
    assert_eq!(tree.parent(second.id()), Some(root));
    assert_eq!(text_content(&tree, first.id()), "A");
    assert_eq!(text_content(&tree, second.id()), "B");
    assert_eq!(tree.len(), 3, "raíz + 2 textos, sin nodo contenedor");
}

// ---------------------------------------------------------------------------
// 6. Orden de montaje = orden de llamadas.
// ---------------------------------------------------------------------------

fn ordered_labels(ui: &mut UiContext<'_>) -> ContainerHandle {
    ui.column().children(|ui| {
        for label in ["uno", "dos", "tres"] {
            let _ = ui.text(label).mount();
        }
    })
}

#[test]
fn mount_order_matches_call_order() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();

    let column = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        ordered_labels(&mut cx)
    };

    let children = tree.children(column.id());
    assert_eq!(children.len(), 3);
    assert_eq!(text_content(&tree, children[0]), "uno");
    assert_eq!(text_content(&tree, children[1]), "dos");
    assert_eq!(text_content(&tree, children[2]), "tres");
    assert_eq!(tree.parent(children[0]), Some(column.id()));
    assert_eq!(tree.parent(children[1]), Some(column.id()));
    assert_eq!(tree.parent(children[2]), Some(column.id()));
    assert_eq!(tree.len(), 5, "raíz + columna + 3 textos");
}

// ---------------------------------------------------------------------------
// 7. Handle compuesto y destrucción parcial.
// ---------------------------------------------------------------------------

struct CounterHandle {
    root: ContainerHandle,
    label: TextHandle,
}

impl CounterHandle {
    fn set(&self, tree: &mut WidgetTree, value: i32) {
        self.label.set_text(tree, value.to_string());
    }
}

fn counter(ui: &mut UiContext<'_>) -> Option<CounterHandle> {
    let (root, label) = ui.column().children_with(|ui| ui.text("0").mount()).ok()?;
    Some(CounterHandle { root, label })
}

#[test]
fn composite_handle_partial_destruction_is_safe() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();

    let counter = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        counter(&mut cx).expect("contador montado")
    };

    assert!(counter.root.alive(&tree));
    assert!(counter.label.alive(&tree));
    assert_eq!(tree.parent(counter.label.id()), Some(counter.root.id()));

    let label_id = counter.label.id();
    counter.set(&mut tree, 42);
    assert_eq!(
        counter.label.id(),
        label_id,
        "el setter conserva el WidgetId"
    );
    assert_eq!(text_content(&tree, label_id), "42");

    tree.remove(label_id);
    assert!(counter.root.alive(&tree), "la raíz sigue viva");
    assert!(!counter.label.alive(&tree), "el miembro está muerto");
    assert!(tree.children(counter.root.id()).is_empty());

    counter.label.set_text(&mut tree, "muerto");
    counter.root.set_children(&mut tree, &[]);
    counter.root.set_style(&mut tree, Style::default());
    assert!(!tree.contains(label_id), "los setters muertos son no-op");
    assert!(counter.root.alive(&tree));

    tree.remove(counter.root.id());
    assert!(!counter.root.alive(&tree));
    assert_eq!(tree.len(), 1, "el Scope no es RAII: solo queda la raíz");
}

// ---------------------------------------------------------------------------
// 8. Componente genérico sobre &[T].
// ---------------------------------------------------------------------------

fn list<T>(
    ui: &mut UiContext<'_>,
    items: &[T],
    mut row: impl FnMut(&mut UiContext<'_>, &T),
) -> ContainerHandle {
    ui.column().children(|ui| {
        for item in items {
            row(ui, item);
        }
    })
}

#[test]
fn generic_component_over_slice() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();

    let (texts, numbers) = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let texts = list(&mut cx, &["a", "b"], |ui, item| {
            let _ = ui.text(*item).mount();
        });
        let numbers = list(&mut cx, &[1_u32, 2, 3], |ui, item| {
            let _ = ui.text(item.to_string()).mount();
        });
        (texts, numbers)
    };

    assert_eq!(tree.children(root).len(), 2);
    assert_eq!(tree.len(), 8, "raíz + 2 listas + 5 filas");
    let text_rows = tree.children(texts.id());
    assert_eq!(text_rows.len(), 2);
    assert_eq!(text_content(&tree, text_rows[0]), "a");
    assert_eq!(text_content(&tree, text_rows[1]), "b");
    let number_rows = tree.children(numbers.id());
    assert_eq!(number_rows.len(), 3);
    assert_eq!(text_content(&tree, number_rows[0]), "1");
    assert_eq!(text_content(&tree, number_rows[1]), "2");
    assert_eq!(text_content(&tree, number_rows[2]), "3");
}

// ---------------------------------------------------------------------------
// 9. Anti-nodo artificial: ningún wrapper por componente.
// ---------------------------------------------------------------------------

fn split_component(ui: &mut UiContext<'_>) -> (ContainerHandle, TextHandle) {
    let panel = ui.column().children(|ui| {
        let _ = ui.text("dentro").mount();
    });
    let sibling = ui.text("fuera").mount();
    (panel, sibling)
}

#[test]
fn no_artificial_wrapper_nodes() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();

    let (panel, sibling) = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        split_component(&mut cx)
    };

    assert_eq!(
        tree.children(root).len(),
        2,
        "los dos nodos van al padre actual"
    );
    assert_eq!(tree.children(root), &[panel.id(), sibling.id()]);
    assert_eq!(tree.parent(panel.id()), Some(root));
    assert_eq!(tree.parent(sibling.id()), Some(root));
    assert_eq!(tree.children(panel.id()).len(), 1);
    assert_eq!(
        tree.len(),
        4,
        "raíz + panel + 2 textos; el componente no es nodo"
    );
}

// ---------------------------------------------------------------------------
// 10. Editor sin ContextStore: montaje parcial y patrón recomendado.
// ---------------------------------------------------------------------------

fn search_bar(ui: &mut UiContext<'_>) -> Option<(ContainerHandle, TextFieldHandle)> {
    let (root, field) = ui
        .row()
        .gap(8.0)
        .children_with(|ui| ui.text_field().mount())
        .ok()?;
    let field = field?;
    Some((root, field))
}

fn guarded_search_bar(ui: &mut UiContext<'_>) -> Option<(ContainerHandle, TextFieldHandle)> {
    ui.require_context_store().ok()?;
    search_bar(ui)
}

#[test]
fn editor_without_context_store_partial_mount_then_scope_cleanup() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let baseline = tree.len();

    let result = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        search_bar(&mut cx)
    };
    assert!(result.is_none(), "mount devuelve None sin ContextStore");
    assert_eq!(tree.len(), baseline + 1, "la fila parcial queda montada");
    let row = tree.children(root)[0];
    assert_eq!(tree.children(row).len(), 0, "el editor no creó nodos");

    let error = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        match cx.text_field().try_mount() {
            Err(error) => error,
            Ok(_) => panic!("no debe montar un editor sin ContextStore"),
        }
    };
    assert!(matches!(error, UiContextError::MissingContextStore));
    assert_eq!(tree.len(), baseline + 1, "try_mount tampoco crea nodos");

    scope.dismount(&mut tree);
    assert!(
        tree.children(root).is_empty(),
        "el montaje parcial se libera"
    );
    assert_eq!(tree.len(), baseline);
}

#[test]
fn editor_guarded_by_context_store_avoids_partial_mount() {
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let baseline = tree.len();

    let none = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        guarded_search_bar(&mut cx)
    };
    assert!(none.is_none());
    assert_eq!(
        tree.len(),
        baseline,
        "validar antes evita el contenedor parcial"
    );

    let store = ContextStore::new();
    let mounted = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        guarded_search_bar(&mut cx)
    };
    let (row, field) = mounted.expect("con store el editor monta");
    assert!(tree.contains(field.id()));
    assert_eq!(tree.parent(field.id()), Some(row.id()));
    assert!(tree.len() > baseline + 1);

    scope.dismount(&mut tree);
    assert!(tree.children(root).is_empty());
    assert_eq!(tree.len(), baseline);
}
