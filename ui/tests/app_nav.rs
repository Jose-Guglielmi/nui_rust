//! Contratos del builder de app y del ciclo de vida de navegación.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[cfg(debug_assertions)]
use engine::config::FrameInfo;
#[cfg(debug_assertions)]
use engine::state::Signal;
use engine::tree::{Paint, WidgetTree};
#[cfg(debug_assertions)]
use ui::nav::Navigator;

/// Serializa los tests que drenan la cola UI global (evita que un test
/// consuma el trabajo encolado por otro en paralelo).
static SIGNAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn text_exists(tree: &WidgetTree, parent: engine::tree::WidgetId, text: &str) -> bool {
    matches!(tree.paint(parent), Paint::Text { content, .. } if content == text)
        || tree
            .children(parent)
            .iter()
            .any(|id| text_exists(tree, *id, text))
}

#[cfg(debug_assertions)]
fn frame(config: &mut engine::EngineConfig, tree: &mut WidgetTree) {
    if let Some(on_frame) = config.on_frame.as_mut() {
        let _ = on_frame(tree, FrameInfo::default());
    }
}

#[cfg(debug_assertions)]
fn register_restart_routes(
    nav: &Navigator,
    note: Signal<String>,
    detail_params: Rc<RefCell<Vec<String>>>,
) {
    nav.route("inicio", |ui, _| {
        let _ = ui::view!(ui => Text { key: "inicio", text: "Inicio" });
    });
    let edit_note = note.clone();
    nav.route("ajustes", move |ui, _| {
        let _ = ui::view!(ui => TextField { key: "nota", text: bind(edit_note) });
    });
    nav.route("detalle", move |ui, params| {
        detail_params.borrow_mut().push(params.clone());
        let _ = ui::view!(ui => Text { key: "detalle", text: { params } });
    });
    // P072: la pila de `nui dev` solo guarda parámetros autorizados.
    nav.restore_with("detalle", |params| Some(params.to_owned()));
}

#[test]
fn config_builds_once_and_holds_scope_until_runtime_hook_is_dropped() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let captured = Rc::new(RefCell::new(None));
    let capture_scope = Rc::clone(&captured);
    let mut config = ui::app::config(ui::app::App::new("test").background("#123456").root(
        move |ui| {
            *capture_scope.borrow_mut() = Some(ui.scope().clone());
        },
    ));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut scope = captured.borrow().clone().unwrap();
    drop(config);
    assert!(!scope.disposed(), "el drop de config no desmonta el scope");
    assert!(tree.root().is_some());
    scope.dismount(&mut tree);
}

#[test]
fn config_app_lazy_preserves_declared_title_and_defers_factory_until_build_ui() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let calls = Rc::new(Cell::new(0));
    let factory_calls = Rc::clone(&calls);
    let mut config = ui::app::config(ui::app::App::new("Título declarado").lazy(move |app| {
        factory_calls.set(factory_calls.get() + 1);
        app.root(|ui| {
            let _ = ui::view!(ui => Text { key: "lazy-root", text: "listo" });
        })
    }));
    assert_eq!(config.title, "Título declarado");
    assert_eq!(calls.get(), 0, "la fábrica no corre al crear EngineConfig");

    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    assert_eq!(calls.get(), 1, "la fábrica corre dentro de build_ui");
    assert!(text_exists(&tree, tree.root().unwrap(), "listo"));
}

#[test]
fn config_lazy_legacy_uses_the_engine_default_title() {
    let config = ui::app::config_lazy(|| ui::app::App::new("título tardío"));
    assert_eq!(config.title, "UI Engine");
}

#[test]
fn safe_area_is_on_by_default_and_edge_to_edge_is_opt_in() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    assert_eq!(
        ui::app::config(ui::app::App::new("safe")).android_window_policy,
        None
    );
    assert_eq!(
        ui::app::config(ui::app::App::new("edge").safe_area(false)).android_window_policy,
        Some(engine::AndroidWindowPolicy::EdgeToEdge)
    );
}

#[cfg(debug_assertions)]
#[test]
fn navigation_retains_pages_pops_and_applies_hot_updates_while_hidden() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let nav = Navigator::new();
    let first_text = Signal::new("uno".to_owned());
    let first_text_route = first_text.clone();
    let first_view = Rc::new(RefCell::new(None));
    let first_view_route = Rc::clone(&first_view);
    let cleanups = Rc::new(Cell::new(0));
    let cleanup_route = Rc::clone(&cleanups);
    nav.route("one", move |ui, _| {
        let cleanup = Rc::clone(&cleanup_route);
        ui.scope()
            .on_cleanup(move || cleanup.set(cleanup.get() + 1));
        let _ = ui::view!(ui => Column {
            key: "one-root",
            Text { key: "label", text: bind(first_text_route) }
            TextField { key: "field", text: "preservado" }
        });
        *first_view_route.borrow_mut() = ui::hot::last_registered_view_id();
    });
    let page_cleanup = Rc::clone(&cleanups);
    nav.route("two", move |ui, _| {
        let page_cleanup = Rc::clone(&page_cleanup);
        ui.scope()
            .on_cleanup(move || page_cleanup.set(page_cleanup.get() + 1));
        let _ = ui::view!(ui => Text { key: "two", text: "dos" });
    });
    nav.route("three", |ui, _| {
        let _ = ui::view!(ui => Text { key: "three", text: "tres" });
    });
    nav.start("one");

    let mut config = ui::app::config(ui::app::App::new("nav").navigator(nav.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    frame(&mut config, &mut tree);
    let root = tree.root().unwrap();
    let first_host = tree.children(root)[0];
    assert!(text_exists(&tree, first_host, "uno"));

    nav.push("two");
    frame(&mut config, &mut tree);
    let first_view_id = first_view.borrow().clone().unwrap();
    if let ui::hot::EditorHandle::TextField(field) =
        ui::hot::editor_handle_for_test(&first_view_id, "field").unwrap()
    {
        field.borrow_mut().set_value(&mut tree, "editado");
    } else {
        panic!("se conserva el TextField de la página inferior");
    }
    assert_eq!(nav.current().as_deref(), Some("two"));
    let two_host = tree.children(root)[1];
    assert!(text_exists(&tree, two_host, "dos"));
    nav.push("three");
    frame(&mut config, &mut tree);
    assert_eq!(nav.current().as_deref(), Some("three"));
    let three_host = tree.children(root)[2];
    assert!(text_exists(&tree, three_host, "tres"));

    assert!(nav.pop());
    frame(&mut config, &mut tree);
    assert_eq!(nav.current().as_deref(), Some("two"));
    assert_eq!(cleanups.get(), 0, "la página inferior se conserva");

    assert!(nav.pop());
    frame(&mut config, &mut tree);
    assert_eq!(nav.current().as_deref(), Some("one"));
    assert_eq!(cleanups.get(), 1, "pop desmonta el scope superior");
    first_text.set("estado conservado".into());
    let runtime = engine::state::runtime::StateRuntime::new();
    assert!(engine::state::binding::drain_ui(&runtime, &mut tree));
    assert!(text_exists(&tree, first_host, "estado conservado"));
    if let ui::hot::EditorHandle::TextField(field) =
        ui::hot::editor_handle_for_test(&first_view_id, "field").unwrap()
    {
        assert_eq!(field.borrow().value(&tree), "editado");
    } else {
        panic!("se conserva el TextField de la página inferior");
    }

    let view = first_view.borrow().clone().unwrap();
    ui::hot::apply(
        &mut tree,
        &view,
        r#"Column { key="one-root" Text { key="label" text="hot oculto" } TextField { key="field" text="preservado" } }"#,
    )
    .unwrap();
    nav.push("three");
    frame(&mut config, &mut tree);
    assert!(nav.pop());
    frame(&mut config, &mut tree);
    assert!(text_exists(&tree, first_host, "hot oculto"));

    nav.push("two");
    frame(&mut config, &mut tree);
    assert!(tree.handle_back_for_test(false, false));
    frame(&mut config, &mut tree);
    assert_eq!(nav.current().as_deref(), Some("one"));
    assert!(
        !tree.handle_back_for_test(false, false),
        "Back de raíz no se consume"
    );
    nav.replace("three");
    frame(&mut config, &mut tree);
    assert_eq!(nav.current().as_deref(), Some("three"));
}

#[cfg(debug_assertions)]
#[test]
fn navigation_restores_stack_params_and_bound_editor_after_dev_restart() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let file = std::env::temp_dir().join(format!("ui-nav-hot-state-{}.txt", std::process::id()));
    unsafe {
        std::env::set_var("NUI_HOT_STATE_FILE", &file);
        std::env::set_var("NUI_DEV_SESSION", "nav-restart-test");
    }
    ui::hot::reset_kept_state_for_test();

    let first_note = Signal::new(String::new());
    let first_params = Rc::new(RefCell::new(Vec::new()));
    let first_nav = Navigator::new();
    register_restart_routes(&first_nav, first_note.clone(), first_params);
    first_nav.start("inicio");
    let mut first_config =
        ui::app::config(ui::app::App::new("nav-before-restart").navigator(first_nav.clone()));
    let mut first_tree = WidgetTree::new();
    first_config.build_ui.take().unwrap()(&mut first_tree);
    frame(&mut first_config, &mut first_tree);

    first_nav.push("ajustes");
    frame(&mut first_config, &mut first_tree);
    first_note.set("nota de QA".to_string());
    first_nav.push_with("detalle", first_note.get());
    frame(&mut first_config, &mut first_tree);
    assert_eq!(first_nav.current().as_deref(), Some("detalle"));
    assert_eq!(ui::hot::save_kept_state(), 2);

    // Imita un proceso nuevo: se conserva el archivo de sesión, no el registry.
    ui::hot::reset_kept_state_for_test();
    let restored_note = Signal::new(String::new());
    let restored_params = Rc::new(RefCell::new(Vec::new()));
    let restored_nav = Navigator::new();
    register_restart_routes(
        &restored_nav,
        restored_note.clone(),
        restored_params.clone(),
    );
    restored_nav.start("inicio");
    let mut restored_config =
        ui::app::config(ui::app::App::new("nav-after-restart").navigator(restored_nav.clone()));
    let mut restored_tree = WidgetTree::new();
    restored_config.build_ui.take().unwrap()(&mut restored_tree);
    frame(&mut restored_config, &mut restored_tree);

    assert_eq!(restored_nav.current().as_deref(), Some("detalle"));
    assert_eq!(
        restored_nav.stack().get(),
        vec![
            "inicio".to_string(),
            "ajustes".to_string(),
            "detalle".to_string()
        ]
    );
    assert_eq!(restored_note.get(), "nota de QA");
    assert_eq!(
        restored_params.borrow().as_slice(),
        &["nota de QA".to_string()]
    );
    let detail_host = *restored_tree
        .children(restored_tree.root().unwrap())
        .last()
        .unwrap();
    assert!(text_exists(&restored_tree, detail_host, "nota de QA"));

    ui::hot::reset_kept_state_for_test();
    let _ = std::fs::remove_file(file);
    unsafe {
        std::env::remove_var("NUI_HOT_STATE_FILE");
        std::env::remove_var("NUI_DEV_SESSION");
    }
}
