//! Image integration coverage for compiled views, hot reload, and interpreted IR.

use std::{
    fs,
    path::PathBuf,
    sync::{Mutex, MutexGuard},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use engine::{
    state::{StateRuntime, drain_ui},
    taffy::Style,
    tree::{Paint, WidgetId, WidgetTree},
};
use ui::{Scope, UiContext};

/// Serializa los tests que drenan la cola UI global (evita que un test
/// consuma el trabajo encolado por otro en paralelo).
static SIGNAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

static IMAGE_TEST_LOCK: Mutex<()> = Mutex::new(());

fn image_test_lock() -> MutexGuard<'static, ()> {
    IMAGE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn fixture(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "ui-view-image-{}-{label}-{nonce}.png",
        std::process::id()
    ));
    fs::write(&path, PNG_1X1).unwrap();
    path
}

/// Ruta para un literal del IR: las `\\` de Windows van escapadas.
fn ir_path(src: &str) -> String {
    src.replace('\\', "\\\\")
}

fn root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn drain_until_texture(tree: &mut WidgetTree, id: WidgetId) {
    let runtime = StateRuntime::new();
    for _ in 0..200 {
        drain_ui(&runtime, tree);
        let has_texture = tree
            .children(id)
            .iter()
            .any(|child| matches!(tree.paint(*child), Paint::Texture { .. }));
        if has_texture {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("la imagen no llegó a textura");
}

#[cfg(debug_assertions)]
#[test]
fn image_macro_hot_reload_and_missing_source() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _guard = image_test_lock();
    let first = fixture("first");
    let second = fixture("second");
    let first_src = first.to_string_lossy().into_owned();
    let second_src = second.to_string_lossy().into_owned();
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let image_id;
    {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        image_id = ui::view!(ui => Image {
            key: "photo", src: { first_src.as_str() }, width: 32, height: 24,
            fit: "contain", placeholder: "#112233", radius: 4
        });
    }
    drain_until_texture(&mut tree, image_id);
    assert!(
        tree.children(image_id)
            .iter()
            .any(|child| matches!(tree.paint(*child), Paint::Texture { .. }))
    );

    let ir = format!(
        r#"Image {{ key="photo" src="{}" width=48 height=36 fit="cover" placeholder=#112233 radius=4 }}"#,
        ir_path(&second_src)
    );
    assert!(ui::hot::apply(&mut tree, &ui::hot::last_registered_view_id().unwrap(), &ir).is_ok());
    assert!(tree.contains(image_id), "hot reload debe conservar el nodo");
    drain_until_texture(&mut tree, image_id);
    assert_eq!(
        tree.style(image_id).size.width,
        engine::taffy::Dimension::length(48.)
    );
    assert_eq!(
        tree.style(image_id).size.height,
        engine::taffy::Dimension::length(36.)
    );
    let dynamic_src_change =
        r#"Image { key="photo" src=expr("other_path.as_str()") width=48 height=36 fit="cover" }"#;
    assert!(matches!(
        ui::hot::apply(
            &mut tree,
            &ui::hot::last_registered_view_id().unwrap(),
            dynamic_src_change
        ),
        Err(ui::hot::HotError::NeedsRebuild(_))
    ));

    let missing = format!(
        r#"Image {{ key="photo" src="{}.missing" width=48 height=36 fit="cover" }}"#,
        ir_path(&second_src)
    );
    assert!(
        ui::hot::apply(
            &mut tree,
            &ui::hot::last_registered_view_id().unwrap(),
            &missing
        )
        .is_ok()
    );
    for _ in 0..100 {
        drain_ui(&StateRuntime::new(), &mut tree);
        if matches!(tree.paint(image_id), Paint::Solid { .. }) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(tree.paint(image_id), Paint::Solid { .. }));
    scope.dismount(&mut tree);
    let _ = fs::remove_file(first);
    let _ = fs::remove_file(second);
}

#[cfg(debug_assertions)]
#[test]
fn hot_fit_and_bounds_keep_the_loaded_texture() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _guard = image_test_lock();
    let path = fixture("resize");
    let src = path.to_string_lossy().into_owned();
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let image_id = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui::view!(ui => Image {
            key: "logo", src: { src.as_str() }, width: 48, height: 48, fit: "cover"
        })
    };
    drain_until_texture(&mut tree, image_id);
    let image_node = tree.children(image_id)[0];
    let Paint::Texture {
        handle: texture_before,
    } = tree.paint(image_node)
    else {
        panic!("expected loaded texture before hot apply");
    };
    let texture_before = *texture_before;

    let updated =
        r#"Image { key="logo" src=expr("src.as_str()") width=96 height=64 fit="contain" }"#;
    ui::hot::apply(
        &mut tree,
        &ui::hot::last_registered_view_id().unwrap(),
        updated,
    )
    .unwrap();
    assert!(matches!(
        tree.paint(image_node),
        Paint::Texture { handle } if *handle == texture_before
    ));
    assert_eq!(
        tree.style(image_id).size.width,
        engine::taffy::Dimension::length(96.)
    );
    assert_eq!(
        tree.style(image_id).size.height,
        engine::taffy::Dimension::length(64.)
    );
    assert_eq!(
        tree.style(image_node).size.width,
        engine::taffy::Dimension::length(64.)
    );
    assert_eq!(
        tree.style(image_node).size.height,
        engine::taffy::Dimension::length(64.)
    );
    scope.dismount(&mut tree);
    let _ = fs::remove_file(path);
}

#[test]
fn image_macro_and_mount_ir_have_texture_parity() {
    let _guard = SIGNAL_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _guard = image_test_lock();
    let path = fixture("parity");
    let src = path.to_string_lossy().into_owned();
    let mut macro_tree = WidgetTree::new();
    let macro_root = root(&mut macro_tree);
    let mut scope = Scope::new();
    let macro_id = {
        let mut ui = UiContext::new(&mut macro_tree, &scope, macro_root).unwrap();
        ui::view!(ui => Image { key: "image", src: { src.as_str() }, width: 16, height: 12, fit: "fill" })
    };

    let mut ir_tree = WidgetTree::new();
    let ir_root = root(&mut ir_tree);
    let mut ir_scope = Scope::new();
    let ir_id = {
        let mut ui = UiContext::new(&mut ir_tree, &ir_scope, ir_root).unwrap();
        let ir = ui_view::decode(&format!(
            r#"Image {{ key="image" src="{}" width=16 height=12 fit="fill" }}"#,
            ir_path(&src)
        ))
        .unwrap();
        ui::view_runtime::mount_ir(&mut ui, &ir, &ui::view_runtime::Env).unwrap()
    };
    drain_until_texture(&mut macro_tree, macro_id);
    drain_until_texture(&mut ir_tree, ir_id);
    for tree in [&macro_tree, &ir_tree] {
        assert!(
            tree.children(if tree.contains(macro_id) {
                macro_id
            } else {
                ir_id
            })
            .iter()
            .any(|child| matches!(tree.paint(*child), Paint::Texture { .. }))
        );
    }
    scope.dismount(&mut macro_tree);
    ir_scope.dismount(&mut ir_tree);
    let _ = fs::remove_file(path);
}

#[cfg(debug_assertions)]
#[test]
fn embedded_asset_view_registers_its_project_relative_origin() {
    let mut tree = WidgetTree::new();
    let parent = root(&mut tree);
    let mut scope = Scope::new();
    let image_id = {
        let mut ui = UiContext::new(&mut tree, &scope, parent).unwrap();
        ui::view!(ui => Image {
            key: "embedded",
            src: { ui::ImageSource::Asset(include_bytes!("../assets/hot-reload-fixture.bin")) },
            width: 12,
            height: 12
        })
    };
    assert!(tree.contains(image_id));
    assert_eq!(
        ui::hot::asset_key_from_include(
            env!("CARGO_MANIFEST_DIR"),
            file!(),
            "../assets/hot-reload-fixture.bin"
        ),
        Some("assets/hot-reload-fixture.bin".into()),
        "source file: {}",
        file!()
    );
    scope.dismount(&mut tree);
}
