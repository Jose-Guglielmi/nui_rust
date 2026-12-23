//! Núcleo reactivo del motor: gestión de estado y notificaciones.
//!
//! Este módulo implementa el sistema reactivo por capas que sostiene el estado
//! de la interfaz. Cada capa tiene una responsabilidad única y bien delimitada:
//!
//! - [`context`]: contexto de aplicación tipado (spec §6): distribución de
//!   datos por `TypeId` exacto; v1 a nivel de aplicación, sin cambios en el
//!   contrato del engine.
//! - [`devtools`]: historial de cambios reactivos con nombres, via inspector
//!   del hub.
//! - [`id`]: tokens de suscripción únicos. Se generan de forma monótona y
//!   jamás se reutilizan, de modo que un token identifica sin ambigüedad a
//!   una suscripción durante toda la vida del proceso.
//! - [`notification`]: cola de pendientes con deduplicación. Si un suscriptor
//!   acumula N cambios antes del drenaje, recibe UNA sola entrega con el
//!   último valor: los intermedios se descartan por diseño.
//! - [`subscriber`]: listas de suscriptores asociadas a cada `Signal`, junto
//!   con handles cancelables que liberan la suscripción por RAII al soltarse.
//! - [`runtime`]: puente entre el núcleo reactivo y el hilo UI. Expone un hub
//!   compartido (cola + wake) y un drenaje explícito que el hilo UI invoca.
//! - [`signal`]: valores observables (`Signal<T>`) con entrega diferida al
//!   hilo UI.
//! - [`local`]: estado local de componente (`State<T>`): misma máquina que
//!   `Signal` con semántica de propiedad local (spec §5).
//! - [`binding`]: vínculos Signal→propiedades de widget (texto, fondo,
//!   estilo), con aplicación diferida en el hilo UI.
//! - [`computed`]: valores derivados automáticos. `Computed<T>` expone el
//!   valor derivado como una `Signal` que se encadena con otras señales y
//!   alimenta bindings; `Effect` ejecuta efectos laterales que jamás notifican
//!   hacia abajo. Ambos rastrean sus dependencias de forma automática y se
//!   propagan de manera diferida.
//! - [`persistence`]: persistencia de Stores sin dependencias: codec de
//!   closures load/save, restauración al conectar y auto-guardado por cambio
//!   efectivo.
//! - [`resource`]: `Resource<T,E>`: estado de operaciones asíncronas
//!   Idle/Loading/Ready/Failed con stale-guard y workers en hilos std.
//! - [`store`]: Store: estado estructurado con acciones centralizadas y
//!   selectores selectivos (spec §7); capa superior sobre Signal + Computed.
//! - [`task`]: identidad, fase y resultado de tareas ejecutables; el registro
//!   interno es dueño del closure y la fase es el único punto de
//!   linealización entre ejecución, cancelación y deadline.
//! - [`executor`]: pool acotado interno, sesiones explícitas y cierre con
//!   presupuesto global de hilos; el `BoundedPool` no se exporta.
//! - [`slot`]: slot activo/pendiente del `Resource` y retiro único con
//!   restauración por época; interno de la admisión.
//! - [`legacy`]: presupuesto de proceso y spawn RAII de los hilos heredados
//!   de `load_with`; interno.
//! - [`tracking`]: pila thread-local de contextos de rastreo (interno de
//!   `computed`, expuesto solo como `pub(crate)`).
//!
//! # Reglas de arquitectura (spec §1)
//!
//! Estas reglas son vinculantes para todo el módulo y sus submódulos:
//!
//! 1. **Rust puro.** Este núcleo NO conoce `wgpu`, `winit`, `taffy` ni
//!    plataforma alguna. No hay dependencias de ventanas, render ni layout:
//!    solo tipos y lógica de Rust estándar.
//! 2. **Callbacks solo en el hilo UI, durante el drenaje.** Los callbacks de
//!    suscriptores SOLO se ejecutan en el hilo UI, y únicamente como parte del
//!    drenaje de la cola de notificaciones. Ningún hilo secundario los
//!    invoca directamente.
//! 3. **Los `Signal` nunca modifican el árbol de widgets directamente.** Un
//!    `Signal` solo encola vía el hub compartido y jamás toca el árbol: ante
//!    un cambio, encola la notificación y el runtime la drena; la mutación
//!    del árbol ocurre después, en el hilo UI, como reacción a la entrega:
//!    el flujo completo es encolar → drenar → aplicar los jobs al árbol.
//!
//! # Flujo típico
//!
//! 1. Un productor (hilo UI o worker) observa un `Signal` y lo modifica.
//! 2. La modificación encola una [`Notif`] en la [`NotificationQueue`] del
//!    hub compartido y despierta al hilo UI (`wake`).
//! 3. El hilo UI, en su punto de drenaje (por ejemplo, antes de pintar un
//!    frame), llama al drenaje explícito del [`StateRuntime`].
//! 4. El drenaje entrega, una sola vez por suscriptor afectado, el último
//!    valor pendiente; ahí sí se ejecutan los callbacks de suscriptores.

pub mod barrier;
pub mod binding;
pub(crate) mod cleanup;
pub mod computed;
pub mod context;
pub mod devtools;
pub mod executor;
pub mod id;
pub(crate) mod legacy;
pub mod local;
pub mod notification;
pub(crate) mod owned_tasks;
pub mod persistence;
pub mod resource;
pub mod runtime;
pub mod signal;
pub(crate) mod slot;
pub mod store;
pub mod subscriber;
pub mod task;
pub(crate) mod timer;
pub(crate) mod tracking;
pub(crate) mod write_gate;

/// (tests) Hace que este hilo cuente como el de la interfaz con la aplicación corriendo,
/// mientras viva lo que devuelve.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub fn act_as_ui_thread() -> cleanup::UiThread {
    cleanup::UiThread::enter()
}

pub use barrier::{Barrier, Settling, Stale, settle_ui};
pub use binding::{
    BindingHandle, StyleSpec, apply_bindings, bind_background, bind_style, bind_text, bind_with_fn,
    drain_ui,
};
pub use computed::{Computed, Effect};
pub use context::Context;
pub use devtools::{DevEvent, DevTools};
pub use executor::{
    Admission, ExecutorHandle, ExecutorInstallError, PoolConfig, PoolError, RejectReason,
    SessionHandle, SessionId, ShutdownReport, default_executor, install_default_executor,
    shutdown_default_executor,
};
pub use id::SubToken;
pub use local::State;
pub use notification::{Notif, NotificationQueue};
#[doc(hidden)]
pub use owned_tasks::OwnedTasks;
pub use persistence::{PersistCodec, PersistHandle, PersistOptions, persist, persist_with_options};
pub use resource::{CancelToken, ManualFlight, Resource, ResourceState};
pub use runtime::{DrainBudget, StateRuntime};
pub use signal::{Signal, WeakSignal};
pub use store::Store;
pub use subscriber::{SubscriberList, Subscription};
pub use task::{
    CancelReason, Interrupted, TaskFailure, TaskHandle, TaskId, TaskOptions, TaskOutcome,
    TaskPanic, TaskPhase, TaskReport,
};
