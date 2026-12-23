//! F-04: contexto jerárquico tipado por scope.
//!
//! [`ContextStore`] es el almacén de contexto de un scope: valores tipados
//! (clave [`TypeId`]) con enlace a un padre **lógico**. La jerarquía de
//! contexto es independiente del árbol visual: un portal puede cambiar el
//! padre visual de un widget sin alterar de qué scope hereda su contexto.
//! Por eso este módulo no consulta a `WidgetTree` ni a `scope.rs`: el store
//! es un tipo autocontenido y almacenable que la misión de scopes montará
//! dentro de cada scope.
//!
//! # Resolución
//!
//! `resolve::<T>()` busca en este store y, si no encuentra, sube por los
//! ancestros lógicos. Un `provide::<T>()` local **siempre gana** sobre el del
//! padre (override). Dos ramas hermanas están aisladas: lo que provee una no
//! es visible para la otra.
//!
//! # Propiedad del enlace al padre
//!
//! El hijo guarda un [`std::rc::Weak`] al padre (el padre NO guarda hijos).
//! Elección deliberada: con `Rc` fuerte del hijo hacia el padre no hay ciclo
//! (el ciclo aparecería si el padre retuviera a los hijos, como en un árbol
//! con parent back-pointer); `Weak` es la opción conservadora porque además
//! permite que un store hijo sobreviva a su padre sin filtrar la cadena de
//! ancestros. Consecuencia: si el padre muere, la resolución del hijo se
//! corta en él — el ancestro ya no está vivo, no hay nada que resolver.
//!
//! # Reactividad (IMPORTANTE, spec)
//!
//! Almacenar un valor en el contexto **NO lo vuelve reactivo**: el valor se
//! resuelve una vez (clon) y los cambios posteriores no notifican a nadie.
//! Para cambios observables provee una `Signal<T>` / `Store<T>` del engine y
//! suscríbete a ella tras resolverla (ver el test
//! `signal_in_context_is_reactive`).
//!
//! # Hilos
//!
//! Como el resto de los tipos por-scope del crate, `ContextStore` es
//! `Rc`/`RefCell` (hilo UI únicamente). Los valores que se guardan deben ser
//! `Clone + 'static`; si además son `Send + Sync` (como `Signal<T>` del
//! engine), pueden cruzar hilos por sus propios medios.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::{Rc, Weak};

/// Error al resolver un tipo de contexto que no fue provisto en la jerarquía.
///
/// Guarda el tipo solicitado solo como marca de tiempo de compilación
/// ([`PhantomData`]): el mensaje se genera con [`std::any::type_name`], sin
/// almacenar nada en tiempo de ejecución.
#[derive(Clone, PartialEq, Eq)]
pub struct MissingContext<T: 'static> {
    /// Marca del tipo faltante (sin costo en runtime).
    _marker: std::marker::PhantomData<T>,
}

impl<T: 'static> fmt::Debug for MissingContext<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Sin bound `T: Debug`: solo reportamos el nombre del tipo.
        write!(f, "MissingContext<{}>", std::any::type_name::<T>())
    }
}

impl<T: 'static> MissingContext<T> {
    /// Crea el error para el tipo `T` solicitado.
    #[must_use]
    pub fn new() -> Self {
        Self {
            _marker: std::marker::PhantomData,
        }
    }
}

impl<T: 'static> Default for MissingContext<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: 'static> fmt::Display for MissingContext<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "falta contexto de tipo {} en la jerarquía",
            std::any::type_name::<T>()
        )
    }
}

impl<T: 'static> std::error::Error for MissingContext<T> {}

/// Estado interno compartido de un [`ContextStore`].
///
/// Un store es un handle `Rc` sobre este estado; los hijos referencian al
/// estado del padre vía `Weak` (ver docs del módulo para la decisión).
struct Inner {
    /// Valores provistos EN ESTE store, por `TypeId`. Guardar `T` tras
    /// `Box<dyn Any>` permite recuperarlo con `downcast_ref::<T>().cloned()`
    /// (por eso `provide` exige `T: Clone`).
    values: HashMap<TypeId, Box<dyn Any>>,
    /// Padre lógico. `Weak`: sin ciclos; si el padre muere la cadena se
    /// corta silenciosamente.
    parent: Option<Weak<RefCell<Inner>>>,
}

impl Inner {
    /// Resuelve `T` en ESTE store (sin subir al padre).
    fn resolve_local<T: Clone + 'static>(&self) -> Option<T> {
        self.values
            .get(&TypeId::of::<T>())
            .and_then(|boxed| boxed.downcast_ref::<T>())
            .cloned()
    }
}

/// Almacén de contexto de un scope, con enlace al padre lógico.
///
/// * [`Self::new`] crea un store raíz (sin padre).
/// * [`Self::child`] crea un store hijo que hereda la resolución hacia su
///   padre (guarda un `Weak` al padre: sin ciclos, ver docs del módulo).
/// * [`Self::provide`] guarda/reemplaza un valor de tipo `T` en este store.
/// * [`Self::resolve`] busca `T` aquí y, si no está, sube por los ancestros.
///
/// Clonar el store comparte el MISMO almacén (los `provide` se ven por todos
/// los clones), igual que el resto de handles del motor.
#[derive(Clone)]
pub struct ContextStore {
    /// Estado compartido del almacén.
    inner: Rc<RefCell<Inner>>,
}

impl fmt::Debug for ContextStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.inner.borrow();
        f.debug_struct("ContextStore")
            .field("values", &inner.values.len())
            .field("has_parent", &inner.parent.is_some())
            .finish()
    }
}

impl ContextStore {
    /// Crea un store raíz: no tiene padre, la resolución solo mira aquí.
    #[must_use]
    pub fn new() -> ContextStore {
        ContextStore {
            inner: Rc::new(RefCell::new(Inner {
                values: HashMap::new(),
                parent: None,
            })),
        }
    }

    /// Crea un store hijo de `self`.
    ///
    /// El hijo guarda un `Weak` al padre (sin ciclos `Rc`). Hereda la cadena:
    /// `nieto.child()` de un hijo resuelve primero en el nieto, luego en el
    /// hijo y luego en la raíz.
    #[must_use]
    pub fn child(&self) -> ContextStore {
        ContextStore {
            inner: Rc::new(RefCell::new(Inner {
                values: HashMap::new(),
                parent: Some(Rc::downgrade(&self.inner)),
            })),
        }
    }

    /// Guarda (o reemplaza) el valor de tipo `T` EN ESTE store.
    ///
    /// El override local gana sobre cualquier `T` de los ancestros en la
    /// resolución. NOTA (spec): esto NO hace el valor reactivo; para cambios
    /// observables provee una `Signal<T>` / `Store<T>` del engine.
    pub fn provide<T: Clone + 'static>(&self, value: T) {
        self.inner
            .borrow_mut()
            .values
            .insert(TypeId::of::<T>(), Box::new(value));
    }

    /// Resuelve `T`: primero este store, luego los ancestros lógicos hacia
    /// arriba. Si nadie lo provee, retorna [`MissingContext`].
    ///
    /// Devuelve un clon del valor (el almacén conserva el original).
    pub fn resolve<T: Clone + 'static>(&self) -> Result<T, MissingContext<T>> {
        let mut current = Some(Rc::clone(&self.inner));
        while let Some(inner) = current {
            let borrowed = inner.borrow();
            if let Some(value) = borrowed.resolve_local::<T>() {
                return Ok(value);
            }
            // Bajamos el `Weak` del padre mientras tenemos el borrow del hijo
            // (upgrade no toca el estado del padre, solo su Rc).
            current = borrowed.parent.as_ref().and_then(Weak::upgrade);
        }
        Err(MissingContext::new())
    }
}

impl Default for ContextStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Tipos de prueba (ids en inglés, como el resto del crate).
    #[derive(Debug, Clone, PartialEq)]
    struct Theme {
        accent: &'static str,
    }

    /// 1. El hijo con override local resuelve el SUYO; otro hijo sin provide
    ///    resuelve el del padre.
    #[test]
    fn resolve_finds_local_override() {
        let root = ContextStore::new();
        root.provide(Theme { accent: "crimson" });
        let overriding = root.child();
        overriding.provide(Theme { accent: "teal" });
        let plain = root.child();

        let from_overriding = overriding.resolve::<Theme>();
        let from_plain = plain.resolve::<Theme>();

        assert_eq!(
            from_overriding.as_ref().map(|t| t.accent),
            Ok("teal"),
            "el override local gana sobre el del padre"
        );
        assert_eq!(
            from_plain.as_ref().map(|t| t.accent),
            Ok("crimson"),
            "sin override local se hereda el del padre"
        );
    }

    /// 2. Resolver un tipo nunca provisto retorna `Err` y su `Display`
    ///    menciona el nombre del tipo.
    #[test]
    fn resolve_errors_when_missing() {
        let root = ContextStore::new();
        let err = root.resolve::<u32>().expect_err("nada proveyó u32");

        let message = err.to_string();
        assert!(
            message.contains("falta contexto de tipo"),
            "el mensaje debe seguir el formato de la spec: {message}"
        );
        assert!(
            message.contains("u32"),
            "el mensaje debe mencionar el tipo faltante: {message}"
        );
        // El error implementa `std::error::Error`.
        let _: &dyn std::error::Error = &err;
    }

    /// 3. Dos hijos del mismo raíz están aislados: lo que provee el hijo A
    ///    no es visible desde el hijo B (ni en B ni en la raíz).
    #[test]
    fn two_branches_are_isolated() {
        let root = ContextStore::new();
        let branch_a = root.child();
        let branch_b = root.child();

        branch_a.provide(Theme { accent: "amber" });

        assert!(
            branch_b.resolve::<Theme>().is_err(),
            "la provisión del hijo A no debe verse desde el hijo B"
        );
        assert!(
            root.resolve::<Theme>().is_err(),
            "la provisión de un hijo no debe subir al padre"
        );
        assert!(
            branch_a.resolve::<Theme>().is_ok(),
            "el hijo A sí resuelve lo que él mismo proveyó"
        );
    }

    /// 4. Tres niveles: provide en la raíz → el nieto resuelve subiendo dos
    ///    enlaces `Weak`.
    #[test]
    fn grandparent_resolution() {
        let root = ContextStore::new();
        root.provide(Theme { accent: "indigo" });
        let child = root.child();
        let grandchild = child.child();

        let resolved = grandchild.resolve::<Theme>();
        assert_eq!(
            resolved.as_ref().map(|t| t.accent),
            Ok("indigo"),
            "el nieto debe heredar del raíz a través del hijo"
        );
    }

    /// 5. `provide` dos veces el mismo tipo en un store → `resolve` da el
    ///    último valor (reemplazo, no acumulación).
    #[test]
    fn local_replace_wins() {
        let root = ContextStore::new();
        root.provide(Theme { accent: "old" });
        root.provide(Theme { accent: "new" });

        let resolved = root.resolve::<Theme>();
        assert_eq!(
            resolved.as_ref().map(|t| t.accent),
            Ok("new"),
            "el segundo provide reemplaza al primero"
        );
    }

    /// 6. Un `Signal<u32>` del engine guardado en el contexto sigue siendo
    ///    reactivo: `set` + `drain` (patrón de `engine/src/state/signal.rs`)
    ///    entregan la notificación y el `resolve().get()` ve el nuevo valor.
    ///    Fija la doc: el contexto comparte el handle, la reactividad vive en
    ///    la señal, no en el store.
    #[test]
    fn signal_in_context_is_reactive() {
        use engine::state::{Signal, StateRuntime};

        // Hub por defecto compartido: el `drain` de este test debe
        // serializarse con los de `compose`/`scope` (ver `test_support`).
        let _guard = crate::test_support::lock_hub();
        let root = ContextStore::new();
        let signal = Signal::new(0_u32);
        root.provide(signal.clone());

        // Suscripción con canal observable: el callback corre en el drenaje.
        let delivered: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&delivered);
        let _subscription = signal.subscribe(move |value: &u32| {
            sink.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(*value);
        });

        let runtime = StateRuntime::new();
        assert!(signal.set(7), "0 → 7 es un cambio real");

        // El valor ya está actualizado antes del drenaje (contrato de `set`),
        // así que la resolución ve el nuevo valor sin esperar al runtime.
        let resolved = root
            .resolve::<Signal<u32>>()
            .expect("el raíz proveyó Signal<u32>");
        assert_eq!(resolved.get(), 7, "get ve el nuevo valor inmediatamente");

        // El drenaje entrega el snapshot a los suscriptores: la reactividad
        // la aporta la señal, no el contexto.
        assert!(
            runtime.drain(),
            "había una notificación pendiente de entregar"
        );
        let delivered = delivered
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        assert_eq!(delivered, vec![7], "el suscriptor recibió el nuevo valor");
    }
}
