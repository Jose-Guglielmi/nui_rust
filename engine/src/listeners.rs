//! Listeners por nodo y evento (Fase 1A).
//!
//! Este módulo define los tipos de almacenamiento de listeners y la generación
//! de sus ids. El despacho vive en [`crate::tree::WidgetTree`]: aquí solo se
//! declaran las claves globales, las fases y las firmas de callback.
//!
//! Contrato (ver `docs/phase-01/1a-event-architecture.md`):
//! * Las keys son únicas entre TODOS los árboles del proceso.
//! * Una [`ListenerId`] pertenece al árbol que la creó; usarla en otro árbol
//!   devuelve `false` en las operaciones de gestión.
//! * La fase [`Phase::Internal`] no es construible desde fuera del crate.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::WidgetId;
use crate::tree::{
    ChangeListener, ClickHandler, ClickHandlerAt, ContextMenuHandler, KeyHandler,
    KeyObserverHandler, ScrollHandler,
};

/// Tipo de evento que puede tener listeners asociados.
///
/// Es `#[non_exhaustive]`: futuras fases pueden añadir variantes sin romper a
/// los consumidores.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum EventKind {
    /// Click clásico sin posición.
    Click,
    /// Click con la posición (px lógicos de ventana).
    ClickAt,
    /// El cursor entra en el widget.
    HoverEnter,
    /// El cursor sale del widget.
    HoverLeave,
    /// El widget gana el foco de teclado.
    Focus,
    /// El widget pierde el foco de teclado.
    Blur,
    /// Pulsación de tecla.
    Key,
    /// Cambio del offset de scroll.
    Scroll,
    /// Hook ejecutado tras el layout.
    PostLayout,
    /// Cambio del texto confirmado de un editor (Fase 1D).
    Change,
    /// Menú contextual (right click de macOS, Fase 1D).
    ContextMenu,
    /// Long press táctil (Fase 1D).
    LongPress,
    /// Doble tap táctil (Fase 1D).
    DoubleTap,
    /// Drag de ratón (Fase 1D).
    Drag,
    /// Drag táctil opt-in (Fase 1D).
    TouchDrag,
}

/// Identificador opaco de un listener registrado en un [`WidgetTree`].
///
/// Es `Copy + Eq + Hash + Debug`. Sus campos son privados: se obtiene al
/// registrar un listener y se consume en [`crate::tree::WidgetTree::remove_listener`]
/// o [`crate::tree::WidgetTree::has_listener`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ListenerId {
    widget: WidgetId,
    kind: EventKind,
    key: u64,
}

impl ListenerId {
    /// Construye un id interno. Solo el engine genera keys.
    pub(crate) fn new(widget: WidgetId, kind: EventKind, key: u64) -> Self {
        Self { widget, kind, key }
    }

    /// Widget al que pertenece el listener.
    #[must_use]
    pub fn widget(&self) -> WidgetId {
        self.widget
    }

    /// Tipo de evento del listener.
    #[must_use]
    pub fn kind(&self) -> EventKind {
        self.kind
    }

    /// Key global interna (identifica la entrada en la tabla).
    pub(crate) fn key(&self) -> u64 {
        self.key
    }
}

/// Fase pública de un listener.
///
/// Expone solo las fases que un consumidor externo puede elegir. La fase
/// interna del engine ([`Phase::Internal`]) no es construible desde fuera del
/// crate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ListenerPhase {
    /// Comportamiento esencial del componente (corre antes del slot primario).
    Component,
    /// Observador del evento (corre después del slot primario).
    Observer,
}

/// Fase interna de almacenamiento/despacho.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    /// Comportamiento interno del engine (editores de texto).
    Internal,
    /// Comportamiento del componente.
    Component,
    /// Observador.
    Observer,
}

impl From<ListenerPhase> for Phase {
    fn from(phase: ListenerPhase) -> Self {
        match phase {
            ListenerPhase::Component => Self::Component,
            ListenerPhase::Observer => Self::Observer,
        }
    }
}

/// Callback almacenado en una entrada de listener.
///
/// Hay una variante por firma de evento; [`EventKind`] determina cuál se usa.
pub(crate) enum ListenerFn {
    /// Click, hover, focus, blur o hook post-layout: recibe árbol e id.
    Widget(ClickHandler),
    /// Click con posición: árbol, id y punto en px lógicos.
    ClickAt(ClickHandlerAt),
    /// Scroll: árbol y offset aplicado (misma firma que `ScrollHandler`).
    Scroll(ScrollHandler),
    /// Handler de tecla consumible (`true` = consumida).
    KeyHandler(KeyHandler),
    /// Observador de tecla: recibe el consumo final y no lo altera.
    KeyObserver(KeyObserverHandler),
    /// Cambio de texto: árbol, id y el mismo valor para todas las capas.
    Change(ChangeListener),
    /// Menú contextual: árbol, id y posición en px lógicos.
    ContextMenu(ContextMenuHandler),
    /// Long press táctil: árbol e info del gesto.
    LongPress(crate::long_press::LongPressHandler),
    /// Doble tap táctil: árbol e info del gesto.
    DoubleTap(crate::double_tap::DoubleTapHandler),
    /// Drag de ratón: árbol e info del gesto.
    Drag(crate::drag::DragHandler),
    /// Drag táctil opt-in: árbol e info del gesto.
    TouchDrag(crate::drag::DragHandler),
}

/// Entrada de la tabla de listeners de un nodo.
pub(crate) struct ListenerEntry {
    pub(crate) key: u64,
    pub(crate) kind: EventKind,
    pub(crate) phase: Phase,
    /// `None` = callback tomado durante su propia ejecución.
    pub(crate) callback: Option<ListenerFn>,
}

/// Tabla de listeners de un nodo, ordenada por `key` creciente.
#[derive(Default)]
pub(crate) struct ListenerTable {
    pub(crate) entries: Vec<ListenerEntry>,
}

impl ListenerTable {
    /// Inserta una entrada conservando el orden por key. Las keys se generan
    /// de forma monótona, así que el camino común es un `push`.
    pub(crate) fn insert(&mut self, entry: ListenerEntry) {
        match self.entries.last() {
            Some(last) if last.key >= entry.key => {
                let index = self
                    .entries
                    .partition_point(|current| current.key < entry.key);
                self.entries.insert(index, entry);
            }
            _ => self.entries.push(entry),
        }
    }
}

/// Contador global de keys de listener. Arranca en 1.
static NEXT_LISTENER_KEY: AtomicU64 = AtomicU64::new(1);

/// Calcula la key siguiente a `current`, o `None` si desbordaría `u64`.
///
/// Función pura para poder testear el borde `u64::MAX` sin tocar el contador
/// global.
fn next_key(current: u64) -> Option<u64> {
    current.checked_add(1)
}

/// Genera la siguiente key global.
///
/// Usa un `compare_exchange` (vía `fetch_update`): si el contador está en
/// `u64::MAX` no se modifica y se entra en pánico; nunca hay wrap-around
/// silencioso.
///
/// # Panics
/// Si el contador llega a `u64::MAX`: el siguiente valor desbordaría y nunca
/// se permite un wrap-around silencioso.
pub(crate) fn next_listener_key() -> u64 {
    NEXT_LISTENER_KEY
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, next_key)
        .unwrap_or_else(|_| panic!("ListenerId: contador agotado"))
}

/// Valor actual del contador global, usado como snapshot de despacho.
#[allow(dead_code)] // Consumido por el despacho (encargo posterior).
pub(crate) fn snapshot() -> u64 {
    NEXT_LISTENER_KEY.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::next_key;

    #[test]
    fn next_key_increments_without_wrapping() {
        assert_eq!(next_key(0), Some(1));
        assert_eq!(next_key(1), Some(2));
        assert_eq!(next_key(u64::MAX - 1), Some(u64::MAX));
    }

    #[test]
    fn next_key_at_max_is_none_so_counter_is_not_wrapped() {
        assert_eq!(
            next_key(u64::MAX),
            None,
            "u64::MAX no tiene siguiente: el contador no debe envolverse"
        );
    }
}
