//! Handlers de navegación Back asociados al lifecycle de un [`Scope`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use engine::tree::{BackHandlerId, WidgetTree};

use crate::{Scope, ScopeBindError};

/// Registra un handler Back y lo desactiva al desmontar `scope`.
///
/// Los handlers activos se consultan en orden LIFO. El callback recibe el
/// árbol mutable y devuelve `true` para consumir el evento o `false` para
/// permitir que se pruebe el handler anterior.
///
/// Vincula `scope` al árbol (o devuelve el error si estaba desmontado o ya
/// pertenecía a otro árbol), de modo que su cleanup tenga procedencia válida.
pub fn on_back(
    scope: &Scope,
    tree: &mut WidgetTree,
    handler: impl FnMut(&mut WidgetTree) -> bool + 'static,
) -> Result<BackHandlerId, ScopeBindError> {
    scope.bind(tree)?;
    let active = Rc::new(Cell::new(true));
    let callback = Rc::new(RefCell::new(Some(
        Box::new(handler) as Box<dyn FnMut(&mut WidgetTree) -> bool>
    )));

    let active_handler = Rc::clone(&active);
    let callback_handler = Rc::clone(&callback);
    let id = tree.push_back_handler(Box::new(move |tree| {
        if !active_handler.get() {
            return false;
        }
        let Some(mut handler) = callback_handler.borrow_mut().take() else {
            return false;
        };
        let consumed = handler(tree);
        if active_handler.get() {
            *callback_handler.borrow_mut() = Some(handler);
        }
        consumed
    }));

    let cleanup_id = id.clone();
    scope.on_cleanup(move || {
        active.set(false);
        callback.borrow_mut().take();
        cleanup_id.unregister();
    });
    Ok(id)
}
