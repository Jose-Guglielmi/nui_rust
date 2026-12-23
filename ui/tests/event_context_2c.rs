//! U4 (2C): callbacks de edición con acceso temporal a `&mut WidgetTree`.
//!
//! Los callbacks con árbol corren dentro del listener Component existente,
//! después del `on_change`/`on_submit` clásico y antes del slot/Observers. El
//! valor llega como snapshot `String` y no se retiene ningún préstamo del
//! editor. Estos tests usan solo la API pública de `ui`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use engine::config::ImeEvent;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::controls::text_area::TextAreaHandle;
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

fn press_enter(tree: &mut WidgetTree, id: WidgetId) {
    let enter = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(tree.invoke_on_key(id, &enter), "Enter debe consumirse");
}

fn press_key(tree: &mut WidgetTree, id: WidgetId, key: EngineKey) {
    let info = KeyInfo {
        key,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(tree.invoke_on_key(id, &info), "la tecla debe consumirse");
}

/// Guard capturado por un callback: al dropearse reentra en los setters con
/// árbol. Si el emisor dropea el callback con el `RefCell` prestado, panickea.
struct TreeGuard {
    handle: Rc<TextFieldHandle>,
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        self.handle.set_on_change_with_tree(None);
        self.handle.set_on_submit_with_tree(None);
    }
}

fn mount_tf(
    tree: &mut WidgetTree,
    scope: &Scope,
    store: &ContextStore,
    root: WidgetId,
) -> TextFieldHandle {
    let mut cx = UiContext::new(tree, scope, root)
        .expect("contexto válido")
        .with_context_store(store);
    cx.text_field().mount().expect("montaje válido")
}

fn mount_ta(
    tree: &mut WidgetTree,
    scope: &Scope,
    store: &ContextStore,
    root: WidgetId,
) -> TextAreaHandle {
    let mut cx = UiContext::new(tree, scope, root)
        .expect("contexto válido")
        .with_context_store(store);
    cx.text_area().mount().expect("montaje válido")
}

#[test]
fn event_context_2c_layer_order_classic_tree_observer() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let classic = Rc::clone(&log);
        let with_tree = Rc::clone(&log);
        cx.text_field()
            .on_change(move |text: &str| classic.borrow_mut().push(format!("classic:{text}")))
            .on_change_with_tree(move |_tree, text: &str| {
                with_tree.borrow_mut().push(format!("tree:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };

    let observer = Rc::clone(&log);
    handle
        .add_change_listener(
            &mut tree,
            &scope,
            Box::new(move |_tree, _id, text| {
                observer.borrow_mut().push(format!("observer:{text}"));
            }),
        )
        .expect("observer registrado");

    type_text(&mut tree, handle.id(), "a");
    assert_eq!(
        *log.borrow(),
        vec!["classic:a", "tree:a", "observer:a"],
        "clásico → con árbol → Observer"
    );
}

#[test]
fn event_context_2c_snapshot_is_stable_during_callback() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = Rc::clone(&seen);

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field()
            .on_change_with_tree(move |tree, text: &str| {
                sink.borrow_mut().push(text.to_string());
                tree.set_paint(
                    root,
                    Paint::Solid {
                        color: [0.1, 0.2, 0.3, 1.0],
                    },
                );
                sink.borrow_mut().push(text.to_string());
            })
            .mount()
            .expect("montaje válido")
    };

    type_text(&mut tree, handle.id(), "a");
    assert_eq!(
        *seen.borrow(),
        vec!["a".to_string(), "a".to_string()],
        "el snapshot no cambia al mutar el árbol"
    );
}

#[test]
fn event_context_2c_set_value_same_editor_enqueues_once() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    let slot_cb = Rc::clone(&slot);
    let log_cb = Rc::clone(&log);
    slot.borrow()
        .as_ref()
        .expect("handle")
        .set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
            log_cb.borrow_mut().push(text.to_string());
            if text == "a"
                && let Some(handle) = slot_cb.borrow_mut().as_mut()
            {
                handle.set_value(tree, "b");
            }
        })));

    type_text(&mut tree, id, "a");
    assert_eq!(*log.borrow(), vec!["a", "b"], "encola el segundo Change");
    assert_eq!(
        slot.borrow().as_ref().expect("handle").value(&tree),
        "b",
        "el segundo evento se despacha sin recursión"
    );
}

#[test]
fn event_context_2c_set_value_other_editor_is_fifo() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let first_slot = Rc::new(RefCell::new(None::<TextFieldHandle>));
    let second_slot = Rc::new(RefCell::new(None::<TextFieldHandle>));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let first = mount_tf(&mut tree, &scope, &store, root);
    let first_id = first.id();
    *first_slot.borrow_mut() = Some(first);
    let second = mount_tf(&mut tree, &scope, &store, root);
    *second_slot.borrow_mut() = Some(second);

    let second_log = Rc::clone(&log);
    second_slot
        .borrow()
        .as_ref()
        .expect("handle")
        .set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
            second_log.borrow_mut().push(format!("B:{text}"));
        })));

    let second_cb = Rc::clone(&second_slot);
    let first_log = Rc::clone(&log);
    first_slot
        .borrow()
        .as_ref()
        .expect("handle")
        .set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
            first_log.borrow_mut().push(format!("A:{text}"));
            if let Some(handle) = second_cb.borrow_mut().as_mut() {
                handle.set_value(tree, "B!");
            }
        })));

    type_text(&mut tree, first_id, "a");
    assert_eq!(
        *log.borrow(),
        vec!["A:a", "B:B!"],
        "el Change del segundo editor se encola después"
    );
    assert_eq!(
        second_slot.borrow().as_ref().expect("handle").value(&tree),
        "B!"
    );
}

#[test]
fn event_context_2c_destroy_editor_in_callback_cuts_event() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let observer_log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    handle
        .add_change_listener(
            &mut tree,
            &scope,
            Box::new({
                let log = Rc::clone(&observer_log);
                move |_tree, _id, text| log.borrow_mut().push(text.to_string())
            }),
        )
        .expect("observer registrado");
    handle.set_on_change_with_tree(Some(Box::new(move |tree, _text: &str| {
        tree.remove(id);
    })));

    type_text(&mut tree, id, "a");
    assert!(!tree.contains(id), "el editor se destruyó en el callback");
    assert!(
        observer_log.borrow().is_empty(),
        "las capas restantes se cortan sin panic"
    );
}

#[test]
fn event_context_2c_dismount_scope_in_callback_cuts_event() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let observer_log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    handle
        .add_change_listener(
            &mut tree,
            &scope,
            Box::new({
                let log = Rc::clone(&observer_log);
                move |_tree, _id, text| log.borrow_mut().push(text.to_string())
            }),
        )
        .expect("observer registrado");

    let scope_cb = scope.clone();
    handle.set_on_change_with_tree(Some(Box::new(move |tree, _text: &str| {
        let mut scope_cb = scope_cb.clone();
        scope_cb.dismount(tree);
    })));

    type_text(&mut tree, id, "a");
    assert!(!tree.contains(id), "el scope se desmontó en el callback");
    assert!(
        observer_log.borrow().is_empty(),
        "no corre el Observer de un emisor desmontado"
    );
}

#[test]
fn event_context_2c_replace_callback_in_itself_wins() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    let slot_cb = Rc::clone(&slot);
    let log_cb = Rc::clone(&log);
    slot.borrow()
        .as_ref()
        .expect("handle")
        .set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
            log_cb.borrow_mut().push(format!("old:{text}"));
            if let Some(handle) = slot_cb.borrow().as_ref() {
                let new_log = Rc::clone(&log_cb);
                handle.set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
                    new_log.borrow_mut().push(format!("new:{text}"));
                })));
            }
        })));

    type_text(&mut tree, id, "a");
    type_text(&mut tree, id, "b");
    assert_eq!(
        *log.borrow(),
        vec!["old:a", "new:ab"],
        "el reemplazo hecho dentro del callback gana"
    );
}

#[test]
fn event_context_2c_remove_callback_in_itself_is_not_restored() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    let slot_cb = Rc::clone(&slot);
    let log_cb = Rc::clone(&log);
    slot.borrow()
        .as_ref()
        .expect("handle")
        .set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
            log_cb.borrow_mut().push(text.to_string());
            if let Some(handle) = slot_cb.borrow().as_ref() {
                handle.set_on_change_with_tree(None);
            }
        })));

    type_text(&mut tree, id, "a");
    type_text(&mut tree, id, "b");
    assert_eq!(
        *log.borrow(),
        vec!["a"],
        "el callback quitado dentro de sí mismo no se restaura"
    );
}

#[test]
fn event_context_2c_ping_pong_is_bounded_by_dispatch_budget() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));
    let calls = Rc::new(RefCell::new(0usize));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    let slot_cb = Rc::clone(&slot);
    let calls_cb = Rc::clone(&calls);
    slot.borrow()
        .as_ref()
        .expect("handle")
        .set_on_change_with_tree(Some(Box::new(move |tree, text: &str| {
            *calls_cb.borrow_mut() += 1;
            let next = if text == "a" { "b" } else { "a" };
            if let Some(handle) = slot_cb.borrow_mut().as_mut() {
                handle.set_value(tree, next);
            }
        })));

    type_text(&mut tree, id, "x");
    assert_eq!(
        *calls.borrow(),
        1024,
        "un drenado procesa como máximo el presupuesto"
    );
    assert!(
        tree.change_dispatch_diagnostics().pending > 0,
        "el ping-pong queda acotado y pendiente para el siguiente drenado"
    );

    tree.remove(id);
    let _ = tree.drain_pending_changes();
    assert_eq!(
        tree.change_dispatch_diagnostics().pending,
        0,
        "el nodo muerto descarta lo pendiente"
    );
}

#[test]
fn event_context_2c_submit_with_tree_runs_after_classic() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let classic = Rc::clone(&log);
        let with_tree = Rc::clone(&log);
        cx.text_field()
            .value("Ana")
            .on_submit(move |text: &str| classic.borrow_mut().push(format!("classic:{text}")))
            .on_submit_with_tree(move |_tree, text: &str| {
                with_tree.borrow_mut().push(format!("tree:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };

    let enter = KeyInfo {
        key: EngineKey::Enter,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    assert!(tree.invoke_on_key(handle.id(), &enter));
    assert_eq!(
        *log.borrow(),
        vec!["classic:Ana", "tree:Ana"],
        "submit clásico antes del submit con árbol"
    );
}

#[test]
fn event_context_2c_preedit_does_not_fire_commit_does() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let mut handle = mount_tf(&mut tree, &scope, &store, root);
    let sink = Rc::clone(&log);
    handle.set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
        sink.borrow_mut().push(text.to_string());
    })));
    handle.focus(&mut tree);

    let preedit = ImeEvent::Preedit {
        text: "ñ".to_string(),
        cursor: Some((0, 2)),
    };
    assert!(handle.handle_ime_event(&mut tree, &preedit));
    assert!(log.borrow().is_empty(), "el preedit no dispara Change");

    assert!(handle.handle_ime_event(&mut tree, &ImeEvent::Commit("ñ".to_string())));
    assert_eq!(*log.borrow(), vec!["ñ"], "el commit sí dispara Change");
}

#[test]
fn event_context_2c_read_only_and_disabled_allow_programmatic_change() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let mut read_only = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field().read_only().mount().expect("montaje válido")
    };
    let mut disabled = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        cx.text_field().disabled().mount().expect("montaje válido")
    };

    let ro_log = Rc::clone(&log);
    read_only.set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
        ro_log.borrow_mut().push(format!("ro:{text}"));
    })));
    let dis_log = Rc::clone(&log);
    disabled.set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
        dis_log.borrow_mut().push(format!("dis:{text}"));
    })));

    read_only.set_value(&mut tree, "ro");
    disabled.set_value(&mut tree, "dis");
    assert_eq!(
        *log.borrow(),
        vec!["ro:ro", "dis:dis"],
        "ReadOnly/Disabled no bloquean el Change programático"
    );
}

#[test]
fn event_context_2c_removing_tree_callback_restores_classic() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let classic = Rc::clone(&log);
        let with_tree = Rc::clone(&log);
        cx.text_field()
            .on_change(move |text: &str| classic.borrow_mut().push(format!("classic:{text}")))
            .on_change_with_tree(move |_tree, text: &str| {
                with_tree.borrow_mut().push(format!("tree:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };

    type_text(&mut tree, handle.id(), "a");
    handle.set_on_change_with_tree(None);
    type_text(&mut tree, handle.id(), "b");
    assert_eq!(
        *log.borrow(),
        vec!["classic:a", "tree:a", "classic:ab"],
        "sin callback con árbol queda el comportamiento clásico"
    );
}

#[test]
fn event_context_2c_text_area_with_tree_receives_tree_and_value() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let sink = Rc::clone(&log);
        cx.text_area()
            .on_change_with_tree(move |tree, text: &str| {
                sink.borrow_mut().push(text.to_string());
                tree.set_paint(
                    root,
                    Paint::Solid {
                        color: [0.4, 0.5, 0.6, 1.0],
                    },
                );
            })
            .mount()
            .expect("montaje válido")
    };

    type_text(&mut tree, handle.id(), "a");
    assert_eq!(*log.borrow(), vec!["a"]);
    assert_eq!(handle.value(&tree), "a");
    assert!(matches!(
        tree.paint(root),
        Paint::Solid { color } if *color == [0.4, 0.5, 0.6, 1.0]
    ));
}

#[test]
fn event_context_2c_change_replaces_submit_without_losing_either_slot() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    let old_log = Rc::clone(&log);
    slot.borrow()
        .as_ref()
        .expect("handle")
        .set_on_submit_with_tree(Some(Box::new(move |_tree, text: &str| {
            old_log.borrow_mut().push(format!("old_submit:{text}"));
        })));

    let slot_cb = Rc::clone(&slot);
    let change_log = Rc::clone(&log);
    slot.borrow()
        .as_ref()
        .expect("handle")
        .set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
            change_log.borrow_mut().push(format!("change:{text}"));
            if let Some(handle) = slot_cb.borrow().as_ref() {
                let new_log = Rc::clone(&change_log);
                handle.set_on_submit_with_tree(Some(Box::new(move |_tree, text: &str| {
                    new_log.borrow_mut().push(format!("new_submit:{text}"));
                })));
            }
        })));

    type_text(&mut tree, id, "a");
    type_text(&mut tree, id, "b");
    press_enter(&mut tree, id);
    assert_eq!(
        *log.borrow(),
        vec!["change:a", "change:ab", "new_submit:ab"],
        "cambiar Submit desde Change no pierde Change ni restaura Submit viejo"
    );
}

#[test]
fn event_context_2c_submit_replaces_and_removes_itself() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    let slot_cb = Rc::clone(&slot);
    let first_log = Rc::clone(&log);
    slot.borrow()
        .as_ref()
        .expect("handle")
        .set_on_submit_with_tree(Some(Box::new(move |_tree, text: &str| {
            first_log.borrow_mut().push(format!("first:{text}"));
            if let Some(handle) = slot_cb.borrow().as_ref() {
                let second_log = Rc::clone(&first_log);
                let slot_next = Rc::clone(&slot_cb);
                handle.set_on_submit_with_tree(Some(Box::new(move |_tree, text: &str| {
                    second_log.borrow_mut().push(format!("second:{text}"));
                    if let Some(handle) = slot_next.borrow().as_ref() {
                        handle.set_on_submit_with_tree(None);
                    }
                })));
            }
        })));

    type_text(&mut tree, id, "a");
    press_enter(&mut tree, id);
    press_enter(&mut tree, id);
    press_enter(&mut tree, id);
    assert_eq!(
        *log.borrow(),
        vec!["first:a", "second:a"],
        "el segundo submit se reemplaza y luego se quita a sí mismo"
    );
}

#[test]
fn event_context_2c_dismount_releases_handle_captured_by_callback() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let sentinel = Rc::new(());
    let weak_sentinel = Rc::downgrade(&sentinel);
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    {
        let slot_cb = Rc::clone(&slot);
        let sentinel_cb = Rc::clone(&sentinel);
        slot.borrow()
            .as_ref()
            .expect("handle")
            .set_on_change_with_tree(Some(Box::new(move |_tree, _text: &str| {
                let _ = &slot_cb;
                let _ = &sentinel_cb;
            })));
    }

    // Fuera del callback solo queda su propia captura: el closure, el slot y
    // el handle forman un ciclo hasta que el cleanup del scope los suelta.
    drop(sentinel);
    drop(slot);
    assert!(tree.contains(id));

    let mut owned = scope.clone();
    owned.dismount(&mut tree);
    assert!(!tree.contains(id));
    assert!(
        weak_sentinel.upgrade().is_none(),
        "el cleanup debe soltar el callback y romper el ciclo closure→handle→Shared"
    );
}

#[test]
fn event_context_2c_combine_tree_preserves_registration_order() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let c1 = Rc::clone(&log);
        let c2 = Rc::clone(&log);
        let s1 = Rc::clone(&log);
        let s2 = Rc::clone(&log);
        cx.text_field()
            .on_change_with_tree(move |_tree, text: &str| {
                c1.borrow_mut().push(format!("change1:{text}"));
            })
            .on_change_with_tree(move |_tree, text: &str| {
                c2.borrow_mut().push(format!("change2:{text}"));
            })
            .on_submit_with_tree(move |_tree, text: &str| {
                s1.borrow_mut().push(format!("submit1:{text}"));
            })
            .on_submit_with_tree(move |_tree, text: &str| {
                s2.borrow_mut().push(format!("submit2:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };

    type_text(&mut tree, handle.id(), "a");
    press_enter(&mut tree, handle.id());
    assert_eq!(
        *log.borrow(),
        vec!["change1:a", "change2:a", "submit1:a", "submit2:a"],
        "todos los handlers, en orden de registro"
    );
}

#[test]
fn event_context_2c_text_area_combine_tree_preserves_order() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        cx.text_area()
            .on_change_with_tree(move |_tree, text: &str| {
                first.borrow_mut().push(format!("first:{text}"));
            })
            .on_change_with_tree(move |_tree, text: &str| {
                second.borrow_mut().push(format!("second:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };

    type_text(&mut tree, handle.id(), "a");
    assert_eq!(*log.borrow(), vec!["first:a", "second:a"]);
}

#[test]
fn event_context_2c_reentrant_drop_on_tree_replace_and_dismount_does_not_panic() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();

    let handle = Rc::new(mount_tf(&mut tree, &scope, &store, root));

    let guard = TreeGuard {
        handle: Rc::clone(&handle),
    };
    handle.set_on_change_with_tree(Some(Box::new(move |_tree, _text: &str| {
        let _ = &guard;
    })));

    // `mem::replace` + drop fuera del borrow: el Drop del guard reentra en los
    // setters (y los limpia) sin BorrowMutError.
    handle.set_on_change_with_tree(Some(Box::new(|_tree, _text: &str| {})));

    let guard = TreeGuard {
        handle: Rc::clone(&handle),
    };
    handle.set_on_change_with_tree(Some(Box::new(move |_tree, _text: &str| {
        let _ = &guard;
    })));

    let mut owned = scope.clone();
    owned.dismount(&mut tree);
    assert!(!tree.contains(handle.id()));
}

#[test]
fn event_context_2c_dismount_releases_handle_captured_by_submit_callback() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let sentinel = Rc::new(());
    let weak_sentinel = Rc::downgrade(&sentinel);
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));

    let handle = mount_tf(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    {
        let slot_cb = Rc::clone(&slot);
        let sentinel_cb = Rc::clone(&sentinel);
        slot.borrow()
            .as_ref()
            .expect("handle")
            .set_on_submit_with_tree(Some(Box::new(move |_tree, _text: &str| {
                let _ = &slot_cb;
                let _ = &sentinel_cb;
            })));
    }

    drop(sentinel);
    drop(slot);
    let mut owned = scope.clone();
    owned.dismount(&mut tree);
    assert!(!tree.contains(id));
    assert!(
        weak_sentinel.upgrade().is_none(),
        "el Submit capturado por el callback debe liberarse al desmontar"
    );
}

#[test]
fn event_context_2c_dismount_releases_handle_captured_by_text_area_callback() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let sentinel = Rc::new(());
    let weak_sentinel = Rc::downgrade(&sentinel);
    let slot = Rc::new(RefCell::new(None::<TextAreaHandle>));

    let handle = mount_ta(&mut tree, &scope, &store, root);
    let id = handle.id();
    *slot.borrow_mut() = Some(handle);

    {
        let slot_cb = Rc::clone(&slot);
        let sentinel_cb = Rc::clone(&sentinel);
        slot.borrow()
            .as_ref()
            .expect("handle")
            .set_on_change_with_tree(Some(Box::new(move |_tree, _text: &str| {
                let _ = &slot_cb;
                let _ = &sentinel_cb;
            })));
    }

    drop(sentinel);
    drop(slot);
    let mut owned = scope.clone();
    owned.dismount(&mut tree);
    assert!(!tree.contains(id));
    assert!(
        weak_sentinel.upgrade().is_none(),
        "el TextArea capturado por el callback debe liberarse al desmontar"
    );
}

#[test]
fn event_context_2c_text_field_change_dismount_scope_cancels_rest() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<u8>::new()));
    let mut scope_cb = scope.clone();

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        cx.text_field()
            .on_change_with_tree(move |tree, _text: &str| {
                first.borrow_mut().push(1);
                scope_cb.dismount(tree);
            })
            .on_change_with_tree(move |_tree, _text: &str| {
                second.borrow_mut().push(2);
            })
            .mount()
            .expect("montaje válido")
    };

    let id = handle.id();
    type_text(&mut tree, id, "a");
    assert_eq!(*log.borrow(), vec![1u8], "el segundo handler no corre");
    assert!(!tree.contains(id), "el Scope se desmontó en el primero");
}

#[test]
fn event_context_2c_text_field_submit_dismount_scope_cancels_rest() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<u8>::new()));
    let mut scope_cb = scope.clone();

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        cx.text_field()
            .on_submit_with_tree(move |tree, _text: &str| {
                first.borrow_mut().push(1);
                scope_cb.dismount(tree);
            })
            .on_submit_with_tree(move |_tree, _text: &str| {
                second.borrow_mut().push(2);
            })
            .mount()
            .expect("montaje válido")
    };

    let id = handle.id();
    press_enter(&mut tree, id);
    assert_eq!(*log.borrow(), vec![1u8], "el segundo submit no corre");
    assert!(!tree.contains(id), "el Scope se desmontó en el primero");
}

#[test]
fn event_context_2c_text_area_change_dismount_scope_cancels_rest() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<u8>::new()));
    let mut scope_cb = scope.clone();

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        cx.text_area()
            .on_change_with_tree(move |tree, _text: &str| {
                first.borrow_mut().push(1);
                scope_cb.dismount(tree);
            })
            .on_change_with_tree(move |_tree, _text: &str| {
                second.borrow_mut().push(2);
            })
            .mount()
            .expect("montaje válido")
    };

    let id = handle.id();
    type_text(&mut tree, id, "a");
    assert_eq!(*log.borrow(), vec![1u8], "el segundo handler no corre");
    assert!(!tree.contains(id), "el Scope se desmontó en el primero");
}

#[test]
fn event_context_2c_text_field_change_remove_editor_cancels_rest() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<u8>::new()));
    let id_slot = Rc::new(Cell::new(None::<WidgetId>));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        let first_id = Rc::clone(&id_slot);
        cx.text_field()
            .on_change_with_tree(move |tree, _text: &str| {
                first.borrow_mut().push(1);
                if let Some(id) = first_id.get() {
                    tree.remove(id);
                }
            })
            .on_change_with_tree(move |_tree, _text: &str| {
                second.borrow_mut().push(2);
            })
            .mount()
            .expect("montaje válido")
    };

    let id = handle.id();
    id_slot.set(Some(id));
    type_text(&mut tree, id, "a");
    assert_eq!(*log.borrow(), vec![1u8], "el segundo handler no corre");
    assert!(!tree.contains(id), "el editor se destruyó en el primero");
}

#[test]
fn event_context_2c_text_field_change_clear_slot_cancels_event_and_next() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        let first_slot = Rc::clone(&slot);
        cx.text_field()
            .on_change_with_tree(move |_tree, text: &str| {
                first.borrow_mut().push(format!("first:{text}"));
                if let Some(handle) = first_slot.borrow().as_ref() {
                    handle.set_on_change_with_tree(None);
                }
            })
            .on_change_with_tree(move |_tree, text: &str| {
                second.borrow_mut().push(format!("second:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };

    let id = handle.id();
    *slot.borrow_mut() = Some(handle);
    type_text(&mut tree, id, "a");
    assert_eq!(
        *log.borrow(),
        vec!["first:a"],
        "el segundo handler no corre en el evento que limpia el slot"
    );
    type_text(&mut tree, id, "b");
    assert_eq!(
        *log.borrow(),
        vec!["first:a"],
        "en el siguiente evento no corre nada (slot vacío)"
    );
}

#[test]
fn event_context_2c_text_field_change_replace_slot_cancels_old_and_next_uses_new() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        let first_slot = Rc::clone(&slot);
        cx.text_field()
            .on_change_with_tree(move |_tree, text: &str| {
                first.borrow_mut().push(format!("old:{text}"));
                if let Some(handle) = first_slot.borrow().as_ref() {
                    let new_log = Rc::clone(&first);
                    handle.set_on_change_with_tree(Some(Box::new(move |_tree, text: &str| {
                        new_log.borrow_mut().push(format!("new:{text}"));
                    })));
                }
            })
            .on_change_with_tree(move |_tree, text: &str| {
                second.borrow_mut().push(format!("second:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };

    let id = handle.id();
    *slot.borrow_mut() = Some(handle);
    type_text(&mut tree, id, "a");
    assert_eq!(
        *log.borrow(),
        vec!["old:a"],
        "el segundo handler viejo no corre tras el reemplazo"
    );
    type_text(&mut tree, id, "b");
    assert_eq!(
        *log.borrow(),
        vec!["old:a", "new:ab"],
        "en el siguiente evento corre SOLO el callback nuevo"
    );
}

#[test]
fn event_context_2c_submit_replace_change_slot_keeps_submit_generation() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let slot = Rc::new(RefCell::new(None::<TextFieldHandle>));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        let first_slot = Rc::clone(&slot);
        cx.text_field()
            .on_submit_with_tree(move |_tree, text: &str| {
                first.borrow_mut().push(format!("submit1:{text}"));
                if let Some(handle) = first_slot.borrow().as_ref() {
                    handle.set_on_change_with_tree(Some(Box::new(|_tree, _text| {})));
                }
            })
            .on_submit_with_tree(move |_tree, text: &str| {
                second.borrow_mut().push(format!("submit2:{text}"));
            })
            .mount()
            .expect("montaje válido")
    };

    let id = handle.id();
    *slot.borrow_mut() = Some(handle);
    press_enter(&mut tree, id);
    assert_eq!(
        *log.borrow(),
        vec!["submit1:", "submit2:"],
        "reemplazar Change no invalida la generación de Submit"
    );
}

#[test]
fn event_context_2c_text_field_change_three_handlers_run_in_order() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<u8>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let first = Rc::clone(&log);
        let second = Rc::clone(&log);
        let third = Rc::clone(&log);
        cx.text_field()
            .on_change_with_tree(move |_tree, _text: &str| {
                first.borrow_mut().push(1);
            })
            .on_change_with_tree(move |_tree, _text: &str| {
                second.borrow_mut().push(2);
            })
            .on_change_with_tree(move |_tree, _text: &str| {
                third.borrow_mut().push(3);
            })
            .mount()
            .expect("montaje válido")
    };

    type_text(&mut tree, handle.id(), "a");
    assert_eq!(*log.borrow(), vec![1u8, 2u8, 3u8], "sin interferencias");
}

#[test]
fn event_context_2c_no_tree_handler_typing_erase_submit_keeps_classic() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let change = Rc::clone(&log);
        let submit = Rc::clone(&log);
        cx.text_field()
            .on_change(move |text: &str| change.borrow_mut().push(format!("change:{text}")))
            .on_submit(move |text: &str| submit.borrow_mut().push(format!("submit:{text}")))
            .mount()
            .expect("montaje válido")
    };

    type_text(&mut tree, handle.id(), "ab");
    press_key(&mut tree, handle.id(), EngineKey::Backspace);
    press_enter(&mut tree, handle.id());

    assert_eq!(handle.value(&tree), "a");
    assert_eq!(
        *log.borrow(),
        vec!["change:a", "change:ab", "change:a", "submit:a"],
        "sin handlers con árbol, escribir/borrar/enviar conserva los clásicos"
    );
}

#[test]
fn event_context_2c_add_then_remove_tree_handlers_stops_tree_runs_classic() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let tree_calls = Rc::new(Cell::new(0usize));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let change = Rc::clone(&log);
        let submit = Rc::clone(&log);
        cx.text_field()
            .on_change(move |text: &str| change.borrow_mut().push(format!("classic:{text}")))
            .on_submit(move |text: &str| submit.borrow_mut().push(format!("submit:{text}")))
            .mount()
            .expect("montaje válido")
    };

    let change_calls = Rc::clone(&tree_calls);
    let submit_calls = Rc::clone(&tree_calls);
    handle.set_on_change_with_tree(Some(Box::new(move |_tree, _text: &str| {
        change_calls.set(change_calls.get() + 1);
    })));
    handle.set_on_submit_with_tree(Some(Box::new(move |_tree, _text: &str| {
        submit_calls.set(submit_calls.get() + 1);
    })));

    handle.set_on_change_with_tree(None);
    handle.set_on_submit_with_tree(None);

    type_text(&mut tree, handle.id(), "a");
    press_enter(&mut tree, handle.id());

    assert_eq!(tree_calls.get(), 0, "los handlers quitados no corren");
    assert_eq!(
        *log.borrow(),
        vec!["classic:a", "submit:a"],
        "el comportamiento clásico sigue intacto sin handlers con árbol"
    );
    assert_eq!(handle.value(&tree), "a");
}

#[test]
fn event_context_2c_text_area_add_then_remove_tree_handler_stops_tree() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let tree_calls = Rc::new(Cell::new(0usize));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let change = Rc::clone(&log);
        cx.text_area()
            .on_change(move |text: &str| change.borrow_mut().push(format!("classic:{text}")))
            .mount()
            .expect("montaje válido")
    };

    let calls = Rc::clone(&tree_calls);
    handle.set_on_change_with_tree(Some(Box::new(move |_tree, _text: &str| {
        calls.set(calls.get() + 1);
    })));
    handle.set_on_change_with_tree(None);

    type_text(&mut tree, handle.id(), "a");
    handle.set_value(&mut tree, "b");

    assert_eq!(tree_calls.get(), 0, "el handler con árbol quitado no corre");
    assert_eq!(
        *log.borrow(),
        vec!["classic:a", "classic:b"],
        "el clásico sigue corriendo sin el handler con árbol"
    );
    assert_eq!(handle.value(&tree), "b");
}

#[test]
fn event_context_2c_submit_without_tree_handler_runs_classic_only() {
    let mut tree = WidgetTree::new();
    let root = ui_root(&mut tree);
    let scope = Scope::new();
    let store = ContextStore::new();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));

    let handle = {
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let submit = Rc::clone(&log);
        cx.text_field()
            .value("Ana")
            .on_submit(move |text: &str| submit.borrow_mut().push(format!("submit:{text}")))
            .mount()
            .expect("montaje válido")
    };

    press_enter(&mut tree, handle.id());

    assert_eq!(*log.borrow(), vec!["submit:Ana"]);
    assert_eq!(
        handle.value(&tree),
        "Ana",
        "Submit sin árbol no altera el valor"
    );
}
