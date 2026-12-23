//! Regresión del snapshot cuando una ruta del stack aún no se volvió a montar.
#![cfg(debug_assertions)]

use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use std::rc::Rc;
use ui::{Scope, UiContext};

struct Nav {
    nota: Signal<String>,
}

struct Detalle {
    nota: String,
}

fn mount_ajustes(tree: &mut WidgetTree, root: WidgetId, nav: Rc<Nav>) -> Scope {
    let scope = Scope::new();
    let mut ui = UiContext::new(tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "ajustes",
        TextField { key: "nota", text: bind(nav.nota) }
    });
    scope
}

fn mount_detalle(tree: &mut WidgetTree, root: WidgetId, detalle: &Detalle) -> Scope {
    let scope = Scope::new();
    let mut ui = UiContext::new(tree, &scope, root).unwrap();
    let nota = Signal::new(detalle.nota.clone());
    let _ = ui::view!(ui => Column {
        key: "detalle",
        Text { key: "nota", text: bind(nota) }
    });
    scope
}

fn tree_root(tree: &mut WidgetTree) -> WidgetId {
    tree.create_widget(None, Style::default(), Paint::None)
}

fn set_nota_field(tree: &mut WidgetTree, value: &str) {
    let view_id = ui::hot::last_registered_view_id().expect("vista Ajustes registrada");
    let Some(ui::hot::EditorHandle::TextField(field)) =
        ui::hot::editor_handle_for_test(&view_id, "nota")
    else {
        panic!("TextField de Ajustes no registrado");
    };
    field.borrow_mut().set_value(tree, value);
}

fn snapshot_has_value(file: &std::path::Path, key_suffix: &str, expected: &str) -> bool {
    let Ok(contents) = std::fs::read_to_string(file) else {
        return false;
    };
    contents.lines().skip(1).any(|line| {
        let mut fields = line.split('\t');
        let (Some(key), Some(_type_name), Some(value)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return false;
        };
        let decode = |hex: &str| -> Option<String> {
            let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
            if !remainder.is_empty() {
                return None;
            }
            let bytes = pairs
                .iter()
                .map(|pair| {
                    let digits = std::str::from_utf8(pair).ok()?;
                    u8::from_str_radix(digits, 16).ok()
                })
                .collect::<Option<Vec<_>>>()?;
            String::from_utf8(bytes).ok()
        };
        decode(key).is_some_and(|key| key.ends_with(key_suffix))
            && decode(value).is_some_and(|value| value == expected)
    })
}

#[test]
fn nota_de_ajustes_sobrevive_save_despues_de_desmontar_y_restore_en_detalle() {
    let file = std::env::temp_dir().join(format!(
        "ui-hot-deferred-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&file);
    ui::hot::reset_kept_state_for_test();
    unsafe {
        std::env::set_var("NUI_HOT_STATE_FILE", &file);
        std::env::set_var("NUI_DEV_SESSION", "nav-deferred-test");
    }
    assert!(
        !file.exists(),
        "el primer ciclo arranca sin snapshot previo"
    );

    // Primera ejecución: se visitó Ajustes y se escribió en el TextField.
    let nav = Rc::new(Nav {
        nota: Signal::new(String::new()),
    });
    let note_witness = nav.nota.downgrade();
    let mut settings_tree = WidgetTree::new();
    let settings_root = tree_root(&mut settings_tree);
    let mut settings_scope = mount_ajustes(&mut settings_tree, settings_root, Rc::clone(&nav));
    set_nota_field(&mut settings_tree, "nota QA");
    assert_eq!(nav.nota.get(), "nota QA", "el editor actualiza la señal");
    let detalle_param = nav.nota.get();
    settings_scope.dismount(&mut settings_tree);
    assert!(
        note_witness.upgrade().is_some(),
        "la señal propiedad de Nav sigue viva aunque Ajustes se haya desmontado"
    );
    assert_eq!(ui::hot::save_kept_state(), 1);
    assert!(
        snapshot_has_value(&file, "/ajustes/nota.text=nav.nota", "nota QA"),
        "el primer SAVE, ya con Ajustes desmontada, serializa su señal viva"
    );

    // La navegación conserva el parámetro de Detalle por separado. Simula el
    // proceso reemplazado: la señal de Nav anterior muere y se reinicia el
    // registro, sin borrar el snapshot de sesión.
    drop(nav);
    assert!(
        note_witness.upgrade().is_none(),
        "la autocaptura no mantiene viva una señal cuyo dueño ya murió"
    );
    drop(note_witness);
    drop(settings_scope);
    drop(settings_tree);
    ui::hot::reset_kept_state_for_test();

    let detalle = Detalle {
        nota: detalle_param,
    };
    let mut detail_tree = WidgetTree::new();
    let detail_root = tree_root(&mut detail_tree);
    let mut detail_scope = mount_detalle(&mut detail_tree, detail_root, &detalle);
    assert_eq!(detalle.nota, "nota QA");
    assert_eq!(
        ui::hot::save_kept_state(),
        1,
        "SAVE desde Detalle conserva la clave de Ajustes aún no montada"
    );
    assert!(
        snapshot_has_value(&file, "/ajustes/nota.text=nav.nota", "nota QA"),
        "la clave pendiente sobrevive a un segundo SAVE sin montar Ajustes"
    );
    detail_scope.dismount(&mut detail_tree);

    // Al volver atrás, el TextField registra la misma clave estable de vista
    // y consume el valor pendiente de forma tipada.
    let restored_nav = Rc::new(Nav {
        nota: Signal::new(String::new()),
    });
    let mut restored_tree = WidgetTree::new();
    let restored_root = tree_root(&mut restored_tree);
    let mut restored_scope =
        mount_ajustes(&mut restored_tree, restored_root, Rc::clone(&restored_nav));
    assert_eq!(restored_nav.nota.get(), "nota QA");
    let restored_view_id = ui::hot::last_registered_view_id().unwrap();
    let Some(ui::hot::EditorHandle::TextField(restored_field)) =
        ui::hot::editor_handle_for_test(&restored_view_id, "nota")
    else {
        panic!("TextField restaurado de Ajustes no registrado");
    };
    assert_eq!(
        restored_field.borrow().value(&restored_tree),
        "nota QA",
        "el primer montaje tras restaurar debe nacer con el valor recuperado"
    );

    // La clave diferida está acotada al ID de sesión; una corrida nueva no
    // hereda el snapshot de nui dev anterior.
    ui::hot::reset_kept_state_for_test();
    unsafe {
        std::env::set_var("NUI_DEV_SESSION", "otra-sesion");
    }
    let fresh_nav = Rc::new(Nav {
        nota: Signal::new("valor inicial".into()),
    });
    let mut fresh_tree = WidgetTree::new();
    let fresh_root = tree_root(&mut fresh_tree);
    let mut fresh_scope = mount_ajustes(&mut fresh_tree, fresh_root, Rc::clone(&fresh_nav));
    assert_eq!(fresh_nav.nota.get(), "valor inicial");

    restored_scope.dismount(&mut restored_tree);
    fresh_scope.dismount(&mut fresh_tree);
    ui::hot::reset_kept_state_for_test();
    let _ = std::fs::remove_file(file);
    unsafe {
        std::env::remove_var("NUI_HOT_STATE_FILE");
        std::env::remove_var("NUI_DEV_SESSION");
    }
}
