//! Pruebas de la pila pública de handlers Back.

use std::cell::RefCell;
use std::rc::Rc;

use engine::tree::WidgetTree;

#[test]
fn newest_handler_runs_first() {
    let mut tree = WidgetTree::new();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let older = Rc::clone(&calls);
    tree.push_back_handler(Box::new(move |_| {
        older.borrow_mut().push("older");
        true
    }));
    let newer = Rc::clone(&calls);
    tree.push_back_handler(Box::new(move |_| {
        newer.borrow_mut().push("newer");
        true
    }));

    assert!(tree.handle_back_for_test(false, false));
    assert_eq!(*calls.borrow(), ["newer"]);
}

#[test]
fn false_falls_through_to_previous_handler() {
    let mut tree = WidgetTree::new();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let previous = Rc::clone(&calls);
    tree.push_back_handler(Box::new(move |_| {
        previous.borrow_mut().push("previous");
        true
    }));
    let latest = Rc::clone(&calls);
    tree.push_back_handler(Box::new(move |_| {
        latest.borrow_mut().push("latest");
        false
    }));

    assert!(tree.handle_back_for_test(false, false));
    assert_eq!(*calls.borrow(), ["latest", "previous"]);
}

#[test]
fn remove_handler_and_finish_when_stack_is_empty() {
    let mut tree = WidgetTree::new();
    let id = tree.push_back_handler(Box::new(|_| true));
    assert!(tree.remove_back_handler(id.clone()));
    assert!(!tree.remove_back_handler(id));
    assert!(!tree.handle_back_for_test(false, false));
}

#[test]
fn ime_has_priority_and_does_not_invoke_handlers() {
    let mut tree = WidgetTree::new();
    let calls = Rc::new(RefCell::new(0));
    let calls_in = Rc::clone(&calls);
    tree.push_back_handler(Box::new(move |_| {
        *calls_in.borrow_mut() += 1;
        true
    }));

    assert!(tree.handle_back_for_test(true, false));
    assert_eq!(*calls.borrow(), 0);
}
