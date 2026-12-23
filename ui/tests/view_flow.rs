//! Pruebas de control de flujo reactivo en `view!`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

/// Estos tests comparten el hub reactivo por defecto y el registro de estado
/// hot-reload del proceso. Serializarlos evita que un `drain_ui` consuma las
/// notificaciones de otro test y limpia las claves de señales entre montajes.
static SIGNAL_TEST_LOCK: Mutex<()> = Mutex::new(());

struct SignalTestGuard {
    _lock: MutexGuard<'static, ()>,
}

impl SignalTestGuard {
    fn new() -> Self {
        let guard = SIGNAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        ui::hot::reset_kept_state_for_test();
        Self { _lock: guard }
    }
}

impl Drop for SignalTestGuard {
    fn drop(&mut self) {
        ui::hot::reset_kept_state_for_test();
    }
}

struct Item {
    id: u32,
    nombre: Signal<String>,
    #[cfg(debug_assertions)]
    nivel: Signal<f32>,
    deleted: Arc<AtomicUsize>,
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Item {
    fn borrar(&self) {
        self.deleted.fetch_add(1, Ordering::SeqCst);
    }
}

struct Modelo {
    visible: Signal<bool>,
    items: Signal<Vec<Arc<Item>>>,
}

struct IterableModel {
    items: Signal<Vec<Arc<Item>>>,
    alternate_items: Signal<Vec<Arc<Item>>>,
}

struct ConditionModel {
    visible: Signal<bool>,
    alternate: Signal<bool>,
}

fn item(id: u32, name: &str, deleted: &Arc<AtomicUsize>) -> Arc<Item> {
    Arc::new(Item {
        id,
        nombre: Signal::new(name.to_string()),
        #[cfg(debug_assertions)]
        nivel: Signal::new(0.0),
        deleted: Arc::clone(deleted),
    })
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn mount(tree: &mut WidgetTree, root: WidgetId, scope: &Scope, model: Arc<Modelo>) {
    let mut ui = UiContext::new(tree, scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        if model.visible {
            Text { key: "shown", text: "visible" }
        } else {
            Text { key: "hidden", text: "oculto" }
        }
        for it in model.items, key = it.id {
            Row { key: "row",
                Text { key: "name", text: bind(it.nombre) }
                Text { key: "prefix", text: "Antiguo" }
                Button { key: "delete", text: "Borrar", on_click: action(it.borrar) }
            }
        }
    });
}

fn find_text(tree: &WidgetTree, root: WidgetId, expected: &str) -> Option<WidgetId> {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let Paint::Text { content, .. } = tree.paint(id)
            && content == expected
        {
            return Some(id);
        }
        stack.extend_from_slice(tree.children(id));
    }
    None
}

#[test]
fn if_toggles_and_for_reconciles_by_key_with_item_bind_and_action() {
    let _guard = SignalTestGuard::new();
    let deleted = Arc::new(AtomicUsize::new(0));
    let first = item(1, "uno", &deleted);
    let second = item(2, "dos", &deleted);
    let model = Arc::new(Modelo {
        visible: Signal::new(true),
        items: Signal::new(vec![Arc::clone(&first), Arc::clone(&second)]),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    mount(&mut tree, root, &scope, Arc::clone(&model));

    assert!(find_text(&tree, root, "visible").is_some());
    assert!(find_text(&tree, root, "uno").is_some());
    let second_text = find_text(&tree, root, "dos").unwrap();
    let runtime = StateRuntime::new();

    first.nombre.set("UNO".to_string());
    assert!(drain_ui(&runtime, &mut tree));
    assert!(find_text(&tree, root, "UNO").is_some());

    model.visible.set(false);
    assert!(drain_ui(&runtime, &mut tree));
    assert!(find_text(&tree, root, "visible").is_none());
    assert!(find_text(&tree, root, "oculto").is_some());

    model
        .items
        .set(vec![Arc::clone(&second), Arc::clone(&first)]);
    assert!(drain_ui(&runtime, &mut tree));
    assert_eq!(find_text(&tree, root, "dos"), Some(second_text));

    model.items.set(vec![Arc::clone(&second)]);
    assert!(drain_ui(&runtime, &mut tree));
    assert!(find_text(&tree, root, "uno").is_none());

    let row = tree.parent(second_text).unwrap();
    assert!(invoke_click_in_subtree(&mut tree, row));
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
    scope.dismount(&mut tree);
}

#[test]
#[cfg(debug_assertions)]
fn hot_literal_actualiza_todas_las_instancias_y_las_futuras_y_cond_pide_rebuild() {
    let _guard = SignalTestGuard::new();
    let deleted = Arc::new(AtomicUsize::new(0));
    let first = item(11, "once", &deleted);
    let second = item(12, "doce", &deleted);
    let model = Arc::new(Modelo {
        visible: Signal::new(true),
        items: Signal::new(vec![Arc::clone(&first), Arc::clone(&second)]),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    mount(&mut tree, root, &scope, Arc::clone(&model));
    let view_id = ui::hot::last_registered_view_id().unwrap();
    assert_eq!(find_all_text(&tree, root, "Antiguo").len(), 2);

    let source = r#"
        Column { key: "root",
            if model.visible {
                Text { key: "shown", text: "visible" }
            } else {
                Text { key: "hidden", text: "oculto" }
            }
            for it in model.items, key = it.id {
                Row { key: "row",
                    Text { key: "name", text: bind(it.nombre) }
                    Text { key: "prefix", text: "Nuevo" }
                    Button { key: "delete", text: "Borrar", on_click: action(it.borrar) }
                }
            }
        }
    "#;
    let tokens = source.parse().unwrap();
    let new_ir = ui_view::encode(&ui_view::parse_view(tokens).unwrap());
    ui::hot::apply(&mut tree, &view_id, &new_ir).unwrap();
    assert_eq!(find_all_text(&tree, root, "Nuevo").len(), 2);
    assert!(find_all_text(&tree, root, "Antiguo").is_empty());

    let third = item(13, "trece", &deleted);
    model
        .items
        .set(vec![Arc::clone(&first), Arc::clone(&second), third]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert_eq!(find_all_text(&tree, root, "Nuevo").len(), 3);

    let changed_cond = new_ir.replace("cond=\"model.visible\"", "cond=\"model.other\"");
    let error = ui::hot::apply(&mut tree, &view_id, &changed_cond).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("ruta no registrada en el binario: model.other")
    );
    scope.dismount(&mut tree);
}

#[test]
#[cfg(debug_assertions)]
fn hot_button_style_actualiza_todas_las_instancias_de_for_sin_recrear() {
    let _guard = SignalTestGuard::new();
    let deleted = Arc::new(AtomicUsize::new(0));
    let first = item(21, "uno", &deleted);
    let second = item(22, "dos", &deleted);
    let model = Arc::new(Modelo {
        visible: Signal::new(true),
        items: Signal::new(vec![Arc::clone(&first), Arc::clone(&second)]),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    mount(&mut tree, root, &scope, Arc::clone(&model));
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let labels = find_all_text(&tree, root, "Borrar");
    assert_eq!(labels.len(), 2);
    let buttons: Vec<_> = labels
        .iter()
        .map(|label| tree.parent(*label).unwrap())
        .collect();
    let original = buttons.to_vec();

    let styled = r##"Column { key: "root",
        if model.visible { Text { key: "shown", text: "visible" } } else { Text { key: "hidden", text: "oculto" } }
        for it in model.items, key = it.id { Row { key: "row",
            Text { key: "name", text: bind(it.nombre) }
            Text { key: "prefix", text: "Antiguo" }
            Button { key: "delete", text: "Borrar", on_click: action(it.borrar), background: "#2468AC", color: "#FFFFFF", radius: 4, font_size: 17 }
        } }
    }"##;
    let styled = ui_view::encode(&ui_view::parse_view(styled.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &styled).expect("estilo actualizado en los items montados");
    let styled_labels = find_all_text(&tree, root, "Borrar");
    assert_eq!(styled_labels.len(), 2);
    for (label, original_id) in styled_labels.iter().zip(original) {
        let button = tree.parent(*label).unwrap();
        assert_eq!(button, original_id);
        assert!(
            matches!(tree.paint(button), Paint::Solid { color } if *color == engine::color::srgb_rgba_from_hex(0x24_68_AC, 1.0))
        );
        assert_eq!(tree.corner_radius(button), Some(4.0));
        assert!(matches!(
            tree.paint(*label),
            Paint::Text {
                font_size: 17.0,
                ..
            }
        ));
    }
    let themed = r#"Column { key: "root",
        if model.visible { Text { key: "shown", text: "visible" } } else { Text { key: "hidden", text: "oculto" } }
        for it in model.items, key = it.id { Row { key: "row",
            Text { key: "name", text: bind(it.nombre) }
            Text { key: "prefix", text: "Antiguo" }
            Button { key: "delete", text: "Borrar", on_click: action(it.borrar) }
        } }
    }"#;
    let themed = ui_view::encode(&ui_view::parse_view(themed.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &themed).expect("se quitan estilos");
    for label in find_all_text(&tree, root, "Borrar") {
        let button = tree.parent(label).unwrap();
        assert_eq!(tree.corner_radius(button), Some(8.0));
    }
    scope.dismount(&mut tree);
}

#[test]
#[cfg(debug_assertions)]
fn hot_button_style_se_aplica_a_rama_if_activa_y_a_la_futura() {
    let _guard = SignalTestGuard::new();
    let model = Arc::new(Modelo {
        visible: Signal::new(true),
        items: Signal::new(Vec::new()),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Column {
            key: "if_root",
            if model.visible {
                Button { key: "then_button", text: "Visible" }
            } else {
                Button { key: "else_button", text: "Oculto" }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let old_label = find_text(&tree, root, "Visible").unwrap();
    let old_button = tree.parent(old_label).unwrap();
    let source = r##"Column { key: "if_root",
        if model.visible { Button { key: "then_button", text: "Visible", background: "#345678" } }
        else { Button { key: "else_button", text: "Oculto", background: "#345678" } }
    }"##;
    let new_ir = ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &new_ir).expect("hot style in if");
    assert!(
        matches!(tree.paint(old_button), Paint::Solid { color } if *color == engine::color::srgb_rgba_from_hex(0x34_56_78, 1.0))
    );
    assert_eq!(tree.parent(old_label), Some(old_button));

    model.visible.set(false);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    let new_label = find_text(&tree, root, "Oculto").unwrap();
    let new_button = tree.parent(new_label).unwrap();
    assert!(
        matches!(tree.paint(new_button), Paint::Solid { color } if *color == engine::color::srgb_rgba_from_hex(0x34_56_78, 1.0))
    );
    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
#[test]
fn hot_if_actualiza_texto_y_prop_sin_recrear_la_rama_y_condicion_pide_rebuild() {
    let _guard = SignalTestGuard::new();
    let model = Arc::new(Modelo {
        visible: Signal::new(true),
        items: Signal::new(Vec::new()),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    mount(&mut tree, root, &scope, Arc::clone(&model));
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let original = find_text(&tree, root, "visible").unwrap();

    let updated = r##"Column { key: "root",
        if model.visible {
            Text { key: "shown", text: "visible hot", color: "#13A45B" }
        } else {
            Text { key: "hidden", text: "oculto hot" }
        }
        for it in model.items, key = it.id {
            Row { key: "row",
                Text { key: "name", text: bind(it.nombre) }
                Text { key: "prefix", text: "Antiguo" }
                Button { key: "delete", text: "Borrar", on_click: action(it.borrar) }
            }
        }
    }"##;
    let updated = ui_view::encode(&ui_view::parse_view(updated.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &updated).expect("hot edit dentro de if");
    assert_eq!(find_text(&tree, root, "visible hot"), Some(original));
    assert!(
        matches!(tree.paint(original), Paint::Text { color, .. } if *color == engine::color::srgb_rgba_from_hex(0x13_A4_5B, 1.0))
    );

    model.visible.set(false);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(find_text(&tree, root, "oculto hot").is_some());

    let changed_condition = updated.replace("cond=\"model.visible\"", "cond=\"model.other\"");
    let before = find_text(&tree, root, "oculto hot");
    let error = ui::hot::apply(&mut tree, &view_id, &changed_condition).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("ruta no registrada en el binario: model.other")
    );
    assert_eq!(find_text(&tree, root, "oculto hot"), before);
    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
#[test]
#[cfg(debug_assertions)]
fn hot_for_cambia_a_otra_fuente_iterable_registrada_sin_reconstruir_la_vista() {
    let _guard = SignalTestGuard::new();
    let deleted = Arc::new(AtomicUsize::new(0));
    let model = Arc::new(IterableModel {
        items: Signal::new(vec![item(1, "principal", &deleted)]),
        alternate_items: Signal::new(vec![item(2, "alternativo", &deleted)]),
    });
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let view_root;
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        view_root = ui::view!(ui => Column {
            key: "root",
            for it in model.items, key = it.id {
                Text { key: "primary-row", text: bind(it.nombre) }
            }
            for it in model.alternate_items, key = it.id {
                Text { key: "alternate-row", text: bind(it.nombre) }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let alternate_widget = find_text(&tree, view_root, "alternativo").unwrap();

    let initial = r#"Column { key: "root"
        for it in model.items, key = it.id { Text { key: "primary-row", text: bind(it.nombre) } }
        for it in model.alternate_items, key = it.id { Text { key: "alternate-row", text: bind(it.nombre) } }
    }"#;
    let changed = initial.replacen("model.items", "model.alternate_items", 1);
    let changed = ui_view::encode(&ui_view::parse_view(changed.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &changed)
        .expect("el source alternativo está registrado y tiene el mismo tipo");
    let alternativos = find_all_text(&tree, view_root, "alternativo");
    assert_eq!(
        alternativos.len(),
        2,
        "el flujo modificado reconcilia su fuente y el hermano sigue visible"
    );
    assert!(
        alternativos.contains(&alternate_widget),
        "el flujo no afectado conserva sus widgets"
    );

    model
        .alternate_items
        .set(vec![item(3, "actualizado", &deleted)]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert_eq!(find_all_text(&tree, view_root, "actualizado").len(), 2);
    scope.dismount(&mut tree);
}

#[test]
#[cfg(debug_assertions)]
fn hot_if_cambia_a_otra_senal_y_a_expresion_derivada() {
    let _guard = SignalTestGuard::new();
    let model = Arc::new(ConditionModel {
        visible: Signal::new(true),
        alternate: Signal::new(false),
    });
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let view_root;
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        view_root = ui::view!(ui => Column {
            key: "condition-root",
            Text { key: "registered-alternate", text: bind(model.alternate) }
            if model.visible {
                Text { key: "condition-then", text: "activo" }
            } else {
                Text { key: "condition-else", text: "inactivo" }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let signal_condition = r#"Column { key: "condition-root"
        Text { key: "registered-alternate", text: bind(model.alternate) }
        if model.alternate {
            Text { key: "condition-then", text: "activo" }
        } else {
            Text { key: "condition-else", text: "inactivo" }
        }
    }"#;
    let signal_condition =
        ui_view::encode(&ui_view::parse_view(signal_condition.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &signal_condition)
        .expect("la condición nueva es una señal bool registrada");
    assert!(find_text(&tree, view_root, "inactivo").is_some());

    model.alternate.set(true);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(find_text(&tree, view_root, "activo").is_some());

    let expression_condition = r#"Column { key: "condition-root"
        Text { key: "registered-alternate", text: bind(model.alternate) }
        if !model.alternate {
            Text { key: "condition-then", text: "activo" }
        } else {
            Text { key: "condition-else", text: "inactivo" }
        }
    }"#;
    let expression_condition =
        ui_view::encode(&ui_view::parse_view(expression_condition.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &expression_condition)
        .expect("la expresión derivada sobre la señal es hot-compatible");
    assert!(find_text(&tree, view_root, "inactivo").is_some());
    model.alternate.set(false);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(find_text(&tree, view_root, "activo").is_some());
    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
#[test]
fn hot_for_actualiza_literales_y_estilo_sin_perder_estado_de_filas_por_clave() {
    let _guard = SignalTestGuard::new();
    let deleted = Arc::new(AtomicUsize::new(0));
    let first = item(31, "uno", &deleted);
    let second = item(32, "dos", &deleted);
    let model = Arc::new(Modelo {
        visible: Signal::new(true),
        items: Signal::new(vec![Arc::clone(&first), Arc::clone(&second)]),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    mount(&mut tree, root, &scope, Arc::clone(&model));
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let first_name = find_text(&tree, root, "uno").unwrap();
    let second_name = find_text(&tree, root, "dos").unwrap();

    let updated = r##"Column { key: "root",
        if model.visible { Text { key: "shown", text: "visible" } }
        else { Text { key: "hidden", text: "oculto" } }
        for it in model.items, key = it.id {
            Row { key: "row", radius: 6,
                Text { key: "name", text: bind(it.nombre) }
                Text { key: "prefix", text: "Nuevo" }
                Button { key: "delete", text: "Borrar", on_click: action(it.borrar) }
            }
        }
    }"##;
    let updated = ui_view::encode(&ui_view::parse_view(updated.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &updated).expect("hot edit dentro de for");
    assert_eq!(find_text(&tree, root, "uno"), Some(first_name));
    assert_eq!(find_text(&tree, root, "dos"), Some(second_name));
    assert_eq!(find_all_text(&tree, root, "Nuevo").len(), 2);
    for row in [
        tree.parent(first_name).unwrap(),
        tree.parent(second_name).unwrap(),
    ] {
        assert_eq!(tree.corner_radius(row), Some(6.0));
    }

    first.nombre.set("UNO".to_owned());
    model
        .items
        .set(vec![Arc::clone(&second), Arc::clone(&first)]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert_eq!(find_text(&tree, root, "UNO"), Some(first_name));
    assert_eq!(find_text(&tree, root, "dos"), Some(second_name));

    let third = item(33, "tres", &deleted);
    model
        .items
        .set(vec![Arc::clone(&second), Arc::clone(&first), third]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert_eq!(find_all_text(&tree, root, "Nuevo").len(), 3);
    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
#[test]
fn hot_flows_con_keys_locales_no_aplican_props_a_otra_plantilla() {
    let _guard = SignalTestGuard::new();
    let deleted = Arc::new(AtomicUsize::new(0));
    let model = Arc::new(Modelo {
        visible: Signal::new(true),
        items: Signal::new(vec![item(41, "uno", &deleted), item(42, "dos", &deleted)]),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        let _ = ui::view!(ui => Column { key: "root",
            for it in model.items, key = it.id {
                Row { key: "left-row",
                    Text { key: "shared", text: "Izquierda" }
                }
            }
            for it in model.items, key = it.id {
                Row { key: "right-row",
                    Text { key: "shared", text: "Derecha" }
                }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    assert_eq!(find_all_text(&tree, root, "Izquierda").len(), 2);
    assert_eq!(find_all_text(&tree, root, "Derecha").len(), 2);

    let updated = r#"Column { key: "root",
        for it in model.items, key = it.id {
            Row { key: "left-row",
                Text { key: "shared", text: "Izquierda hot" }
            }
        }
        for it in model.items, key = it.id {
            Row { key: "right-row",
                Text { key: "shared", text: "Derecha" }
            }
        }
    }"#;
    let updated = ui_view::encode(&ui_view::parse_view(updated.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &updated).expect("hot en el primer for");
    assert_eq!(find_all_text(&tree, root, "Izquierda hot").len(), 2);
    assert_eq!(find_all_text(&tree, root, "Derecha").len(), 2);
    scope.dismount(&mut tree);
}

#[cfg(debug_assertions)]
fn find_all_text(tree: &WidgetTree, root: WidgetId, expected: &str) -> Vec<WidgetId> {
    let mut result = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let Paint::Text { content, .. } = tree.paint(id)
            && content == expected
        {
            result.push(id);
        }
        stack.extend_from_slice(tree.children(id));
    }
    result
}

#[cfg(debug_assertions)]
fn find_sliders(
    tree: &WidgetTree,
    root: WidgetId,
    semantics: &engine::semantics::SemanticsHandle,
) -> Vec<WidgetId> {
    let mut result = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if semantics.with_store(|store| {
            store
                .semantic(id)
                .is_some_and(|info| info.role == engine::semantics::SemanticRole::Slider)
        }) {
            result.push(id);
        }
        stack.extend(tree.children(id).iter().rev().copied());
    }
    result
}

#[cfg(debug_assertions)]
#[test]
fn hot_for_actualiza_props_de_slider_en_las_instancias_montadas() {
    let _guard = SignalTestGuard::new();
    let deleted = Arc::new(AtomicUsize::new(0));
    let first = item(51, "uno", &deleted);
    let second = item(52, "dos", &deleted);
    first.nivel.set(5.0);
    second.nivel.set(8.0);
    let model = Arc::new(Modelo {
        visible: Signal::new(true),
        items: Signal::new(vec![Arc::clone(&first), Arc::clone(&second)]),
    });
    let mut tree = WidgetTree::new();
    let root = root(&mut tree);
    let mut scope = Scope::new();
    let semantics = engine::semantics::SemanticsHandle::new();
    let context = ui::ContextStore::new();
    context.provide(semantics.clone());
    {
        let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
        ui.set_context_store(&context);
        let _ = ui::view!(ui => Column {
            key: "root",
            for it in model.items, key = it.id {
                Row { key: "row",
                    Slider {
                        key: "slider",
                        label: "Nivel",
                        a11y_label: "Nivel original",
                        value: bind(it.nivel),
                        min: 0,
                        max: 10,
                        step: 1
                    }
                }
            }
        });
    }
    let view_id = ui::hot::last_registered_view_id().unwrap();
    let sliders = find_sliders(&tree, root, &semantics);
    assert_eq!(sliders.len(), 2);
    semantics.with_store(|store| {
        for slider in &sliders {
            let info = store.semantic(*slider).unwrap();
            assert_eq!(info.label, "Nivel original");
            assert_eq!(info.min_numeric_value, Some(0.0));
            assert_eq!(info.max_numeric_value, Some(10.0));
            assert_eq!(info.numeric_value_step, Some(1.0));
        }
    });

    let updated = r#"Column { key: "root",
        for it in model.items, key = it.id {
            Row { key: "row",
                Slider {
                    key: "slider",
                    label: "Nivel",
                    a11y_label: "Nivel actualizado",
                    value: bind(it.nivel),
                    min: 2,
                    max: 20,
                    step: 3
                }
            }
        }
    }"#;
    let updated = ui_view::encode(&ui_view::parse_view(updated.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &updated).expect("hot reload de slider dentro de for");
    let current_sliders = find_sliders(&tree, root, &semantics);
    assert_eq!(current_sliders, sliders, "las instancias no se remontan");
    semantics.with_store(|store| {
        for slider in &sliders {
            let info = store.semantic(*slider).unwrap();
            assert_eq!(info.label, "Nivel actualizado");
            assert_eq!(info.min_numeric_value, Some(2.0));
            assert_eq!(info.max_numeric_value, Some(20.0));
            assert_eq!(info.numeric_value_step, Some(3.0));
        }
    });

    first.nivel.set(14.0);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    semantics.with_store(|store| {
        let info = store.semantic(sliders[0]).unwrap();
        assert_eq!(info.label, "Nivel actualizado");
        assert_eq!(info.numeric_value, Some(14.0));
        assert_eq!(info.min_numeric_value, Some(2.0));
        assert_eq!(info.max_numeric_value, Some(20.0));
        assert_eq!(info.numeric_value_step, Some(3.0));
    });
    scope.dismount(&mut tree);
}

fn invoke_click_in_subtree(tree: &mut WidgetTree, root: WidgetId) -> bool {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let children = tree.children(id).to_vec();
        if tree.try_invoke_on_click(id) {
            return true;
        }
        stack.extend(children);
    }
    false
}
