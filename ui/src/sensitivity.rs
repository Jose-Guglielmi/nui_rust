//! Protección de datos sensibles en los editores de texto.
//!
//! La política vive en un solo lugar: la marca irreversible de la señal
//! ([`Signal::mark_sensitive`]). Un editor protegido solo la propaga a sus
//! señales enlazadas. Todo mecanismo que conserve estado de forma automática
//! debe consultar [`Signal::is_sensitive`] o el `is_sensitive()` del handle
//! antes de leer, serializar o restaurar un valor.

use std::cell::{Cell, OnceCell, RefCell};

use engine::semantics::SemanticsHandle;
use engine::state::Signal;
use engine::tree::WidgetId;

/// Estado de protección de un editor montado. Muere con su handle.
/// Señal enlazada a un editor, sin mantenerla viva.
struct LinkedSignal {
    mark: Box<dyn Fn()>,
    is_sensitive: Box<dyn Fn() -> bool>,
}

#[derive(Default)]
pub(crate) struct Protection {
    sensitive: Cell<bool>,
    secure: Cell<bool>,
    /// Propaga la marca a las señales enlazadas. Solo guarda referencias
    /// débiles y se vacía al activarse.
    linked: RefCell<Vec<LinkedSignal>>,
    /// Store semántico del contexto, si existe, para publicar `secure`.
    semantics: OnceCell<(SemanticsHandle, WidgetId)>,
}

impl Protection {
    pub(crate) fn is_sensitive(&self) -> bool {
        self.sensitive.get()
    }

    pub(crate) fn is_secure(&self) -> bool {
        self.secure.get()
    }

    pub(crate) fn attach_semantics(&self, semantics: &SemanticsHandle, id: WidgetId) {
        let _ = self.semantics.set((semantics.clone(), id));
    }

    /// Protege el editor y las señales que tenga enlazadas.
    pub(crate) fn mark_sensitive(&self) {
        if self.sensitive.replace(true) {
            return;
        }
        for linked in self.linked.take() {
            (linked.mark)();
        }
    }

    /// El editor es sensible o muestra una señal que la app marcó por su
    /// cuenta: su contenido no se puede copiar.
    pub(crate) fn holds_sensitive(&self) -> bool {
        self.is_sensitive()
            || self
                .linked
                .borrow()
                .iter()
                .any(|linked| (linked.is_sensitive)())
    }

    /// Publica en la semántica un texto que no llegó por una edición.
    pub(crate) fn publish_value(&self, text: &str) {
        if let Some((semantics, id)) = self.semantics.get() {
            semantics.set_text_value(*id, text);
        }
    }

    /// `secure` implica `sensitive` y, además, la semántica de contraseña.
    pub(crate) fn mark_secure(&self) {
        self.mark_sensitive();
        self.secure.set(true);
        if let Some((semantics, id)) = self.semantics.get() {
            semantics.with_store_mut(|store| {
                if let Some(info) = store.semantic(*id).filter(|info| !info.secure).cloned() {
                    store.set_semantic(*id, info.with_secure(true));
                }
            });
        }
    }

    /// Adopta un `secure` instalado directamente en el store semántico. Se
    /// consulta antes de que una edición llegue a los callbacks de la app.
    pub(crate) fn adopt_semantic_secure(&self) {
        if !self.sensitive.get()
            && self
                .semantics
                .get()
                .is_some_and(|(semantics, id)| semantics.is_secure(*id))
        {
            self.mark_sensitive();
        }
    }

    /// Enlaza una señal: hereda la protección actual o la que llegue después.
    pub(crate) fn link<T>(&self, signal: &Signal<T>)
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        if self.sensitive.get() {
            // El valor vivo solo se toca si lo escribió un snapshot y nadie lo
            // cambió desde entonces.
            crate::hot_state::protect(signal, true);
            return;
        }
        let weak = signal.downgrade();
        let watched = signal.downgrade();
        self.linked.borrow_mut().push(LinkedSignal {
            mark: Box::new(move || {
                if let Some(signal) = weak.upgrade() {
                    crate::hot_state::protect(&signal, false);
                }
            }),
            is_sensitive: Box::new(move || {
                watched
                    .upgrade()
                    .is_some_and(|signal| signal.is_sensitive())
            }),
        });
    }
}
