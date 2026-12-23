//! Suscriptores de un [`Signal`](super) y su handle de cancelación (spec §3.2).
//!
//! Cada `Signal<T>` posee una [`SubscriberList<T>`] con los callbacks registrados
//! mediante `Signal::subscribe`. Las garantías del módulo son:
//!
//! * **Callbacks diferidos al hilo UI**: el hilo que llama a `set` nunca ejecuta
//!   los callbacks; solo encola la notificación. [`SubscriberList::notify`] se
//!   invoca exclusivamente en el hilo UI, durante el drenaje de la cola de
//!   notificaciones.
//! * **Orden de registro**: los callbacks se notifican en el mismo orden en que
//!   fueron registrados.
//! * **RAII del handle**: [`Subscription`] cancela automáticamente la suscripción
//!   al descartarse (a menos que se llame a [`Subscription::detach`]), por lo que
//!   es imposible filtrar suscripciones muertas.
//! * **Sin retención de la fuente**: el handle guarda una referencia **débil** a
//!   la lista de suscriptores, así que no mantiene viva una señal dropeada (ni
//!   sus callbacks); cancelar después de que la fuente muera es un no-op
//!   silencioso (`cancel` retorna `false`).

use core::fmt;

use super::id::SubToken;

/// Suscriptor registrado (interno).
struct Entry<T> {
    /// Identificador único del suscriptor dentro de la lista.
    token: SubToken,
    /// Callback invocado con el valor actual de la señal.
    callback: Box<dyn FnMut(&T) + Send>,
}

/// Lista ordenada de suscriptores de un `Signal<T>`.
///
/// Los callbacks se almacenan en orden de registro y [`SubscriberList::notify`]
/// los ejecuta en ese mismo orden. Solo debe usarse desde el hilo UI.
pub struct SubscriberList<T> {
    /// Suscriptores activos, en orden de registro.
    entries: Vec<Entry<T>>,
}

impl<T> SubscriberList<T> {
    /// Crea una lista vacía.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Registra un callback (se ejecuta en el hilo UI durante el drenaje).
    ///
    /// Retorna el token asignado, que puede usarse para cancelar la suscripción.
    pub fn register(&mut self, callback: Box<dyn FnMut(&T) + Send>) -> SubToken {
        let token = SubToken::next();
        self.entries.push(Entry { token, callback });
        token
    }

    /// Cancela por token. `true` si existía y fue eliminado.
    pub fn cancel(&mut self, token: SubToken) -> bool {
        match self.entries.iter().position(|entry| entry.token == token) {
            Some(index) => {
                let _ = self.entries.remove(index);
                true
            }
            None => false,
        }
    }

    /// Snapshot de los tokens activos (orden de registro).
    pub fn tokens(&self) -> Vec<SubToken> {
        self.entries.iter().map(|entry| entry.token).collect()
    }

    /// Notifica a TODOS los suscriptores activos, en orden de registro.
    ///
    /// Debe invocarse solo desde el hilo UI: el hilo que modifica la señal jamás
    /// ejecuta callbacks, únicamente encola la notificación.
    pub fn notify(&mut self, value: &T) {
        for entry in &mut self.entries {
            (entry.callback)(value);
        }
    }

    /// Cantidad de suscriptores activos.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` si no hay suscriptores.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl<T> Default for SubscriberList<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> fmt::Debug for SubscriberList<T> {
    /// Implementación manual (sin bound `T: Debug`): reporta la cantidad de
    /// suscriptores y sus tokens, nunca los valores.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriberList")
            .field("len", &self.entries.len())
            .field("tokens", &self.tokens())
            .finish()
    }
}

/// Handle de cancelación de una suscripción (retornado por `Signal::subscribe`).
///
/// RAII: si el handle se descarta sin [`detach`](Subscription::detach), la
/// suscripción se cancela sola. [`cancel`](Subscription::cancel) es idempotente:
/// puede llamarse varias veces sin efectos adversos.
///
/// El handle NO mantiene viva la señal: su closure de cancelación captura la
/// lista de suscriptores por `Arc` **débil**. Si la señal fuente (último clon)
/// se dropea antes que la suscripción, la lista y sus callbacks se liberan con
/// ella y cancelar/descartar el handle es un no-op silencioso.
pub struct Subscription {
    /// Token de la suscripción dentro de la lista del signal.
    token: SubToken,
    /// Closure que cancela en la lista. `Signal` la construye guardando la
    /// lista compartida por `Arc` **débil**: al cancelar se hace `upgrade()` y,
    /// si la fuente ya murió, no se toca nada (no-op que retorna `false`).
    /// `Some` indica que la suscripción sigue viva.
    cancel: Option<Box<dyn Fn() -> bool + Send>>,
}

impl Subscription {
    /// (crate) Construye el handle. `Signal` le pasa un closure de cancelación
    /// que captura la lista compartida por `Arc` débil (ver [`Subscription`]).
    pub(crate) fn new(token: SubToken, cancel: Box<dyn Fn() -> bool + Send>) -> Self {
        Self {
            token,
            cancel: Some(cancel),
        }
    }

    /// Token de la suscripción.
    pub fn token(&self) -> SubToken {
        self.token
    }

    /// Cancela la suscripción (idempotente). `true` si se canceló ahora.
    ///
    /// Llamadas posteriores retornan `false` sin volver a tocar la lista.
    /// Si la señal fuente ya murió, también retorna `false` sin efecto alguno
    /// (la lista desapareció con ella).
    pub fn cancel(&mut self) -> bool {
        match self.cancel.take() {
            Some(cancel) => cancel(),
            None => false,
        }
    }

    /// Desvincula el handle SIN cancelar (la suscripción sigue activa).
    ///
    /// Retorna el token, por si se desea cancelar más tarde vía la lista.
    pub fn detach(mut self) -> SubToken {
        let _ = self.cancel.take();
        self.token
    }
}

impl Drop for Subscription {
    /// Si la suscripción sigue viva (`cancel` es `Some`), la cancela.
    /// `Option::take` garantiza que no haya doble cancelación. Con la señal
    /// fuente ya dropeada el closure hace `upgrade()` fallido y no-op.
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    /// Log compartido entre callbacks (debe ser `Send`: nada de `Rc`).
    type Log = Arc<Mutex<Vec<&'static str>>>;

    /// Lista de suscriptores compartida entre hilos (lo que `Signal` posee).
    type SharedList<T> = Arc<Mutex<SubscriberList<T>>>;

    /// Closure de cancelación retornado por el constructor de `Subscription`.
    type CancelFn = Box<dyn Fn() -> bool + Send>;

    #[test]
    fn notify_in_registration_order() {
        let mut list: SubscriberList<u32> = SubscriberList::new();
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let names = ["a", "b", "c"];
        for name in names {
            let log = Arc::clone(&log);
            list.register(Box::new(move |_value: &u32| {
                log.lock().unwrap().push(name);
            }));
        }

        list.notify(&1);
        assert_eq!(*log.lock().unwrap(), ["a", "b", "c"]);
    }

    #[test]
    fn cancel_removes_and_notify_skips() {
        let mut list: SubscriberList<u32> = SubscriberList::new();
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let mut tokens = [SubToken::next(); 3];
        for (index, name) in ["a", "b", "c"].into_iter().enumerate() {
            let log = Arc::clone(&log);
            tokens[index] = list.register(Box::new(move |_value: &u32| {
                log.lock().unwrap().push(name);
            }));
        }

        // Cancela el del medio ("b").
        assert!(list.cancel(tokens[1]));
        list.notify(&1);
        assert_eq!(*log.lock().unwrap(), ["a", "c"]);

        // Cancelar de nuevo no encuentra nada.
        assert!(!list.cancel(tokens[1]));

        // Solo quedan dos suscriptores, en su orden original.
        assert_eq!(list.tokens(), vec![tokens[0], tokens[2]]);
        assert_eq!(list.len(), 2);
    }

    /// Crea la lista compartida y el closure de cancelación que `Signal`
    /// produciría (captura de la lista compartida + token).
    fn make_shared(list: SubscriberList<u32>) -> (SharedList<u32>, CancelFn) {
        let shared = Arc::new(Mutex::new(list));
        let cancel_list = Arc::clone(&shared);
        // El token real se fija tras registrar; este closure se reconstruye
        // en cada test con el token concreto.
        let _ = cancel_list;
        (shared, Box::new(|| false))
    }

    #[test]
    fn subscription_cancel_is_idempotent() {
        let (list_shared, _placeholder) = make_shared(SubscriberList::new());
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let token = {
            let log = Arc::clone(&log);
            let mut inner = list_shared.lock().unwrap();
            inner.register(Box::new(move |_value: &u32| {
                log.lock().unwrap().push("cb");
            }))
        };

        let cancel_list = Arc::clone(&list_shared);
        let mut handle = Subscription::new(
            token,
            Box::new(move || cancel_list.lock().unwrap().cancel(token)),
        );

        // Primera cancelación: la lista pierde el suscriptor.
        assert!(handle.cancel());
        assert!(list_shared.lock().unwrap().is_empty());

        // Segunda cancelación es un no-op (idempotente).
        assert!(!handle.cancel());
        assert!(list_shared.lock().unwrap().is_empty());
    }

    #[test]
    fn drop_cancels() {
        let (list_shared, _) = make_shared(SubscriberList::new());

        let token = {
            let mut inner = list_shared.lock().unwrap();
            inner.register(Box::new(|_value: &u32| {}))
        };

        let cancel_list = Arc::clone(&list_shared);
        let handle = Subscription::new(
            token,
            Box::new(move || cancel_list.lock().unwrap().cancel(token)),
        );

        // RAII: el drop del handle cancela solo.
        drop(handle);
        assert!(list_shared.lock().unwrap().is_empty());
    }

    #[test]
    fn detach_keeps_alive() {
        let (list_shared, _) = make_shared(SubscriberList::new());
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let token = {
            let log = Arc::clone(&log);
            let mut inner = list_shared.lock().unwrap();
            inner.register(Box::new(move |_value: &u32| {
                log.lock().unwrap().push("hit");
            }))
        };

        let cancel_list = Arc::clone(&list_shared);
        let handle = Subscription::new(
            token,
            Box::new(move || cancel_list.lock().unwrap().cancel(token)),
        );

        let detached = handle.detach();
        assert_eq!(detached, token);

        // `detach` ya consumió el handle; la suscripción sigue activa y notifica.
        {
            let mut inner = list_shared.lock().unwrap();
            assert_eq!(inner.len(), 1);
            inner.notify(&1);
        }
        assert_eq!(*log.lock().unwrap(), ["hit"]);
    }

    #[test]
    fn callbacks_can_mutate_state() {
        let mut list: SubscriberList<u32> = SubscriberList::new();
        let counter = Arc::new(AtomicUsize::new(0));

        let counter_cb = Arc::clone(&counter);
        list.register(Box::new(move |_value: &u32| {
            counter_cb.fetch_add(1, Ordering::SeqCst);
        }));

        list.notify(&1);
        list.notify(&2);
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }
}
