//! Regresión: las referencias a señales en `view!` se conservan entre builds.

use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use std::rc::Rc;
use std::sync::Arc;
use ui::{Scope, UiContext};

struct Model {
    label: Signal<String>,
    input: Signal<String>,
    area: Signal<String>,
    checked: Signal<bool>,
    visible: Signal<bool>,
    empty: Signal<bool>,
}

struct RowItem {
    uid: u32,
    name: Signal<String>,
}

impl PartialEq for RowItem {
    fn eq(&self, other: &Self) -> bool {
        self.uid == other.uid
    }
}

struct RowsModel {
    rows: Signal<Vec<Arc<RowItem>>>,
}

fn mount(tree: &mut WidgetTree, root: WidgetId, scope: &Scope, model: Rc<Model>) {
    let mut ui = UiContext::new(tree, scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "root",
        Text { key: "label", text: bind(model.label) }
        TextField { key: "input", text: bind(model.input) }
        TextArea { key: "area", text: bind(model.area) }
        Checkbox { key: "checked", label: "Activo", checked: bind(model.checked) }
        if model.visible {
            Column { key: "cart",
                if model.empty {
                    Text { key: "empty", text: "Todavía no agregaste productos" }
                }
            }
        }
    });
}

fn mount_rows(tree: &mut WidgetTree, root: WidgetId, scope: &Scope, model: Rc<RowsModel>) {
    let mut ui = UiContext::new(tree, scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "rows",
        for row in model.rows, key = row.uid {
            Text { key: "name", text: bind(row.name) }
        }
    });
}

#[test]
fn view_bind_and_if_are_registered_for_hot_snapshots() {
    if !cfg!(debug_assertions) {
        return;
    }
    let file = std::env::temp_dir().join(format!("ui-hot-auto-{}.txt", std::process::id()));
    unsafe {
        std::env::set_var("NUI_HOT_STATE_FILE", &file);
        std::env::set_var("NUI_DEV_SESSION", "auto-test");
    }
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let first = Rc::new(Model {
        label: Signal::new("hello".into()),
        input: Signal::new("entrada".into()),
        area: Signal::new("texto inicial".into()),
        checked: Signal::new(false),
        visible: Signal::new(true),
        empty: Signal::new(true),
    });
    mount(&mut tree, root, &scope, Rc::clone(&first));
    first.label.set("after-edit".into());
    first.input.set("input-edited".into());
    first.area.set("area-edited\nsegunda línea".into());
    first.checked.set(true);
    first.visible.set(false);
    first.empty.set(false);
    assert_eq!(ui::hot::save_kept_state(), 5);
    let saved = std::fs::read_to_string(&file).unwrap();
    let decoded = saved
        .lines()
        .skip(1)
        .map(|line| {
            let key = line.split('\t').next().unwrap();
            key.as_bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
                .collect::<Vec<_>>()
        })
        .map(String::from_utf8)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(!decoded.iter().any(|key| key.ends_with("=model.label")));
    assert!(
        decoded
            .iter()
            .any(|key| key.ends_with("/root/input.text=model.input"))
    );
    assert!(
        decoded
            .iter()
            .any(|key| key.ends_with("/root/area.text=model.area"))
    );
    assert!(
        decoded
            .iter()
            .any(|key| key.ends_with("/root/checked.checked=model.checked"))
    );
    assert!(
        decoded
            .iter()
            .any(|key| key.ends_with("/root/if.condition=model.visible"))
    );
    assert!(
        decoded
            .iter()
            .any(|key| key.ends_with("/root/if/then/cart/if.condition=model.empty"))
    );
    assert!(
        decoded
            .iter()
            .any(|key| { key.contains("::mount::{{closure}}/root/input.text=model.input") }),
        "el scope estable incluye la función contenedora, no la línea"
    );

    let mut next_tree = WidgetTree::new();
    let next_root = next_tree.create_widget(None, Style::default(), Paint::None);
    let next_scope = Scope::new();
    let next_model = Rc::new(Model {
        label: Signal::new("fresh".into()),
        input: Signal::new("default".into()),
        area: Signal::new("textarea default".into()),
        checked: Signal::new(false),
        visible: Signal::new(true),
        empty: Signal::new(true),
    });
    ui::hot::reset_kept_state_for_test();
    mount(
        &mut next_tree,
        next_root,
        &next_scope,
        Rc::clone(&next_model),
    );
    // La señal leída por Text puede ser derivada del modelo persistido; no
    // debe sobrescribir el nuevo valor de una lista al restaurar hot state.
    assert_eq!(next_model.label.get(), "fresh");
    assert_eq!(next_model.input.get(), "input-edited");
    assert_eq!(next_model.area.get(), "area-edited\nsegunda línea");
    assert!(next_model.checked.get());
    assert!(!next_model.visible.get());
    // El subscribe derivado ya dejó la señal en false. Al remontar la rama,
    // keep_auto debe ser idempotente y no volver al valor capturado al inicio.
    next_model.visible.set(true);
    let mut remount_tree = WidgetTree::new();
    let remount_root = remount_tree.create_widget(None, Style::default(), Paint::None);
    mount(
        &mut remount_tree,
        remount_root,
        &Scope::new(),
        Rc::clone(&next_model),
    );
    assert!(!next_model.empty.get());
    next_model.empty.set(false);
    let mut remount_again_tree = WidgetTree::new();
    let remount_again_root = remount_again_tree.create_widget(None, Style::default(), Paint::None);
    mount(
        &mut remount_again_tree,
        remount_again_root,
        &Scope::new(),
        Rc::clone(&next_model),
    );
    assert!(!next_model.empty.get());

    // Simula una nueva ejecución del proceso de la app: mantiene el archivo
    // de sesión pero reinicia el registro en memoria.
    std::fs::write(&file, "auto-test\n").unwrap();
    ui::hot::reset_kept_state_for_test();
    let duplicate_a = Rc::new(Model {
        label: Signal::new("a-fresh".into()),
        input: Signal::new("a-input".into()),
        area: Signal::new("a-area".into()),
        checked: Signal::new(false),
        visible: Signal::new(true),
        empty: Signal::new(false),
    });
    let duplicate_b = Rc::new(Model {
        label: Signal::new("b-fresh".into()),
        input: Signal::new("b-input".into()),
        area: Signal::new("b-area".into()),
        checked: Signal::new(false),
        visible: Signal::new(true),
        empty: Signal::new(false),
    });
    let mut tree_a = WidgetTree::new();
    let root_a = tree_a.create_widget(None, Style::default(), Paint::None);
    mount(&mut tree_a, root_a, &Scope::new(), Rc::clone(&duplicate_a));
    let mut tree_b = WidgetTree::new();
    let root_b = tree_b.create_widget(None, Style::default(), Paint::None);
    mount(&mut tree_b, root_b, &Scope::new(), Rc::clone(&duplicate_b));
    assert_eq!(duplicate_a.label.get(), "a-fresh");
    assert_eq!(duplicate_b.label.get(), "b-fresh");
    assert!(duplicate_a.visible.get());
    assert!(duplicate_b.visible.get());
    assert!(!duplicate_a.empty.get());
    assert!(!duplicate_b.empty.get());
    assert_eq!(ui::hot::save_kept_state(), 0);

    ui::hot::reset_kept_state_for_test();
    let row_a = Arc::new(RowItem {
        uid: 1,
        name: Signal::new("row-a".into()),
    });
    let row_b = Arc::new(RowItem {
        uid: 2,
        name: Signal::new("row-b".into()),
    });
    let rows = Rc::new(RowsModel {
        rows: Signal::new(vec![Arc::clone(&row_a), Arc::clone(&row_b)]),
    });
    let mut rows_tree = WidgetTree::new();
    let rows_root = rows_tree.create_widget(None, Style::default(), Paint::None);
    mount_rows(&mut rows_tree, rows_root, &Scope::new(), Rc::clone(&rows));
    assert_eq!(ui::hot::save_kept_state(), 0);
    assert_eq!(row_a.name.get(), "row-a");
    assert_eq!(row_b.name.get(), "row-b");
    ui::hot::reset_kept_state_for_test();
    let next_row_a = Arc::new(RowItem {
        uid: 1,
        name: Signal::new("next-a".into()),
    });
    let next_row_b = Arc::new(RowItem {
        uid: 2,
        name: Signal::new("next-b".into()),
    });
    let next_rows = Rc::new(RowsModel {
        rows: Signal::new(vec![Arc::clone(&next_row_a), Arc::clone(&next_row_b)]),
    });
    let mut next_rows_tree = WidgetTree::new();
    let next_rows_root = next_rows_tree.create_widget(None, Style::default(), Paint::None);
    mount_rows(
        &mut next_rows_tree,
        next_rows_root,
        &Scope::new(),
        Rc::clone(&next_rows),
    );
    assert_eq!(next_row_a.name.get(), "next-a");
    assert_eq!(next_row_b.name.get(), "next-b");

    let _ = std::fs::remove_file(file);
    unsafe {
        std::env::remove_var("NUI_HOT_STATE_FILE");
        std::env::remove_var("NUI_DEV_SESSION");
    }
}
