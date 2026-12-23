//! Rastreo automático de dependencias (spec Computed/Effect, Fase 4).
//!
//! Durante la evaluación de un `Computed` o `Effect`, cada llamada a
//! `Signal::get()` debe registrar la señal leída como dependencia, para que el
//! runtime pueda suscribirse a ellas y re-evaluar cuando cambien. El rastreo es
//! **automático**: no se declara ninguna lista de dependencias a mano.
//!
//! # Mecanismo
//!
//! * [`push_context`] abre un contexto de rastreo y [`pop_context`] lo cierra,
//!   retornando las dependencias registradas en orden de registro (cada
//!   evaluación de `Computed::new`/`Effect::new` hace push al entrar y pop al
//!   salir, y se suscribe a lo recuperado).
//! * Los contextos se ANIDAN: un computed que, durante su evaluación, lee a
//!   otro computed abre un contexto dentro de otro. [`record`] registra
//!   SIEMPRE en el contexto MÁS INTERNO (el tope del stack), de modo que cada
//!   dependencia queda atribuida a la evaluación que la leyó.
//! * Sin contexto abierto, [`record`] es un no-op total: el hot path de
//!   `Signal::get()` fuera de computeds no registra nada y no paga coste.
//! * El patrón RECOMENDADO es el guard RAII [`TrackingGuard`]: abre con
//!   `open()`, cierra con `close()` (retornando las dependencias) o dejando
//!   que el `Drop` lo haga — incluso si la evaluación entra en pánico, el
//!   contexto se cierra durante el unwind y el stack queda sin contextos
//!   fantasma. Los push/pop manuales (`push_context`/`pop_context`) quedan
//!   para casos especiales y tests.
//!
//! # Decisión de diseño: `thread_local!`
//!
//! El stack de contextos vive en un `thread_local!` porque toda evaluación de
//! un compute ocurre en un solo hilo a la vez (no hay evaluación concurrente
//! del mismo computed), así que el estado no necesita ser compartido entre
//! hilos. Esto evita locks en el hot path de `get()`. Las SUSCRIPCIONES
//! resultantes, en cambio, se instalan en el hilo que las crea (el hilo UI
//! durante el drenaje), y por eso las fábricas de suscripción requieren
//! `Send + Sync`.

use std::any::Any;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::id::SubToken;
use super::runtime::ReactiveHub;
use super::subscriber::Subscription;

/// Fábrica erasure de suscripción: dada una callback que recibe el snapshot como
/// [`&dyn Any`](Any), suscribe a la señal que la produjo y retorna el handle
/// RAII [`Subscription`].
///
/// La erasure permite que el runtime guarde dependencias de señales de tipos
/// distintos (`Signal<T>` para cualquier `T`) en una misma lista: el token
/// identifica la señal y la fábrica conoce el tipo concreto al suscribirse.
pub(crate) type SubscribeErasedFn =
    Arc<dyn Fn(Box<dyn FnMut(&dyn Any) + Send>) -> Subscription + Send + Sync>;

/// Dependencia registrada durante una evaluación: identidad de la señal
/// ([`SubToken`]), cómo suscribirse a ella ([`SubscribeErasedFn`]), el hub
/// ([`ReactiveHub`]) donde vive la señal y la versión que se leyó.
///
/// El hub viaja con la dependencia para que el `Computed` que consume la
/// lista pueda crear su señal de salida en el MISMO hub que sus fuentes
/// (contrato del runtime: computed y fuentes comparten hub).
///
/// La versión permite detectar que la señal cambió entre la lectura y la
/// suscripción ([`changed_unnoticed`](Self::changed_unnoticed)).
pub(crate) struct Dependency {
    /// Identidad única de la señal leída.
    pub(crate) token: SubToken,
    /// Fábrica que instala la suscripción (RAII) en la señal.
    pub(crate) subscribe: SubscribeErasedFn,
    /// Hub reactivo al que pertenece la señal leída.
    pub(crate) hub: Arc<ReactiveHub>,
    /// Contador de versiones de la señal. No la mantiene viva.
    version: Arc<AtomicU64>,
    /// Versión anotada ANTES de leer el valor: el valor leído es de esa versión o
    /// de una posterior.
    seen: u64,
}

impl Dependency {
    /// `true` si la señal cambió después de leerla y nadie asegura que quien se
    /// acaba de suscribir reciba el aviso. Llamar DESPUÉS de suscribirse.
    ///
    /// Un aviso que sigue en la cola se entregará sobre una instantánea de
    /// suscriptores todavía no tomada, que ya incluye la suscripción nueva. Uno que
    /// no está en la cola pudo entregarse antes de ella. También devuelve `true`
    /// mientras ese aviso está por encolarse o por entregarse: cuesta una
    /// reevaluación de más, nunca un cambio perdido.
    ///
    /// `Relaxed` alcanza: si el aviso se entregó antes de la suscripción, los locks
    /// de la cola y de la lista de suscriptores ya ordenan el cambio de versión
    /// antes de esta lectura.
    pub(crate) fn changed_unnoticed(&self) -> bool {
        self.version.load(Ordering::Relaxed) != self.seen && !self.hub.is_queued(self.token)
    }
}

// Stack thread-local de contextos de rastreo abiertos.
//
// Cada entrada es la lista de dependencias del contexto correspondiente, en
// orden de registro. El tope del stack es el contexto MÁS INTERNO.

thread_local! {
    // Falso positivo de clippy 1.98 solo en target aarch64-linux-android:
    // el initializer YA es const.
    #[allow(clippy::missing_const_for_thread_local)]
    static STACK: RefCell<Vec<Vec<Dependency>>> = const { RefCell::new(Vec::new()) };
}

/// (crate) Abre un contexto de rastreo (anidable).
///
/// Lo invoca `Computed::new`/`Effect::new` antes de evaluar su función.
pub(crate) fn push_context() {
    STACK.with(|stack| stack.borrow_mut().push(Vec::new()));
}

/// (crate) Cierra el contexto más interno y retorna sus dependencias en orden
/// de registro.
///
/// Si no hay contexto abierto, retorna un vector vacío (no hace panic: el
/// contrato lo permite y simplifica los tests y los casos degenerados).
pub(crate) fn pop_context() -> Vec<Dependency> {
    STACK.with(|stack| stack.borrow_mut().pop().unwrap_or_default())
}

/// (crate) Registra una dependencia en el contexto MÁS INTERNO si hay alguno
/// abierto.
///
/// Sin contexto abierto: no-op total (un `get()` normal fuera de computeds no
/// registra nada). Este es el hot path de `Signal::get()`.
///
/// Hay que llamarla ANTES de leer el valor: anota la versión vigente.
pub(crate) fn record(
    token: SubToken,
    subscribe: SubscribeErasedFn,
    hub: Arc<ReactiveHub>,
    version: Arc<AtomicU64>,
) {
    STACK.with(|stack| {
        if let Some(innermost) = stack.borrow_mut().last_mut() {
            innermost.push(Dependency {
                token,
                subscribe,
                hub,
                seen: version.load(Ordering::Relaxed),
                version,
            });
        }
    });
}

/// (crate) `true` si hay al menos un contexto abierto.
pub(crate) fn is_tracking() -> bool {
    STACK.with(|stack| !stack.borrow().is_empty())
}

/// Profundidad actual del stack de contextos (diagnóstico/tests: el guard
/// RAII debe devolver el stack a su baseline tras un panic). Solo existe en
/// builds de test para no pagar código muerto en release.
#[cfg(test)]
pub(crate) fn depth() -> usize {
    STACK.with(|stack| stack.borrow().len())
}

/// Guard RAII de un contexto de rastreo: abre el contexto al crearse
/// ([`push_context`]) y lo CIERRA al soltarse ([`pop_context`]), también
/// durante un unwind por panic del `compute` — lo que garantiza que el stack
/// de rastreo vuelve a su profundidad previa y las evaluaciones posteriores
/// no heredan contextos fantasma.
///
/// Reemplaza el patrón push/pop manual: el pop manual se salta si el compute
/// entra en pánico entre ambas llamadas, dejando un contexto abierto para
/// siempre (el siguiente `record` de la misma tarea registraría en el
/// contexto muerto y el siguiente pop recuperaría dependencias ajenas).
///
/// Si se necesita la lista de dependencias ANTES del scope final, [`close`]
/// la retorna y desactiva el pop del `Drop` (una sola vez).
///
/// [`close`]: TrackingGuard::close
pub(crate) struct TrackingGuard {
    /// `true` mientras el Drop deba hacer pop (se desactiva en `close`).
    active: bool,
}

impl TrackingGuard {
    /// (crate) Abre un contexto de rastreo (equivalente a `push_context`).
    pub(crate) fn open() -> Self {
        push_context();
        Self { active: true }
    }

    /// (crate) Cierra el contexto AHORA y retorna sus dependencias en orden de
    /// registro; el `Drop` de este guard ya no hará nada.
    pub(crate) fn close(mut self) -> Vec<Dependency> {
        self.active = false;
        pop_context()
    }
}

impl Drop for TrackingGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = pop_context();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use super::super::runtime::default_hub;

    /// Alias local del callback de prueba que recibe la fábrica erasure
    /// (misma forma que la firma de [`SubscribeErasedFn`]). Existe solo para
    /// satisfacer el lint `type_complexity` de clippy en la firma del helper.
    type DummyCallback = Box<dyn FnMut(&dyn Any) + Send>;

    /// Fábrica de prueba: ignora la callback y retorna un handle RAII que
    /// cancela contra una lista vacía (nunca encuentra nada; suficiente para
    /// ejercitar el rastreo sin construir señales reales).
    fn dummy_factory() -> SubscribeErasedFn {
        Arc::new(|_callback: DummyCallback| Subscription::new(SubToken::next(), Box::new(|| false)))
    }

    /// Contador de versiones de una señal de prueba que nunca cambia.
    fn sin_cambios() -> Arc<AtomicU64> {
        Arc::new(AtomicU64::new(0))
    }

    /// 1. push → record(t1), record(t2) → pop → [t1, t2] en orden;
    ///    y sin contextos abiertos `is_tracking()` es `false`.
    #[test]
    fn context_push_pop_roundtrip() {
        let t1 = SubToken::next();
        let t2 = SubToken::next();

        push_context();
        assert!(is_tracking());
        record(t1, dummy_factory(), default_hub(), sin_cambios());
        record(t2, dummy_factory(), default_hub(), sin_cambios());

        let deps = pop_context();
        assert_eq!(deps.iter().map(|d| d.token).collect::<Vec<_>>(), [t1, t2]);
        assert!(!is_tracking());
    }

    /// 2. `record` fuera de contexto es no-op y `pop_context` sin push
    ///    retorna vacío (contrato documentado: no hace panic).
    #[test]
    fn record_without_context_is_noop() {
        // Asegura partida limpia (los tests anteriores ya cerraron sus
        // contextos; el stack es thread-local y cada test tiene su hilo).
        assert!(!is_tracking());

        // No-op: registrar sin contexto abierto no debe hacer panic ni dejar
        // rastro.
        record(
            SubToken::next(),
            dummy_factory(),
            default_hub(),
            sin_cambios(),
        );

        // pop sin push: vacío, sin panic.
        assert!(pop_context().is_empty());
        assert!(!is_tracking());
    }

    /// 3. Contextos anidados: cada `record` cae en el MÁS INTERNO.
    ///    push A → record(a) → push B → record(b) → pop → [b]; pop → [a].
    #[test]
    fn nested_contexts_register_innermost() {
        let a = SubToken::next();
        let b = SubToken::next();

        push_context(); // A
        record(a, dummy_factory(), default_hub(), sin_cambios());

        push_context(); // B (anidado)
        record(b, dummy_factory(), default_hub(), sin_cambios());

        let inner = pop_context(); // cierra B
        assert_eq!(inner.iter().map(|d| d.token).collect::<Vec<_>>(), [b]);

        let outer = pop_context(); // cierra A
        assert_eq!(outer.iter().map(|d| d.token).collect::<Vec<_>>(), [a]);
    }

    /// 4. `is_tracking` refleja el stack en cada profundidad.
    #[test]
    fn is_tracking_reflects_stack() {
        assert!(!is_tracking());
        push_context();
        assert!(is_tracking());
        push_context();
        assert!(is_tracking());
        let _ = pop_context();
        assert!(is_tracking());
        let _ = pop_context();
        assert!(!is_tracking());
    }

    /// 5. Las fábricas son `Arc` clonables: dos records con el mismo `Arc`
    ///    producen dependencias cuyo `subscribe` es el mismo clon (ptr_eq).
    #[test]
    fn factories_are_cloneable_arcs() {
        let factory = dummy_factory();
        let factory_clone = Arc::clone(&factory);

        push_context();
        record(
            SubToken::next(),
            Arc::clone(&factory),
            default_hub(),
            sin_cambios(),
        );
        record(
            SubToken::next(),
            Arc::clone(&factory_clone),
            default_hub(),
            sin_cambios(),
        );
        let deps = pop_context();

        assert_eq!(deps.len(), 2);
        assert!(Arc::ptr_eq(&deps[0].subscribe, &factory));
        assert!(Arc::ptr_eq(&deps[1].subscribe, &factory));

        // El clon explícito también apunta a la misma asignación.
        assert!(Arc::ptr_eq(&deps[0].subscribe, &factory_clone));
    }

    /// 6. El hub pasado a `record` viaja intacto en la `Dependency`:
    ///    el `Arc` recuperado en `pop_context` apunta a la misma asignación
    ///    (contrato: el `Computed` crea su salida en el hub de sus fuentes).
    #[test]
    fn dependency_carries_hub() {
        let hub = default_hub();

        push_context();
        record(
            SubToken::next(),
            dummy_factory(),
            Arc::clone(&hub),
            sin_cambios(),
        );
        let deps = pop_context();

        assert_eq!(deps.len(), 1);
        assert!(Arc::ptr_eq(&deps[0].hub, &hub));
    }

    /// Verificación complementaria: el tipo `SubscribeErasedFn` es `Send +
    /// Sync` (requisito para instalar suscripciones desde el hilo creador).
    #[test]
    fn factory_type_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SubscribeErasedFn>();
        // Satisface el lint de import sin usar en algunos builds: Mutex forma
        // parte de la paleta de pruebas multihilo futuras.
        let _ = Mutex::new(());
    }

    /// 7. Guard RAII y unwind: si el compute entra en pánico dentro de un
    ///    `TrackingGuard`, el `Drop` hace el pop igualmente (unwind-safe con
    ///    `catch_unwind`), la profundidad del stack vuelve al baseline y una
    ///    evaluación posterior registra EXACTAMENTE sus dependencias (sin
    ///    fantasmas del contexto muerto).
    #[test]
    fn guard_restores_stack_on_panic_unwind() {
        let baseline = depth();
        let t_before = SubToken::next();
        let t_after = SubToken::next();

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = TrackingGuard::open();
            assert!(is_tracking());
            record(t_before, dummy_factory(), default_hub(), sin_cambios());
            panic!("el compute explota a mitad de la evaluación");
        }));
        assert!(result.is_err(), "el panic debe propagarse como Err");

        // El Drop del guard restauró el baseline (también tras el unwind).
        assert_eq!(
            depth(),
            baseline,
            "el guard hizo pop durante el unwind: profundidad de vuelta al baseline"
        );

        // Evaluación posterior: registra SOLO lo suyo, sin fantasmas de
        // `t_before` (que quedó en el contexto que el guard ya cerró).
        let guard = TrackingGuard::open();
        record(t_after, dummy_factory(), default_hub(), sin_cambios());
        let deps = guard.close();
        assert_eq!(
            deps.iter().map(|d| d.token).collect::<Vec<_>>(),
            [t_after],
            "sin dependencias fantasma del compute que paniqueó"
        );
        assert_eq!(depth(), baseline);
    }
}
