//! Store: estado estructurado con acciones y selectores selectivos (spec §7).
//!
//! El [`Store`] es la capa superior del núcleo reactivo para aplicaciones
//! grandes. Envuelve UNA señal de estado completo (`Signal<S>`) y añade las
//! tres piezas que pide la spec §7: mutación centralizada por acciones,
//! selectores que notifican solo la parte relevante y la posibilidad de
//! dividir la app en varios stores independientes. No es una máquina nueva:
//! toda la plomería (deduplicación de ráfagas, entrega diferida al hilo UI,
//! despertar del event loop) es la de [`Signal`], y los selectores son
//! [`Computed`] de la Fase 4 (rastreo automático + skip por igualdad).
//!
//! # Las cinco reglas de oro
//!
//! 1. **Capa SUPERIOR sobre Signals.** El store ES una `Signal<S>` interna:
//!    dedup de ráfagas (N dispatch entre drenajes → UNA entrega con el último
//!    estado), entrega diferida al hilo UI y despertar del loop salen gratis,
//!    sin código adicional que mantener en paralelo.
//! 2. **Mutación CENTRALIZADA.** La única vía de escritura es
//!    [`dispatch`](Store::dispatch) (o [`update`](Store::update), ídem con
//!    retorno): la acción se aplica sobre una copia del estado y solo se
//!    publica si el estado COMPLETO cambió (`PartialEq` de `S`).
//! 3. **Selectores selectivos.** [`select`](Store::select) retorna un
//!    `Computed<T>` que notifica ÚNICAMENTE cuando la parte proyectada cambia
//!    — nunca por mutaciones de otras propiedades (requisito textual de la
//!    spec §7). El closure del selector corre con rastreo automático: puede
//!    leer OTRAS señales además del estado (el tema de otro store, una
//!    preferencia global…) y se reevalúa también cuando ellas cambian.
//! 4. **Suscripciones selectivas = `subscribe` sobre el selector.** Quien
//!    solo le importa `username` se suscribe al computed de `username`
//!    (handle RAII: [`Subscription`](super::subscriber::Subscription)), no al
//!    estado completo: recibe exactamente las mutaciones que le importan y
//!    ninguna más.
//! 5. **Varios stores por app.** Cada [`Store`] es una señal independiente
//!    por construcción: dispatch en un store jamás notifica ni toca el estado
//!    de otro. Partir la app en varios stores (sesión, editor, ajustes…) es
//!    crear varios handles, sin registro central ni acoplamiento.
//!
//! # Por qué NO hay `Deref` a `Signal`
//!
//! A diferencia de [`State`](super::local::State), el store NO delega su
//! señal con `Deref`: regalar la API completa de la señal expondría `set`
//! directo y rompería la regla 2 — la mutación debe quedar centralizada en
//! acciones, con UN punto de escritura auditable por dominio. La salida
//! explícita es [`signal`](Store::signal), un accessor nominado para los dos
//! usos legítimos del estado completo: bindings directos sobre `S` y
//! suscripciones globales que quieren reaccionar a CUALQUIER mutación.
//!
//! # El hub de los selectores
//!
//! `Computed::new` deriva el hub de su salida de la PRIMERA dependencia leída
//! en la evaluación eager. Como toda proyección lee el estado del store (vía
//! `with`), la salida del selector nace en el MISMO hub del store: el
//! runtime que drena el store basta para propagar selectores, suscriptores y
//! bindings, sin configuración extra. Si el closure leyera señales de otro
//! hub, heredaría el de la primera lectura (mecánica documentada de la
//! Fase 4).
//!
//! # Store vs Context (spec §6/§7)
//!
//! [`Context`](super::context::Context) DISTRIBUYE datos (quién publica y
//! quién lee); el [`Store`] los ORGANIZA (acciones, selectores, actualización
//! centralizada). Son capas complementarias: la app puede repartir su store
//! por el contexto y despachar acciones desde cualquier parte que lo recupere.
//!
//! # Ejemplo
//!
//! ```ignore
//! let store = Store::new(AppState::default());
//!
//! // Selector: notifica SOLO cuando cambia `username` (spec §7).
//! let username = store.select(|s| s.username.clone());
//! let _keep = username.subscribe(|name| println!("hola, {name}"));
//!
//! // Única vía de escritura: acciones centralizadas.
//! store.dispatch(|s| s.username = String::from("ada"));
//! ```

use std::sync::Arc;

use super::computed::Computed;
use super::runtime::{ReactiveHub, default_hub};
use super::signal::Signal;

/// Estado estructurado con acciones y selectores selectivos (spec §7).
///
/// * Clonar el store es BARATO (`Arc` dentro): el clon comparte EL MISMO
///   estado, de modo que cualquier parte de la app (handlers, workers, otra
///   ventana…) que retenga un clon despacha acciones sobre el mismo dominio.
/// * La única vía de escritura es [`dispatch`](Store::dispatch) /
///   [`update`](Store::update) (regla 2). NO hay `Deref` a la señal y por
///   tanto no hay `set` directo (ver "Por qué NO hay `Deref`" en las docs del
///   módulo); [`signal`](Store::signal) presta la señal para los usos del
///   estado completo.
/// * [`select`](Store::select) proyecta partes del estado en [`Computed`] que
///   notifican solo lo relevante (regla 3).
/// * Para las cinco reglas de oro completas, ver las docs del módulo.
#[derive(Debug, Clone)] // el Debug derivado replica el bound `T: Debug` de `Signal` (mismo estilo que `State`)
pub struct Store<S: Clone + PartialEq + Send + Sync + 'static> {
    /// La señal interna con el estado completo: el store ES esta señal
    /// (regla 1), con toda su máquina de dedup, entrega diferida y wake.
    state: Signal<S>,
}

impl<S: Clone + PartialEq + Send + Sync + 'static> Store<S> {
    /// Crea un store con el estado inicial sobre el hub por defecto del
    /// proceso.
    ///
    /// Los cambios se encolan en la cola compartida con cualquier otro
    /// `Signal::new` del proceso y los entrega el runtime que drena ese hub
    /// (`StateRuntime::new`).
    #[must_use]
    pub fn new(initial: S) -> Self {
        Self::new_in(initial, default_hub())
    }

    /// (crate) Crea el store sobre un hub explícito (tests / aislamiento /
    /// embedding).
    ///
    /// Es `pub(crate)` porque `ReactiveHub` es `pub(crate)`: exponerlo en una
    /// firma pública sería "private type in public interface" (E0446), misma
    /// decisión que `Signal::new_in`.
    #[must_use]
    pub(crate) fn new_in(initial: S, hub: Arc<ReactiveHub>) -> Self {
        Self {
            state: Signal::new_in(initial, hub),
        }
    }

    /// Estado actual (clon completo).
    ///
    /// Igual que `Signal::get`: clona bajo el read lock y NO expone guards.
    /// Pensado para structs de UI pequeños y medianos; para dominios grandes,
    /// proyectar con [`select`](Store::select) y clonar solo lo necesario.
    /// Bajo el rastreo de un `Computed`/`Effect`, esta lectura TAMBIÉN
    /// registra el store como dependencia (mecánica de `Signal::get`): es lo
    /// que hace que los selectores reaccionen al estado.
    pub fn get(&self) -> S {
        self.state.get()
    }

    /// Ejecuta `f` sobre el estado actual SIN clonar `S` y sin sostener ningún
    /// lock mientras corre (delegado en [`Signal::with`], R03 §A.6).
    ///
    /// Igual que `Signal::with`: clona el `Arc` del estado bajo el read lock,
    /// lo suelta y llama a `f(&S)`. Bajo el rastreo de un `Computed`/`Effect`
    /// registra el store como dependencia, exactamente como
    /// [`get`](Store::get).
    ///
    /// `f` no debe escribir señales si se llama dentro de un reductor (rige el
    /// rechazo de §A.2).
    #[must_use]
    pub fn with<R>(&self, f: impl FnOnce(&S) -> R) -> R {
        self.state.with(f)
    }

    /// ACCIÓN centralizada: aplica `action` sobre el estado actual. Es la
    /// ÚNICA vía de escritura del store (regla 2).
    ///
    /// La acción corre sobre una copia del estado (sin locks tomados: puede
    /// reentrar con seguridad) y el resultado solo se publica si difiere del
    /// vigente (`PartialEq` de `S`):
    ///
    /// * `true`: el estado cambió — version +1, notificación encolada en el
    ///   hub y despertar del loop si la cola estaba vacía. La entrega sigue
    ///   siendo diferida al drenaje del hilo UI.
    /// * `false`: la acción no alteró nada — sin version, sin cola, sin wake;
    ///   los selectores y bindings ni se enteran (skip del estado completo).
    ///
    /// Thread-safe: puede despacharse desde cualquier hilo (workers, red,
    /// audio); los callbacks de los suscriptores siguen corriendo SOLO en el
    /// hilo UI, durante el drenaje.
    ///
    /// Las acciones concurrentes SE SERIALIZAN (R03 §A.2/§A.10): `dispatch`
    /// delega en `Signal::update`, que toma `L_write`, así que cada acción
    /// lee, muta, compara y publica sin soltar el lock. Dos acciones RMW
    /// concurrentes (p. ej. dos `|s| s.contador += 1`) NO pierden cambios.
    ///
    /// Escribir desde dentro de una acción (reductor) —`dispatch`/`update`/
    /// `set` sobre esta u otra señal— entra en pánico con el diagnóstico del
    /// contrato antes de adquirir el siguiente `L_write`.
    pub fn dispatch(&self, action: impl FnOnce(&mut S)) -> bool {
        // La acción es la clausura de `Signal::update`: misma máquina
        // clona-compara-escribe y mismo Option. `dispatch` solo colapsa ese
        // Option al bool "hubo cambio".
        self.state.update(action).is_some()
    }

    /// Ídem que [`dispatch`](Store::dispatch) con retorno de la acción:
    /// `Some(r)` con el valor que produjo si el estado cambió, `None` si la
    /// acción no alteró nada (nada se publica ni notifica). Delegado tal cual
    /// en `Signal::update` (clona-compara-escribe).
    pub fn update<R>(&self, action: impl FnOnce(&mut S) -> R) -> Option<R> {
        self.state.update(action)
    }

    /// SELECTOR (spec §7): proyecta una parte del estado en un [`Computed`].
    ///
    /// El computed evalúa `map` AL INSTANTE (eager) con rastreo automático y
    /// publica el resultado en su señal interna con skip por igualdad: el
    /// selector notifica ÚNICAMENTE cuando la parte proyectada cambia
    /// (`PartialEq` de `T`) — NUNCA por mutaciones de otras propiedades del
    /// estado (requisito textual de la spec §7). El estado completo puede
    /// cambiar mil veces: si `map` sigue produciendo el mismo valor, el
    /// downstream no se entera.
    ///
    /// * **Rastreo automático y cross-store**: `map` corre bajo el contexto de
    ///   rastreo de `Computed`, así que cualquier OTRA señal que lea con
    ///   `get()` queda como dependencia y su cambio también reevalúa el
    ///   selector (p. ej. proyectar `format!("{user}@{theme}")` leyendo el
    ///   tema de otro store).
    /// * **Encadenable y bindeable**: la salida es un `Computed<T>` completo —
    ///   un selector puede leer a otro selector y `signal()` (o el `Deref`
    ///   del computed) alimenta `bind_text` y compañía.
    /// * **Suscripciones selectivas (regla 4)**: `subscribe` sobre el computed
    ///   retorna un handle RAII ([`Subscription`](super::subscriber::Subscription));
    ///   el callback corre en el hilo UI durante el drenaje, y solo cuando la
    ///   proyección cambió.
    /// * **Hub heredado del store**: `Computed::new` toma el hub de la
    ///   primera dependencia leída; como la proyección lee el estado del
    ///   store vía `with`, la salida del selector nace en el MISMO hub del
    ///   store — el runtime que drena el store basta para propagar selector,
    ///   suscriptores y bindings (mecánica de la Fase 4; nada extra aquí).
    pub fn select<T: Clone + PartialEq + Send + Sync + 'static>(
        &self,
        map: impl Fn(&S) -> T + Send + Sync + 'static,
    ) -> Computed<T> {
        // El computed captura un CLON de la señal interna (Arc: barato) y el
        // map del usuario. La lectura `state.with(...)` dentro del compute
        // queda rastreada como dependencia, define el hub de la salida (ver
        // docs) y proyecta SIN clonar `S` (R03 §A.6).
        let state = self.state.clone();
        Computed::new(move || state.with(|s| map(s)))
    }

    /// Señal del estado completo, para bindings directos sobre `S` y
    /// suscripciones globales.
    ///
    /// Es la puerta de salida EXPLÍCITA del estado completo (no hay `Deref`):
    /// por aquí van los usos que quieren reaccionar a CUALQUIER mutación. Para
    /// partes concretas del estado, preferir [`select`](Store::select) —
    /// notificar solo lo relevante es el punto del store (regla 3).
    pub fn signal(&self) -> &Signal<S> {
        &self.state
    }

    /// Cambios REALES acumulados del estado desde la creación
    /// (diagnóstico/tests). Solo sube cuando una acción publicó un estado
    /// distinto; los no-ops no cuentan.
    pub fn version(&self) -> u64 {
        self.state.version()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    use super::*;
    use crate::state::binding::{bind_text, drain_ui};
    use crate::state::runtime::StateRuntime;
    use crate::taffy::Style;
    use crate::tree::{Paint, WidgetId, WidgetTree};

    /// El struct EXACTO del ejemplo de la spec §7: estado estructurado de
    /// una app pequeña (usuario, sesión y notificaciones).
    #[derive(Clone, PartialEq, Debug)]
    struct AppState {
        username: String,
        is_authenticated: bool,
        notifications: Vec<String>,
    }

    /// Estado de ejemplo con el username dado (resto neutro).
    fn app_state(username: &str) -> AppState {
        AppState {
            username: String::from(username),
            is_authenticated: false,
            notifications: Vec::new(),
        }
    }

    /// Hub propio + runtime acoplado (mismo patrón que los tests hermanos):
    /// los tests corren en paralelo y el hub por defecto de proceso es
    /// compartido, así que cada test usa un hub fresco para no robarse
    /// notificaciones entre sí.
    fn isolated() -> (Arc<ReactiveHub>, StateRuntime) {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        (hub, runtime)
    }

    /// Drena la cola `n` veces: la propagación necesita UN drain POR SALTO de
    /// la cadena (regla 3 de `Computed`): el primer drain reevalúa el selector
    /// y el segundo entrega al suscriptor downstream.
    fn drain_n(runtime: &StateRuntime, n: usize) {
        for _ in 0..n {
            runtime.drain();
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

    /// 1. El ejemplo de la spec §7: `Store::new` con un `AppState` inicial y
    ///    `get` retorna el estado INTACTO (clon completo), sin cambios.
    #[test]
    fn spec_example_store_new_and_get() {
        let initial = AppState {
            username: String::from("ada"),
            is_authenticated: false,
            notifications: vec![String::from("bienvenida")],
        };

        let store = Store::new(initial.clone());
        assert_eq!(store.get(), initial, "el estado llega intacto");
        assert_eq!(store.get().username, "ada");
        assert!(!store.get().is_authenticated);
        assert_eq!(store.get().notifications, vec![String::from("bienvenida")]);
        assert_eq!(store.version(), 0, "crear no cuenta como cambio");
    }

    /// 2. `dispatch` notifica SOLO si el estado completo cambió: una acción
    ///    real entrega una vez; un no-op (escribir EXACTAMENTE lo mismo)
    ///    retorna `false`, no deja nada pendiente y el contador SIGUE en 1
    ///    (skip del estado completo, regla 2).
    #[test]
    fn dispatch_notifies_only_on_change() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(app_state("ada"), hub);

        let count = Arc::new(AtomicUsize::new(0));
        let count_in = Arc::clone(&count);
        // Handle RAII vivo hasta el final del test (bindearlo con `_keep`):
        // dentro de un bloque el Drop de `Subscription` cancelaría antes del
        // drain y la entrega sería 0.
        let _keep = store.signal().subscribe(move |_: &AppState| {
            count_in.fetch_add(1, Ordering::SeqCst);
        });

        // Acción real: "ada" → "bob".
        assert!(
            store.dispatch(|s| s.username = String::from("bob")),
            "cambiar el username debe retornar true"
        );
        assert!(runtime.drain(), "había una notificación pendiente");
        assert_eq!(count.load(Ordering::SeqCst), 1);

        // No-op: escribir el mismo username. dispatch → false, sin cola.
        assert!(
            !store.dispatch(|s| s.username = String::from("bob")),
            "sin cambio real debe retornar false"
        );
        assert!(!runtime.drain(), "un no-op no deja nada pendiente");
        assert!(!runtime.has_pending(), "un no-op no deja cursor ni cola");
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "el suscriptor no se repite"
        );
    }

    /// 3. ⭐ REQUISITO TEXTUAL DE LA SPEC §7: el selector de `username` NO se
    ///    entera de un cambio solo de `notifications` (contador 0), y SÍ se
    ///    entera exactamente una vez cuando cambia el username (contador 1).
    ///    Notificar solo la parte relevante es el punto del Store.
    #[test]
    fn selector_notifies_only_on_relevant_change() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(app_state("ada"), hub);

        let username_sel = store.select(|s| s.username.clone());
        assert_eq!(
            username_sel.get(),
            "ada",
            "eager: proyección inicial sin ningún drain"
        );

        let count = Arc::new(AtomicUsize::new(0));
        let count_in = Arc::clone(&count);
        // Suscripción selectiva (regla 4): handle RAII vivo hasta el final.
        let _keep = username_sel.subscribe(move |_: &String| {
            count_in.fetch_add(1, Ordering::SeqCst);
        });

        // Cambio IRRELEVANTE para el selector: solo push en notifications.
        assert!(store.dispatch(|s| s.notifications.push(String::from("hola"))));
        drain_n(&runtime, 2);
        assert_eq!(username_sel.get(), "ada", "la proyección no cambió");
        assert_eq!(
            count.load(Ordering::SeqCst),
            0,
            "el estado cambió, pero el selector NO notifica: la parte proyectada es igual"
        );

        // Cambio RELEVANTE: cambia el username.
        assert!(store.dispatch(|s| s.username = String::from("bob")));
        drain_n(&runtime, 2);
        assert_eq!(username_sel.get(), "bob");
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "UNA notificación del selector"
        );
    }

    /// 4. Suscripciones selectivas INDEPENDIENTES: dos selectores sobre el
    ///    mismo store; un dispatch de username dispara SOLO al selector de
    ///    username y un toggle de sesión SOLO al de `is_authenticated`.
    #[test]
    fn selective_subscriptions_are_independent() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(app_state("ada"), hub);

        let username_sel = store.select(|s| s.username.clone());
        let auth_sel = store.select(|s| s.is_authenticated);

        let count_user = Arc::new(AtomicUsize::new(0));
        let count_auth = Arc::new(AtomicUsize::new(0));
        let user_in = Arc::clone(&count_user);
        let auth_in = Arc::clone(&count_auth);
        // Ambos handles RAII viven hasta el final del test.
        let _keep_user = username_sel.subscribe(move |_: &String| {
            user_in.fetch_add(1, Ordering::SeqCst);
        });
        let _keep_auth = auth_sel.subscribe(move |_: &bool| {
            auth_in.fetch_add(1, Ordering::SeqCst);
        });

        // Cambia SOLO el username.
        assert!(store.dispatch(|s| s.username = String::from("bob")));
        drain_n(&runtime, 2);
        assert_eq!(
            count_user.load(Ordering::SeqCst),
            1,
            "el selector de username dispara"
        );
        assert_eq!(
            count_auth.load(Ordering::SeqCst),
            0,
            "el selector de sesión ni se entera"
        );
        assert!(!auth_sel.get(), "la proyección de sesión sigue intacta");

        // Toggle de sesión: SOLO el selector de auth dispara.
        assert!(store.dispatch(|s| s.is_authenticated = !s.is_authenticated));
        drain_n(&runtime, 2);
        assert_eq!(
            count_auth.load(Ordering::SeqCst),
            1,
            "el selector de sesión dispara"
        );
        assert_eq!(
            count_user.load(Ordering::SeqCst),
            1,
            "el de username SIGUE en 1 (su parte no cambió)"
        );
        assert_eq!(username_sel.get(), "bob");
        assert!(auth_sel.get(), "la sesión quedó autenticada");
    }

    /// 5. Selector → binding de texto de punta a punta: `bind_text` sobre la
    ///    señal del computed y `drain_ui`. Estado inicial username vacío →
    ///    "0"; dispatch("Ana") → "3"; segundo dispatch (vaciar) → "0".
    #[test]
    fn selector_chain_and_binding() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);

        let store = Store::new_in(app_state(""), hub);
        let len_sel = store.select(|s| s.username.len() as u32);
        let _binding = bind_text(&mut tree, label, len_sel.signal());
        assert_eq!(
            text_content(&tree, label),
            "0",
            "valor inicial pintado al bindear (sin drenar)"
        );

        // Dispatch "Ana": la cadena tiene DOS saltos (regla 3 de `Computed`),
        // un drain_ui por salto: el primero reevalúa el selector y el segundo
        // entrega al callback del binding y aplica el job al árbol.
        assert!(store.dispatch(|s| s.username = String::from("Ana")));
        assert!(
            drain_ui(&runtime, &mut tree),
            "salto 1: reevaluación pendiente"
        );
        assert!(
            drain_ui(&runtime, &mut tree),
            "salto 2: entrega + apply pendientes"
        );
        assert_eq!(text_content(&tree, label), "3");

        // Segundo dispatch: vaciar el username → longitud 0.
        assert!(store.dispatch(|s| s.username = String::new()));
        assert!(drain_ui(&runtime, &mut tree));
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(
            text_content(&tree, label),
            "0",
            "username vacío → longitud 0"
        );
    }

    /// 6. Cross-store (regla 3): el selector del store A lee TAMBIÉN la señal
    ///    de tema del store B con `get()` — el rastreo automático la convierte
    ///    en dependencia, así que un `set` del tema reevalúa la proyección.
    ///    El estado de B, que la proyección NO lee, no la altera.
    #[test]
    fn computed_from_selector_cross_store() {
        let (hub, runtime) = isolated();
        let store_a = Store::new_in(app_state("ada"), Arc::clone(&hub));
        // Store B: otro dominio con su propia señal de tema.
        let store_b = Store::new_in(app_state("bob"), Arc::clone(&hub));
        let theme_b = Signal::new_in(String::from("dark"), Arc::clone(&hub));

        let theme_for_sel = theme_b.clone();
        let sel = store_a.select(move |s| format!("{}@{}", s.username, theme_for_sel.get()));
        assert_eq!(
            sel.get(),
            "ada@dark",
            "eager: proyección combinada sin drenar"
        );
        assert_eq!(
            sel.dependency_count(),
            2,
            "dos dependencias: el estado de A y el tema de B"
        );

        // Cambia SOLO el tema (señal del store B): un drain reevalúa.
        assert!(theme_b.set(String::from("light")));
        assert!(
            runtime.drain(),
            "el tema cambió: había reevaluación pendiente"
        );
        assert_eq!(
            sel.get(),
            "ada@light",
            "cross-store: la señal externa alimentó el selector"
        );

        // Un dispatch en el store B —que la proyección NO lee— no la altera.
        assert!(store_b.dispatch(|s| s.username = String::from("otro")));
        assert!(runtime.drain());
        assert_eq!(
            sel.get(),
            "ada@light",
            "el estado de B no participa en la proyección"
        );
    }

    /// 7. Varios stores (regla 5): dos stores del MISMO tipo son señales
    ///    independientes — el dispatch en A no toca el estado de B (get,
    ///    version ni contadores).
    #[test]
    fn multiple_stores_are_independent() {
        let (hub, runtime) = isolated();
        let store_a = Store::new_in(app_state("ada"), Arc::clone(&hub));
        let store_b = Store::new_in(app_state("bob"), hub);

        let count_a = Arc::new(AtomicUsize::new(0));
        let count_b = Arc::new(AtomicUsize::new(0));
        let a_in = Arc::clone(&count_a);
        let b_in = Arc::clone(&count_b);
        let _keep_a = store_a.signal().subscribe(move |_: &AppState| {
            a_in.fetch_add(1, Ordering::SeqCst);
        });
        let _keep_b = store_b.signal().subscribe(move |_: &AppState| {
            b_in.fetch_add(1, Ordering::SeqCst);
        });

        assert!(store_a.dispatch(|s| s.username = String::from("carol")));
        assert!(runtime.drain(), "solo A tenía una notificación pendiente");

        assert_eq!(store_a.get().username, "carol");
        assert_eq!(store_b.get().username, "bob", "el estado de B intacto");
        assert_eq!(store_a.version(), 1);
        assert_eq!(store_b.version(), 0, "B no cuenta cambios ajenos");
        assert_eq!(
            count_a.load(Ordering::SeqCst),
            1,
            "el suscriptor de A recibió"
        );
        assert_eq!(
            count_b.load(Ordering::SeqCst),
            0,
            "el suscriptor de B NO recibió"
        );
    }

    /// 8. `dispatch` desde otro hilo (prueba de `Send`): el clon del store
    ///    cruza al hilo productor, el hilo UI espera con un spin ACOTADO
    ///    sobre `version()`, drena y ve el estado nuevo y su entrega.
    #[test]
    fn dispatch_from_another_thread() {
        let (hub, runtime) = isolated();
        let store = Store::new_in(app_state("ada"), hub);

        let count = Arc::new(AtomicUsize::new(0));
        let count_in = Arc::clone(&count);
        // Handle RAII vivo hasta el final y bindeado ANTES del spawn (ver
        // signal.rs: dentro de un bloque el Drop cancelaría antes del drain).
        let _keep = store.signal().subscribe(move |_: &AppState| {
            count_in.fetch_add(1, Ordering::SeqCst);
        });

        // Store es Clone + Send + Sync: el clon viaja al hilo productor.
        let producer = store.clone();
        let handle = thread::spawn(move || {
            assert!(producer.dispatch(|s| s.username = String::from("remoto")));
        });
        handle
            .join()
            .expect("el hilo productor no debe entrar en pánico");

        // Spin acotado sobre version(): espera el cambio real sin poder
        // colgar el test.
        let mut changed = false;
        for _ in 0..1_000_000 {
            if store.version() >= 1 {
                changed = true;
                break;
            }
            thread::yield_now();
        }
        assert!(changed, "el dispatch del otro hilo debió subir la versión");
        assert_eq!(
            store.get().username,
            "remoto",
            "el estado ya es visible en el hilo UI"
        );
        assert!(runtime.drain(), "la notificación estaba pendiente");
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "la entrega llegó al suscriptor"
        );
    }

    /// 9. Comprobaciones estáticas (`Send + Sync + Clone + 'static`) y el
    ///    retorno de `update`: `Some(r)` con el valor de la acción si cambió,
    ///    `None` sin cambio. Clonar comparte EL MISMO estado.
    #[test]
    fn store_is_send_sync_clone_and_updates_return() {
        fn requires_send_sync_clone_static<T: Send + Sync + Clone + 'static>() {}
        requires_send_sync_clone_static::<Store<AppState>>();

        let (hub, _runtime) = isolated();
        let store = Store::new_in(app_state("ada"), hub);

        let changed = store.update(|s| {
            s.username = String::from("grace");
            s.username.len()
        });
        assert_eq!(
            changed,
            Some(5),
            "cambio real: Some con el valor de la acción"
        );
        assert_eq!(store.get().username, "grace");

        let unchanged = store.update(|s| {
            s.username = String::from("grace");
            s.username.len()
        });
        assert_eq!(unchanged, None, "sin cambio real: None y nada publicado");

        // Clonar comparte el estado: despachar vía el clon se ve en el origen.
        let clone = store.clone();
        assert_eq!(clone.get(), store.get(), "mismo estado compartido");
        assert!(clone.dispatch(|s| s.is_authenticated = true));
        assert!(
            store.get().is_authenticated,
            "el clon escribe EL MISMO estado"
        );
    }

    /// 10. `version` sube SOLO con cambios reales: creación 0, acción real
    ///     +1, no-op +0, update real +1.
    #[test]
    fn version_tracks_changes() {
        let (hub, _runtime) = isolated();
        let store = Store::new_in(app_state("ada"), hub);
        assert_eq!(store.version(), 0, "crear no cuenta");

        assert!(store.dispatch(|s| s.username = String::from("bob")));
        assert_eq!(store.version(), 1, "un cambio real");

        assert!(!store.dispatch(|_s| {}), "no-op: la acción no altera nada");
        assert_eq!(store.version(), 1, "sin cambio real no sube");

        assert!(
            store
                .update(|s| s.notifications.push(String::from("nueva")))
                .is_some()
        );
        assert_eq!(store.version(), 2, "el update real también cuenta");
    }

    /// Dominio mínimo con un contador para acciones RMW.
    #[derive(Clone, PartialEq, Debug, Default)]
    struct Counter {
        contador: u32,
    }

    /// 11. R03 §A.2/§A.10: `dispatch` delega en `Signal::update`, que
    ///     serializa las escrituras con `L_write`. Cuatro hilos despachan
    ///     `|s| s.contador += 1` simultáneos (Barrier FUERA del reductor): no
    ///     se pierde ningún incremento, así que el contador final es SIEMPRE
    ///     4 y la versión 4. Memory-safety intacta y el drenaje entrega UNA
    ///     vez con el estado final.
    #[test]
    fn concurrent_dispatch_rmw_is_serialized() {
        use std::sync::Barrier;

        let (hub, runtime) = isolated();
        let store = Store::new_in(Counter::default(), hub);

        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let barrier = Arc::clone(&barrier);
            let store = store.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                store.dispatch(|s| {
                    s.contador += 1;
                });
            }));
        }
        for handle in handles {
            handle
                .join()
                .expect("los despachantes no deben entrar en pánico");
        }

        assert_eq!(
            store.get().contador,
            4,
            "las 4 acciones se serializaron: no se pierde ningún incremento"
        );
        assert_eq!(store.version(), 4, "una versión por cambio real");

        assert!(
            runtime.drain(),
            "la notificación consolidada está pendiente"
        );
    }
}
