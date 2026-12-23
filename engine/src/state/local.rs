//! Estado local de un componente (spec §5 del núcleo reactivo).
//!
//! [`State<T>`] es el estado LOCAL de un componente: nace, vive y muere con
//! él y NO está pensado para cruzar fronteras de módulo. La máquina interna
//! es EXACTAMENTE la de [`Signal`](super::signal::Signal) — de hecho un
//! `State` ES un `Signal` envuelto —: entrega diferida al hilo UI,
//! deduplicación de ráfagas (N sets → UNA entrega con el último valor) y
//! despertar del event loop. Lo único que cambia respecto a `Signal` es la
//! SEMÁNTICA DE PROPIEDAD del handle.
//!
//! # `Signal` vs `State` (diferencia conceptual)
//!
//! * [`Signal`](super::signal::Signal) es estado observable COMPARTIBLE:
//!   cualquier módulo puede retener un clon (bindings, fuentes de datos,
//!   puentes entre widgets, workers). Su contrato es "muchos dueños del
//!   handle, un solo valor".
//! * [`State`] es estado LOCAL del componente: la convención de propiedad
//!   dice que el handle no debe salir del componente que lo creó (sus
//!   handlers). Es el equivalente del estado interno de un widget en otros
//!   frameworks: flags, selecciones, drafts, contadores del propio widget.
//!
//! No hay aislamiento técnico que impida pasarlo a otro módulo (el `Deref`
//! regala la misma API y el clon comparte la señal): es un CONTRATO
//! documentado, igual que el resto de reglas de propiedad del motor. La
//! ventaja de `State` sobre un `Signal` pelado es declarar en la firma y en
//! el código de la app qué estado pertenece a un componente y qué estado es
//! de todos.
//!
//! # Ciclo de vida en V1 (honesto con la spec)
//!
//! La spec §5 asume un sistema de componentes con ciclo de vida propio que
//! V1 todavía no tiene: no hay objetos componente que construyan y liberen
//! su estado. El contrato se cumple igual, por construcción del árbol:
//!
//! * Los clones del `State` viven en los HANDLERS del widget (los closures
//!   que la app registra sobre ese widget: taps, cambios de texto…). Se
//!   crean al construir la UI y el árbol los libera al eliminar el widget,
//!   porque los handlers se destruyen con él.
//! * Cuando muere el último clon, el `Drop` del `Signal` interior retira el
//!   registro de entrega del hub: no queda nada que pueda encolar para este
//!   estado y las notificaciones ya pendientes se ignoran en silencio
//!   durante el drenaje (comportamiento documentado del runtime para tokens
//!   sin receptor).
//!
//! Cuando la spec introduzca el sistema de componentes, `State` pasará a ser
//! el tipo que ese sistema construye y libera por widget; la API de este
//! módulo está pensada para que ese cambio no toque a los llamadores.
//!
//! # Clonar un State es clonar el handle, NO copiar el valor
//!
//! `State` es `Clone` y el clon comparte la MISMA señal interna (`Arc`):
//! escribir desde cualquier clon (p. ej. desde el closure de un botón)
//! escribe el mismo valor y notifica a los mismos suscriptores. Es la
//! semántica correcta para handlers: cada closure retiene su clon barato del
//! handle y todos observan/mutan EL estado del componente, no copias
//! independientes.
//!
//! # API
//!
//! El `Deref` a [`Signal`] regala toda la máquina: `get` / `set` / `update`
//! / `version` / `subscribe` / `subscriber_count` se usan directo sobre el
//! `State`, sin envoltorios nuevos que mantener en paralelo. Las dos puertas
//! de escape explícitas son [`as_signal`](State::as_signal) (prestar el
//! handle como Signal compartible para APIs que lo esperan: bindings, etc.)
//! e [`into_signal`](State::into_signal) (convertir y renunciar a la
//! semántica local).

use std::ops::{Deref, DerefMut};

use super::signal::Signal;

/// Estado local de un componente. Misma máquina que [`Signal`] (entrega
/// diferida al hilo UI, dedup, despertar del loop), semántica de propiedad
/// distinta: NO está pensado para compartirse entre módulos — nace, vive y
/// muere con su componente. V1 sin sistema de componentes: los clones viven
/// en los handlers del widget y el árbol los libera al eliminarlo (los
/// handlers se destruyen con el widget).
///
/// Clonar un `State` es clonar el handle, NO copiar el valor: el clon
/// comparte la misma señal interna (`Arc`), así que escribir desde cualquier
/// clon escribe el mismo valor y notifica a los mismos suscriptores. Para el
/// contrato completo, ver las docs del módulo.
#[derive(Debug, Clone)]
pub struct State<T: Clone + PartialEq + Send + Sync + 'static>(Signal<T>);

impl<T: Clone + PartialEq + Send + Sync + 'static> State<T> {
    /// Crea un estado local con valor inicial (sobre el hub por defecto).
    ///
    /// Los cambios se encolan en la cola compartida con cualquier otro
    /// `Signal::new` / `State::new` del proceso y los entrega el runtime que
    /// drena ese hub (`StateRuntime::new`).
    #[must_use]
    pub fn new(value: T) -> Self {
        Self(Signal::new(value))
    }

    /// Referencia como Signal compartible (para APIs que lo esperan:
    /// bindings, etc.).
    ///
    /// Préstamo, no conversión: mientras exista el `State`, la señal sigue
    /// bajo la semántica local; la API receptora solo la ve como el handle
    /// observable que espera.
    #[must_use]
    pub fn as_signal(&self) -> &Signal<T> {
        &self.0
    }

    /// Convierte en Signal compartido (renuncia a la semántica local).
    ///
    /// A partir de aquí el handle ES un `Signal` más: puede compartirse
    /// entre módulos sin violar contrato alguno, porque ya no promete ser
    /// local a nada.
    #[must_use]
    pub fn into_signal(self) -> Signal<T> {
        self.0
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Deref for State<T> {
    type Target = Signal<T>;

    /// Delega en la señal interior: `get` / `set` / `update` / `version` /
    /// `subscribe` / `subscriber_count` quedan disponibles sobre el `State`
    /// sin re-declarar ni re-documentar cada método.
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static> DerefMut for State<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::state::binding::{bind_text, drain_ui};
    use crate::state::runtime::ReactiveHub;
    use crate::state::runtime::StateRuntime;
    use crate::taffy::{Size, Style};
    use crate::tree::{Paint, WidgetId, WidgetTree};

    /// Hub propio + runtime acoplado (mismo patrón que los tests hermanos
    /// de `signal.rs` y `binding.rs`): los tests corren en paralelo y el hub
    /// por defecto de proceso es compartido, así que cada test usa un hub
    /// fresco para no robarse notificaciones entre sí.
    fn isolated() -> (Arc<ReactiveHub>, StateRuntime) {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        (hub, runtime)
    }

    /// Viewport lógica de prueba.
    fn viewport() -> Size<f32> {
        Size {
            width: 400.0,
            height: 800.0,
        }
    }

    /// Contenido de texto de un widget ([`Paint::Text`]); entra en pánico si
    /// el paint es de otra variante (los tests lo usan como aserción).
    fn text_content(tree: &WidgetTree, id: WidgetId) -> String {
        match tree.paint(id) {
            Paint::Text { content, .. } => content.clone(),
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }
    }

    /// 1. Toda la máquina del `Signal` está disponible vía Deref — sin
    ///    escribir `.0` ni llamar `as_signal`: new → get / set / update /
    ///    version se comportan exactamente igual que sobre el Signal pelado.
    #[test]
    fn state_ops_delegate_to_signal() {
        let (hub, _runtime) = isolated();
        let state = State(Signal::new_in(1_i32, hub));

        assert_eq!(state.get(), 1);
        assert_eq!(state.version(), 0);

        // set: cambio real, version sube.
        assert!(state.set(2), "cambio real 1 → 2 debe retornar true");
        assert_eq!(state.get(), 2);
        assert_eq!(state.version(), 1);

        // update muta y devuelve el resultado de `f`.
        let sum = state.update(|value| {
            *value += 5;
            *value
        });
        assert_eq!(sum, Some(7));
        assert_eq!(state.get(), 7);
        assert_eq!(state.version(), 2);

        // Sin cambio real: update → None y set → false, sin version.
        assert_eq!(state.update(|_value| {}), None);
        assert!(!state.set(7), "set con el mismo valor debe retornar false");
        assert_eq!(state.version(), 2);
    }

    /// 2. Integración con bindings (spec §4): el State alimenta el texto de
    ///    un label vía `as_signal`; el valor inicial se pinta al bindear y
    ///    un set (vía Deref) llega al árbol tras `drain_ui`, invalidando el
    ///    layout (spec §10).
    #[test]
    fn state_feeds_bindings() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);

        let state = State(Signal::new_in(String::from("hola"), hub));
        let _handle = bind_text(&mut tree, label, state.as_signal());

        // SIN drain: el valor inicial ya está pintado.
        assert_eq!(text_content(&tree, label), "hola");
        tree.compute_layout(root, viewport());
        assert!(!tree.needs_layout(viewport()), "layout recién computado");

        // Cambio vía Deref (sin `.0` ni `as_signal`) → UN drain_ui → texto
        // nuevo en el árbol.
        assert!(state.set(String::from("mundo")));
        assert!(drain_ui(&runtime, &mut tree), "había trabajo pendiente");
        assert_eq!(text_content(&tree, label), "mundo");
        assert!(
            tree.needs_layout(viewport()),
            "cambiar el contenido del texto invalida el layout (spec §10)"
        );
    }

    /// 3. Dos States son señales INDEPENDIENTES: escribir en uno no toca al
    ///    otro y cada uno cuenta sus propios suscriptores.
    #[test]
    fn two_states_are_independent() {
        let (hub, _runtime) = isolated();
        let s1 = State(Signal::new_in(10_i32, Arc::clone(&hub)));
        let s2 = State(Signal::new_in(20_i32, hub));

        // Escribir en uno no afecta al otro.
        assert!(s1.set(11));
        assert_eq!(s1.get(), 11);
        assert_eq!(s2.get(), 20, "el set de s1 no afectó a s2");

        assert!(s2.update(|value| *value += 5).is_some());
        assert_eq!(s2.get(), 25);
        assert_eq!(s1.get(), 11, "el update de s2 no afectó a s1");
        assert_eq!(s1.version(), 1, "version propia de s1");
        assert_eq!(s2.version(), 1, "version propia de s2");

        // Suscriptores por separado. El handle RAII debe vivir hasta el
        // final del test: dentro de un bloque `{ }` el Drop de `Subscription`
        // cancelaría la suscripción al instante (ver los tests de signal.rs).
        let _keep = s1.subscribe(|_value: &i32| {});
        assert_eq!(s1.subscriber_count(), 1);
        assert_eq!(s2.subscriber_count(), 0, "s2 sigue sin suscriptores");
    }

    /// 4. Clonar un State es clonar el HANDLE, no copiar el valor: el clon
    ///    comparte la misma señal (mismo Arc), así que set via clon se ve en
    ///    el original y la lista de suscriptores es común.
    #[test]
    fn clone_shares_the_signal() {
        let (hub, _runtime) = isolated();
        let state = State(Signal::new_in(0_i32, hub));
        let clone = state.clone();

        // Set vía el clon: el original ve el cambio (misma señal interna).
        assert!(clone.set(42));
        assert_eq!(state.get(), 42, "el clon escribe EL MISMO estado");
        assert_eq!(state.version(), 1);

        // Suscripción vía el original: visible desde el clon (misma lista).
        // Handle RAII vivo hasta el final del test (ver
        // `two_states_are_independent`).
        let _keep = state.subscribe(|_value: &i32| {});
        assert_eq!(state.subscriber_count(), 1);
        assert_eq!(clone.subscriber_count(), 1, "misma lista de suscriptores");

        // Y viceversa: set vía el original, visible en el clon.
        assert!(state.set(7));
        assert_eq!(clone.get(), 7);
    }

    /// 5. Comprobación en tiempo de COMPILACIÓN de que `State<i32>` es
    ///    `Send + Sync + 'static` (requisito para que sus clones vivan en
    ///    handlers y crucen hilos, igual que el Signal que envuelve).
    #[test]
    fn send_sync_static_assert() {
        fn assert_send_sync_static<T: Send + Sync + 'static>(_: &T) {}

        let (hub, _runtime) = isolated();
        let state = State(Signal::new_in(0_i32, hub));
        assert_send_sync_static(&state);
        assert_send_sync_static(&state.clone());
    }
}
