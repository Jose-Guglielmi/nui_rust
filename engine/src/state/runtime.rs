//! Puente entre el núcleo reactivo y el hilo UI (spec §2.2).
//!
//! Este módulo es el ÚNICO punto del núcleo reactivo que coordina con el hilo
//! UI. El flujo completo es:
//!
//! 1. **Encolar desde cualquier hilo**: cada `Signal` registra su entrega en
//!    el mapa del [`ReactiveHub`] al crearse y, cuando cambia, encola la
//!    notificación (snapshot erasure) con el encolado del hub
//!    (`ReactiveHub::enqueue` + `after_enqueue`). Si la cola
//!    estaba vacía, se dispara el hook de despertar [`WakeFn`] para que el
//!    event loop programe un nuevo frame.
//! 2. **Despertar**: el runner (`app.rs`) instala el hook con
//!    [`StateRuntime::set_wake`], típicamente envolviendo un `EventLoopProxy`.
//! 3. **Drenaje explícito**: el hilo UI llama a [`StateRuntime::drain`] cuando
//!    el evento de despertar llega. Solo ahí se ejecutan los callbacks de
//!    entrega (downcast del snapshot + mutación de widgets): los callbacks
//!    corren SIEMPRE en el hilo UI; el hilo que encola jamás ejecuta código de
//!    usuario.
//! 4. **Bindings (Fase 2)**: el callback de entrega de un binding NO aplica
//!    nada al árbol ahí mismo: encola su trabajo de aplicación (snapshot
//!    erasure, tipo opaco para este módulo) en la `TreeBindingQueue` del
//!    árbol dueño (propiedad del `WidgetTree`, referenciada por `Weak`).
//! 5. **Aplicación al árbol**: `drain_ui` (módulo `binding`) toma el lote de
//!    la cola del árbol DESPUÉS del drain y aplica cada job al `WidgetTree`;
//!    la mutación deja el widget objetivo sucio y el frame en curso termina en
//!    re-layout / re-empaquetado de escena / redraw.
//!
//! El circuito completo de un cambio queda así: `signal.set` → `hub.push` →
//! `wake` → drain en el hilo UI (delivery → callback del binding) → el
//! callback encola un ApplyJob en la `TreeBindingQueue` del árbol →
//! `drain_ui` aplica los jobs al `WidgetTree` → dirty → redraw.
//!
//! Los bindings Signal→widget son PROPIEDAD DEL ÁRBOL (contrato 2D §5): el
//! hub no mantiene handles por widget. Cada [`WidgetTree`](crate::tree::WidgetTree) guarda su registro
//! y su `TreeBindingQueue`; el `Drop` del registro cancela las suscripciones.
//! El outbox del hub queda SOLO para hubs aislados de tests (`cfg(test)`) y no
//! recibe jobs de bindings.
//!
//! Todos los `Signal` creados sobre el mismo [`ReactiveHub`] comparten cola,
//! hook y mapa de entregas, y el [`StateRuntime`] que drena ese hub es el
//! único que entrega. El hub por defecto de proceso ([`default_hub`]) es el
//! que usan `Signal::new()` y `StateRuntime::new()` cuando no se pasa un hub
//! explícito. Para bindings ya no existe un accessor `hub()` público: el
//! callback encola en la cola del árbol y `apply_bindings` la consume.
//!
//! # Política de locks
//!
//! * El hook de despertar **jamás** se invoca con locks tomados (spec §3.1):
//!   `push` clona el `Arc` del hook dentro del lock y suelta el guard antes
//!   de llamarlo.
//! * `drain` extrae el lote completo de la cola bajo lock y lo procesa después
//!   sin ese lock: un receptor puede volver a encolar (p. ej. un `set` dentro
//!   de un callback) sin deadlock. El lock del mapa de entregas solo se toma
//!   para CLONAR el receptor (`Arc`) de cada notificación: la entrega corre
//!   FUERA del lock, así que crear o dropear señales dentro de callbacks es
//!   seguro (garantía; el `Drop` de una señal remueve su entrada del mapa y
//!   `new_in` la inserta, sin bloquearse nunca).
//! * `L_drain` (exclusión de drenajes, cursor de continuación y ligadura) se
//!   adquiere **solo con `try_lock`**: ni [`StateRuntime::drain`] ni
//!   `StateRuntime::bind_current_thread` esperan. Si hay un drenaje activo
//!   en cualquier hilo, la ligadura se rechaza con `HubInUse` (`DrainActive`)
//!   sin tocar `owner`, el wake ni el cursor; un nuevo intento después de que
//!   el drenaje termine se acepta (si no hay otra ligadura viva). La afinidad
//!   del drenaje se comprueba con `L_drain` tomado (orden `L_drain` → `owner`),
//!   de modo que admisión y ligadura quedan serializadas.
//! * **Los jobs de binding se aplican DESPUÉS del drain** (nunca dentro de un
//!   callback de entrega): el callback solo ENCOLA su trabajo en la
//!   `TreeBindingQueue` del árbol dueño, que tiene lock propio y distinto del
//!   de entregas (sin deadlock). La aplicación al `WidgetTree` la hace
//!   `drain_ui` una vez terminado el drain, con los locks del núcleo reactivo
//!   libres.
//! * Todos los locks se recuperan del poison con
//!   `unwrap_or_else(|e| e.into_inner())`: si otro hilo hizo panic mientras
//!   sostenía el mutex, un motor de UI prefiere recuperar los datos
//!   (estructuralmente siguen válidos) antes que propagar el panic al hilo UI.
//!
//! # Límite de saltos (`HOP_LIMIT`) anti-livelock
//!
//! Cada notificación encolada viaja con un contador de saltos (`hop`, módulo
//! `notification`): el encolado del hub estampa el hop vigente del hilo
//! en los items nuevos, y el drenaje instala ese hop ([`HopGuard`]) antes de
//! entregar cada item — así, la reevaluación de un `Computed` que re-encola su
//! salida downstream nace con hop + 1. En [`StateRuntime::drain`], un item
//! cuyo hop supera [`HOP_LIMIT`] NO se entrega: se descarta con un warning
//! (una vez por lote). Es la protección contra ciclos INDIRECTOS de
//! Computeds/Effects que se re-encolan mutuamente (p. ej. `A = f(B)`,
//! `B = g(A)` con valores alternantes): sin límite, cada drain re-encolaría
//! al otro para siempre (frames infinitos al 100% CPU). Los disparos externos
//! normales propagan a lo sumo unos pocos saltos (uno por eslabón de cadena),
//! así que el límite está muy por encima del uso sano.

use std::any::Any;
use std::cell::Cell;
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::barrier::{Barriers, Origin, OriginGuard};
use super::id::SubToken;
use super::notification::{HopGuard, Notif, NotificationQueue};
use super::signal::inside_reducer;

/// Límite de saltos por notificación (anti-livelock): un item encolado con
/// `hop > HOP_LIMIT` se descarta en el drenaje sin entregarlo.
///
/// ¿Por qué 64? Protección contra ciclos INDIRECTOS de Computeds/Effects que
/// se re-encolan mutuamente (p. ej. `A = f(B)`, `B = g(A)` con valores que
/// alternan): cada drain re-encolaría al otro y el event loop consumiría
/// frames infinitos al 100% CPU. Los disparos externos normales propagan a lo
/// sumo unos pocos saltos (uno por eslabón de la cadena de derivación), así
/// que 64 deja un margen amplísimo para cadenas sanas y profundas, y solo
/// corta los ciclos patológicos.
pub(crate) const HOP_LIMIT: u32 = 64;

/// Hook de despertar del event loop (app.rs lo instala con un `EventLoopProxy`).
///
/// Se invoca sin ningún lock tomado y desde un hilo arbitrario, por lo que debe
/// ser liviano y no reentrar en el núcleo reactivo.
///
/// Debe volver enseguida: enviar un evento y nada más. Uno de los hilos que la
/// llaman es el que vigila los plazos de **todas** las tareas
/// ([`TaskOptions::deadline`](super::task::TaskOptions::deadline)); si se bloquea
/// ahí, ninguno vence hasta que retorne. Un pánico no corta el cambio de estado de
/// un `Resource`, pero esa vez el event loop no se despierta.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// Hook de inspector de cambios: se invoca con el token de la señal en cada
/// push efectivo (DevTools lo usa para registrar el historial).
///
/// Es el ÚNICO embudo de todas las señales: a diferencia del hook de
/// despertar (que solo firea en la transición vacía → pendiente), este corre
/// en CADA `push`, incluidos los que la cola deduplica después. Se invoca sin
/// ningún lock tomado y desde un hilo arbitrario, por lo que debe ser liviano
/// y no reentrar en el núcleo reactivo (mismo contrato que [`WakeFn`]).
pub(crate) type InspectorHook = Arc<dyn Fn(SubToken) + Send + Sync>;

/// Resultado del avance de un cursor de entrega (R03 §A.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Se invocó un callback (una invocación admitida).
    Invoked,
    /// La entrada se omitió sin invocar (cancelada o reentrante).
    Skipped,
    /// La instantánea del cursor quedó agotada.
    Done,
}

/// Cursor de entrega sobre una instantánea FIJA de suscriptores (R03 §A.4).
///
/// El drenaje crea un cursor por notificación y lo avanza paso a paso (`step`)
/// respetando el presupuesto entre invocaciones. Si el presupuesto se agota a
/// mitad de la instantánea, el cursor queda como continuación del hub y el
/// siguiente drenaje lo retoma antes que la cola.
///
/// `Send` porque el cursor vive dentro del `Mutex<DrainState>` del hub, que es
/// compartido entre hilos: el drenaje lo ejecuta en el hilo que llama a
/// `drain`.
pub(crate) trait DeliveryCursor: Send {
    /// Avanza UNA entrada de la instantánea.
    fn step(&mut self) -> Step;

    /// `true` si la instantánea ya se agotó.
    fn is_done(&self) -> bool;
}

/// Receptor de una entrega: recibe el snapshot erasure y su versión, y devuelve
/// un [`DeliveryCursor`] sobre la instantánea de suscriptores de la señal.
///
/// Se ejecuta exclusivamente en el hilo UI, dentro de
/// [`StateRuntime::drain_outcome`].
///
/// Es un `Arc` (y no un `Box`) para que el drenaje pueda CLONAR el receptor
/// bajo el lock del mapa y ejecutarlo DESPUÉS de soltarlo: así, crear o
/// dropear una `Signal` desde dentro de un cursor de entrega (que inserta o
/// remueve entradas de ese mismo mapa) no se bloquea.
pub(crate) type DeliveryFn =
    Arc<dyn Fn(Arc<dyn Any + Send + Sync>, u64) -> Box<dyn DeliveryCursor> + Send + Sync>;

/// Resultado interno de un drenaje (R03 §A.4). `DrainOutcome::Delivered` es lo
/// único que `StateRuntime::drain` reporta como `true`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DrainOutcome {
    /// Cola y cursor vacíos: no había nada que hacer.
    Empty,
    /// Se procesaron notificaciones pero ninguna llegó a un receptor vivo
    /// (tokens sin receptor o cortes por `HOP_LIMIT`).
    Discarded,
    /// Al menos una notificación llegó a un receptor vivo (aunque no tuviera
    /// suscriptores activos: significado histórico de `drain() == true`).
    /// `more_pending`: quedó cursor o cola.
    Delivered {
        /// Invocaciones admitidas ejecutadas en este drenaje.
        invocations: usize,
        /// Quedó trabajo pendiente (cursor de continuación o cola).
        more_pending: bool,
    },
    /// No se ejecutó nada: ni cola ni cursor ni árbol se tocaron.
    Rejected(DrainRejection),
}

/// Motivo por el que un drenaje se rechaza sin ejecutar nada (R03 §A.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DrainRejection {
    /// Hub ligado a una `App` y llamada desde otro hilo.
    ///
    /// En debug se paniquea (rama activa) antes de construir la variante; en
    /// release el rechazo la produce. A-U3b (ligadura real a la `App`, §A.7)
    /// ya liga el hub, pero la variante solo se construye en release, así que
    /// se permite el dead code en debug.
    #[allow(dead_code)]
    OffThread,
    /// Drenaje o reductor en curso en este mismo hilo.
    Reentrant,
    /// Headless: otro hilo está drenando este hub.
    Busy,
}

/// Etapas del drenaje donde los tests internos pueden pausar la admisión
/// (R03-A). Solo existe en builds de test: el hook es infraestructura de
/// prueba y no forma parte del comportamiento de producción.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DrainStage {
    /// Antes de intentar `try_lock(L_drain)`.
    BeforeLock,
    /// Con `L_drain` tomado y antes de comprobar la afinidad (`owner`).
    AfterLockBeforeAffinity,
    /// Con `L_drain` ya liberado y antes de atender un descarte diferido.
    AfterDrainBeforeDiscard,
}

/// Presupuesto cooperativo de un drenaje (R03 §A.4, D-R03-4).///
/// Se comprueba DESPUÉS de cada invocación admitida; un callback en curso no
/// se interrumpe. Se garantiza al menos una invocación por drenaje (progreso).
/// `None` desactiva el límite correspondiente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrainBudget {
    /// Máximo de invocaciones admitidas por drenaje.
    pub max_invocations: Option<usize>,
    /// Duración máxima desde el inicio del drenaje (se comprueba tras cada
    /// invocación).
    pub max_duration: Option<Duration>,
}

impl Default for DrainBudget {
    fn default() -> Self {
        Self {
            max_invocations: Some(1024),
            max_duration: Some(Duration::from_millis(4)),
        }
    }
}

thread_local! {
    /// `true` mientras ESTE hilo ejecuta un drenaje. Detecta la reentrada
    /// (`drain` desde un callback) sin tocar `L_drain`.
    static IN_DRAIN: Cell<bool> = const { Cell::new(false) };
}

/// Guard de `IN_DRAIN` que restaura el valor previo también en unwind.
struct InDrainGuard {
    previous: bool,
}

impl InDrainGuard {
    fn enter() -> Self {
        let previous = IN_DRAIN.with(Cell::get);
        IN_DRAIN.with(|flag| flag.set(true));
        Self { previous }
    }
}

impl Drop for InDrainGuard {
    fn drop(&mut self) {
        let previous = self.previous;
        let _ = IN_DRAIN.try_with(|flag| flag.set(previous));
    }
}

/// Cursor de continuación pendiente del hub (R03 §A.4): señal, versión y hop
/// de la notificación que empezó a entregarse, más la instantánea fija.
struct PendingCursor {
    token: SubToken,
    /// Versión de la notificación original (diagnóstico).
    #[allow(dead_code)]
    version: u64,
    hop: u32,
    /// Época de la ligadura vigente cuando se creó el cursor (`0` si el hub
    /// estaba headless). Una liberación solo descarta cursores de SU época
    /// (R03-A, limpieza del cursor por época).
    epoch: u64,
    /// Escritura de la que deriva lo que falta entregar.
    origin: Origin,
    cursor: Box<dyn DeliveryCursor>,
}

/// Estado bajo `L_drain`: solo la continuación pendiente.
#[derive(Default)]
struct DrainState {
    pending: Option<PendingCursor>,
}

/// Resultado de avanzar un cursor: terminó o quedó como continuación.
enum CursorRun {
    Finished,
    Pending(PendingCursor),
}

/// Notificaciones que saca de la cola cada [`ReactiveHub::drain_until`].
const UNTIL_BATCH: usize = 256;

/// `true` si el presupuesto se agotó tras `invocations` invocaciones.
fn budget_exhausted(budget: &DrainBudget, invocations: usize, started: Instant) -> bool {
    if budget.max_invocations.is_some_and(|max| invocations >= max) {
        return true;
    }
    budget
        .max_duration
        .is_some_and(|max| started.elapsed() >= max)
}

/// Hub compartido: cola de pendientes + hook de despertar + mapa de entregas.
///
/// Lo comparten todos los `Signal` creados sobre el mismo hub y el
/// [`StateRuntime`] que los drena. Los `Signal` registran su entrega aquí
/// mismo al crearse (mapa `delivery`, una entrada por señal) y encolan con
/// [`ReactiveHub::push`]. Construir uno a mano (los campos son `pub(crate)`)
/// permite aislar por completo un sub-sistema en tests o en embedding.
///
/// Los bindings Signal→widget son propiedad del ÁRBOL (contrato 2D §5), no de
/// este hub: cada `WidgetTree` guarda su registro y su `TreeBindingQueue`, y
/// `drain_ui` aplica los jobs desde esa cola (ver la política de locks del
/// módulo). El campo `outbox` es un resto de la Fase 2 conservado SOLO para
/// los hubs aislados de tests (`#[cfg(test)]`); no recibe jobs de bindings.
/// (test) Gancho de pausa del drenaje en etapas fijas.
#[cfg(test)]
pub(crate) type TestPauseHook = Box<dyn Fn(DrainStage) + Send + Sync>;

pub(crate) struct ReactiveHub {
    /// Notificaciones pendientes de entregar (dedup por token, FIFO).
    pub(crate) queue: Mutex<NotificationQueue>,
    /// Hook de despertar del event loop; `None` hasta que el runner lo instala.
    /// El segundo elemento es la época de la ligadura que lo instaló (`0` para
    /// un hook instalado fuera de una ligadura, p. ej. tests/embedding).
    pub(crate) wake: Mutex<Option<(WakeFn, u64)>>,
    /// Token → receptor de entrega. Los `Signal` lo rellenan al crearse; solo
    /// se consulta en el hilo UI durante [`StateRuntime::drain`].
    pub(crate) delivery: Mutex<HashMap<SubToken, DeliveryFn>>,
    /// (test) Antiguo outbox genérico de bindings. Desde el contrato 2D §5.3
    /// los jobs viven en la cola del ÁRBOL y este outbox ya no se usa; se
    /// conserva solo para los hubs aislados de tests (compatibilidad de
    /// construcción).
    #[cfg(test)]
    pub(crate) outbox: Mutex<NotificationQueue>,
    /// Hook OPCIONAL de inspector de cambios (F7 / DevTools).
    ///
    /// DevTools (módulo paralelo, misma crate) instala aquí su hook con
    /// `hub.inspector.lock()...replace(...)`: se invoca con el token de la
    /// señal en CADA [`ReactiveHub::push`] — es el registro del historial de
    /// cambios, independiente de la dedup de la cola y del despertar. Jamás se
    /// invoca con locks tomados (patrón del hook de despertar).
    pub(crate) inspector: Mutex<Option<InspectorHook>>,
    /// `L_drain` (R03 §A.4): exclusión de drenajes y cursor de continuación.
    /// Se adquiere SOLO con `try_lock` (nunca bloquea) y se sostiene durante
    /// todo el drenaje, incluidos los callbacks. La ligadura
    /// ([`StateRuntime::bind_current_thread`]) también lo intenta con
    /// `try_lock`: si está ocupado, la ligadura se rechaza en vez de esperar.
    drain: Mutex<DrainState>,
    /// Espejo atómico de `drain.pending.is_some()` consultable sin tomar
    /// `L_drain` (`has_pending`).
    has_cursor: AtomicBool,
    /// Presupuesto del próximo drenaje (R03 §A.4).
    budget: Mutex<DrainBudget>,
    /// Ligadura del hub a la `App`: `(hilo del event loop, época)`. `None`
    /// mientras el hub está headless; la ligadura real la crea
    /// [`StateRuntime::bind_current_thread`] (R03 §A.7).
    owner: Mutex<Option<(ThreadId, u64)>>,
    /// Época a descartar cuando `release` encontró `L_drain` ocupado: el
    /// drenaje en curso la atiende al terminar y descarta el cursor SOLO si su
    /// época coincide (R03-A). `0` = sin petición pendiente (las épocas de
    /// ligadura empiezan en 1).
    discard_epoch: AtomicU64,
    /// Barreras de escrituras: quién espera y qué evalúan otros hilos.
    pub(super) barriers: Barriers,
    /// Hook de prueba (solo tests) para pausar el drenaje en puntos fijos y
    /// controlar intercalaciones de admisión/ligadura/limpieza. Se invoca sin
    /// otros locks del hub tomados salvo el documentado por la etapa.
    #[cfg(test)]
    pub(crate) test_pause: Mutex<Option<TestPauseHook>>,
}

impl ReactiveHub {
    /// Hub nuevo con todos los campos por defecto (cola, hooks y mapa de
    /// entregas vacíos; presupuesto por defecto; sin continuación ni
    /// ligadura). Evita repetir el literal en tests y en `default_hub`.
    pub(crate) fn new() -> Self {
        Self {
            queue: Mutex::new(NotificationQueue::new()),
            wake: Mutex::new(None),
            delivery: Mutex::new(HashMap::new()),
            #[cfg(test)]
            outbox: Mutex::new(NotificationQueue::new()),
            inspector: Mutex::new(None),
            drain: Mutex::new(DrainState::default()),
            has_cursor: AtomicBool::new(false),
            budget: Mutex::new(DrainBudget::default()),
            owner: Mutex::new(None),
            discard_epoch: AtomicU64::new(0),
            barriers: Barriers::default(),
            #[cfg(test)]
            test_pause: Mutex::new(None),
        }
    }
    /// (crate) Encola un snapshot; si la cola estaba vacía, despierta el event
    /// loop (clona el hook fuera del lock y lo invoca SIN ningún lock tomado).
    ///
    /// Además, si hay inspector instalado, lo invoca con el token en CADA push
    /// (incluso cuando la cola ya tenía pendientes y los deduplicará después):
    /// el inspector registra el CAMBIO, no la entrega.
    ///
    /// Thread-safe: puede llamarse desde cualquier hilo. El hook de despertar
    /// solo se dispara en la primera transición vacía → pendiente; los cambios
    /// subsecuentes del mismo ciclo quedan cubiertos por el despertar ya
    /// enviado y la cola los deduplica por token. Retorna `true` en esa
    /// transición.
    ///
    /// El item nuevo nace con el hop VIGENTE del hilo (`current_hop`): 0 para
    /// los sets externos normales, y el hop + 1 del item entregante cuando el
    /// push ocurre dentro de un callback de entrega (re-encolada de un
    /// `Computed`). El drenador corta la cadena en [`HOP_LIMIT`]
    /// (anti-livelock; ver "Límite de saltos" en las docs del módulo).
    ///
    /// (test) Helper histórico de los tests: encola sin versión. El camino de
    /// producción (`Signal::set`/`update`) usa [`ReactiveHub::enqueue`] con
    /// versión y llama a [`ReactiveHub::after_enqueue`] después de soltar
    /// `L_write`; este atajo solo existe para los tests de este módulo.
    #[cfg(test)]
    pub(crate) fn push(&self, token: SubToken, snapshot: Arc<dyn Any + Send + Sync>) -> bool {
        let (was_empty, displaced) = self.enqueue(token, snapshot, 0);
        // `push` es un atajo sin lock externo: el desplazado ya salió de
        // `L_queue` (enqueue soltó el guard antes de retornar).
        drop(displaced);
        self.after_enqueue(token, was_empty);
        was_empty
    }

    /// (crate) Encola un snapshot VERSIONADO bajo `L_queue` y retorna
    /// `(was_empty, displaced)`: si la cola estaba vacía y el snapshot que la
    /// cola dejó de retener (R03 §A.1). NO invoca hooks: el llamador que
    /// necesite el inspector/despertar debe soltar sus locks estructurales (en
    /// particular `L_write`, R03 §A.1), soltar el snapshot desplazado FUERA de
    /// `L_queue` y llamar después a [`ReactiveHub::after_enqueue`].
    ///
    /// `version` viaja en la notificación para la coalescencia por versión
    /// (R03 §A.3); los llamadores históricos usan 0.
    pub(crate) fn enqueue(
        &self,
        token: SubToken,
        snapshot: Arc<dyn Any + Send + Sync>,
        version: u64,
    ) -> (bool, Option<Arc<dyn Any + Send + Sync>>) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.push_versioned(token, snapshot, version)
    }

    /// (crate) `true` si hay una notificación de `token` que ningún drenaje extrajo
    /// todavía.
    pub(crate) fn is_queued(&self, token: SubToken) -> bool {
        let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.contains(token)
    }

    /// (crate) Invoca los hooks de encolado FUERA de todo lock estructural:
    /// el inspector en CADA push efectivo y el despertar solo en la transición
    /// vacía → pendiente. Clona cada hook dentro de su lock y lo invoca
    /// después de soltar el guard (`spec §3.1` / R03 §A.1 regla 4).
    pub(crate) fn after_enqueue(&self, token: SubToken, was_empty: bool) {
        // Inspector: clona el hook bajo lock (clon barato de `Arc`) y lo
        // invoca DESPUÉS de soltar el guard, igual que el wake — jamás se
        // invoca código de usuario con locks tomados (spec §3.1).
        let inspector = self
            .inspector
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(inspector) = inspector {
            inspector(token);
        }
        if was_empty {
            // Clona el hook DENTRO del lock y suelta el guard antes de
            // invocarlo: el guard temporal muere al terminar esta sentencia,
            // así que la llamada corre sin ningún lock tomado (spec §3.1).
            let wake = self
                .wake
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|(wake, _epoch)| Arc::clone(wake));
            if let Some(wake) = wake {
                wake();
            }
        }
    }

    /// Época de la ligadura vigente (`0` si el hub está headless). Se lee bajo
    /// `L_drain` al crear cursores/notificaciones administradas.
    fn current_epoch(&self) -> u64 {
        self.owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or(0, |(_, epoch)| *epoch)
    }

    /// Invoca el hook de prueba en la etapa indicada (solo builds de test).
    ///
    /// El hook se RETIRA del slot mientras corre para que otro hilo que drene
    /// el mismo hub (p. ej. el que crea un cursor de una ligadura posterior en
    /// los tests de intercalación) no quede bloqueado esperando el mutex de un
    /// hook que está detenido a propósito.
    #[cfg(test)]
    fn run_test_pause(&self, stage: DrainStage) {
        let hook = self
            .test_pause
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(hook) = hook.as_ref() {
            hook(stage);
        }
        let mut slot = self.test_pause.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = hook;
        }
    }

    /// Avanza un cursor hasta terminarlo o hasta agotar el presupuesto
    /// (R03 §A.4). Instala `hop + 1` durante las invocaciones, de modo que
    /// toda escritura hecha dentro de un callback herede el salto correcto.
    fn advance_cursor(
        mut pc: PendingCursor,
        budget: &DrainBudget,
        started: Instant,
        invocations: &mut usize,
    ) -> CursorRun {
        let _hop_guard = HopGuard::install(pc.hop.saturating_add(1));
        let _origin_guard = OriginGuard::derived(pc.origin);
        loop {
            if pc.cursor.is_done() {
                return CursorRun::Finished;
            }
            // Solo se corta tras al menos una invocación: progreso garantizado.
            if *invocations > 0 && budget_exhausted(budget, *invocations, started) {
                return CursorRun::Pending(pc);
            }
            match pc.cursor.step() {
                Step::Invoked => *invocations += 1,
                Step::Skipped => {}
                Step::Done => return CursorRun::Finished,
            }
        }
    }

    /// Empieza la entrega de UNA notificación del lote: aplica el corte por
    /// `HOP_LIMIT`, resuelve el receptor y crea/avanza su cursor.
    fn advance_notification(
        &self,
        notif: Notif,
        budget: &DrainBudget,
        started: Instant,
        invocations: &mut usize,
        warned_over_limit: &mut bool,
        reached: &mut usize,
    ) -> CursorRun {
        if notif.hop() > HOP_LIMIT {
            self.barriers.dropped(notif.token(), notif.origin());
            if !*warned_over_limit {
                *warned_over_limit = true;
                let _ = writeln!(
                    std::io::stderr(),
                    "[reactive] notificación descartada por superar HOP_LIMIT \
                     (hop = {} > {HOP_LIMIT}, token = {:?}): posible ciclo \
                     indirecto de Computed/Effect",
                    notif.hop(),
                    notif.token(),
                );
            }
            return CursorRun::Finished;
        }
        let deliver = {
            let deliveries = self.delivery.lock().unwrap_or_else(|e| e.into_inner());
            deliveries.get(&notif.token()).cloned()
        };
        let Some(deliver) = deliver else {
            return CursorRun::Finished;
        };
        // Llegó a un receptor vivo: cuenta como entrega aunque la señal no
        // tenga suscriptores (significado histórico de `drain() == true`).
        *reached += 1;
        self.barriers.delivered(notif.token());
        let cursor = deliver(Arc::clone(notif.snapshot()), notif.version());
        let pc = PendingCursor {
            token: notif.token(),
            version: notif.version(),
            hop: notif.hop(),
            epoch: self.current_epoch(),
            origin: self.barriers.admit(notif.origin()),
            cursor,
        };
        Self::advance_cursor(pc, budget, started, invocations)
    }

    /// Drenaje completo con resultado interno (R03 §A.4).
    ///
    /// Rechaza la reentrada (drenaje/reductor en este hilo), el drenaje desde
    /// otro hilo cuando el hub está ligado a una `App` y el drenaje
    /// concurrente headless. Bajo `L_drain`: primero el cursor pendiente y
    /// después el lote extraído de la cola AL EMPEZAR; el presupuesto se
    /// comprueba tras cada invocación y lo no iniciado vuelve al frente.
    ///
    /// Al terminar con trabajo pendiente (cursor o cola) re-arma el wake del
    /// hub SOLO si está headless: con el hub ligado a una `App` la
    /// continuación corre por frames (un tramo por `render_frame`, §A.4), y
    /// un wake por trabajo pendiente convertiría el `StateDrain` en un bucle
    /// que no cede el event loop entre tramos (sin input ni pintado). Los
    /// wakes por transición vacía → pendiente de nuevas escrituras no cambian
    /// ([`ReactiveHub::after_enqueue`]).
    pub(crate) fn drain_outcome(&self) -> DrainOutcome {
        let budget = *self.budget.lock().unwrap_or_else(|e| e.into_inner());
        self.drain_batch(None, budget)
    }

    /// (crate) Drenaje de lo que deriva de escrituras hechas hasta la ola `wave`, con
    /// un presupuesto propio y de a [`UNTIL_BATCH`] notificaciones: quien llama repite
    /// mientras quede presupuesto. El resto de la cola no se toca. Un cursor pendiente
    /// se retoma siempre: el hub admite uno solo.
    pub(crate) fn drain_until(&self, wave: u64, budget: DrainBudget) -> DrainOutcome {
        self.drain_batch(Some(wave), budget)
    }

    /// (crate) `true` si queda por entregar algo que deriva de escrituras hechas
    /// hasta la ola `wave`, o si otro hilo está drenando y no se puede saber.
    pub(crate) fn has_until(&self, wave: u64) -> bool {
        let in_cursor = match self.drain.try_lock() {
            Ok(state) => (state.pending.as_ref()).is_some_and(|pc| pc.origin.wave <= wave),
            Err(TryLockError::Poisoned(poison)) => {
                (poison.into_inner().pending.as_ref()).is_some_and(|pc| pc.origin.wave <= wave)
            }
            Err(TryLockError::WouldBlock) => true,
        };
        let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        in_cursor || queue.has_until(wave)
    }

    fn drain_batch(&self, until: Option<u64>, budget: DrainBudget) -> DrainOutcome {
        // (a) Reentrante: drenaje anidado o llamado desde un reductor.
        if IN_DRAIN.with(Cell::get) || inside_reducer() {
            #[cfg(debug_assertions)]
            let _ = writeln!(
                std::io::stderr(),
                "engine::state: drain reentrante rechazado (drenaje o reductor \
                 en curso en este hilo); ver contrato R03 §A.4"
            );
            return DrainOutcome::Rejected(DrainRejection::Reentrant);
        }

        // (b) Exclusión cooperativa: nunca bloquea. El `try_lock` va ANTES de
        // comprobar la afinidad (R03-A): un drenaje headless puede pasar el
        // `try_lock` y quedar admitido, pero la comprobación de `owner` bajo
        // `L_drain` impide que sea admitido después de que otra `App` se ligue.
        #[cfg(test)]
        self.run_test_pause(DrainStage::BeforeLock);
        let mut drain_guard = match self.drain.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => {
                return DrainOutcome::Rejected(DrainRejection::Busy);
            }
            Err(TryLockError::Poisoned(poison)) => poison.into_inner(),
        };
        #[cfg(test)]
        self.run_test_pause(DrainStage::AfterLockBeforeAffinity);

        // (c) Afinidad: hub ligado a una App y llamado desde otro hilo. La
        // lectura de `owner` ocurre BAJO `L_drain` y `bind_current_thread`
        // toma `L_drain` antes de fijar el dueño, así que no hay carrera entre
        // ambos: o este drenaje se admite antes de la ligadura (headless) o ve
        // al dueño ya instalado y se rechaza.
        let affinity_ok = {
            let owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
            owner
                .as_ref()
                .is_none_or(|(thread, _epoch)| *thread == std::thread::current().id())
        };
        if !affinity_ok {
            // En debug se paniquea, pero `L_drain` se suelta ANTES para no
            // dejarlo tomado durante el unwind.
            drop(drain_guard);
            #[cfg(debug_assertions)]
            panic!(
                "engine::state: drain llamado desde un hilo distinto al de la App \
                 (contrato R03 §A.7)"
            );
            #[cfg(not(debug_assertions))]
            return DrainOutcome::Rejected(DrainRejection::OffThread);
        }

        let _in_drain = InDrainGuard::enter();
        let started = Instant::now();

        // Lote fijado AL EMPEZAR (antes de retomar el cursor): lo encolado
        // durante este drenaje NO forma parte de él (propagación diferida).
        let batch = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            match until {
                Some(wave) => queue.take_batch_until(wave, UNTIL_BATCH),
                None => queue.take_batch(),
            }
        };
        let mut had_work = !batch.is_empty();
        let mut invocations = 0usize;
        let mut reached = 0usize;
        let mut warned_over_limit = false;
        let mut pending = drain_guard.pending.take();

        // 1. El cursor pendiente se retoma ANTES que cualquier notificación.
        if let Some(pc) = pending.take() {
            had_work = true;
            // Si la señal murió (receptor retirado), el cursor se descarta.
            let alive = self
                .delivery
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&pc.token);
            if alive {
                reached += 1;
                match Self::advance_cursor(pc, &budget, started, &mut invocations) {
                    CursorRun::Finished => {}
                    CursorRun::Pending(next) => pending = Some(next),
                }
            }
        }

        // 2. Lote extraído, FIFO por primera aparición.
        let mut remaining = batch.into_iter();
        let mut leftover: Vec<Notif> = Vec::new();
        while let Some(notif) = remaining.next() {
            // Presupuesto ya agotado por invocaciones previas: el ítem actual
            // (no iniciado) y el resto vuelven al frente de la cola.
            if invocations > 0 && budget_exhausted(&budget, invocations, started) {
                leftover.push(notif);
                leftover.extend(remaining);
                break;
            }
            match self.advance_notification(
                notif,
                &budget,
                started,
                &mut invocations,
                &mut warned_over_limit,
                &mut reached,
            ) {
                CursorRun::Finished => {}
                CursorRun::Pending(next) => {
                    pending = Some(next);
                    leftover.extend(remaining);
                    break;
                }
            }
        }

        if !leftover.is_empty() {
            let discarded = {
                let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                queue.requeue_front(leftover)
            };
            // Fuera de `L_queue` (R03 §A.1: destrucción fuera de locks
            // estructurales).
            drop(discarded);
        }

        drain_guard.pending = pending;
        self.has_cursor
            .store(drain_guard.pending.is_some(), Ordering::SeqCst);
        let more_pending = drain_guard.pending.is_some()
            || !self
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty();
        drop(drain_guard);

        // Re-arma el wake si quedó trabajo, fuera de todo lock — SALVO con el
        // hub ligado a una `App`: la App continúa el drenaje por frames
        // (R03 §A.4). Un wake aquí enviaría otro `StateDrain` inmediato y el
        // loop no atendería input ni pintado hasta vaciar toda la cola.
        let bound_to_app = self
            .owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        if more_pending && !bound_to_app {
            let wake = self
                .wake
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|(wake, _epoch)| Arc::clone(wake));
            if let Some(wake) = wake {
                wake();
            }
        }

        // Una ligadura liberada durante este drenaje pidió descartar el cursor
        // de SU época: se atiende ahora que `L_drain` está libre, comparando
        // la época para no tocar un cursor de una ligadura posterior (R03-A).
        #[cfg(test)]
        self.run_test_pause(DrainStage::AfterDrainBeforeDiscard);
        let discard_epoch = self.discard_epoch.swap(0, Ordering::SeqCst);
        if discard_epoch != 0 {
            self.discard_pending_cursor(discard_epoch);
        }

        if invocations > 0 || reached > 0 {
            DrainOutcome::Delivered {
                invocations,
                more_pending,
            }
        } else if had_work {
            DrainOutcome::Discarded
        } else {
            DrainOutcome::Empty
        }
    }

    /// Descarta el cursor de continuación pendiente SOLO si su época es
    /// `epoch` (R03-A: limpieza por época).
    ///
    /// `L_drain` se toma con `try_lock`: nunca bloquea. Si está ocupado por un
    /// drenaje en curso, se registra la época en
    /// [`ReactiveHub::discard_epoch`] y ese drenaje la atiende al terminar,
    /// volviendo a comparar la época del cursor para no borrar un cursor de
    /// una ligadura posterior. Las entradas del cursor se sueltan FUERA de
    /// `L_drain`.
    fn discard_pending_cursor(&self, epoch: u64) {
        let mut guard = match self.drain.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => {
                // Solo una ligadura viva puede llegar aquí (`release` comprueba
                // la propiedad), así que no hay dos épocas compitiendo.
                self.discard_epoch.store(epoch, Ordering::SeqCst);
                return;
            }
            Err(TryLockError::Poisoned(poison)) => poison.into_inner(),
        };
        let pending = if guard
            .pending
            .as_ref()
            .is_some_and(|cursor| cursor.epoch == epoch)
        {
            guard.pending.take()
        } else {
            None
        };
        self.has_cursor
            .store(guard.pending.is_some(), Ordering::SeqCst);
        drop(guard);
        drop(pending);
    }
}

/// Hub por defecto de proceso ([`OnceLock`]): los `Signal::new()` y
/// `StateRuntime::new()` sin hub explícito lo comparten.
pub(crate) fn default_hub() -> Arc<ReactiveHub> {
    static DEFAULT: OnceLock<Arc<ReactiveHub>> = OnceLock::new();
    DEFAULT.get_or_init(|| Arc::new(ReactiveHub::new())).clone()
}

/// Época global monótona de las ligaduras del hub (R03 §A.7).
///
/// Cada [`HubBinding`] recibe una época única al ligarse; el hub guarda la
/// época de su dueño y la del wake instalado, de modo que una liberación
/// tardía de una época anterior no afecta a la ligadura vigente.
fn next_epoch() -> u64 {
    static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);
    NEXT_EPOCH.fetch_add(1, Ordering::SeqCst)
}

/// Motivo del rechazo de [`StateRuntime::bind_current_thread`] (R03-A).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HubInUseReason {
    /// El hub ya está ligado a otra `App` viva (mismo u otro hilo).
    OwnedByApp,
    /// Hay un drenaje activo: `L_drain` está tomado en algún hilo.
    DrainActive,
}

/// Error de [`StateRuntime::bind_current_thread`]: el hub ya está ligado a
/// otra `App` viva o tiene un drenaje activo (D-R03-15, R03-A).
///
/// La ligadura NO espera al drenaje: si `L_drain` está ocupado se rechaza de
/// inmediato con [`HubInUseReason::DrainActive`] sin tocar `owner`, el wake ni
/// el cursor. Un nuevo intento después de que el drenaje termine se acepta (si
/// no hay otra ligadura viva). `app.rs` mapea cualquier motivo a
/// [`EngineError::StateHubInUse`](crate::error::EngineError::StateHubInUse).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HubInUse {
    /// Motivo del rechazo (diagnóstico y tests).
    #[allow(dead_code)]
    pub(crate) reason: HubInUseReason,
}

impl HubInUse {
    /// Rechazo porque el hub ya pertenece a una `App` viva.
    fn owned_by_app() -> Self {
        Self {
            reason: HubInUseReason::OwnedByApp,
        }
    }

    /// Rechazo porque otro hilo está drenando el hub (`L_drain` ocupado).
    fn drain_active() -> Self {
        Self {
            reason: HubInUseReason::DrainActive,
        }
    }
}

/// Guarda de ligadura del hub a una `App` (R03 §A.7).
///
/// La crea [`StateRuntime::bind_current_thread`] en el hilo del event loop y
/// vive en la `App` (`app.rs`). `release` (idempotente, también por [`Drop`])
/// desliga SOLO si la época vigente del hub es la suya.
pub(crate) struct HubBinding {
    hub: Arc<ReactiveHub>,
    epoch: u64,
    released: bool,
}

impl HubBinding {
    /// Instala el hook de despertar marcándolo con la época de la ligadura.
    ///
    /// Un wake instalado fuera de una ligadura ([`StateRuntime::set_wake`])
    /// lleva época `0`; la liberación de la ligadura no lo quita.
    pub(crate) fn install_wake(&self, wake: WakeFn) {
        if self.released {
            return;
        }
        *self.hub.wake.lock().unwrap_or_else(|e| e.into_inner()) = Some((wake, self.epoch));
    }

    /// Desliga el hub si la época vigente es la de esta guarda.
    ///
    /// Idempotente: la segunda llamada (o el [`Drop`]) es un no-op. Quita el
    /// wake solo si lo instaló esta misma época, descarta el cursor pendiente
    /// (sus entradas se sueltan fuera de `L_drain`) y NO toca la cola: el hub
    /// queda headless conforme al contrato §A.7.
    pub(crate) fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;

        // Solo el dueño vigente puede desligar: una guarda tardía de una
        // época vieja no toca ni el dueño ni el wake ni el cursor actuales.
        let owns_hub = {
            let mut owner = self.hub.owner.lock().unwrap_or_else(|e| e.into_inner());
            if owner
                .as_ref()
                .is_some_and(|(_, epoch)| *epoch == self.epoch)
            {
                *owner = None;
                true
            } else {
                false
            }
        };
        if !owns_hub {
            return;
        }

        {
            let mut wake = self.hub.wake.lock().unwrap_or_else(|e| e.into_inner());
            if wake.as_ref().is_some_and(|(_, epoch)| *epoch == self.epoch) {
                *wake = None;
            }
        }

        // Solo el cursor de SU época: si `L_drain` está ocupado, la época queda
        // registrada y el drenaje en curso la atiende al terminar, comparando
        // la época del cursor para no borrar el de una ligadura posterior
        // (R03-A).
        self.hub.discard_pending_cursor(self.epoch);
    }
}

impl Drop for HubBinding {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
impl HubBinding {
    /// Guarda sintética para las pruebas de época (R03 §A.7): NO liga nada;
    /// solo permite simular una guarda tardía de una ligadura anterior y
    /// comprobar que su `release`/`Drop` no toca la ligadura vigente.
    pub(crate) fn late_for_test(hub: Arc<ReactiveHub>, epoch: u64) -> Self {
        Self {
            hub,
            epoch,
            released: false,
        }
    }
}

/// Runtime reactivo: propiedad de la app (el "EngineRuntime" coordina árbol +
/// este runtime).
///
/// Es el único punto donde el núcleo reactivo toca el hilo UI: instala el
/// hook de despertar ([`StateRuntime::set_wake`], `&self`) y drena en el hilo
/// UI ([`StateRuntime::drain`], `&self`; la exclusión del drenaje la da el
/// hilo UI, que es el único que lo llama). El registro de entregas y el
/// encolado no pasan por aquí: los `Signal` los hacen directo sobre el
/// [`ReactiveHub`] compartido. Los bindings no obtienen el hub del runtime:
/// su callback encola en la `TreeBindingQueue` del árbol dueño.
pub struct StateRuntime {
    /// Hub compartido con los Signals que este runtime drena: de él salen la
    /// cola, el hook de despertar y el mapa de entregas que este consulta.
    hub: Arc<ReactiveHub>,
}

impl StateRuntime {
    /// Runtime sobre el hub por defecto del proceso.
    pub fn new() -> Self {
        Self::with_hub(default_hub())
    }

    /// (crate) Runtime sobre un hub explícito (aislamiento en tests /
    /// embedding).
    ///
    /// Solo verá las notificaciones encoladas sobre `hub`; cualquier otro
    /// runtime (incluido el que drena el hub por defecto) las ignora.
    /// `pub(crate)` porque `ReactiveHub` es `pub(crate)` y no puede aparecer
    /// en la firma de un método público.
    pub(crate) fn with_hub(hub: Arc<ReactiveHub>) -> Self {
        Self { hub }
    }

    /// (crate) Hub que drena este runtime.
    pub(crate) fn hub(&self) -> &Arc<ReactiveHub> {
        &self.hub
    }

    /// Liga el hub al hilo actual (el del event loop) con una época nueva
    /// (R03 §A.7).
    ///
    /// Falla con [`HubInUse`] si ya hay una ligadura viva (mismo u otro hilo)
    /// o si hay un drenaje activo: una `App` por proceso (D-R03-15). La guarda
    /// devuelta desliga al soltarse; volver a ligar tras desligar está
    /// permitido.
    ///
    /// # Admisión NO bloqueante (R03-A, §A.4 afinidad)
    ///
    /// No espera: toma `L_drain` con `try_lock` (orden `L_drain` → `owner`).
    /// Si otro hilo está drenando el hub (headless o ligado), retorna
    /// `Err(HubInUse)` con motivo [`HubInUseReason::DrainActive`] SIN tocar
    /// `owner`, el wake ni el cursor: un drenaje detenido dentro de un callback
    /// no retiene la ligadura indefinidamente. Si `L_drain` está libre pero ya
    /// hay dueño, retorna `Err` con motivo [`HubInUseReason::OwnedByApp`]. Un
    /// nuevo intento después de que el drenaje termine se acepta (si no hay
    /// otra ligadura viva). `drain_outcome` lee `owner` bajo el mismo
    /// `L_drain`, así que la admisión del drenaje y la ligadura quedan
    /// serializadas.
    pub(crate) fn bind_current_thread(&self) -> Result<HubBinding, HubInUse> {
        let epoch = next_epoch();
        // `L_drain` con `try_lock`: nunca bloquea. Si hay un drenaje activo en
        // cualquier hilo, se rechaza sin tocar owner/wake/cursor.
        let _drain_guard = match self.hub.drain.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return Err(HubInUse::drain_active()),
            Err(TryLockError::Poisoned(poison)) => poison.into_inner(),
        };
        let mut owner = self.hub.owner.lock().unwrap_or_else(|e| e.into_inner());
        if owner.is_some() {
            return Err(HubInUse::owned_by_app());
        }
        *owner = Some((std::thread::current().id(), epoch));
        drop(owner);
        Ok(HubBinding {
            hub: Arc::clone(&self.hub),
            epoch,
            released: false,
        })
    }

    /// Instala el hook de despertar (llamado por el runner al crear el
    /// `EventLoopProxy`).
    ///
    /// Reemplaza cualquier hook previo. Se dispara en la transición
    /// vacía → pendiente de la cola compartida. No debe bloquearse: ver el
    /// contrato en [`WakeFn`].
    pub fn set_wake(&self, wake: WakeFn) {
        // Época 0: hook instalado fuera de una ligadura, la liberación de una
        // `HubBinding` no lo quita.
        *self.hub.wake.lock().unwrap_or_else(|e| e.into_inner()) = Some((wake, 0));
    }

    /// Quita el hook (tests).
    pub fn clear_wake(&self) {
        *self.hub.wake.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Drena la cola en el hilo UI y retorna `true` SOLO si el resultado fue
    /// `DrainOutcome::Delivered` (al menos una invocación admitida).
    ///
    /// Un lote compuesto íntegramente por notificaciones descartadas (token
    /// sin registro o ítems cortados por hop-límite) retorna `false`, pues no
    /// produce trabajo observable y no debe forzar un redraw. Si se agotó el
    /// presupuesto con un cursor pendiente, el drenaje sigue devolviendo
    /// `true` y el resto se retoma con [`StateRuntime::has_pending`] y un
    /// drenaje posterior (R03 §A.4).
    pub fn drain(&self) -> bool {
        matches!(self.hub.drain_outcome(), DrainOutcome::Delivered { .. })
    }

    /// (crate) Resultado completo del drenaje para `drain_ui`: distingue un
    /// rechazo (no se tocó nada) de un lote vacío/descartado/entregado.
    pub(crate) fn drain_outcome(&self) -> DrainOutcome {
        self.hub.drain_outcome()
    }

    /// `true` si el hub tiene trabajo pendiente: cursor de continuación o
    /// cola con notificaciones (R03 §A.4, aditivo).
    #[must_use]
    pub fn has_pending(&self) -> bool {
        if self.hub.has_cursor.load(Ordering::SeqCst) {
            return true;
        }
        !self
            .hub
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// Configura el presupuesto del próximo drenaje (R03 §A.4, aditivo).
    pub fn set_drain_budget(&self, budget: DrainBudget) {
        *self.hub.budget.lock().unwrap_or_else(|e| e.into_inner()) = budget;
    }

    /// Presupuesto de drenaje vigente (R03 §A.4, aditivo).
    #[must_use]
    pub fn drain_budget(&self) -> DrainBudget {
        *self.hub.budget.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Default for StateRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::state::Signal;
    use crate::state::notification::current_hop;

    /// Hub aislado propio: los tests corren en paralelo y el hub por defecto
    /// de proceso es compartido, así que cada test usa un hub fresco para no
    /// robarse notificaciones entre sí. El aislamiento contra el hub default
    /// se ejercita explícitamente en `custom_hub_is_isolated`.
    fn isolated_hub() -> Arc<ReactiveHub> {
        Arc::new(ReactiveHub::new())
    }

    /// Par (hub aislado, runtime sobre ese hub): la mayoría de los tests
    /// necesita el `Arc` del hub en la mano para insertar su receptor en el
    /// mapa del hub y encolar con [`ReactiveHub::push`], igual que hacen los
    /// `Signal`.
    fn isolated_pair() -> (Arc<ReactiveHub>, StateRuntime) {
        let hub = isolated_hub();
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        (hub, runtime)
    }

    /// Runtime sobre un hub aislado (ver [`isolated_hub`]).
    fn isolated_runtime() -> StateRuntime {
        StateRuntime::with_hub(isolated_hub())
    }

    /// Cursor de prueba: ejecuta su acción UNA vez en el primer `step` y queda
    /// agotado. Permite escribir receptores sintéticos con la firma nueva de
    /// [`DeliveryFn`] (snapshot → cursor) sin una señal real.
    struct ProbeCursor {
        action: Option<Box<dyn FnMut() -> Step + Send>>,
    }

    impl DeliveryCursor for ProbeCursor {
        fn step(&mut self) -> Step {
            match self.action.take() {
                Some(mut action) => action(),
                None => Step::Done,
            }
        }

        fn is_done(&self) -> bool {
            self.action.is_none()
        }
    }

    /// Receptor de prueba: downcast a `i32` y acumulación en un sink compartido.
    /// Retorna el sink para las aserciones.
    fn i32_sink() -> (Arc<Mutex<Vec<i32>>>, DeliveryFn) {
        let sink: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let keep = Arc::clone(&sink);
        let delivery: DeliveryFn = Arc::new(move |snapshot: Arc<dyn Any + Send + Sync>, _| {
            let keep = Arc::clone(&keep);
            Box::new(ProbeCursor {
                action: Some(Box::new(move || {
                    if let Some(&n) = snapshot.downcast_ref::<i32>() {
                        keep.lock().unwrap_or_else(|e| e.into_inner()).push(n);
                    }
                    Step::Invoked
                })),
            })
        });
        (sink, delivery)
    }

    /// Copia del contenido del sink (poison-tolerante) para aserciones.
    fn sink_values(sink: &Arc<Mutex<Vec<i32>>>) -> Vec<i32> {
        sink.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Inserta `delivery` para `token` DIRECTO en el mapa del hub (con
    /// recuperación de poison, como todo el módulo): es exactamente lo que
    /// los `Signal` hacen al crearse.
    fn register_on_hub(hub: &ReactiveHub, token: SubToken, delivery: DeliveryFn) {
        hub.delivery
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token, delivery);
    }

    #[test]
    fn enqueue_and_drain_delivers_to_registered() {
        let (hub, runtime) = isolated_pair();
        let token = SubToken::next();

        let (sink, delivery) = i32_sink();
        register_on_hub(&hub, token, delivery);

        hub.push(token, Arc::new(7_i32));
        assert!(runtime.drain(), "había lote que procesar");
        assert_eq!(sink_values(&sink), vec![7]);
    }

    #[test]
    fn dedup_via_runtime() {
        let (hub, runtime) = isolated_pair();
        let token = SubToken::next();

        let (sink, delivery) = i32_sink();
        register_on_hub(&hub, token, delivery);

        for n in 1..=10 {
            hub.push(token, Arc::new(n));
        }
        // UN solo drenaje: la cola deduplica y conserva el último snapshot.
        assert!(runtime.drain());
        assert_eq!(sink_values(&sink), vec![10]);
    }

    #[test]
    fn unregistered_token_is_ignored_silently() {
        let (hub, runtime) = isolated_pair();
        // Token SIN registro de entrega.
        let orphan = SubToken::next();
        // Token registrado, para verificar que su receptor no se ejecuta.
        let registered = SubToken::next();
        let (sink, delivery) = i32_sink();
        register_on_hub(&hub, registered, delivery);

        hub.push(orphan, Arc::new(1_i32));
        assert!(
            !runtime.drain(),
            "token huérfano encolado pero sin receptor: drain no debe reportar entrega"
        );
        assert!(
            sink_values(&sink).is_empty(),
            "el receptor del otro token no debió ejecutarse"
        );
    }

    #[test]
    fn unregister_stops_delivery() {
        let (hub, runtime) = isolated_pair();
        let token = SubToken::next();

        let (sink, delivery) = i32_sink();
        register_on_hub(&hub, token, delivery);

        // Baja DIRECTA en el mapa del hub (el Signal canceló la suscripción).
        let unregister = |token: SubToken| {
            hub.delivery
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&token)
                .is_some()
        };
        assert!(
            unregister(token),
            "la primera baja debe encontrar el registro"
        );
        assert!(!unregister(token), "la segunda ya no existe");

        hub.push(token, Arc::new(9_i32));
        assert!(
            !runtime.drain(),
            "receptor desregistrado: sin entrega, drain debe retornar false"
        );
        assert!(sink_values(&sink).is_empty());
    }

    /// Contrato de retorno: `drain` solo reporta `true` si al menos una
    /// notificación llegó a un receptor vivo. Un lote de notificaciones
    /// huérfanas (token sin registro) no produce trabajo observable, así que
    /// debe retornar `false` para no forzar un redraw inútil en `drain_ui`.
    #[test]
    fn drain_without_live_subscribers_returns_false() {
        let (hub, runtime) = isolated_pair();
        // Token SIN registro de entrega: la suscripción no existe (o ya se
        // canceló), la notificación se descarta sin entregar a nadie.
        let orphan = SubToken::next();
        hub.push(orphan, Arc::new(1_i32));
        assert!(
            !runtime.drain(),
            "sin receptores vivos no hay entrega: drain debe ser false"
        );

        // Con un receptor vivo registrado, la entrega efectiva se reporta.
        let token = SubToken::next();
        let (sink, delivery) = i32_sink();
        register_on_hub(&hub, token, delivery);
        hub.push(token, Arc::new(2_i32));
        assert!(runtime.drain(), "con receptor vivo hay entrega: true");
        assert_eq!(sink_values(&sink), vec![2]);
    }

    #[test]
    fn wake_called_only_on_first_pending() {
        let (hub, runtime) = isolated_pair();
        let token = SubToken::next();

        // Receptor VIVO registrado: el test mide el hook de wake (deduplicado
        // por transición vacío → pendiente), pero `drain` solo reporta `true`
        // si entregó a un receptor vivo (contrato nuevo). Sin este registro
        // la entrega sería 0 y el `drain` de abajo retornaría `false` por un
        // motivo ajeno a lo que se quiere medir. La entrega en sí no altera
        // el contador de wake: solo el primer push de cada lote lo dispara.
        let (sink, delivery) = i32_sink();
        register_on_hub(&hub, token, delivery);

        let counter = Arc::new(AtomicUsize::new(0));
        let hook_counter = Arc::clone(&counter);
        runtime.set_wake(Arc::new(move || {
            hook_counter.fetch_add(1, Ordering::SeqCst);
        }));

        // Cinco pushes del mismo token: solo el primero encuentra la cola
        // vacía, así que el hook se dispara UNA vez.
        for _ in 0..5 {
            hub.push(token, Arc::new(0_i32));
        }
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // Drenar vacía la cola: el siguiente push vuelve a transitar
        // vacío → pendiente y dispara el hook otra vez. La entrega (una
        // sola: la cola deduplica por token) es la que hace que `drain`
        // reporte `true`.
        assert!(runtime.drain(), "con receptor vivo hay entrega: true");
        assert_eq!(
            sink_values(&sink),
            vec![0],
            "un único snapshot entregado por el dedup del lote"
        );
        hub.push(token, Arc::new(0_i32));
        assert_eq!(counter.load(Ordering::SeqCst), 2);

        // Sin hook instalado, encolar no incrementa el contador.
        runtime.clear_wake();
        hub.push(token, Arc::new(0_i32));
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn custom_hub_is_isolated() {
        // Runtime sobre el hub por defecto del proceso (`StateRuntime::new`
        // es exactamente `with_hub(default_hub())`; se construye a mano para
        // tener el `Arc` del hub y registrar la entrega en su mapa).
        let default_hub = default_hub();
        let default_runtime = StateRuntime::with_hub(Arc::clone(&default_hub));
        let default_token = SubToken::next();
        let (default_sink, default_delivery) = i32_sink();
        register_on_hub(&default_hub, default_token, default_delivery);

        // Hub custom construido por el constructor canónico.
        let custom_hub = Arc::new(ReactiveHub::new());
        let custom_runtime = StateRuntime::with_hub(Arc::clone(&custom_hub));
        let custom_token = SubToken::next();
        let (custom_sink, custom_delivery) = i32_sink();
        register_on_hub(&custom_hub, custom_token, custom_delivery);

        // Push sobre default: el runtime custom NO lo ve...
        default_hub.push(default_token, Arc::new(1_i32));
        assert!(
            !custom_runtime.drain(),
            "el hub custom no debe ver el push del default"
        );
        assert!(sink_values(&custom_sink).is_empty());
        // ...y el runtime default sí lo entrega.
        assert!(default_runtime.drain());
        assert_eq!(sink_values(&default_sink), vec![1]);

        // Viceversa: push sobre custom, invisible para el default.
        custom_hub.push(custom_token, Arc::new(2_i32));
        assert!(
            !default_runtime.drain(),
            "el default no debe ver el push del hub custom"
        );
        assert_eq!(sink_values(&default_sink), vec![1]);
        assert!(custom_runtime.drain());
        assert_eq!(sink_values(&custom_sink), vec![2]);
    }

    #[test]
    fn drain_empty_returns_false() {
        let runtime = isolated_runtime();
        assert!(!runtime.drain());
        assert!(!runtime.has_pending(), "no había nada pendiente");
    }

    #[test]
    fn delivery_map_is_shared_via_hub() {
        // Dos runtimes sobre el MISMO hub: el mapa de entregas vive en el hub,
        // no en el runtime, así que lo que se inserta ahí es visible para
        // cualquier runtime que drene ese hub.
        let hub = isolated_hub();
        let runtime_a = StateRuntime::with_hub(Arc::clone(&hub));
        let runtime_b = StateRuntime::with_hub(Arc::clone(&hub));

        let token = SubToken::next();
        let (sink, delivery) = i32_sink();
        register_on_hub(&hub, token, delivery);

        // Push sobre el hub; `b` drena y SÍ entrega, porque ambos runtimes
        // consultan el mapa compartido del hub.
        hub.push(token, Arc::new(42_i32));
        assert!(
            runtime_b.drain(),
            "b debía entregar el lote del hub compartido"
        );
        assert_eq!(sink_values(&sink), vec![42]);

        // La cola también vive en el hub: ya drenada por `b`, `a` no ve nada.
        assert!(!runtime_a.drain());
        assert!(
            !runtime_a.has_pending(),
            "el lote ya drenado por `b` no deja nada pendiente para `a`"
        );
    }

    #[test]
    fn delivery_callbacks_do_not_touch_outbox() {
        let (hub, runtime) = isolated_pair();
        let token = SubToken::next();

        // Contrato 2D §5.3: los jobs de binding ya NO viajan por el outbox
        // genérico del hub (viven en la cola del árbol). Un callback de
        // entrega normal no lo llena.
        let delivery: DeliveryFn = Arc::new(|_snapshot: Arc<dyn Any + Send + Sync>, _| {
            Box::new(ProbeCursor {
                action: Some(Box::new(|| Step::Invoked)),
            })
        });
        register_on_hub(&hub, token, delivery);

        hub.push(token, Arc::new(1_i32));
        assert!(runtime.drain(), "había lote que procesar");

        let mut outbox = hub.outbox.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            outbox.is_empty(),
            "el outbox genérico ya no recibe jobs de binding"
        );
        assert!(outbox.take_batch().is_empty());
    }

    /// Instala `hook` como inspector del hub (directo sobre el campo, como
    /// hará DevTools: los campos son `pub(crate)`).
    fn install_inspector(hub: &ReactiveHub, hook: InspectorHook) {
        *hub.inspector.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }

    #[test]
    fn inspector_fires_on_every_push() {
        let (hub, runtime) = isolated_pair();
        // Signal real sobre el hub aislado: ejercita el camino completo
        // `set` → `push` → `drain` del embudo del inspector.
        let signal = Signal::new_in(0_i32, Arc::clone(&hub));

        let counter = Arc::new(AtomicUsize::new(0));
        let hook_counter = Arc::clone(&counter);
        install_inspector(
            &hub,
            Arc::new(move |_token: SubToken| {
                hook_counter.fetch_add(1, Ordering::SeqCst);
            }),
        );

        // Primer set con valor distinto: UN push, UN fire del inspector.
        assert!(signal.set(1), "set distinto debe encolar");
        assert!(runtime.drain());
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // Set con valor IGUAL: el signal lo salta (no llama a push), así que
        // el inspector NO firea: registra el CAMBIO, no la entrega ni el set.
        assert!(!signal.set(1), "set igual-valor se salta");
        assert!(!runtime.drain());
        assert!(!runtime.has_pending(), "un set igual-valor no deja cola");
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // Set distinto de nuevo: el inspector corre aunque la cola ya tuviera
        // pendientes (cada cambio cuenta, sin importar la dedup posterior).
        assert!(signal.set(2));
        assert!(runtime.drain());
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn inspector_replaces_and_clears() {
        let (hub, runtime) = isolated_pair();
        let signal = Signal::new_in(0_i32, Arc::clone(&hub));

        let counter = Arc::new(AtomicUsize::new(0));

        // Primer hook: suma 1.
        let first = Arc::clone(&counter);
        install_inspector(
            &hub,
            Arc::new(move |_token: SubToken| {
                first.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert!(signal.set(1));
        assert!(runtime.drain());
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // Reemplazo: el nuevo hook sustituye al anterior (suma 10, no 1).
        let second = Arc::clone(&counter);
        install_inspector(
            &hub,
            Arc::new(move |_token: SubToken| {
                second.fetch_add(10, Ordering::SeqCst);
            }),
        );
        assert!(signal.set(2));
        assert!(runtime.drain());
        assert_eq!(
            counter.load(Ordering::SeqCst),
            11,
            "el hook nuevo reemplazó al viejo (1 + 10)"
        );

        // Clear: sin inspector, los push ya no firean nada.
        *hub.inspector.lock().unwrap_or_else(|e| e.into_inner()) = None;
        assert!(signal.set(3));
        assert!(runtime.drain());
        assert_eq!(
            counter.load(Ordering::SeqCst),
            11,
            "sin inspector instalado no hay fires"
        );
    }

    /// Anti-livelock: un item encolado con hop sobre [`HOP_LIMIT`] se POPEA
    /// (la cola queda vacía) pero NO se entrega a su receptor —cero entregas,
    /// así que `drain` reporta `false` conforme al contrato nuevo—; y un item
    /// posterior con hop sano se entrega normal (`true`). Así corta el ciclo
    /// indirecto `A = f(B)`, `B = g(A)` que se re-encola mutuamente.
    #[test]
    fn drain_drops_items_beyond_hop_limit() {
        let (hub, runtime) = isolated_pair();
        let token = SubToken::next();

        let (sink, delivery) = i32_sink();
        register_on_hub(&hub, token, delivery);

        // Encola bajo un hop sobre el límite (exactamente lo que hace un
        // Computed al re-encolar en el eslabón 65 de un ciclo indirecto).
        {
            let _guard = HopGuard::install(HOP_LIMIT + 1);
            assert_eq!(current_hop(), HOP_LIMIT + 1);
            hub.push(token, Arc::new(1_i32));
        }
        assert_eq!(current_hop(), 0, "el guard restauró el hop vigente");

        // El item se popea (la cola queda vacía) pero su receptor jamás
        // corre: cero entregas → `drain` reporta `false`. La cadena del
        // ciclo se corta aquí.
        assert!(
            !runtime.drain(),
            "el item sobre-límite no se entrega: entregas=0"
        );
        assert!(
            sink_values(&sink).is_empty(),
            "el item con hop > HOP_LIMIT no se entrega"
        );
        assert!(
            !runtime.drain(),
            "el lote incluido el descartado quedó consumido"
        );

        // Un item con hop sano (0) se entrega normal: el límite no afecta el
        // tráfico normal. Con receptor vivo y entrega efectiva, `drain` es
        // `true`.
        hub.push(token, Arc::new(2_i32));
        assert!(runtime.drain(), "el item sano sí se entrega: true");
        assert_eq!(sink_values(&sink), vec![2]);
    }

    /// La entrega instala el hop del item ([`HopGuard`]) y lo RESTAURA al
    /// soltarse: los pushes hechos DENTRO del callback (p. ej. el
    /// `output.set` de un Computed re-encolando downstream) nacen con el hop
    /// del item entregante, y tras el drain el hilo vuelve a hop 0.
    #[test]
    fn delivery_installs_and_restores_current_hop() {
        let (hub, runtime) = isolated_pair();
        let token = SubToken::next();

        // El receptor captura el hop vigente DENTRO de la entrega.
        let seen_hop = Arc::new(AtomicUsize::new(0));
        let seen_hop_in = Arc::clone(&seen_hop);
        let delivery: DeliveryFn = Arc::new(move |_snapshot: Arc<dyn Any + Send + Sync>, _| {
            let seen_hop_in = Arc::clone(&seen_hop_in);
            Box::new(ProbeCursor {
                action: Some(Box::new(move || {
                    seen_hop_in.store(current_hop() as usize, Ordering::SeqCst);
                    Step::Invoked
                })),
            })
        });
        register_on_hub(&hub, token, delivery);

        {
            let _guard = HopGuard::install(5);
            hub.push(token, Arc::new(1_i32));
        }

        assert_eq!(current_hop(), 0, "antes del drain, hop vigente 0");
        assert!(runtime.drain());
        // Contrato §A.4: durante la invocación el hop vigente es
        // `hop_entregado + 1` (el salto que hereda toda escritura hecha desde
        // el callback). El item se encoló con hop 5 → la entrega instala 6.
        assert_eq!(
            seen_hop.load(Ordering::SeqCst),
            6,
            "durante la entrega el hop vigente es hop_entregado + 1"
        );
        assert_eq!(current_hop(), 0, "tras el drain, el hop se restauró a 0");
    }

    /// Anti-deadlock: un callback de entrega que crea una `Signal` nueva en
    /// el mismo hub (insert en el mapa de entregas desde `new_in`) y dropea
    /// otra (remove en ese mismo mapa desde el `Drop` de `SignalInner`) NO se
    /// bloquea: el drain clona el receptor bajo el lock del mapa y ejecuta la
    /// entrega FUERA de él. Antes del fix (entrega sosteniendo el lock), este
    /// test colgaba de forma determinista: el insert/remove del callback
    /// esperaba el lock que el propio drain sostenía.
    #[test]
    fn signal_create_and_drop_inside_effect_callback_does_not_deadlock() {
        let (hub, runtime) = isolated_pair();

        // Una señal real sobre el hub aislado: se dropeará DENTRO del
        // callback de entrega (remove en el mapa vía el `Drop`). Vive en un
        // `Arc` porque el receptor es un `Fn` (puede invocarse varias veces):
        // cada invocación clona el `Arc`, no mueve `b`.
        let b = Arc::new(std::sync::Mutex::new(Some(Signal::new_in(
            0_i32,
            Arc::clone(&hub),
        ))));

        // El "Effect": al entregar este token, crea una señal nueva en el
        // mismo hub (insert en el mapa vía `Signal::new_in`) y suelta `b`.
        // Ambas operaciones tocan el mapa de entregas, que es exactamente el
        // lock cuyo mal uso provoca el deadlock.
        let ran = Arc::new(AtomicUsize::new(0));
        let ran_in = Arc::clone(&ran);
        let hub_in = Arc::clone(&hub);
        let delivery: DeliveryFn = Arc::new(move |_snapshot: Arc<dyn Any + Send + Sync>, _| {
            let ran_in = Arc::clone(&ran_in);
            let hub_in = Arc::clone(&hub_in);
            let b_in = Arc::clone(&b);
            Box::new(ProbeCursor {
                action: Some(Box::new(move || {
                    // Insert en `hub.delivery` (camino de `Signal::new_in`): con el
                    // lock del mapa sostenido por el drain, esto se bloquearía aquí.
                    let c = Signal::new_in(0_i32, Arc::clone(&hub_in));
                    // Remove en `hub.delivery` (camino del `Drop` de `SignalInner`).
                    drop(c);
                    let _dropped = b_in.lock().unwrap_or_else(|e| e.into_inner()).take();
                    ran_in.fetch_add(1, Ordering::SeqCst);
                    Step::Invoked
                })),
            })
        });
        let token = SubToken::next();
        register_on_hub(&hub, token, delivery);

        hub.push(token, Arc::new(1_i32));
        assert!(runtime.drain(), "había lote que procesar");
        assert_eq!(
            ran.load(Ordering::SeqCst),
            1,
            "el Effect corrió sin bloquearse"
        );

        // Tras el drain el mapa quedó consistente: la señal creada (C) y la
        // dropeada (B) dentro del callback dejaron sus entradas retiradas.
        // La ÚNICA entrada que debe quedar es la del receptor sintético de
        // `token` (lo insertó `register_on_hub` y nadie lo retira): si el
        // insert de C o el remove de B no se hubieran aplicado, el len sería
        // 2 o 3.
        let remaining = hub.delivery.lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(
            remaining, 1,
            "solo queda el receptor sintético de `token`; B y C se retiraron"
        );

        // Segunda entrega del mismo receptor: el mapa sigue utilizable tras
        // los inserts/removes hechos desde dentro del callback.
        assert!(!runtime.drain(), "la cola quedó vacía tras el drain");
        assert!(!runtime.has_pending(), "no queda cursor ni cola");
        hub.push(token, Arc::new(2_i32));
        assert!(runtime.drain(), "segunda entrega sin deadlock");
        assert_eq!(ran.load(Ordering::SeqCst), 2);
    }

    /// R03 §A.4 / D-R03-4: con presupuesto de invocaciones, una sola señal con
    /// varios suscriptores se entrega por partes respetando el orden de
    /// registro, y el cursor de continuación se retoma en el drenaje
    /// siguiente hasta agotar la instantánea original.
    #[test]
    fn budget_by_invocations_resumes_cursor_in_registration_order() {
        let (hub, runtime) = isolated_pair();
        runtime.set_drain_budget(DrainBudget {
            max_invocations: Some(2),
            max_duration: None,
        });

        let signal = Signal::new_in(0_i32, hub);
        let seen: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        let mut keeps = Vec::new();
        for index in 0..5usize {
            let seen = Arc::clone(&seen);
            keeps.push(signal.subscribe(move |_value: &i32| {
                seen.lock().unwrap_or_else(|e| e.into_inner()).push(index);
            }));
        }

        assert!(signal.set(1));

        let mut counts = Vec::new();
        for run in 0..3 {
            match runtime.drain_outcome() {
                DrainOutcome::Delivered {
                    invocations,
                    more_pending,
                } => {
                    counts.push(invocations);
                    if run < 2 {
                        assert!(more_pending, "quedaba cursor tras el drenaje {run}");
                    } else {
                        assert!(!more_pending, "el tercer drenaje agotó la instantánea");
                    }
                }
                other => panic!("se esperaba Delivered, obtuve {other:?}"),
            }
        }

        assert_eq!(counts, vec![2, 2, 1], "presupuesto 2/2/1");
        assert_eq!(
            *seen.lock().unwrap_or_else(|e| e.into_inner()),
            vec![0, 1, 2, 3, 4],
            "orden de registro preservado entre drenajes"
        );
        assert!(!runtime.drain());
        assert!(!runtime.has_pending(), "instantánea y cola agotadas");
        drop(keeps);
    }

    /// R03 §A.4: un drenaje reentrante desde un callback del MISMO runtime se
    /// rechaza con `Reentrant` sin anidar ni colgar.
    #[test]
    fn reentrant_drain_is_rejected() {
        let (hub, runtime) = isolated_pair();
        let runtime = Arc::new(runtime);
        let signal = Signal::new_in(0_i32, hub);

        let inner_outcome: Arc<Mutex<Option<DrainOutcome>>> = Arc::new(Mutex::new(None));
        let outcome_in = Arc::clone(&inner_outcome);
        let runtime_in = Arc::clone(&runtime);
        let _keep = signal.subscribe(move |_value: &i32| {
            let outcome = runtime_in.drain_outcome();
            *outcome_in.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
        });

        assert!(signal.set(1));
        assert!(runtime.drain(), "el drenaje externo entrega la señal");

        let outcome = inner_outcome
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        assert!(
            matches!(
                &outcome,
                Some(DrainOutcome::Rejected(DrainRejection::Reentrant))
            ),
            "el drenaje anidado debe rechazarse como Reentrant, obtuve {outcome:?}"
        );
        assert!(!runtime.has_pending());
    }

    // ------------------------------------------------------------------
    // R03 §A.7 — ligadura del hub a la `App` (L-ligar … L-época).
    // Todos usan hubs aislados (`ReactiveHub::new()` + `with_hub`): el hub
    // por defecto es compartido entre tests del mismo binario.
    // ------------------------------------------------------------------

    /// L-ligar: con el hub ligado al hilo del test, un drenaje desde otro
    /// hilo se rechaza (panic en debug, `Rejected(OffThread)` en release) y
    /// la cola queda intacta; el dueño entrega al drenar.
    #[test]
    fn l_ligar_rejects_off_thread_drain_and_keeps_queue() {
        let (hub, runtime) = isolated_pair();
        let runtime = Arc::new(runtime);
        let mut binding = runtime.bind_current_thread().expect("primera ligadura");

        let signal = Signal::new_in(0_i32, Arc::clone(&hub));
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_in = Arc::clone(&seen);
        let _keep = signal.subscribe(move |_value: &i32| {
            seen_in.fetch_add(1, Ordering::SeqCst);
        });

        assert!(signal.set(1));
        assert!(runtime.has_pending(), "la notificación quedó encolada");

        let joined = {
            let runtime = Arc::clone(&runtime);
            std::thread::spawn(move || runtime.drain_outcome()).join()
        };
        #[cfg(debug_assertions)]
        assert!(
            joined.is_err(),
            "en debug el drenaje fuera del hilo de la App paniquea"
        );
        #[cfg(not(debug_assertions))]
        {
            let outcome = joined.expect("sin panic en release");
            assert_eq!(
                outcome,
                DrainOutcome::Rejected(DrainRejection::OffThread),
                "en release se rechaza como OffThread"
            );
        }

        assert!(
            runtime.has_pending(),
            "el rechazo no tocó la cola: sigue pendiente"
        );
        assert!(runtime.drain(), "el hilo dueño entrega el lote");
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        binding.release();
    }

    /// L-desligar: tras `release` el owner queda `None`, el wake se quita
    /// (un push posterior no lo dispara), el cursor pendiente se descarta y
    /// el drenaje desde otro hilo sigue reglas headless.
    #[test]
    fn l_desligar_clears_owner_wake_and_cursor() {
        let (hub, runtime) = isolated_pair();
        let runtime = Arc::new(runtime);
        let mut binding = runtime.bind_current_thread().expect("ligar");

        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_in = Arc::clone(&wake_count);
        binding.install_wake(Arc::new(move || {
            wake_in.fetch_add(1, Ordering::SeqCst);
        }));

        // Presupuesto de 1 invocación: el primer drenaje deja un cursor con 2
        // de los 3 suscriptores pendientes.
        runtime.set_drain_budget(DrainBudget {
            max_invocations: Some(1),
            max_duration: None,
        });
        let signal = Signal::new_in(0_i32, Arc::clone(&hub));
        let mut keeps = Vec::new();
        for _ in 0..3 {
            keeps.push(signal.subscribe(|_value: &i32| {}));
        }
        assert!(signal.set(1));
        assert!(runtime.drain(), "el primer drenaje entrega 1 invocación");
        assert!(runtime.has_pending(), "quedó cursor de continuación");

        let wake_before = wake_count.load(Ordering::SeqCst);
        binding.release();

        assert!(
            hub.owner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "release dejó el hub headless"
        );
        assert!(
            !runtime.has_pending(),
            "el cursor pendiente se descartó al desligar"
        );

        // Push posterior: la cola estaba vacía, pero ya no hay wake instalado.
        assert!(signal.set(2));
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            wake_before,
            "el wake de la ligadura se quitó: el push no lo dispara"
        );
        assert!(
            runtime.has_pending(),
            "la notificación quedó en cola headless"
        );

        // Headless: cualquier hilo puede drenar.
        runtime.set_drain_budget(DrainBudget {
            max_invocations: None,
            max_duration: None,
        });
        let outcome = {
            let runtime = Arc::clone(&runtime);
            std::thread::spawn(move || runtime.drain_outcome())
                .join()
                .expect("el drenaje headless no paniquea")
        };
        assert_eq!(
            outcome,
            DrainOutcome::Delivered {
                invocations: 3,
                more_pending: false
            },
            "el drenaje desde otro hilo entregó a los 3 suscriptores"
        );
        drop(keeps);
    }

    /// R03-A §A.4: con el hub LIGADO a una `App`, un drenaje que agota el
    /// presupuesto deja cursor pendiente pero NO re-arma el wake: la App
    /// continúa el drenaje por frames (`render_frame`). El único wake del
    /// escenario es el de la transición vacía → pendiente de la escritura.
    #[test]
    fn ligado_no_rearma_wake_con_trabajo_pendiente() {
        let (hub, runtime) = isolated_pair();
        let mut binding = runtime.bind_current_thread().expect("ligar");

        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_in = Arc::clone(&wake_count);
        binding.install_wake(Arc::new(move || {
            wake_in.fetch_add(1, Ordering::SeqCst);
        }));

        runtime.set_drain_budget(DrainBudget {
            max_invocations: Some(1),
            max_duration: None,
        });
        let signal = Signal::new_in(0_i32, Arc::clone(&hub));
        let mut keeps = Vec::new();
        for _ in 0..3 {
            keeps.push(signal.subscribe(|_value: &i32| {}));
        }

        assert!(signal.set(1));
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            1,
            "el push vacía → pendiente despierta una vez"
        );

        assert!(runtime.drain(), "el primer drenaje entrega 1 invocación");
        assert!(runtime.has_pending(), "quedó cursor con 2 entradas");
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            1,
            "ligado: el re-armado por trabajo pendiente NO invoca el wake"
        );

        drop(keeps);
        binding.release();
    }

    /// R03-A §A.4: el mismo escenario SIN ligadura (headless) conserva el
    /// re-armado del wake cuando queda trabajo pendiente; la continuación se
    /// agota en un bucle acotado.
    #[test]
    fn headless_rearma_wake() {
        let (hub, runtime) = isolated_pair();

        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_in = Arc::clone(&wake_count);
        runtime.set_wake(Arc::new(move || {
            wake_in.fetch_add(1, Ordering::SeqCst);
        }));

        runtime.set_drain_budget(DrainBudget {
            max_invocations: Some(1),
            max_duration: None,
        });
        let signal = Signal::new_in(0_i32, hub);
        let mut keeps = Vec::new();
        for _ in 0..3 {
            keeps.push(signal.subscribe(|_value: &i32| {}));
        }

        assert!(signal.set(1));
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            1,
            "el push vacía → pendiente despierta una vez"
        );

        assert!(runtime.drain(), "el primer drenaje entrega 1 invocación");
        assert!(runtime.has_pending(), "quedó cursor con 2 entradas");
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            2,
            "headless: el drenaje re-arma el wake con trabajo pendiente"
        );

        for _ in 0..20 {
            if !runtime.has_pending() {
                break;
            }
            let _ = runtime.drain();
        }
        assert!(!runtime.has_pending(), "la continuación convergió");
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            3,
            "los tramos intermedios re-arman; el último (sin pendientes) no"
        );

        drop(keeps);
    }

    /// L-incompatible: una segunda ligadura con la primera viva se rechaza
    /// con `HubInUse` (mismo hilo y desde otro hilo); tras desligar se acepta.
    #[test]
    fn l_incompatible_second_bind_is_rejected() {
        let (hub, runtime) = isolated_pair();
        let mut first = runtime.bind_current_thread().expect("primera ligadura");

        let other = StateRuntime::with_hub(Arc::clone(&hub));
        assert_eq!(
            other.bind_current_thread().err(),
            Some(HubInUse::owned_by_app()),
            "segunda ligadura en el mismo hilo rechazada"
        );

        let other_thread = {
            let runtime = Arc::new(StateRuntime::with_hub(Arc::clone(&hub)));
            std::thread::spawn(move || runtime.bind_current_thread().err())
                .join()
                .expect("join")
        };
        assert_eq!(
            other_thread,
            Some(HubInUse::owned_by_app()),
            "segunda ligadura desde otro hilo también rechazada"
        );

        first.release();
        assert!(
            other.bind_current_thread().is_ok(),
            "tras desligar, ligar de nuevo se acepta"
        );
    }

    /// L-religar: desligar en H1 y ligar en H2 (recreación de Android) se
    /// acepta.
    #[test]
    fn l_religar_in_other_thread_is_allowed() {
        let (hub, runtime) = isolated_pair();
        let mut first = runtime.bind_current_thread().expect("ligar en H1");
        first.release();

        let ok = {
            let runtime = Arc::new(StateRuntime::with_hub(Arc::clone(&hub)));
            std::thread::spawn(move || runtime.bind_current_thread().is_ok())
                .join()
                .expect("join")
        };
        assert!(ok, "ligar en H2 tras desligar en H1");
    }

    /// L-idempotente: `release` dos veces y luego `drop` no paniquean y
    /// dejan el hub headless.
    #[test]
    fn l_idempotente_release_twice_and_drop() {
        let (hub, runtime) = isolated_pair();
        let mut binding = runtime.bind_current_thread().expect("ligar");

        binding.release();
        binding.release();
        drop(binding);

        assert!(
            hub.owner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "owner None tras doble release y drop"
        );
    }

    /// L-rollback: soltar la guarda sin `release` (error de arranque) desliga
    /// por `Drop` y permite una ligadura nueva.
    #[test]
    fn l_rollback_drop_without_release_unbinds() {
        let (hub, runtime) = isolated_pair();
        {
            let _binding = runtime.bind_current_thread().expect("ligar");
            assert!(
                hub.owner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some(),
                "la ligadura vive mientras la guarda existe"
            );
        }
        assert!(
            hub.owner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "soltar la guarda desligó (rollback)"
        );
        assert!(
            runtime.bind_current_thread().is_ok(),
            "una ligadura nueva se acepta tras el rollback"
        );
    }

    // ------------------------------------------------------------------
    // R03-A — admisión coordinada con la ligadura y limpieza por época.
    // ------------------------------------------------------------------

    /// Puerta de pausa determinista para los hooks de prueba: el drenaje avisa
    /// que alcanzó la etapa y queda detenido hasta que el test la libera (sin
    /// `sleep` para ordenar).
    struct StageGate {
        reached: Mutex<bool>,
        reached_cv: std::sync::Condvar,
        released: Mutex<bool>,
        released_cv: std::sync::Condvar,
    }

    /// Cota de toda espera en [`StageGate`]: ni el test ni el hilo detenido en
    /// el hook pueden bloquear el proceso indefinidamente si una aserción
    /// falla o el orden esperado no ocurre.
    const STAGE_GATE_TIMEOUT: Duration = Duration::from_secs(5);

    impl StageGate {
        fn new() -> Self {
            Self {
                reached: Mutex::new(false),
                reached_cv: std::sync::Condvar::new(),
                released: Mutex::new(false),
                released_cv: std::sync::Condvar::new(),
            }
        }

        /// Espera (desde el test) a que el drenaje alcance la etapa, con cota.
        fn wait_reached(&self) {
            let deadline = Instant::now() + STAGE_GATE_TIMEOUT;
            let mut reached = self.reached.lock().unwrap_or_else(|e| e.into_inner());
            while !*reached {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "StageGate: timeout esperando a que el drenaje alcance la etapa"
                );
                let (guard, _) = self
                    .reached_cv
                    .wait_timeout(reached, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                reached = guard;
            }
        }

        /// (hook) Avisa a `wait_reached` y bloquea hasta `release`, con cota.
        fn reach_and_wait(&self) {
            {
                let mut reached = self.reached.lock().unwrap_or_else(|e| e.into_inner());
                *reached = true;
                self.reached_cv.notify_all();
            }
            let deadline = Instant::now() + STAGE_GATE_TIMEOUT;
            let mut released = self.released.lock().unwrap_or_else(|e| e.into_inner());
            while !*released {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "StageGate: timeout esperando el release del test"
                );
                let (guard, _) = self
                    .released_cv
                    .wait_timeout(released, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                released = guard;
            }
        }

        /// (test) Libera al drenaje detenido.
        fn release(&self) {
            let mut released = self.released.lock().unwrap_or_else(|e| e.into_inner());
            *released = true;
            self.released_cv.notify_all();
        }
    }

    /// Libera el callback de un drenaje detenido aunque el test falle: el
    /// `Drop` envía la señal y el callback sale, evitando dejar el hilo
    /// drenador bloqueado para siempre.
    struct CallbackReleaseGuard(Option<std::sync::mpsc::Sender<()>>);

    impl Drop for CallbackReleaseGuard {
        fn drop(&mut self) {
            if let Some(tx) = self.0.take() {
                let _ = tx.send(());
            }
        }
    }

    /// Libera la puerta de un drenaje detenido aunque el test falle.
    struct GateReleaseGuard(Arc<StageGate>);

    impl Drop for GateReleaseGuard {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    /// Instala `hook` en el slot de pausa del hub aislado.
    fn install_pause(hub: &ReactiveHub, hook: impl Fn(DrainStage) + Send + Sync + 'static) {
        *hub.test_pause.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
    }

    /// `bind_current_thread` NO espera a un drenaje headless activo: mientras
    /// un drenaje está dentro de un callback (con `L_drain` tomado), el intento
    /// de ligar se rechaza de inmediato con `HubInUse` (`DrainActive`) sin
    /// tocar owner, wake ni cursor. Al liberar el callback el drenaje termina y
    /// un nuevo intento de ligar se acepta.
    #[test]
    fn bind_rechaza_con_drenaje_activo() {
        let (hub, runtime) = isolated_pair();
        let runtime = Arc::new(runtime);
        let signal = Signal::new_in(0_i32, Arc::clone(&hub));
        let invocations = Arc::new(AtomicUsize::new(0));

        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_in = Arc::clone(&wake_count);
        runtime.set_wake(Arc::new(move || {
            wake_in.fetch_add(1, Ordering::SeqCst);
        }));

        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_guard = CallbackReleaseGuard(Some(release_tx));
        let invocations_cb = Arc::clone(&invocations);
        let _keep = signal.subscribe(move |_value: &i32| {
            invocations_cb.fetch_add(1, Ordering::SeqCst);
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        assert!(signal.set(1));
        let wake_before = wake_count.load(Ordering::SeqCst);
        assert_eq!(
            wake_before, 1,
            "el push vacía → pendiente despierta una vez"
        );

        let (drain_tx, drain_rx) = std::sync::mpsc::channel::<DrainOutcome>();
        let runtime_t = Arc::clone(&runtime);
        let draining_thread = std::thread::spawn(move || {
            let _ = drain_tx.send(runtime_t.drain_outcome());
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el drenaje headless debía entrar al callback");

        // El intento de ligar corre en otro hilo: con `L_drain` tomado debe
        // retornar Err SIN esperar (recv_timeout falla si no llega).
        let (bind_tx, bind_rx) = std::sync::mpsc::channel::<Result<HubBinding, HubInUse>>();
        let runtime_b = Arc::clone(&runtime);
        let binding_thread = std::thread::spawn(move || {
            let _ = bind_tx.send(runtime_b.bind_current_thread());
        });
        let bind_result = bind_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("bind_current_thread debía rechazar sin esperar al drenaje activo");
        let Err(rejection) = bind_result else {
            panic!("ligar con un drenaje activo debe rechazarse, no esperar ni aceptar");
        };
        assert_eq!(
            rejection.reason,
            HubInUseReason::DrainActive,
            "el motivo es el drenaje activo, no una ligadura previa"
        );
        binding_thread
            .join()
            .expect("el hilo de ligadura no debe paniquear");

        // Rechazo limpio: no tocó owner, wake ni cursor.
        assert!(
            hub.owner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "el rechazo no fija owner"
        );
        assert!(
            hub.wake.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
            "el rechazo no quita el wake instalado"
        );
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            wake_before,
            "el rechazo no invoca ni re-arma el wake"
        );
        assert!(
            !hub.has_cursor.load(Ordering::SeqCst),
            "el rechazo no crea cursor de continuación"
        );

        // Liberar el callback (también lo hace el guard si el test falla) y
        // esperar el fin del drenaje por canal, con timeout.
        drop(release_guard);
        let outcome = drain_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el drenaje debía terminar al liberar el callback");
        assert_eq!(
            outcome,
            DrainOutcome::Delivered {
                invocations: 1,
                more_pending: false
            },
            "el drenaje headless entregó su única invocación"
        );
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        draining_thread
            .join()
            .expect("el hilo drenador no debe paniquear");

        // Sin drenaje activo ni dueño, un nuevo intento se acepta.
        let binding = runtime
            .bind_current_thread()
            .expect("tras terminar el drenaje, ligar se acepta");
        assert_eq!(
            binding.epoch,
            hub.owner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|(_, epoch)| *epoch)
                .unwrap_or(0),
            "el dueño quedó fijado con la época de la nueva ligadura"
        );
        drop(binding);
    }

    /// Un drenaje detenido ANTES de tomar `L_drain` que luego encuentra el hub
    /// ligado por otro hilo se rechaza por afinidad y no ejecuta callbacks.
    #[test]
    fn drenaje_detenido_antes_de_admision() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let (hub, runtime) = isolated_pair();
        let runtime = Arc::new(runtime);
        let signal = Signal::new_in(0_i32, Arc::clone(&hub));
        let invocations = Arc::new(AtomicUsize::new(0));
        let invocations_cb = Arc::clone(&invocations);
        let _keep = signal.subscribe(move |_value: &i32| {
            invocations_cb.fetch_add(1, Ordering::SeqCst);
        });
        assert!(signal.set(1));

        let gate = Arc::new(StageGate::new());
        let gate_hook = Arc::clone(&gate);
        install_pause(&hub, move |stage: DrainStage| {
            if stage == DrainStage::BeforeLock {
                gate_hook.reach_and_wait();
            }
        });

        let runtime_t = Arc::clone(&runtime);
        let (outcome_tx, outcome_rx) = std::sync::mpsc::channel::<Result<DrainOutcome, ()>>();
        let draining_thread = std::thread::spawn(move || {
            let outcome =
                catch_unwind(AssertUnwindSafe(|| runtime_t.drain_outcome())).map_err(|_| ());
            let _ = outcome_tx.send(outcome);
        });

        gate.wait_reached();
        // El hub todavía está headless: la ligadura entra sin esperar.
        let binding = runtime
            .bind_current_thread()
            .expect("ligadura con L_drain libre");
        gate.release();

        let outcome = outcome_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el drenaje detenido debía salir");

        #[cfg(debug_assertions)]
        assert!(
            outcome.is_err(),
            "en debug el drenaje fuera del hilo dueño paniquea"
        );
        #[cfg(not(debug_assertions))]
        assert_eq!(
            outcome.expect("en release no hay panic"),
            DrainOutcome::Rejected(DrainRejection::OffThread),
            "en release se rechaza como OffThread"
        );
        assert_eq!(
            invocations.load(Ordering::SeqCst),
            0,
            "el drenaje rechazado no ejecuta callbacks"
        );
        assert!(
            runtime.has_pending(),
            "el rechazo no tocó la cola: sigue pendiente"
        );

        draining_thread
            .join()
            .expect("el hilo drenador no debe paniquear");
        drop(binding);
    }

    /// Un drenaje detenido DESPUÉS de tomar `L_drain` y antes de comprobar la
    /// afinidad mantiene `L_drain` ocupado: el intento de ligar se rechaza con
    /// `HubInUse` (`DrainActive`) sin esperar. Terminado el drenaje (admitido
    /// como headless), ligar se acepta.
    #[test]
    fn drenaje_detenido_tras_lock() {
        let (hub, runtime) = isolated_pair();
        let runtime = Arc::new(runtime);
        let signal = Signal::new_in(0_i32, Arc::clone(&hub));
        let invocations = Arc::new(AtomicUsize::new(0));
        let invocations_cb = Arc::clone(&invocations);
        let _keep = signal.subscribe(move |_value: &i32| {
            invocations_cb.fetch_add(1, Ordering::SeqCst);
        });
        assert!(signal.set(1));

        let gate = Arc::new(StageGate::new());
        let gate_hook = Arc::clone(&gate);
        install_pause(&hub, move |stage: DrainStage| {
            if stage == DrainStage::AfterLockBeforeAffinity {
                gate_hook.reach_and_wait();
            }
        });

        let runtime_t = Arc::clone(&runtime);
        let (outcome_tx, outcome_rx) = std::sync::mpsc::channel::<DrainOutcome>();
        let draining_thread = std::thread::spawn(move || {
            let _ = outcome_tx.send(runtime_t.drain_outcome());
        });

        // El drenaje tiene `L_drain` tomado y todavía no leyó `owner`.
        gate.wait_reached();
        let gate_guard = GateReleaseGuard(Arc::clone(&gate));

        let (binding_tx, binding_rx) = std::sync::mpsc::channel::<Result<HubBinding, HubInUse>>();
        let runtime_h = Arc::clone(&runtime);
        let binding_thread = std::thread::spawn(move || {
            let _ = binding_tx.send(runtime_h.bind_current_thread());
        });

        let Err(rejection) = binding_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la ligadura debía rechazarse sin esperar a L_drain")
        else {
            panic!("con L_drain tomado, ligar se rechaza");
        };
        assert_eq!(
            rejection.reason,
            HubInUseReason::DrainActive,
            "el rechazo es por drenaje activo"
        );
        assert!(
            hub.owner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "el rechazo no toca owner"
        );
        assert!(
            !hub.has_cursor.load(Ordering::SeqCst),
            "el rechazo no toca el cursor"
        );
        binding_thread
            .join()
            .expect("el hilo de ligadura no debe paniquear");

        // Liberar la puerta (también lo hace el guard si el test falla) y
        // esperar el fin del drenaje por canal, con timeout.
        drop(gate_guard);
        let outcome = outcome_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el drenaje detenido debía terminar");
        assert_eq!(
            outcome,
            DrainOutcome::Delivered {
                invocations: 1,
                more_pending: false
            },
            "el drenaje se admitió como headless antes de la ligadura"
        );
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        draining_thread
            .join()
            .expect("el hilo drenador no debe paniquear");

        // Sin drenaje activo ni dueño, ligar se acepta.
        let binding = runtime
            .bind_current_thread()
            .expect("terminado el drenaje, ligar se acepta");
        assert_eq!(
            binding.epoch,
            hub.owner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|(_, epoch)| *epoch)
                .unwrap_or(0),
            "el dueño quedó fijado con la época de la ligadura"
        );
        drop(binding);
    }

    /// Una liberación de E1 diferida mientras un drenaje estaba en curso no
    /// borra el cursor que E2 (ligadura posterior) creó después; una guarda
    /// tardía de E1 tampoco lo toca y el siguiente drenaje continúa el cursor
    /// de E2 (R03-A, limpieza por época).
    ///
    /// La admisión es NO bloqueante: con el drenaje D1 detenido dentro de un
    /// callback (`L_drain` tomado), ligar E2 se rechaza con `DrainActive`. Solo
    /// tras liberar el callback, terminar D1 (que aplica el descarte diferido
    /// de E1) y soltar la ligadura, E2 liga y crea su cursor.
    #[test]
    fn liberacion_tardia_no_borra_cursor_de_ligadura_posterior() {
        let (hub, runtime) = isolated_pair();
        let runtime = Arc::new(runtime);
        let signal = Signal::new_in(0_i32, Arc::clone(&hub));
        let total = Arc::new(AtomicUsize::new(0));

        // Suscriptor 0 se detiene en la entrega de la versión 1, con `L_drain`
        // tomado (D1 en curso), para liberar E1 y probar la ligadura E2. Los
        // tres suscriptores cuentan invocaciones.
        let gate = Arc::new(StageGate::new());
        let gate_cb = Arc::clone(&gate);
        let total0 = Arc::clone(&total);
        let _s0 = signal.subscribe(move |value: &i32| {
            total0.fetch_add(1, Ordering::SeqCst);
            if *value == 1 {
                gate_cb.reach_and_wait();
            }
        });
        let total1 = Arc::clone(&total);
        let _s1 = signal.subscribe(move |_value: &i32| {
            total1.fetch_add(1, Ordering::SeqCst);
        });
        let total2 = Arc::clone(&total);
        let _s2 = signal.subscribe(move |_value: &i32| {
            total2.fetch_add(1, Ordering::SeqCst);
        });

        // D1 sin presupuesto: entrega la notificación completa a los 3.
        runtime.set_drain_budget(DrainBudget {
            max_invocations: None,
            max_duration: None,
        });

        // E1 se liga (y D1 corre) en su propio hilo: el dueño del hub debe ser
        // el hilo que drena. La guarda se comparte para liberarla desde aquí.
        let binding_slot: Arc<Mutex<Option<HubBinding>>> = Arc::new(Mutex::new(None));
        let binding_slot_e1 = Arc::clone(&binding_slot);
        let runtime_e1 = Arc::clone(&runtime);
        let signal_e1 = signal.clone();
        let (bound_tx, bound_rx) = std::sync::mpsc::channel::<()>();
        let (outcome_tx, outcome_rx) = std::sync::mpsc::channel::<DrainOutcome>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let e1_thread = std::thread::spawn(move || {
            let binding = runtime_e1.bind_current_thread().expect("E1 debe ligar");
            *binding_slot_e1.lock().unwrap_or_else(|e| e.into_inner()) = Some(binding);
            let _ = bound_tx.send(());
            assert!(signal_e1.set(1), "versión 1 debe encolar");
            // D1 se detiene dentro del callback con `L_drain` tomado.
            let _ = outcome_tx.send(runtime_e1.drain_outcome());
            let _ = done_tx.send(());
        });

        // Si una aserción falla, el `Drop` libera el callback detenido.
        let gate_guard = GateReleaseGuard(Arc::clone(&gate));

        bound_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("E1 debía ligar");
        gate.wait_reached();

        // 1. Liberar E1 con D1 en curso: descarte diferido registrado para su
        //    época (no puede tomar `L_drain`).
        let epoch1 = {
            let mut slot = binding_slot.lock().unwrap_or_else(|e| e.into_inner());
            let mut binding = slot.take().expect("E1 viva en el slot");
            let epoch = binding.epoch;
            binding.release();
            epoch
        };
        assert_eq!(
            hub.discard_epoch.load(Ordering::SeqCst),
            epoch1,
            "la liberación de E1 queda como descarte diferido por época"
        );

        // 2. Con D1 pausado (`L_drain` tomado) ligar NO espera: se rechaza.
        let Err(rejection) = runtime.bind_current_thread() else {
            panic!("con D1 pausado, ligar E2 debe rechazarse");
        };
        assert_eq!(
            rejection.reason,
            HubInUseReason::DrainActive,
            "el rechazo es por drenaje activo"
        );

        // 3. Liberar el callback: D1 termina y aplica el descarte diferido.
        drop(gate_guard);
        let outcome = outcome_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("D1 debía terminar tras liberar el callback");
        assert_eq!(
            outcome,
            DrainOutcome::Delivered {
                invocations: 3,
                more_pending: false
            },
            "D1 entrega la versión 1 a sus 3 suscriptores"
        );
        assert_eq!(
            hub.discard_epoch.load(Ordering::SeqCst),
            0,
            "D1 aplicó (y consumió) el descarte diferido de E1"
        );
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el hilo de E1 debía terminar");
        e1_thread.join().expect("el hilo de E1 no debe paniquear");

        // 4. E1 ya no es dueña: E2 liga y crea su cursor con presupuesto 1.
        let mut e2 = runtime.bind_current_thread().expect("E2 debe ligar");
        let epoch2 = e2.epoch;
        assert_ne!(epoch1, epoch2, "cada ligadura recibe época única");
        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_in = Arc::clone(&wake_count);
        e2.install_wake(Arc::new(move || {
            wake_in.fetch_add(1, Ordering::SeqCst);
        }));
        runtime.set_drain_budget(DrainBudget {
            max_invocations: Some(1),
            max_duration: None,
        });
        assert!(signal.set(2), "versión 2 debe encolar");
        let first = runtime.drain_outcome();
        assert_eq!(
            first,
            DrainOutcome::Delivered {
                invocations: 1,
                more_pending: true
            },
            "E2 entrega 1 de 3 y deja su cursor"
        );
        assert!(runtime.has_pending(), "el cursor de E2 queda pendiente");

        // 5. Guarda tardía de E1: no toca owner, wake ni el cursor de E2.
        let wake_before = wake_count.load(Ordering::SeqCst);
        let late = HubBinding::late_for_test(Arc::clone(&hub), epoch1);
        drop(late);

        let owner_epoch = hub
            .owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, epoch)| *epoch);
        assert_eq!(owner_epoch, Some(epoch2), "E2 sigue ligada");
        let wake_epoch = hub
            .wake
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, epoch)| *epoch);
        assert_eq!(wake_epoch, Some(epoch2), "el wake de E2 sigue instalado");
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            wake_before,
            "la guarda tardía no dispara el wake de E2"
        );
        assert!(
            runtime.has_pending(),
            "el cursor de E2 sigue pendiente tras la guarda tardía de E1"
        );

        // El siguiente drenaje continúa el cursor de E2 hasta agotarlo.
        runtime.set_drain_budget(DrainBudget {
            max_invocations: None,
            max_duration: None,
        });
        let second = runtime.drain_outcome();
        assert_eq!(
            second,
            DrainOutcome::Delivered {
                invocations: 2,
                more_pending: false
            },
            "el drenaje siguiente continúa el cursor de E2 hasta agotarlo"
        );
        assert!(!runtime.has_pending(), "no queda cursor ni cola");
        assert_eq!(
            total.load(Ordering::SeqCst),
            6,
            "3 entregas de la versión 1 + 3 de la versión 2"
        );

        e2.release();
    }

    /// L-época: una guarda tardía de E1 soltada con E2 vigente no toca ni el
    /// owner ni el wake de E2.
    #[test]
    fn l_epoca_late_guard_does_not_touch_current_binding() {
        let (hub, runtime) = isolated_pair();

        let mut e1 = runtime.bind_current_thread().expect("E1");
        let epoch1 = e1.epoch;
        e1.release();

        let mut e2 = runtime.bind_current_thread().expect("E2");
        let epoch2 = e2.epoch;
        assert_ne!(epoch1, epoch2, "cada ligadura recibe época única");

        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_in = Arc::clone(&wake_count);
        e2.install_wake(Arc::new(move || {
            wake_in.fetch_add(1, Ordering::SeqCst);
        }));

        // Guarda tardía de E1 (no liberada) que se suelta después: su release
        // no debe desligar E2 ni quitar su wake.
        let late = HubBinding::late_for_test(Arc::clone(&hub), epoch1);
        drop(late);

        let owner_epoch = hub
            .owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, epoch)| *epoch);
        assert_eq!(owner_epoch, Some(epoch2), "E2 sigue ligada");

        let wake_epoch = hub
            .wake
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, epoch)| *epoch);
        assert_eq!(wake_epoch, Some(epoch2), "el wake de E2 sigue instalado");

        let signal = Signal::new_in(0_i32, Arc::clone(&hub));
        assert!(signal.set(1));
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            1,
            "el push despertó el wake vigente de E2"
        );
        e2.release();
    }
}
