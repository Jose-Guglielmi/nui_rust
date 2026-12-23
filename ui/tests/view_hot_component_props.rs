//! Hot reload coverage for literal props on already-mounted components.
#![cfg(debug_assertions)]

use engine::state::{Signal, StateRuntime, drain_ui};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::{Scope, UiContext};

static SIGNAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static STATEFUL_COMPONENT_VIEW_ID: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

struct LocalComponentState {
    count: Signal<u32>,
    draft: Signal<String>,
}

impl LocalComponentState {
    fn increment(&self) {
        self.count.set(self.count.get() + 1);
    }
}

#[ui::component]
fn StatefulBadge(ui: &mut UiContext<'_>, title: String) -> WidgetId {
    let (count, draft) = if title == "tipo" {
        let draft = Signal::new("inicial".to_owned());
        let count = Signal::new(0);
        (count, draft)
    } else {
        let count = Signal::new(0);
        let draft = Signal::new("inicial".to_owned());
        (count, draft)
    };
    let state = std::sync::Arc::new(LocalComponentState { count, draft });
    let extra = (title == "reiniciar").then(|| Signal::new(false));
    let _ = extra;
    let root = ui::view!(ui => Column {
        key: "stateful-inner-root",
        Text { key: "stateful-title", text: { title.clone() } }
        Text { key: "stateful-count", text: bind(state.count) }
        Button { key: "stateful-increment", text: "+", on_click: action(state.increment) }
        TextField { key: "stateful-inner-field", text: bind(state.draft) }
    });
    *STATEFUL_COMPONENT_VIEW_ID
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = ui::hot::last_registered_view_id();
    root
}

#[ui::component]
fn Badge(ui: &mut UiContext<'_>, nombre: String, #[default(false)] activo: bool) -> WidgetId {
    let rendered = if activo {
        format!("*{nombre}")
    } else {
        nombre.clone()
    };
    ui::view!(ui => Text {
        key: "badge",
        text: { rendered }
    })
}

struct Unsupported;

#[ui::component]
fn Odd(
    ui: &mut UiContext<'_>,
    #[default(crate::Unsupported)] value: crate::Unsupported,
) -> WidgetId {
    let _ = value;
    ui::view!(ui => Text { key: "odd", text: "odd" })
}

#[ui::component]
fn DefaultTag(
    ui: &mut UiContext<'_>,
    #[default("default-tag".to_owned())] label: String,
) -> WidgetId {
    ui::view!(ui => Text { key: "default-tag", text: { label } })
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn has_text(tree: &WidgetTree, root: WidgetId, expected: &str) -> bool {
    matches!(tree.paint(root), Paint::Text { content, .. } if content == expected)
        || tree
            .children(root)
            .iter()
            .any(|id| has_text(tree, *id, expected))
}

fn text_id(tree: &WidgetTree, root: WidgetId, expected: &str) -> Option<WidgetId> {
    if matches!(tree.paint(root), Paint::Text { content, .. } if content == expected) {
        return Some(root);
    }
    tree.children(root)
        .iter()
        .find_map(|id| text_id(tree, *id, expected))
}

struct FlowItem {
    id: u32,
    value: Signal<String>,
}

impl PartialEq for FlowItem {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

struct FlowModel {
    visible: Signal<bool>,
    items: Signal<Vec<std::sync::Arc<FlowItem>>>,
}

fn mount(source: impl FnOnce(&mut UiContext<'_>)) -> (WidgetTree, Scope, WidgetId, String) {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let scope = Scope::new();
    let view_id;
    {
        let mut cx = UiContext::new(&mut tree, &scope, parent).unwrap();
        source(&mut cx);
        view_id = ui::hot::last_registered_view_id().unwrap();
    }
    (tree, scope, parent, view_id)
}

#[test]
fn remonta_literal_default_y_preserva_hermano_y_editor() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut tree, _scope, parent, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column {
            key: "root",
            Badge { key: "first", nombre: "Antes" }
            Badge { key: "sibling", nombre: "Hermana" }
            TextField { key: "field", text: "inicial" }
        });
    });
    let column = tree.children(parent)[0];
    let sibling_before = tree.children(column)[1];
    let ui::hot::EditorHandle::TextField(editor) =
        ui::hot::editor_handle_for_test(&view_id, "field").unwrap()
    else {
        panic!("TextField esperado")
    };
    editor.borrow_mut().set_value(&mut tree, "editado");

    ui::hot::apply(
        &mut tree,
        &view_id,
        r#"Column { key="root" Badge { key="first" nombre="Después" } Badge { key="sibling" nombre="Hermana" } TextField { key="field" text="inicial" } }"#,
    ).unwrap();
    assert!(has_text(&tree, column, "Después"));
    assert_eq!(tree.children(column)[1], sibling_before);
    assert_eq!(editor.borrow().value(&tree), "editado");

    ui::hot::apply(
        &mut tree,
        &view_id,
        r#"Column { key="root" Badge { key="first" nombre="Después" activo=true } Badge { key="sibling" nombre="Hermana" } TextField { key="field" text="inicial" } }"#,
    ).unwrap();
    assert!(has_text(&tree, column, "*Después"));
}

#[test]
fn expresion_cambiada_y_tipo_no_soportado_piden_rebuild() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut tree, _scope, _, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column {
            key: "root",
            Badge { key: "badge", nombre: { String::from("A") } }
            Badge { key: "other", nombre: "Antes" }
        });
    });
    let error = ui::hot::apply(
        &mut tree,
        &view_id,
        r#"Column { key="root" Badge { key="badge" nombre=expr("String::from(\"B\")") } Badge { key="other" nombre="Antes" } }"#,
    ).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("expresión fuera del subconjunto"),
        "{error}"
    );
    ui::hot::apply(
        &mut tree,
        &view_id,
        r#"Column { key="root" Badge { key="badge" nombre=expr("String::from(\"A\")") } Badge { key="other" nombre="Después" } }"#,
    ).unwrap();
    assert!(has_text(
        &tree,
        tree.children(tree.root().unwrap())[0],
        "Después"
    ));

    let (mut tree, _scope, _, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column { key: "root", Odd { key: "odd" } });
    });
    let error = ui::hot::apply(
        &mut tree,
        &view_id,
        r#"Column { key="root" Odd { key="odd" value="y" } }"#,
    )
    .unwrap_err();
    assert!(error.to_string().contains("value"));
}

#[test]
fn estructura_componentes_agrega_quita_y_reordena_sin_tocar_hermanos() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut tree, _scope, parent, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column {
            key: "root",
            Badge { key: "a", nombre: "A" }
            Badge { key: "b", nombre: "B" }
            TextField { key: "field", text: "inicial" }
        });
    });
    let column = tree.children(parent)[0];
    let [a, b, field] = tree.children(column) else {
        panic!("tres hijos")
    };
    let (a, b, field) = (*a, *b, *field);
    let ui::hot::EditorHandle::TextField(editor) =
        ui::hot::editor_handle_for_test(&view_id, "field").unwrap()
    else {
        panic!()
    };
    editor.borrow_mut().set_value(&mut tree, "editado");

    let inserted = ui_view::encode(&ui_view::parse_view(r#"Column { key: "root" Badge { key: "a" nombre: "A" } Badge { key: "middle" nombre: "M" } Badge { key: "b" nombre: "B" } TextField { key: "field" text: "inicial" } }"#.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &inserted).unwrap();
    let children = tree.children(column);
    assert_eq!(children.len(), 4);
    assert_eq!(children[0], a);
    assert_eq!(children[2], b);
    assert_eq!(children[3], field);
    assert!(has_text(&tree, children[1], "M"));

    let removed_scope = ui::hot::component_scope_for_test(&view_id, "middle").unwrap();
    let removed = ui_view::encode(&ui_view::parse_view(r#"Column { key: "root" Badge { key: "a" nombre: "A" } Badge { key: "b" nombre: "B" } TextField { key: "field" text: "inicial" } }"#.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &removed).unwrap();
    assert!(removed_scope.disposed());
    assert_eq!(tree.children(column), &[a, b, field]);
    assert_eq!(editor.borrow().value(&tree), "editado");

    let reordered = ui_view::encode(&ui_view::parse_view(r#"Column { key: "root" Badge { key: "b" nombre: "B" } Badge { key: "a" nombre: "A" } TextField { key: "field" text: "inicial" } }"#.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &reordered).unwrap();
    assert_eq!(tree.children(column), &[b, a, field]);
}

#[test]
fn agregado_con_expr_o_constructor_desconocido_falla_sin_mutar_y_luego_se_actualiza() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut tree, _scope, parent, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column { key: "root", Badge { key: "a", nombre: "A" } Text { key: "plain", text: "intacto" } });
    });
    let column = tree.children(parent)[0];
    let before = tree.children(column).to_vec();
    let expression = ui_view::encode(&ui_view::parse_view(r#"Column { key: "root" Badge { key: "a" nombre: "A" } Badge { key: "new" nombre: { String::from("B") } } Text { key: "plain" text: "intacto" } }"#.parse().unwrap()).unwrap());
    assert!(
        matches!(ui::hot::apply(&mut tree, &view_id, &expression), Err(ui::hot::HotError::NeedsRebuild(reason)) if reason.contains("expresión fuera del subconjunto"))
    );
    assert_eq!(tree.children(column), before);
    let unknown = ui_view::encode(&ui_view::parse_view(r#"Column { key: "root" Badge { key: "a" nombre: "A" } MissingWidget { key: "unknown" value: "x" } Text { key: "plain" text: "intacto" } }"#.parse().unwrap()).unwrap());
    assert!(
        matches!(ui::hot::apply(&mut tree, &view_id, &unknown), Err(ui::hot::HotError::NeedsRebuild(reason)) if reason.contains("MissingWidget"))
    );
    assert_eq!(tree.children(column), before);

    let add = ui_view::encode(&ui_view::parse_view(r#"Column { key: "root" Badge { key: "a" nombre: "A" } Badge { key: "new" nombre: "B" } Text { key: "plain" text: "intacto" } }"#.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &add).unwrap();
    let update = ui_view::encode(&ui_view::parse_view(r#"Column { key: "root" Badge { key: "a" nombre: "A" } Badge { key: "new" nombre: "B2" } Text { key: "plain" text: "intacto" } }"#.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &update).unwrap();
    assert!(has_text(&tree, tree.children(column)[1], "B2"));
}

#[test]
fn nueva_instancia_sin_props_usa_defaults() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut tree, _scope, parent, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column {
            key: "root",
            Badge { key: "existing", nombre: "A" }
            DefaultTag { key: "default" }
        });
    });
    let ir = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "root" Badge { key: "existing" nombre: "A" } }"#
                .parse()
                .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(&mut tree, &view_id, &ir).unwrap();
    let ir = ui_view::encode(&ui_view::parse_view(
        r#"Column { key: "root" Badge { key: "existing" nombre: "A" } DefaultTag { key: "default" } }"#
            .parse().unwrap(),
    ).unwrap());
    ui::hot::apply(&mut tree, &view_id, &ir).unwrap();
    assert!(has_text(&tree, tree.children(parent)[0], "default-tag"));
}

#[test]
fn componentes_en_flujos_reconcilian_por_key_y_registran_ramas_inactivas() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let item = std::sync::Arc::new(FlowItem {
        id: 7,
        value: Signal::new("inicial".to_owned()),
    });
    let model = std::sync::Arc::new(FlowModel {
        visible: Signal::new(false),
        items: Signal::new(vec![std::sync::Arc::clone(&item)]),
    });
    let (mut tree, _scope, parent, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column {
            key: "root",
            if model.visible {
                Badge { key: "conditional", nombre: "Inicial" }
            } else {
                Text { key: "hidden", text: "hidden" }
            }
            for item in model.items, key = item.id {
                Row { key: "row",
                    Badge { key: "badge", nombre: "Antes" }
                    Badge { key: "keep", nombre: "Conservar" }
                    TextField { key: "field", text: bind(item.value) }
                }
            }
        });
    });
    let before_badge = text_id(&tree, parent, "Antes").unwrap();
    let before_keep = text_id(&tree, parent, "Conservar").unwrap();
    let before_field = ui::hot::editor_handle_for_test(&view_id, "field").unwrap();
    let ui::hot::EditorHandle::TextField(field) = &before_field else {
        panic!("TextField esperado")
    };
    let field_id = field.borrow().id();
    field.borrow_mut().set_value(&mut tree, "editado");
    assert_eq!(item.value.get(), "editado");

    let changed = ui_view::encode(
        &ui_view::parse_view(
            r#"Column { key: "root",
                if model.visible {
                    Column { key: "branch",
                        Badge { key: "conditional", nombre: "Hot" }
                        Text { key: "branch-extra", text: "rama-hot" }
                    }
                } else {
                    Text { key: "hidden", text: "hidden" }
                }
                for item in model.items, key = item.id {
                    Row { key: "row",
                        Badge { key: "keep", nombre: "Conservar" }
                        Badge { key: "badge", nombre: "Después" }
                        Badge { key: "new", nombre: "Nuevo" }
                        TextField { key: "field", text: bind(item.value) }
                    }
                }
            }"#
            .parse()
            .unwrap(),
        )
        .unwrap(),
    );
    ui::hot::apply(&mut tree, &view_id, &changed).unwrap();
    assert!(text_id(&tree, parent, "Después").is_some());
    assert!(text_id(&tree, parent, "Nuevo").is_some());
    assert_ne!(text_id(&tree, parent, "Después"), Some(before_badge));
    assert_eq!(text_id(&tree, parent, "Conservar"), Some(before_keep));
    let ui::hot::EditorHandle::TextField(field_after) =
        ui::hot::editor_handle_for_test(&view_id, "field").unwrap()
    else {
        panic!("TextField esperado")
    };
    assert_eq!(field_after.borrow().id(), field_id);
    assert_eq!(field_after.borrow().value(&tree), "editado");

    model.visible.set(true);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(text_id(&tree, parent, "Hot").is_some());
    assert!(text_id(&tree, parent, "rama-hot").is_some());
    item.value.set("reactivo".to_owned());
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert_eq!(field_after.borrow().value(&tree), "reactivo");
}

#[test]
fn props_de_componente_reutilizan_senales_locales_y_estado_del_editor() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut tree, mut scope, parent, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column {
            key: "stateful-parent",
            StatefulBadge { key: "stateful", title: "antes" }
        });
    });
    let inner_view_id = STATEFUL_COMPONENT_VIEW_ID
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("view interna del componente registrada");
    let parent_root = tree.children(parent)[0];
    let old_component_root = tree.children(parent_root)[0];
    let increment = ui::hot::button_handle_for_test(&inner_view_id, "stateful-increment")
        .expect("botón interno");
    tree.invoke_on_click(increment.borrow().id());
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    assert!(has_text(&tree, parent_root, "1"));

    let ui::hot::EditorHandle::TextField(editor) =
        ui::hot::editor_handle_for_test(&inner_view_id, "stateful-inner-field")
            .expect("editor interno")
    else {
        panic!("TextField esperado")
    };
    editor.borrow_mut().set_value(&mut tree, "texto editado");
    editor.borrow().set_selection(&mut tree, 3, 8);
    editor.borrow_mut().focus(&mut tree);
    let old_editor_id = editor.borrow().id();

    let changed =
        r#"Column { key: "stateful-parent" StatefulBadge { key: "stateful", title: "después" } }"#;
    let changed = ui_view::encode(&ui_view::parse_view(changed.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &changed).expect("cambio literal hot");

    let component_root = tree.children(parent_root)[0];
    assert_ne!(component_root, old_component_root);
    assert!(has_text(&tree, parent_root, "después"));
    assert!(
        has_text(&tree, parent_root, "1"),
        "la señal contador se conserva"
    );
    let ui::hot::EditorHandle::TextField(editor) =
        ui::hot::editor_handle_for_test(&inner_view_id, "stateful-inner-field")
            .expect("editor interno actualizado")
    else {
        panic!("TextField esperado")
    };
    assert_ne!(editor.borrow().id(), old_editor_id);
    assert_eq!(editor.borrow().value(&tree), "texto editado");
    assert_eq!(editor.borrow().selection(), Some((3, 8)));
    assert_eq!(tree.focused(), Some(editor.borrow().id()));

    let changed_type =
        r#"Column { key: "stateful-parent" StatefulBadge { key: "stateful", title: "tipo" } }"#;
    let changed_type =
        ui_view::encode(&ui_view::parse_view(changed_type.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &changed_type)
        .expect("un cambio de tipo en el mismo índice remonta el componente");
    assert!(
        has_text(&tree, parent_root, "0"),
        "el contador cambia de tipo/orden"
    );
    let ui::hot::EditorHandle::TextField(editor) =
        ui::hot::editor_handle_for_test(&inner_view_id, "stateful-inner-field")
            .expect("editor interno tras mismatch de tipo")
    else {
        panic!("TextField esperado")
    };
    assert_eq!(editor.borrow().value(&tree), "texto editado");
    assert_eq!(editor.borrow().selection(), Some((3, 8)));

    let changed_count = r#"Column { key: "stateful-parent" StatefulBadge { key: "stateful", title: "reiniciar" } }"#;
    let changed_count =
        ui_view::encode(&ui_view::parse_view(changed_count.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &changed_count)
        .expect("el cambio en cantidad de señales remonta con motivo");
    assert!(
        has_text(&tree, parent_root, "0"),
        "señales no alineadas se reinician"
    );
    let ui::hot::EditorHandle::TextField(editor) =
        ui::hot::editor_handle_for_test(&inner_view_id, "stateful-inner-field")
            .expect("editor interno luego del fallback")
    else {
        panic!("TextField esperado")
    };
    assert_eq!(editor.borrow().value(&tree), "texto editado");
    assert_eq!(editor.borrow().selection(), Some((3, 8)));
    scope.dismount(&mut tree);
}

#[test]
fn expresion_compilada_inalterada_se_conserva_y_la_soportada_puede_cambiar() {
    let _guard = SIGNAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let item = std::sync::Arc::new(FlowItem {
        id: 19,
        value: Signal::new("Inicial".to_owned()),
    });
    let model = std::sync::Arc::new(FlowModel {
        visible: Signal::new(false),
        items: Signal::new(vec![std::sync::Arc::clone(&item)]),
    });
    let (mut tree, _scope, parent, view_id) = mount(|cx| {
        let _ = ui::view!(cx => Column {
            key: "root",
            for item in model.items, key = item.id {
                Row { key: "row",
                    Badge { key: "badge", nombre: { item.value.get() } }
                }
            }
        });
    });
    let before_text = text_id(&tree, parent, "Inicial").unwrap();
    let source = r#"Column { key: "root"
        for item in model.items, key = item.id {
            Row { key: "row"
                Badge { key: "badge", nombre: { item.value.get() } }
            }
        }
    }"#;
    let with_literal = source.replace(
        r#"key: "root""#,
        r#"key: "root" Text { key: "title", text: "Lista" }"#,
    );
    let encode =
        |source: &str| ui_view::encode(&ui_view::parse_view(source.parse().unwrap()).unwrap());
    ui::hot::apply(&mut tree, &view_id, &encode(&with_literal)).unwrap();
    assert_eq!(text_id(&tree, parent, "Inicial"), Some(before_text));
    assert!(text_id(&tree, parent, "Lista").is_some());

    let unsupported = with_literal.replace("item.value.get()", "item.value.clone().get()");
    let before_children = tree.children(parent).to_vec();
    assert!(matches!(
        ui::hot::apply(&mut tree, &view_id, &encode(&unsupported)),
        Err(ui::hot::HotError::NeedsRebuild(reason))
            if reason.contains("ruta no registrada en el binario: item.value")
    ));
    assert_eq!(tree.children(parent), before_children);
    assert_eq!(text_id(&tree, parent, "Inicial"), Some(before_text));

    let supported = with_literal.replace("item.value.get()", r#""Hot""#);
    ui::hot::apply(&mut tree, &view_id, &encode(&supported)).unwrap();
    assert!(text_id(&tree, parent, "Hot").is_some());

    let second = std::sync::Arc::new(FlowItem {
        id: 20,
        value: Signal::new("No debe usarse".to_owned()),
    });
    model.items.set(vec![std::sync::Arc::clone(&item), second]);
    assert!(drain_ui(&StateRuntime::new(), &mut tree));
    fn count_text(tree: &WidgetTree, root: WidgetId, expected: &str) -> usize {
        usize::from(matches!(
            tree.paint(root),
            Paint::Text { content, .. } if content == expected
        )) + tree
            .children(root)
            .iter()
            .map(|child| count_text(tree, *child, expected))
            .sum::<usize>()
    }
    assert_eq!(count_text(&tree, parent, "Hot"), 2);
}
