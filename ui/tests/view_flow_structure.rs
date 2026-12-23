//! Tests del hot reload estructural en plantillas `for` e `if`.
#![cfg(debug_assertions)]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

static SIGNAL_TEST_LOCK: Mutex<()> = Mutex::new(());

struct Product {
    id: u32,
    name: Signal<String>,
    added: Arc<AtomicUsize>,
}

impl PartialEq for Product {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Product {
    fn add(&self) {
        self.added.fetch_add(1, Ordering::SeqCst);
    }

    fn alternate(&self) {
        self.added.fetch_add(10, Ordering::SeqCst);
    }
}

struct Model {
    visible: Signal<bool>,
    also_visible: Signal<bool>,
    products: Signal<Vec<Arc<Product>>>,
}

fn product(id: u32, name: &str, added: &Arc<AtomicUsize>) -> Arc<Product> {
    Arc::new(Product {
        id,
        name: Signal::new(name.to_owned()),
        added: Arc::clone(added),
    })
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn mount(tree: &mut WidgetTree, parent: WidgetId, scope: &Scope, model: Arc<Model>) {
    let mut ui = UiContext::new(tree, scope, parent).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        if model.visible {
            Text { key: "then", text: "then" }
        } else {
            Text { key: "else", text: "else" }
        }
        for p in model.products, key = p.id {
            Row { key: "card",
                Text { key: "name", text: bind(p.name) }
                Button { key: "add", text: "Add", on_click: action(p.add) }
                Button { key: "other", text: "Other", on_click: action(p.alternate) }
            }
        }
    });
}

fn parse_ir(source: &str) -> String {
    ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap())
}

fn find_text(tree: &WidgetTree, root: WidgetId, wanted: &str) -> Option<WidgetId> {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let Paint::Text { content, .. } = tree.paint(id)
            && content == wanted
        {
            return Some(id);
        }
        stack.extend_from_slice(tree.children(id));
    }
    None
}

fn find_all_text(tree: &WidgetTree, root: WidgetId, wanted: &str) -> Vec<WidgetId> {
    let mut result = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let Paint::Text { content, .. } = tree.paint(id)
            && content == wanted
        {
            result.push(id);
        }
        stack.extend_from_slice(tree.children(id));
    }
    result
}

fn tree_text_count(tree: &WidgetTree, root: WidgetId) -> usize {
    let mut count = 0;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        count += 1;
        stack.extend_from_slice(tree.children(id));
    }
    count
}

fn invoke_click_in_subtree(tree: &mut WidgetTree, root: WidgetId) -> bool {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if tree.try_invoke_on_click(id) {
            return true;
        }
        stack.extend_from_slice(tree.children(id));
    }
    false
}

#[test]
fn for_reemplaza_estructura_y_resuelve_bind_action_por_fila() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let added = Arc::new(AtomicUsize::new(0));
    let one = product(1, "one", &added);
    let two = product(2, "two", &added);
    let model = Arc::new(Model {
        visible: Signal::new(true),
        also_visible: Signal::new(true),
        products: Signal::new(vec![Arc::clone(&one), Arc::clone(&two)]),
    });
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    mount(&mut tree, parent, &scope, Arc::clone(&model));
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let original_button_ids = find_all_text(&tree, parent, "Add")
        .into_iter()
        .map(|label| tree.parent(label).unwrap())
        .collect::<Vec<_>>();
    let changed = parse_ir(
        r#"Column { key: "root",
            if model.visible { Text { key: "then", text: "then" } }
            else { Text { key: "else", text: "else" } }
            for p in model.products, key = p.id {
                Column { key: "sep", padding: 6,
                    Row { key: "card",
                        Text { key: "name", text: bind(p.name) }
                        Button { key: "add", text: "Add", on_click: action(p.add) }
                        Button { key: "other", text: "Other", on_click: action(p.alternate) }
                        Text { key: "new", text: "fresh" }
                    }
                }
            }
        }"#,
    );
    ui::hot::apply(&mut tree, &view_id, &changed).unwrap();
    assert_eq!(find_all_text(&tree, parent, "fresh").len(), 2);
    assert!(find_text(&tree, parent, "one").is_some());
    let button_ids = find_all_text(&tree, parent, "Add")
        .into_iter()
        .map(|label| tree.parent(label).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        button_ids, original_button_ids,
        "las filas conservan identidad"
    );
    // The remounted actions still close over each row's own product.
    for label in find_all_text(&tree, parent, "Add") {
        let button = tree.parent(label).unwrap();
        assert!(invoke_click_in_subtree(&mut tree, button));
    }
    assert_eq!(added.load(Ordering::SeqCst), 2);

    let switched = parse_ir(
        r#"Column { key: "root",
            if model.visible { Text { key: "then", text: "then" } }
            else { Text { key: "else", text: "else" } }
            for p in model.products, key = p.id {
                Column { key: "sep", padding: 6,
                    Row { key: "card",
                        Text { key: "name", text: bind(p.name) }
                        Button { key: "add", text: "Add", on_click: action(p.alternate) }
                        Button { key: "other", text: "Other", on_click: action(p.add) }
                        Text { key: "new", text: "fresh" }
                    }
                }
            }
        }"#,
    );
    ui::hot::apply(&mut tree, &view_id, &switched).unwrap();
    assert_eq!(
        find_all_text(&tree, parent, "Add")
            .into_iter()
            .map(|label| tree.parent(label).unwrap())
            .collect::<Vec<_>>(),
        button_ids,
        "cambiar action no recrea el botón"
    );
    for label in find_all_text(&tree, parent, "Add") {
        let button = tree.parent(label).unwrap();
        assert!(invoke_click_in_subtree(&mut tree, button));
    }
    assert_eq!(added.load(Ordering::SeqCst), 22);

    one.name.set("ONE".to_owned());
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(find_text(&tree, parent, "ONE").is_some());
    let removed_and_reordered = parse_ir(
        r#"Column { key: "root",
            if model.visible { Text { key: "then", text: "then" } }
            else { Text { key: "else", text: "else" } }
            for p in model.products, key = p.id {
                Column { key: "sep",
                    Text { key: "new", text: "fresh" }
                    Row { key: "card",
                        Text { key: "name", text: bind(p.name) }
                    }
                }
            }
        }"#,
    );
    ui::hot::apply(&mut tree, &view_id, &removed_and_reordered).unwrap();
    assert!(find_all_text(&tree, parent, "Add").is_empty());
    assert_eq!(find_all_text(&tree, parent, "fresh").len(), 2);

    let three = product(3, "three", &added);
    model
        .products
        .set(vec![Arc::clone(&one), Arc::clone(&two), three]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert_eq!(find_all_text(&tree, parent, "fresh").len(), 3);

    scope.dismount(&mut tree);
}

#[test]
fn fallo_en_segundo_flujo_no_muta_el_primero_ni_desincroniza_baseline() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let model = Arc::new(Model {
        visible: Signal::new(true),
        also_visible: Signal::new(true),
        products: Signal::new(Vec::new()),
    });
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let view_root;
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        view_root = ui::view!(ui => Column {
            key: "transaction-root",
            if model.visible {
                Text { key: "first-flow-text", text: "antes" }
            }
            if model.also_visible {
                Image { key: "second-flow-image", src: "missing.png" }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let first_text = find_text(&tree, view_root, "antes").unwrap();
    let tree_size = tree.len();
    fn signature(tree: &WidgetTree, id: WidgetId, out: &mut Vec<String>) {
        out.push(format!(
            "{id:?}|{:?}|{:?}|{:?}|{:?}",
            tree.parent(id),
            tree.children(id),
            tree.paint(id),
            tree.style(id)
        ));
        for child in tree.children(id) {
            signature(tree, *child, out);
        }
    }
    let mut tree_before = Vec::new();
    signature(&tree, parent, &mut tree_before);
    let mut invalid = ui_view::parse_view(
        r#"Column { key: "transaction-root"
            if model.visible { Text { key: "first-flow-text", text: "cambio válido" } }
            if model.also_visible { Image { key: "second-flow-image", src: "missing.png" } }
        }"#
        .parse()
        .unwrap(),
    )
    .unwrap();
    let ui_view::ViewChild::If(second_flow) = &mut invalid.children[1] else {
        panic!("se esperaba el segundo flujo if")
    };
    second_flow
        .then_node
        .props
        .retain(|(prop, _)| *prop != ui_view::PropName::Src);
    let invalid = ui_view::encode(&invalid);
    let error = ui::hot::apply(&mut tree, &view_id, &invalid).unwrap_err();
    assert!(
        error.to_string().contains("falta src válido en la imagen"),
        "{error}"
    );
    assert_eq!(tree.len(), tree_size);
    assert_eq!(find_text(&tree, view_root, "antes"), Some(first_text));
    assert!(find_text(&tree, view_root, "cambio válido").is_none());
    let mut tree_after = Vec::new();
    signature(&tree, parent, &mut tree_after);
    assert_eq!(tree_after, tree_before, "el árbol debe quedar idéntico");

    let valid = parse_ir(
        r#"Column { key: "transaction-root"
            if model.visible { Text { key: "first-flow-text", text: "cambio válido" } }
            if model.also_visible { Image { key: "second-flow-image", src: "missing.png" } }
        }"#,
    );
    ui::hot::apply(&mut tree, &view_id, &valid).unwrap();
    assert!(find_text(&tree, view_root, "cambio válido").is_some());
    scope.dismount(&mut tree);
}

#[test]
fn path_no_compilado_rechaza_sin_mutar_y_if_actualiza_rama_visible_y_oculta() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let added = Arc::new(AtomicUsize::new(0));
    let model = Arc::new(Model {
        visible: Signal::new(true),
        also_visible: Signal::new(true),
        products: Signal::new(vec![product(1, "one", &added)]),
    });
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    mount(&mut tree, parent, &scope, Arc::clone(&model));
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let before = tree_text_count(&tree, parent);
    let invalid = parse_ir(
        r#"Column { key: "root",
            if model.visible { Text { key: "then", text: "then" } }
            else { Text { key: "else", text: "else" } }
            for p in model.products, key = p.id {
                Column { key: "sep",
                    Row { key: "card",
                        Text { key: "name", text: bind(p.missing) }
                        Button { key: "add", text: "Add", on_click: action(p.add) }
                    }
                }
            }
        }"#,
    );
    let error = ui::hot::apply(&mut tree, &view_id, &invalid).unwrap_err();
    assert!(error.to_string().contains("bind no registrado: p.missing"));
    assert_eq!(tree_text_count(&tree, parent), before);

    let changed = parse_ir(
        r#"Column { key: "root",
            if model.visible {
                Column { key: "then_wrap",
                    Text { key: "then", text: "then" }
                    Text { key: "then_new", text: "then-new" }
                }
            } else {
                Column { key: "else_wrap",
                    Text { key: "else", text: "else" }
                    Text { key: "else_new", text: "else-new" }
                }
            }
            for p in model.products, key = p.id {
                Row { key: "card",
                    Text { key: "name", text: bind(p.name) }
                    Button { key: "add", text: "Add", on_click: action(p.add) }
                }
            }
        }"#,
    );
    ui::hot::apply(&mut tree, &view_id, &changed).unwrap();
    assert!(find_text(&tree, parent, "then-new").is_some());
    model.visible.set(false);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(find_text(&tree, parent, "else-new").is_some());
    scope.dismount(&mut tree);
}

#[test]
fn flujos_anidados_montan_y_reaccionan_sin_panic() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let added = Arc::new(AtomicUsize::new(0));
    let one = product(1, "one", &added);
    let model = Arc::new(Model {
        visible: Signal::new(false),
        also_visible: Signal::new(true),
        products: Signal::new(vec![Arc::clone(&one)]),
    });
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        let _ = ui::view!(ui => Column { key: "root",
            if model.visible {
                Column { key: "cart",
                    if model.also_visible {
                        Text { key: "empty", text: "empty" }
                    }
                    for p in model.products, key = p.id {
                        Row { key: "item",
                            Text { key: "name", text: bind(p.name) }
                            Button { key: "remove", text: "Remove", on_click: action(p.add) }
                        }
                    }
                }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    model.visible.set(true);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(find_text(&tree, parent, "one").is_some());
    let two = product(2, "two", &added);
    model.products.set(vec![Arc::clone(&one), two]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(find_text(&tree, parent, "two").is_some());
    assert!(invoke_click_in_subtree(&mut tree, parent));
    assert_eq!(added.load(Ordering::SeqCst), 1);

    let changed = parse_ir(
        r#"Column { key: "root",
            if model.visible {
                Column { key: "cart",
                    Text { key: "extra", text: "new" }
                    if model.also_visible { Text { key: "empty", text: "empty" } }
                    for p in model.products, key = p.id {
                        Column { key: "wrap",
                            Row { key: "item",
                                Text { key: "name", text: bind(p.name) }
                                Button { key: "remove", text: "Remove", on_click: action(p.add) }
                            }
                        }
                    }
                }
            }
        }"#,
    );
    // La IR del flujo exterior puede cambiar tanto su estructura como los
    // templates de los flujos anidados, conservando los nodos por key.
    let before = tree_text_count(&tree, parent);
    let one_id = find_text(&tree, parent, "one").unwrap();
    ui::hot::apply(&mut tree, &view_id, &changed).unwrap();
    assert!(find_text(&tree, parent, "new").is_some());
    assert_eq!(find_text(&tree, parent, "one"), Some(one_id));
    assert_eq!(tree_text_count(&tree, parent), before + 3);
    let changed_nested_condition = parse_ir(
        r#"Column { key: "root",
            if model.visible {
                Column { key: "cart",
                    Text { key: "extra", text: "new" }
                    if !model.also_visible { Text { key: "empty", text: "empty" } }
                    for p in model.products, key = p.id {
                        Column { key: "wrap",
                            Row { key: "item",
                                Text { key: "name", text: bind(p.name) }
                                Button { key: "remove", text: "Remove", on_click: action(p.add) }
                            }
                        }
                    }
                }
            }
        }"#,
    );
    ui::hot::apply(&mut tree, &view_id, &changed_nested_condition).unwrap();
    assert!(find_text(&tree, parent, "empty").is_none());
    model.also_visible.set(false);
    let runtime = StateRuntime::new();
    for _ in 0..3 {
        let _ = drain_ui(&runtime, &mut tree);
    }
    assert!(find_text(&tree, parent, "empty").is_some());
    model.also_visible.set(true);
    for _ in 0..3 {
        let _ = drain_ui(&runtime, &mut tree);
    }
    assert!(find_text(&tree, parent, "empty").is_none());

    let three = product(3, "three", &added);
    model.products.set(vec![Arc::clone(&one), three]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(find_text(&tree, parent, "three").is_some());
    assert!(invoke_click_in_subtree(&mut tree, parent));
    assert_eq!(added.load(Ordering::SeqCst), 2);
    let before_rejected = tree_text_count(&tree, parent);
    let changed_condition = parse_ir(
        r#"Column { key: "root",
            if model.visible {
                Column { key: "cart",
                    Text { key: "extra", text: "new" }
                    if model.also_visible && model.missing { Text { key: "empty", text: "empty" } }
                    for p in model.products, key = p.id {
                        Column { key: "wrap",
                            Row { key: "item",
                                Text { key: "name", text: bind(p.name) }
                                Button { key: "remove", text: "Remove", on_click: action(p.add) }
                            }
                        }
                    }
                }
            }
        }"#,
    );
    let error = ui::hot::apply(&mut tree, &view_id, &changed_condition).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("ruta no registrada en el binario: model.missing"),
        "{error}"
    );
    assert_eq!(tree_text_count(&tree, parent), before_rejected);
    scope.dismount(&mut tree);
}
