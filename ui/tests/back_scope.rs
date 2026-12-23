//! Verifica el lifecycle de los handlers Back del framework.

use std::cell::Cell;
use std::rc::Rc;

use engine::tree::WidgetTree;
use ui::{Scope, back::on_back};

#[test]
fn scope_dismount_deactivates_its_back_handler() {
    let mut tree = WidgetTree::new();
    let mut scope = Scope::new();
    let calls = Rc::new(Cell::new(0));
    let calls_in = Rc::clone(&calls);
    on_back(&scope, &mut tree, move |_| {
        calls_in.set(calls_in.get() + 1);
        true
    })
    .unwrap();

    scope.dismount(&mut tree);

    assert!(!tree.handle_back_for_test(false, false));
    assert_eq!(calls.get(), 0);
}

#[test]
fn registering_on_an_already_dismounted_scope_is_inert() {
    let mut tree = WidgetTree::new();
    let mut scope = Scope::new();
    scope.bind(&tree).unwrap();
    scope.dismount(&mut tree);

    assert!(on_back(&scope, &mut tree, |_| true).is_err());
}
