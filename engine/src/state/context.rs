//! Contexto de aplicación: distribución tipada de datos compartidos (spec §6).
//!
//! El [`Context`] es el mecanismo con que una parte de la app comparte datos
//! con cualquier otra SIN pasarlos por la jerarquía de widgets ni usar
//! singletons globales de proceso: se registra un valor UNA vez y cualquier
//! parte autorizada lo recupera TIPADO. El uso canónico (spec §6) es
//! registrar un struct de señales:
//!
//! ```ignore
//! struct AppContext {
//!     user: Signal<Option<User>>,
//!     dark_mode: Signal<bool>,
//! }
//!
//! let context = Context::new();
//! context.insert(AppContext { user, dark_mode });
//! // …desde cualquier otra parte de la app (build_ui, un handler, un
//! // worker): recuperación TIPADA del MISMO contexto compartido.
//! let app = context.get::<AppContext>().expect("contexto registrado");
//! app.dark_mode.set(true);
//! ```
//!
//! # Reglas de oro
//!
//! 1. **La clave es el `TypeId` EXACTO de `T`.** Insertar otro tipo NO pisa
//!    este valor, y recuperar con el tipo equivocado retorna `None` en lugar
//!    de un valor erróneo: los conflictos de tipos son imposibles por
//!    construcción. Dos tipos homónimos en módulos distintos son claves
//!    distintas (`TypeId` distingue por definición + módulo).
//! 2. **Los valores viven en `Arc`.** Clonar el handle —y retener lo
//!    entregado por [`Context::get`]— comparte el MISMO dato por conteo de
//!    referencias: el clon es barato y NO es copia profunda. Todas las
//!    partes de la app que retengan el handle operan sobre el MISMO contexto.
//! 3. **Típicamente se guardan structs de [`Signal`](crate::state::Signal).**
//!    Las señales internas ya despiertan el event loop al cambiar (push en el
//!    hub + drenaje en el hilo UI): distribuirlas por el contexto no añade
//!    NINGÚN cableado extra. El contexto solo transporta los handles.
//! 4. **El handle es `'static`.** `Any` exige `'static`, así que el
//!    `Context` y todo lo que guarda puede capturarse en closures de
//!    `build_ui`, handlers y hilos productores SIN cambiar el contrato del
//!    engine (bounds `T: Any + Send + Sync`).
//!
//! # Propiedad y duración
//!
//! El contexto posee sus entradas hasta que se reemplacen ([`Context::insert`])
//! o se retiren ([`Context::remove`]); no posee hilos, widgets ni ciclos de
//! vida ajenos. Los `Arc` ya entregados por `insert` / `get` / `remove`
//! siguen válidos aunque la entrada desaparezca del mapa: comparten el valor
//! hasta que caiga la última referencia.
//!
//! # Contextos anidados: DEFERIDO
//!
//! v1 solo soporta contexto a NIVEL DE APLICACIÓN (un `Context` por app,
//! compartido por todas sus partes). Contextos por componente o por subárbol
//! ("provider scopes") quedan para el sistema de componentes: requieren
//! identificar el subárbol activo durante el build, que es justo lo que esa
//! fase introducirá.
//!
//! # Diferencia con el Store (spec §7)
//!
//! `Context` DISTRIBUYE datos (quién los publica y quién los lee); el futuro
//! `Store` los ORGANIZA (acciones, selectores, actualización centralizada).
//! Son capas complementarias, no alternativas; el Store es fase posterior.
//!
//! # Política de locks
//!
//! Igual que el resto del módulo `state`: locks cortos (solo la lectura o
//! escritura del mapa, sin código de usuario adentro) y recuperación del
//! poison con `unwrap_or_else(|poison| poison.into_inner())`. Si otro hilo
//! entró en pánico sosteniendo el lock, un motor de UI prefiere recuperar los
//! datos (estructuralmente siguen válidos) antes que propagar el pánico al
//! hilo UI.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};

/// Contexto de aplicación: mapa tipado de valores compartidos.
///
/// La clave de cada entrada es el [`TypeId`] EXACTO del tipo registrado, así
/// que no hay conflictos entre tipos: insertar un `T` jamás pisa un `U`, y
/// `get` con el tipo equivocado retorna `None`.
///
/// Los valores viven en `Arc`: clonar el handle es barato y NO es copia
/// profunda — cada clon comparte el MISMO mapa, de modo que todas las partes
/// de la app ven las mismas entradas sin sincronización adicional.
///
/// El uso típico es registrar un struct de [`Signal`](crate::state::Signal)
/// (spec §6): las señales de adentro ya despiertan el event loop al cambiar,
/// así que el contexto actúa solo de distribuidor de handles. Ver la
/// documentación del módulo para las reglas de oro, la propiedad y la
/// duración, y el alcance v1 (solo a nivel de aplicación).
#[derive(Clone)]
pub struct Context {
    /// Estado interno compartido por todos los clones del handle.
    inner: Arc<ContextInner>,
}

/// Estado interno del [`Context`].
///
/// Mapa con erasure de tipos: cada entrada mapea el `TypeId` exacto de `T`
/// al valor compartido como `Arc<dyn Any + Send + Sync>`. El downcast tipado
/// en `insert` / `get` / `remove` es infalible para la clave correcta: bajo
/// `TypeId::of::<T>()` solo se archiva un `T` y nadie más puede escribir ahí.
struct ContextInner {
    /// `TypeId` exacto de `T` → valor compartido con erasure de tipos.
    entries: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl Context {
    /// Crea un contexto vacío.
    ///
    /// Alcance v1: uno por aplicación (sin contextos anidados por componente
    /// o subárbol — ver docs del módulo).
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ContextInner {
                entries: RwLock::new(HashMap::new()),
            }),
        }
    }

    /// Registra (o REEMPLAZA) el valor de tipo `T`.
    ///
    /// La clave es el `TypeId` exacto de `T`: insertar otro tipo NO pisa este
    /// valor. Si ya había un `T` registrado, se reemplaza y el anterior se
    /// retorna como `Arc` compartido (quien ya lo retuvo sigue viendo el
    /// valor viejo); `None` si era la primera vez.
    ///
    /// El bound `T: Any + Send + Sync` implica `'static` (`Any` lo exige) y
    /// garantiza que el valor puede cruzar hilos y compartirse entre ellos.
    pub fn insert<T: Any + Send + Sync>(&self, value: T) -> Option<Arc<T>> {
        // Erasure al entrar: el mapa solo conoce `Arc<dyn Any + Send + Sync>`.
        let shared: Arc<dyn Any + Send + Sync> = Arc::new(value);
        let previous = self
            .inner
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(TypeId::of::<T>(), shared);
        // La clave es el TypeId EXACTO de T: lo saliente es necesariamente un
        // `T` archivado antes, así que el downcast no puede fallar (`.ok()`
        // es solo para no usar `unwrap`).
        previous.and_then(|any| any.downcast::<T>().ok())
    }

    /// Recupera el valor de tipo `T` como `Arc` compartido.
    ///
    /// Barato: solo sube el conteo de referencias del `Arc` interno, de modo
    /// que las partes de la app pueden retener el resultado sin copiar nada.
    /// `None` si nunca se registró ese tipo (o fue retirado con
    /// [`Context::remove`]).
    #[must_use]
    pub fn get<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        let entries = self
            .inner
            .entries
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        entries
            .get(&TypeId::of::<T>())
            .cloned()
            .and_then(|any| any.downcast::<T>().ok())
    }

    /// true si hay un valor registrado para `T`.
    #[must_use]
    pub fn contains<T: Any + Send + Sync>(&self) -> bool {
        self.inner
            .entries
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .contains_key(&TypeId::of::<T>())
    }

    /// Retira el valor de tipo `T` y lo retorna como `Arc`.
    ///
    /// Los `Arc` que ya entregó [`Context::get`] siguen válidos: comparten el
    /// mismo valor hasta que caiga la última referencia. `None` si no había
    /// nada registrado para `T`.
    pub fn remove<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        self.inner
            .entries
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&TypeId::of::<T>())
            .and_then(|any| any.downcast::<T>().ok())
    }

    /// Cantidad de tipos registrados (diagnóstico/tests).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner
            .entries
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// true si no hay nada registrado.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for Context {
    /// Igual que [`Context::new`]: un contexto vacío.
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Context {
    /// Implementación manual: muestra SOLO la cantidad de tipos registrados
    /// (`Context { entries: N }`), JAMÁS los valores — podrían ser grandes o
    /// sensibles, y formarlos exigiría locks + un bound `Debug` que el mapa
    /// con erasure no puede prometer.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("entries", &self.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::thread;

    use super::*;
    use crate::state::binding::{bind_text, drain_ui};
    use crate::state::runtime::{ReactiveHub, StateRuntime};
    use crate::state::signal::Signal;
    use crate::taffy::Style;
    use crate::tree::{Paint, WidgetId, WidgetTree};

    /// Usuario de ejemplo para el roundtrip tipado.
    struct User {
        name: &'static str,
        admin: bool,
    }

    /// Ajustes de ejemplo para el test de conflictos de tipos.
    struct Settings {
        dark_mode: bool,
    }

    /// El struct de señales del ejemplo de la spec (§6): lo que una app real
    /// registra en el contexto para que cualquier parte lo recupere TIPADO.
    struct AppContext {
        counter: Signal<u32>,
    }

    /// Hub aislado propio + runtime acoplado (mismo patrón que los tests
    /// hermanos): los tests corren en paralelo y cada uno usa un hub fresco
    /// para no robarse notificaciones entre sí ni contaminar el hub default.
    fn isolated() -> (Arc<ReactiveHub>, StateRuntime) {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        (hub, runtime)
    }

    /// Contenido de texto de un widget ([`Paint::Text`]); entra en pánico si
    /// el paint es de otra variante (los tests lo usan como aserción).
    fn text_content(tree: &WidgetTree, id: WidgetId) -> String {
        match tree.paint(id) {
            Paint::Text { content, .. } => content.clone(),
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }
    }

    /// Comprobación en tiempo de compilación de que `Context` es `Send +
    /// Sync` (el handle cruza hilos: hilos productores escriben lo de dentro).
    fn assert_send_sync<T: Send + Sync>(_: &T) {}

    /// 1. Registro y recuperación TIPADA: los campos llegan intactos.
    #[test]
    fn insert_get_typed_roundtrip() {
        let ctx = Context::new();
        assert!(
            ctx.insert(User {
                name: "ada",
                admin: true
            })
            .is_none(),
            "la primera inserción no tenía valor previo"
        );

        let user = ctx.get::<User>().expect("User registrado");
        assert_eq!(user.name, "ada", "campo string intacto");
        assert!(user.admin, "campo bool intacto");
    }

    /// 2. Conflictos de tipos imposibles: `User` y `Settings` conviven porque
    ///    cada uno vive bajo el `TypeId` EXACTO de su tipo, sin cross-talk.
    #[test]
    fn type_conflicts_are_impossible() {
        let ctx = Context::new();
        ctx.insert(User {
            name: "ada",
            admin: false,
        });
        ctx.insert(Settings { dark_mode: true });
        assert_eq!(ctx.len(), 2, "dos tipos, dos entradas");

        let user = ctx.get::<User>().expect("User registrado");
        assert_eq!(user.name, "ada");
        assert!(!user.admin);

        let settings = ctx.get::<Settings>().expect("Settings registrado");
        assert!(settings.dark_mode);
    }

    /// 3. Reemplazo: insertar el MISMO tipo pisa el valor y retorna el
    ///    anterior como `Arc` compartido.
    #[test]
    fn insert_replaces_and_returns_previous() {
        let ctx = Context::new();
        assert!(ctx.insert(5_u32).is_none(), "no había u32 previo");

        let previous = ctx.insert(9_u32).expect("el u32 anterior debía existir");
        assert_eq!(*previous, 5, "retornó el valor ANTERIOR");
        assert_eq!(
            *ctx.get::<u32>().expect("u32 registrado"),
            9,
            "el valor vigente es el nuevo"
        );
    }

    /// 4. `remove` retira la entrada y retorna el `Arc`; `contains` refleja
    ///    el estado; los `Arc` ya entregados por `get` siguen válidos.
    #[test]
    fn remove_and_contains() {
        let ctx = Context::new();
        ctx.insert(7_u32);
        ctx.insert(String::from("otro"));
        assert!(ctx.contains::<u32>());
        assert_eq!(ctx.len(), 2);

        let removed = ctx.remove::<u32>().expect("el u32 registrado debía salir");
        assert_eq!(*removed, 7);
        assert!(!ctx.contains::<u32>(), "ya no está registrado");
        assert!(
            ctx.remove::<u32>().is_none(),
            "segundo remove: nada que retirar"
        );
        assert_eq!(ctx.len(), 1, "len bajó exactamente uno");

        // El Arc entregado sigue compartiendo el valor aunque la entrada ya
        // no esté en el mapa.
        assert_eq!(*removed, 7, "el Arc retirado sigue válido");
    }

    /// 5. Clonar el handle comparte el MISMO mapa (Arc): lo insertado vía el
    ///    clon lo ve el original y viceversa. No hay copia profunda.
    #[test]
    fn clone_shares_entries() {
        let ctx = Context::new();
        let ctx2 = ctx.clone();
        assert!(ctx.is_empty(), "arrancan vacíos y compartidos");

        ctx2.insert(String::from("vía clon"));
        assert_eq!(ctx.len(), 1, "el original ve lo insertado por el clon");
        let seen = ctx.get::<String>().expect("visible desde el original");
        assert_eq!(seen.as_str(), "vía clon");

        ctx.insert(3_i64);
        assert_eq!(ctx2.len(), 2, "el clon ve lo insertado por el original");
    }

    /// 6. Test de integración clave: el contexto distribuye un struct de
    ///    señales y las señales de adentro ya despiertan el event loop solas
    ///    (cero wiring). Un `set` sobre la señal recuperada del contexto →
    ///    `drain_ui` → el label pintado muestra el valor nuevo.
    #[test]
    fn signals_inside_context_flow_end_to_end() {
        let (hub, runtime) = isolated();
        let ctx = Context::new();

        let counter = Signal::new_in(0_u32, hub);
        ctx.insert(AppContext { counter });

        // "Build" mínimo: se recupera el contexto TIPADO y se bindea la
        // señal interna al texto de un label.
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);
        let app = ctx.get::<AppContext>().expect("AppContext registrado");
        let _binding = bind_text(&mut tree, label, &app.counter);
        assert_eq!(
            text_content(&tree, label),
            "0",
            "valor inicial pintado al bindear (sin drenar)"
        );

        // Otra parte de la app, solo con el handle del contexto.
        ctx.get::<AppContext>()
            .expect("AppContext registrado")
            .counter
            .set(5);
        assert!(drain_ui(&runtime, &mut tree), "había trabajo pendiente");
        assert_eq!(
            text_content(&tree, label),
            "5",
            "la señal distribuida por el contexto alimentó el label"
        );
    }

    /// 7. Prueba de `Send`: el handle del contexto cruza a otro hilo, el
    ///    hilo escribe la señal de adentro, el hilo UI drena y la entrega
    ///    llega a su suscriptor.
    #[test]
    fn set_from_another_thread_via_handle() {
        let (hub, runtime) = isolated();
        let ctx = Context::new();

        let counter = Signal::new_in(0_u32, hub);
        ctx.insert(AppContext { counter });

        let seen: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
        let app = ctx.get::<AppContext>().expect("AppContext registrado");
        let seen_for_cb = Arc::clone(&seen);
        // Handle RAII vivo hasta el final del test y bindeado ANTES del
        // spawn (ver signal.rs: dentro de un bloque el Drop cancelaría).
        let _keep = app.counter.subscribe(move |value: &u32| {
            seen_for_cb.lock().unwrap().push(*value);
        });

        // El clon del handle viaja al hilo productor (Send + Sync + 'static).
        let producer_ctx = ctx.clone();
        let worker = thread::spawn(move || {
            let app = producer_ctx
                .get::<AppContext>()
                .expect("el contexto es visible desde otro hilo");
            assert!(app.counter.set(42), "0 → 42 debe notificar");
        });
        worker
            .join()
            .expect("el hilo productor no debe entrar en pánico");

        assert_eq!(
            app.counter.get(),
            42,
            "el valor ya es visible en el hilo UI"
        );
        assert!(
            runtime.drain(),
            "la notificación del otro hilo estaba pendiente"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![42],
            "la entrega llegó al suscriptor del hilo UI"
        );
    }

    /// 8. Comprobaciones estáticas: el handle es `Send + Sync + Clone +
    ///    'static` (se comparte entre partes de la app, cruza hilos y puede
    ///    capturarse en closures de build_ui/handlers sin cambiar el
    ///    contrato del engine).
    #[test]
    fn context_is_send_sync_clone() {
        fn requires_send_sync_clone_static<T: Send + Sync + Clone + 'static>() {}
        requires_send_sync_clone_static::<Context>();

        let ctx = Context::new();
        assert_send_sync(&ctx);
        let _clone = ctx.clone();
    }

    /// 9. Contexto vacío: `len`/`is_empty` coherentes, un tipo nunca
    ///    registrado no existe (`get` → `None`, `contains` → false) y el
    ///    Debug muestra solo el conteo, jamás los valores.
    #[test]
    fn empty_len_and_missing_type() {
        let ctx = Context::new();
        assert!(ctx.is_empty());
        assert_eq!(ctx.len(), 0);

        ctx.insert(1_u32);
        ctx.insert(String::from("dos"));
        assert_eq!(ctx.len(), 2);
        assert!(!ctx.is_empty());

        assert!(ctx.get::<f64>().is_none(), "f64 nunca fue registrado");
        assert!(!ctx.contains::<f64>(), "contains coincide con get");

        // El Debug solo reporta la cantidad de entradas: los valores no
        // aparecen (podrían ser grandes o sensibles).
        let rendered = format!("{ctx:?}");
        assert_eq!(rendered, "Context { entries: 2 }", "formato del Debug");
        assert!(
            !rendered.contains("dos"),
            "el Debug nunca imprime los valores; obtuve: {rendered}"
        );
    }
}
