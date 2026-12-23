//! U5 (2C): comunicación entre componentes con la API existente + U4.
//!
//! Todos los enlaces usan callbacks (`on_change`, `on_change_with_tree`,
//! `on_submit_with_tree`), handles o `Signal` del engine. No hay polling,
//! timers, hooks post-layout ni remount: cada test verifica que los `WidgetId`
//! se conservan tras las actualizaciones.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::compose::{ContainerHandle, TextHandle};
use ui::controls::text_field::TextFieldHandle;
use ui::{ContextStore, Scope, UiContext};

fn ui_root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn key_char(c: char) -> KeyInfo {
    KeyInfo {
        key: EngineKey::Character(c),
        text: Some(c),
        modifiers: KeyModifiers::default(),
    }
}

fn type_text(tree: &mut WidgetTree, id: WidgetId, text: &str) {
    for c in text.chars() {
        assert!(
            tree.invoke_on_key(id, &key_char(c)),
            "el carácter '{c}' debe consumirse"
        );
    }
}

fn text_content(tree: &WidgetTree, id: WidgetId) -> String {
    match tree.paint(id) {
        Paint::Text { content, .. } => content.clone(),
        other => panic!("el nodo {id:?} no es un texto: {other:?}"),
    }
}

fn mount_label(tree: &mut WidgetTree, scope: &Scope, root: WidgetId, text: &str) -> TextHandle {
    let mut cx = UiContext::new(tree, scope, root).expect("contexto válido");
    cx.text(text).mount()
}

fn mount_field(
    tree: &mut WidgetTree,
    scope: &Scope,
    store: &ContextStore,
    root: WidgetId,
    value: &str,
) -> TextFieldHandle {
    let mut cx = UiContext::new(tree, scope, root)
        .expect("contexto válido")
        .with_context_store(store);
    cx.text_field()
        .value(value)
        .mount()
        .expect("montaje válido")
}

const SUBMIT_DISABLED: [f32; 4] = [0.55, 0.55, 0.55, 1.0];
const SUBMIT_ENABLED: [f32; 4] = [0.10, 0.55, 0.25, 1.0];

fn submit_paint(enabled: bool) -> Paint {
    Paint::Solid {
        color: if enabled {
            SUBMIT_ENABLED
        } else {
            SUBMIT_DISABLED
        },
    }
}

fn refresh_submit(
    tree: &mut WidgetTree,
    enabled: &Cell<bool>,
    button: &Rc<RefCell<Option<ContainerHandle>>>,
    first: &str,
    second: &str,
) {
    let valid = !first.trim().is_empty() && !second.trim().is_empty();
    enabled.set(valid);
    if let Some(button) = button.borrow().as_ref() {
        button.set_paint(tree, submit_paint(valid));
    }
}

// ---------------------------------------------------------------------------
// 1. Un TextField actualiza una etiqueta con on_change_with_tree.
// ---------------------------------------------------------------------------

#[test]
fn communication_2c_label_reflects_field_text_with_tree() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();

    let label = mount_label(&mut tree, &scope, root, "");
    let label_id = label.id();
    let label_cb = label.clone();
    let field = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .on_change_with_tree(move |tree, text: &str| label_cb.set_text(tree, text))
            .mount()
            .expect("montaje válido")
    };
    let field_id = field.id();

    type_text(&mut tree, field_id, "hola");

    assert_eq!(text_content(&tree, label_id), "hola");
    assert_eq!(field.value(&tree), "hola");
    assert_eq!(field.id(), field_id, "el campo no se remonta");
    assert_eq!(label.id(), label_id, "la etiqueta no se remonta");
}

// ---------------------------------------------------------------------------
// 2. Un botón limpia el campo; el Change resultante actualiza la etiqueta.
// ---------------------------------------------------------------------------

#[test]
fn communication_2c_clear_button_updates_label_via_change() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();

    let label = mount_label(&mut tree, &scope, root, "");
    let label_id = label.id();
    let label_cb = label.clone();
    let field = mount_field(&mut tree, &scope, &store, root, "");
    let field_id = field.id();
    field.set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
        label_cb.set_text(tree, text);
    })));

    type_text(&mut tree, field_id, "hola");
    assert_eq!(text_content(&tree, label_id), "hola");

    let field_slot = Rc::new(RefCell::new(Some(field)));
    let field_click = Rc::clone(&field_slot);
    let button = {
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        cx.container()
            .on_click(Box::new(move |tree, _id| {
                if let Some(field) = field_click.borrow_mut().as_mut() {
                    field.set_value(tree, "");
                }
            }))
            .children(|ui| {
                let _ = ui.text("Limpiar").mount();
            })
    };
    let button_id = button.id();

    assert!(
        tree.try_invoke_on_click(button_id),
        "el botón tiene handler"
    );
    assert_eq!(
        field_slot.borrow().as_ref().expect("campo").value(&tree),
        ""
    );
    assert_eq!(
        text_content(&tree, label_id),
        "",
        "el Change del set_value limpia la etiqueta"
    );
    assert_eq!(label.id(), label_id);
    assert_eq!(button.id(), button_id);
}

// ---------------------------------------------------------------------------
// 3. Formulario: dos campos válidos habilitan el submit.
// ---------------------------------------------------------------------------

#[test]
fn communication_2c_form_enables_submit_from_two_fields() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();

    let enabled = Rc::new(Cell::new(false));
    let submits = Rc::new(Cell::new(0_u32));
    let button_slot = Rc::new(RefCell::new(None::<ContainerHandle>));

    let first = mount_field(&mut tree, &scope, &store, root, "");
    let second = mount_field(&mut tree, &scope, &store, root, "");
    let first_id = first.id();
    let second_id = second.id();
    let first_slot = Rc::new(RefCell::new(Some(first)));
    let second_slot = Rc::new(RefCell::new(Some(second)));

    let button = {
        let enabled_click = Rc::clone(&enabled);
        let submits_click = Rc::clone(&submits);
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        cx.container()
            .paint(submit_paint(false))
            .on_click(Box::new(move |_tree, _id| {
                if enabled_click.get() {
                    submits_click.set(submits_click.get() + 1);
                }
            }))
            .children(|ui| {
                let _ = ui.text("Enviar").mount();
            })
    };
    let button_id = button.id();
    *button_slot.borrow_mut() = Some(button.clone());

    let first_enabled = Rc::clone(&enabled);
    let first_button = Rc::clone(&button_slot);
    let first_other = Rc::clone(&second_slot);
    first_slot
        .borrow()
        .as_ref()
        .expect("campo A")
        .set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
            let other = first_other
                .borrow()
                .as_ref()
                .map(|field| field.value(tree))
                .unwrap_or_default();
            refresh_submit(tree, &first_enabled, &first_button, text, &other);
        })));

    let second_enabled = Rc::clone(&enabled);
    let second_button = Rc::clone(&button_slot);
    let second_other = Rc::clone(&first_slot);
    second_slot
        .borrow()
        .as_ref()
        .expect("campo B")
        .set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
            let other = second_other
                .borrow()
                .as_ref()
                .map(|field| field.value(tree))
                .unwrap_or_default();
            refresh_submit(tree, &second_enabled, &second_button, &other, text);
        })));

    assert_eq!(
        tree.paint(button_id),
        &submit_paint(false),
        "inicio inválido"
    );
    assert!(tree.try_invoke_on_click(button_id));
    assert_eq!(submits.get(), 0, "deshabilitado no envía");

    type_text(&mut tree, first_id, "Ana");
    assert_eq!(
        tree.paint(button_id),
        &submit_paint(false),
        "un solo campo no alcanza"
    );
    assert!(tree.try_invoke_on_click(button_id));
    assert_eq!(submits.get(), 0);

    type_text(&mut tree, second_id, "Lopez");
    assert_eq!(tree.paint(button_id), &submit_paint(true), "ambos válidos");
    assert!(tree.try_invoke_on_click(button_id));
    assert_eq!(submits.get(), 1, "habilitado envía una vez");

    first_slot
        .borrow_mut()
        .as_mut()
        .expect("campo A")
        .set_value(&mut tree, "");
    assert_eq!(tree.paint(button_id), &submit_paint(false), "se invalidó");
    assert!(tree.try_invoke_on_click(button_id));
    assert_eq!(submits.get(), 1, "deshabilitado de nuevo no envía");

    assert_eq!(first_id, first_slot.borrow().as_ref().expect("A").id());
    assert_eq!(second_id, second_slot.borrow().as_ref().expect("B").id());
    assert_eq!(button.id(), button_id);
}

// ---------------------------------------------------------------------------
// 4. Dos editores sincronizados con guarda de igualdad: sin ciclo infinito.
// ---------------------------------------------------------------------------

#[test]
fn communication_2c_two_editors_sync_without_infinite_loop() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();

    let first = mount_field(&mut tree, &scope, &store, root, "");
    let second = mount_field(&mut tree, &scope, &store, root, "");
    let first_id = first.id();
    let second_id = second.id();
    let first_slot = Rc::new(RefCell::new(Some(first)));
    let second_slot = Rc::new(RefCell::new(Some(second)));
    let calls = Rc::new(Cell::new(0_u32));

    let a_second = Rc::clone(&second_slot);
    let a_calls = Rc::clone(&calls);
    first_slot
        .borrow()
        .as_ref()
        .expect("campo A")
        .set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
            a_calls.set(a_calls.get() + 1);
            if let Some(second) = a_second.borrow_mut().as_mut()
                && second.value(tree) != text
            {
                second.set_value(tree, text);
            }
        })));

    let b_first = Rc::clone(&first_slot);
    let b_calls = Rc::clone(&calls);
    second_slot
        .borrow()
        .as_ref()
        .expect("campo B")
        .set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
            b_calls.set(b_calls.get() + 1);
            if let Some(first) = b_first.borrow_mut().as_mut()
                && first.value(tree) != text
            {
                first.set_value(tree, text);
            }
        })));

    type_text(&mut tree, first_id, "x");
    assert_eq!(calls.get(), 2, "A notifica; B refleja una sola vez");
    assert_eq!(first_slot.borrow().as_ref().expect("A").value(&tree), "x");
    assert_eq!(second_slot.borrow().as_ref().expect("B").value(&tree), "x");
    assert_eq!(first_id, first_slot.borrow().as_ref().expect("A").id());
    assert_eq!(second_id, second_slot.borrow().as_ref().expect("B").id());

    type_text(&mut tree, second_id, "y");
    assert_eq!(calls.get(), 4, "el sentido inverso también queda acotado");
    assert_eq!(
        first_slot.borrow().as_ref().expect("A").value(&tree),
        "xy",
        "B parte de 'x' y añade 'y'"
    );
    assert_eq!(second_slot.borrow().as_ref().expect("B").value(&tree), "xy");
}

// ---------------------------------------------------------------------------
// 5. Signal existente: suscriptor + binding actualizan la etiqueta al drenar.
// ---------------------------------------------------------------------------

#[test]
fn communication_2c_signal_subscription_updates_label() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();

    let label = mount_label(&mut tree, &scope, root, "");
    let label_id = label.id();
    let signal = Signal::new(0_u32);
    label.bind(&mut tree, &signal);
    assert_eq!(text_content(&tree, label_id), "0", "bind aplica el inicial");

    let delivered = Arc::new(Mutex::new(Vec::<u32>::new()));
    let sink = Arc::clone(&delivered);
    let _subscription = signal.subscribe(move |value: &u32| {
        sink.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(*value);
    });

    let runtime = StateRuntime::new();
    assert!(signal.set(7), "0 → 7 es un cambio real");
    assert_eq!(
        text_content(&tree, label_id),
        "0",
        "la entrega es diferida al drenaje"
    );

    assert!(drain_ui(&runtime, &mut tree), "hubo entrega y binding");
    assert_eq!(
        *delivered
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()),
        vec![7],
        "el suscriptor recibió 7"
    );
    assert_eq!(text_content(&tree, label_id), "7", "el binding actualizó");
    assert_eq!(label.id(), label_id, "la etiqueta no se remonta");
}

// ---------------------------------------------------------------------------
// 6. Composición de callbacks: dos consumidores del mismo Change.
// ---------------------------------------------------------------------------

#[test]
fn communication_2c_two_consumers_of_same_event() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();

    let first_label = mount_label(&mut tree, &scope, root, "");
    let second_label = mount_label(&mut tree, &scope, root, "");
    let first_id = first_label.id();
    let second_id = second_label.id();
    let order = Rc::new(RefCell::new(Vec::<String>::new()));

    let first_cb = first_label.clone();
    let first_order = Rc::clone(&order);
    let second_cb = second_label.clone();
    let second_order = Rc::clone(&order);
    let mut field = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .on_change_with_tree(move |tree, text: &str| {
                first_cb.set_text(tree, text);
                first_order.borrow_mut().push(format!("primero:{text}"));
            })
            .on_change_with_tree(move |tree, text: &str| {
                second_cb.set_text(tree, text);
                second_order.borrow_mut().push(format!("segundo:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };
    let field_id = field.id();

    field.set_value(&mut tree, "ok");

    assert_eq!(text_content(&tree, first_id), "ok");
    assert_eq!(text_content(&tree, second_id), "ok");
    assert_eq!(
        *order.borrow(),
        vec!["primero:ok".to_string(), "segundo:ok".to_string()],
        "los dos consumidores corren en orden de registro"
    );
    assert_eq!(field.id(), field_id);
    assert_eq!(first_label.id(), first_id);
    assert_eq!(second_label.id(), second_id);
}

// ---------------------------------------------------------------------------
// 7. Handle compuesto: el padre comunica mediante sus métodos.
// ---------------------------------------------------------------------------

struct SearchBoxHandle {
    root: ContainerHandle,
    input: TextFieldHandle,
    label: TextHandle,
}

impl SearchBoxHandle {
    fn set_query(&mut self, tree: &mut WidgetTree, query: &str) {
        self.input.set_value(tree, query);
    }

    fn clear(&mut self, tree: &mut WidgetTree) {
        self.input.set_value(tree, "");
    }

    fn query(&self, tree: &WidgetTree) -> String {
        self.input.value(tree)
    }

    fn mirrored(&self, tree: &WidgetTree) -> String {
        text_content(tree, self.label.id())
    }
}

fn search_box(ui: &mut UiContext<'_>) -> Option<SearchBoxHandle> {
    ui.require_context_store().ok()?;
    let (root, inner) = ui
        .column()
        .gap(4.0)
        .children_with(|ui| {
            let label = ui.text("").mount();
            let input = ui.text_field().mount()?;
            Some((label, input))
        })
        .ok()?;
    let (label, input) = inner?;
    let label_cb = label.clone();
    input.set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
        label_cb.set_text(tree, text);
    })));
    Some(SearchBoxHandle { root, input, label })
}

#[test]
fn communication_2c_composite_handle_parent_drives_component() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();

    let mut search = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        search_box(&mut cx).expect("componente montado")
    };
    let root_id = search.root.id();
    let input_id = search.input.id();
    let label_id = search.label.id();

    search.set_query(&mut tree, "mensaje");
    assert_eq!(search.query(&tree), "mensaje");
    assert_eq!(search.mirrored(&tree), "mensaje");

    search.clear(&mut tree);
    assert_eq!(search.query(&tree), "");
    assert_eq!(search.mirrored(&tree), "");

    assert_eq!(search.root.id(), root_id, "la raíz no cambia");
    assert_eq!(search.input.id(), input_id, "el editor no cambia");
    assert_eq!(search.label.id(), label_id, "la etiqueta no cambia");
}
