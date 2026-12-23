//! Bindings Signal→propiedad de widget (spec §4; contrato 2D §5).
//!
//! Un *binding* es el vínculo entre un [`Signal`](super::signal::Signal) y una
//! propiedad de un widget del árbol ([`Paint::Text`](crate::tree::Paint::Text),
//! [`Paint::Solid`](crate::tree::Paint::Solid) o el
//! [`Style`](crate::taffy::Style) flexbox). El flujo completo:
//!
//! 1. **Bind**: cada `bind_*` pinta el valor INICIAL de la señal directo en el
//!    árbol (`set_paint` / `set_style` con `&mut`) y suscribe un callback en la
//!    señal. El estado compartido (`BindingShared`, que incluye la
//!    [`Subscription`]) se registra en el árbol, bajo su [`WidgetId`], junto a
//!    la cola de jobs de ESE árbol.
//! 2. **Notificación**: cuando la señal cambia y el runtime drena, el callback
//!    corre en el hilo UI. Como un `FnMut(&T)` NO tiene acceso al árbol, el
//!    callback no muta nada: construye un trabajo autocontenido ([`ApplyJob`])
//!    y lo ENCOLA como snapshot erasure (`Arc<dyn Any + Send + Sync>`) en la
//!    cola del árbol dueño del binding (referenciada por `Weak`).
//! 3. **Aplicación**: [`drain_ui`] = `runtime.drain()` + [`apply_bindings`]:
//!    primero entrega todas las notificaciones (los callbacks encolan sus
//!    jobs) y DESPUÉS, con los locks del núcleo reactivo ya sueltos y el árbol
//!    libre, aplica cada job al [`WidgetTree`]. Ese orden no es negociable:
//!    aplicar dentro de un callback mantendría locks tomados y violaría la
//!    política del módulo `runtime`.
//!
//! # Ownership y vida del binding
//!
//! * Los bindings son **propiedad del árbol**: no hay registro global por
//!   `WidgetId`. La cola de jobs también es del árbol, así que drenar un árbol
//!   no consume ni ejecuta trabajos de otro.
//! * El [`BindingHandle`] conserva un `Arc<BindingShared>` y un
//!   `Weak<TreeBindingQueue>`: **no mantiene vivo el árbol**. Soltarlo SIN
//!   `cancel()` NO cancela nada.
//! * Al eliminar un nodo, el árbol cancela sus bindings y retira sus jobs
//!   pendientes. Al destruirse el árbol, el `Drop` del registro cancela todo,
//!   marca la cola `closed` y vacía los jobs pendientes.
//! * [`BindingHandle::cancel`] está linealizado: si devolvió `true`, ningún job
//!   de ese binding se aplica después (el job comprueba el estado bajo el
//!   mismo `Mutex`).
//!
//! # Granularidad (spec §10)
//!
//! Los `bind_*` no mutan el árbol por su cuenta en cada notificación: lo hacen
//! vía `set_paint` / `set_style`, cuyos contadores de suciedad deciden solos:
//! un cambio SOLO de color ([`bind_background`]) sube `paint_dirty` y NO
//! invalida el layout; un cambio de texto ([`bind_text`]) o de estilo
//! ([`bind_style`]) sí invalida el layout cuando puede alterar el measure.
//!
//! # Políticas
//!
//! * **Reentrancia**: los jobs NO encolan más bindings ni tocan señales
//!   (misma política que los callbacks de entrega); solo mutan el árbol.
//! * **Widget muerto**: un job cuyo widget ya no está en el árbol (uso manual
//!   de `drain` sin `drain_ui`, o borrado entre el encolado y la aplicación)
//!   se ignora en silencio, igual que una notificación con token sin receptor.
//! * **Dos bindings sobre el MISMO widget**: `bind_text` y `bind_background`
//!   reemplazan el `Paint` completo, así que sobre un mismo widget el último
//!   job aplicado gana (FIFO de la cola); el registro del árbol conserva
//!   ambos estados compartidos bajo el widget.
//! * **Locks**: mismo criterio que el resto del módulo `state`: locks cortos,
//!   jamás sostenidos al mutar el árbol, y recuperación de poison con
//!   `unwrap_or_else(|poison| poison.into_inner())`. Orden permitido:
//!   cola→estado. Nunca se toma la cola sosteniendo el estado, y la
//!   [`Subscription`] nunca se suelta con un lock del binding tomado.

use std::collections::HashMap;
use std::fmt;
use std::mem;
use std::sync::{Arc, Mutex, Weak};

use super::id::SubToken;
use super::notification::{Notif, NotificationQueue};
use super::runtime::{DrainOutcome, StateRuntime};
use super::signal::Signal;
use super::subscriber::Subscription;
use crate::taffy::{Dimension, Size, Style};
use crate::tree::{Paint, TreeId, WidgetId, WidgetTree};

/// Especificación de estilo propia, `Send + Sync` por construcción.
///
/// `taffy::Style` contiene `CompactLength` (puntero crudo interno) y NO es
/// `Send`/`Sync`, así que los Signals de estilo viajan con este tipo propio
/// y el ApplyJob lo traduce a `taffy::Style` al aplicarlo (hilo UI).
/// v1: tamaño + flex_shrink; se amplía según necesidad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StyleSpec {
    /// Ancho lógico en px (`None` = auto).
    pub width: Option<f32>,
    /// Alto lógico en px (`None` = auto).
    pub height: Option<f32>,
    /// `flex_shrink` (`None` = default de taffy, 1.0).
    pub flex_shrink: Option<f32>,
}

impl StyleSpec {
    /// Traduce la especificación a un `taffy::Style` completo (defaults de
    /// taffy para lo no especificado). Solo se invoca en el hilo UI (bind o
    /// apply del job): el tipo resultante no puede viajar por la señal.
    #[must_use]
    pub fn to_taffy(self) -> Style {
        Style {
            size: Size {
                width: self.width.map_or(Dimension::auto(), Dimension::length),
                height: self.height.map_or(Dimension::auto(), Dimension::length),
            },
            flex_shrink: self.flex_shrink.unwrap_or(1.0),
            ..Style::default()
        }
    }
}

/// Estado mutable de un binding: la suscripción viva o la marca de cancelado.
pub(crate) enum BindingState {
    /// Suscripción viva; soltarla (RAII) cancela en la señal.
    Active(Subscription),
    /// Cancelado (por `cancel`, borrado del nodo o destrucción del árbol).
    Cancelled,
}

/// Estado compartido de UN binding (contrato 2D §5.1).
///
/// Lo referencian el [`BindingHandle`] (fuerte) y el callback de la señal y
/// sus jobs (débil): el ciclo señal→callback→shared→Subscription→señal se
/// evita con `Weak` en las dos últimas puntas.
pub(crate) struct BindingShared {
    /// Árbol dueño del binding: los jobs lo comparan contra `tree.id()` antes
    /// de aplicar (defensa de identidad, contrato 2D.0).
    pub(crate) tree: TreeId,
    /// Widget objetivo del vínculo.
    pub(crate) widget: WidgetId,
    /// Token de la suscripción en su señal (identidad para `cancel`).
    pub(crate) sub_token: SubToken,
    /// Token del job dentro de la cola del árbol.
    pub(crate) job_token: SubToken,
    /// Estado bajo `Mutex`; los jobs y `cancel` lo consultan para
    /// linealizar la cancelación.
    pub(crate) state: Mutex<BindingState>,
}

/// Cola de jobs de un árbol + marca de cierre + widgets pendientes de compactar.
struct QueueInner {
    /// `true` tras el `Drop` del registro: los pushes posteriores se descartan.
    closed: bool,
    /// Jobs pendientes (un token por binding; último valor gana).
    queue: NotificationQueue,
    /// Widgets cuyas entradas del registro deben compactarse en el próximo
    /// drenaje o bind sobre ellos.
    pending_compaction: Vec<WidgetId>,
}

/// Cola de jobs de UN árbol, compartida por `Arc` con sus callbacks.
pub(crate) struct TreeBindingQueue {
    inner: Mutex<QueueInner>,
}

/// Registro de bindings propiedad de un árbol (contrato 2D §5.1/§5.3).
///
/// Clave local al árbol: un `WidgetId` de otro árbol no colisiona. La cola de
/// jobs vive aquí, no en el hub reactivo.
pub(crate) struct BindingRegistry {
    map: HashMap<WidgetId, Vec<Arc<BindingShared>>>,
    queue: Arc<TreeBindingQueue>,
}

impl BindingRegistry {
    /// Registro vacío con su cola de jobs.
    pub(crate) fn new() -> Self {
        Self {
            map: HashMap::new(),
            queue: Arc::new(TreeBindingQueue {
                inner: Mutex::new(QueueInner {
                    closed: false,
                    queue: NotificationQueue::new(),
                    pending_compaction: Vec::new(),
                }),
            }),
        }
    }

    /// `Weak` a la cola, para los callbacks y los jobs.
    pub(crate) fn queue_weak(&self) -> Weak<TreeBindingQueue> {
        Arc::downgrade(&self.queue)
    }

    /// Registra un binding bajo `widget`, compactando antes esa entrada.
    pub(crate) fn insert(&mut self, widget: WidgetId, shared: Arc<BindingShared>) {
        let entry = self.map.entry(widget).or_default();
        entry.retain(|shared| is_active(shared));
        entry.push(shared);
    }

    /// Olvida todos los bindings de `widget` (borrado del nodo): los cancela y
    /// retira sus jobs de la cola. Las suscripciones se sueltan fuera de locks.
    pub(crate) fn forget_widget(&mut self, widget: WidgetId) {
        let Some(shareds) = self.map.remove(&widget) else {
            return;
        };
        let mut subs = Vec::new();
        for shared in &shareds {
            if let Some(sub) = cancel_shared(shared) {
                subs.push(sub);
            }
        }
        let removed = {
            let mut inner = self.queue.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut removed = Vec::new();
            for shared in &shareds {
                if let Some(notif) = inner.queue.remove(shared.job_token) {
                    removed.push(notif);
                }
            }
            removed
        };
        // Los jobs retirados se sueltan FUERA del lock de la cola (R03 §A.1).
        drop(removed);
        drop(subs);
    }

    /// Extrae el lote de jobs del árbol y compacta las entradas pendientes.
    pub(crate) fn take_batch(&mut self) -> Vec<Notif> {
        let (batch, pending) = {
            let mut inner = self.queue.inner.lock().unwrap_or_else(|p| p.into_inner());
            (
                inner.queue.take_batch(),
                mem::take(&mut inner.pending_compaction),
            )
        };
        for widget in pending {
            self.compact(widget);
        }
        batch
    }

    /// Cantidad de bindings activos (diagnóstico barato).
    pub(crate) fn active_count(&self) -> usize {
        self.map
            .values()
            .flatten()
            .filter(|shared| is_active(shared))
            .count()
    }

    /// Entradas canceladas aún retenidas en el mapa (diagnóstico de tests).
    #[cfg(test)]
    pub(crate) fn cancelled_retained(&self) -> usize {
        self.map
            .values()
            .flatten()
            .filter(|shared| !is_active(shared))
            .count()
    }

    /// Longitud de la lista de compactación pendiente (diagnóstico de tests).
    #[cfg(test)]
    pub(crate) fn pending_compaction_len(&self) -> usize {
        self.queue
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending_compaction
            .len()
    }

    /// Jobs pendientes en la cola del árbol (diagnóstico de tests).
    #[cfg(test)]
    pub(crate) fn queued_len(&self) -> usize {
        self.queue
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .queue
            .len()
    }

    /// Compacta la entrada de `widget`: retiene solo las activas y elimina la
    /// entrada si queda vacía.
    fn compact(&mut self, widget: WidgetId) {
        let remove = if let Some(entry) = self.map.get_mut(&widget) {
            entry.retain(|shared| is_active(shared));
            entry.is_empty()
        } else {
            false
        };
        if remove {
            self.map.remove(&widget);
        }
    }
}

impl Drop for BindingRegistry {
    /// Destrucción del árbol: cancela todos los bindings, cierra la cola y
    /// libera los jobs pendientes (fuera del lock de la cola).
    fn drop(&mut self) {
        let mut subs = Vec::new();
        for shared in self.map.values().flatten() {
            if let Some(sub) = cancel_shared(shared) {
                subs.push(sub);
            }
        }
        let jobs = {
            let mut inner = self.queue.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.closed = true;
            let jobs = inner.queue.take_batch();
            let pending = mem::take(&mut inner.pending_compaction);
            drop(pending);
            jobs
        };
        drop(subs);
        drop(jobs);
    }
}

/// `true` si el binding sigue activo.
fn is_active(shared: &BindingShared) -> bool {
    matches!(
        *shared.state.lock().unwrap_or_else(|p| p.into_inner()),
        BindingState::Active(_)
    )
}

/// Transición `Active → Cancelled`: devuelve la suscripción retirada para que
/// el llamador la suelte FUERA de cualquier lock de binding o de cola.
fn cancel_shared(shared: &BindingShared) -> Option<Subscription> {
    let mut state = shared.state.lock().unwrap_or_else(|p| p.into_inner());
    match mem::replace(&mut *state, BindingState::Cancelled) {
        BindingState::Active(sub) => Some(sub),
        BindingState::Cancelled => None,
    }
}

/// Encola un job en la cola del árbol (orden de locks: cola→estado).
fn enqueue_binding_job(
    queue: &Weak<TreeBindingQueue>,
    shared: &Weak<BindingShared>,
    job_token: SubToken,
    job: ApplyJob,
) {
    let Some(queue) = queue.upgrade() else {
        return;
    };
    let displaced = {
        let mut inner = queue.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.closed {
            return;
        }
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let state = shared.state.lock().unwrap_or_else(|p| p.into_inner());
        if !matches!(*state, BindingState::Active(_)) {
            return;
        }
        drop(state);
        // `L_queue` deja de retener el job anterior: se devuelve para
        // soltarlo después de liberar el lock de la cola (R03 §A.1).
        inner.queue.push_versioned(job_token, Arc::new(job), 0).1
    };
    drop(displaced);
}

/// Tamaño de fuente por defecto (px lógicos) cuando el paint actual del widget
/// NO es [`Paint::Text`] al momento del `bind_text` (no hay nada que preservar).
const DEFAULT_TEXT_FONT_SIZE: f32 = 14.0;

/// Color por defecto (RGBA sRGB `0.0..=1.0`) cuando el paint actual del widget
/// NO es [`Paint::Text`] al momento del `bind_text`.
const DEFAULT_TEXT_COLOR: [f32; 4] = [0.1, 0.1, 0.12, 1.0];

/// (crate) Trabajo autocontenido de binding: muta el árbol en el hilo UI.
///
/// El closure captura el widget objetivo y TODO lo necesario para aplicar el
/// valor (no consulta la señal: el snapshot del valor viaja capturado), de
/// modo que [`apply_bindings`] puede ejecutarlo sin locks del núcleo reactivo
/// tomados y sin conocer la señal de origen.
///
/// El `Box` interior lleva `+ Sync` ADEMÁS de `+ Send` porque el job viaja por
/// el outbox como `Arc<dyn Any + Send + Sync>` (snapshot erasure de la cola de
/// notificaciones) y la coerción exige que el tipo concreto sea `Sync`.
/// Los jobs que construyen los `bind_*` solo capturan datos `Send + Sync`
/// (widget, valores preservados, `Arc` del hub), así que la promesa se cumple
/// por construcción.
pub(crate) struct ApplyJob(pub(crate) Box<dyn FnOnce(&mut WidgetTree) + Send + Sync>);

impl ApplyJob {
    /// (crate) Ejecuta el trabajo contra el árbol (SOLO hilo UI, tras el
    /// drain; ver la política de locks del módulo `runtime`).
    ///
    /// Si el widget objetivo ya no está en el árbol, el job se ignora en
    /// silencio (los jobs que construyen los `bind_*` hacen esa guardia).
    pub(crate) fn run(self, tree: &mut WidgetTree) {
        (self.0)(tree);
    }
}

/// Handle de un binding vivo entre un [`Signal`](super::signal::Signal) y un
/// widget.
///
/// Semántica de vida (DIFIERE del RAII de [`Subscription`]): descartar el
/// handle sin llamar [`cancel`](BindingHandle::cancel) NO cancela el binding.
/// El handle **no mantiene vivo el árbol** (solo guarda un `Weak` a su cola):
/// el binding muere cuando el nodo se elimina del árbol, cuando el árbol se
/// destruye o cuando se cancela explícitamente.
pub struct BindingHandle {
    /// Estado compartido del binding.
    shared: Arc<BindingShared>,
    /// Cola de jobs del árbol dueño (débil: no lo mantiene vivo).
    queue: Weak<TreeBindingQueue>,
}

impl BindingHandle {
    /// Widget vinculado.
    #[must_use]
    pub fn widget(&self) -> WidgetId {
        self.shared.widget
    }

    /// (test) Observador débil del estado compartido, para comprobar que la
    /// cancelación y el `Drop` del árbol lo liberan (U4).
    #[cfg(test)]
    pub(crate) fn shared_weak(&self) -> Weak<BindingShared> {
        Arc::downgrade(&self.shared)
    }

    /// Cancela el binding (idempotente).
    ///
    /// Bajo el `Mutex` del estado pasa `Active → Cancelled` y retira del árbol
    /// el job pendiente de este binding; la [`Subscription`] se suelta después,
    /// fuera de todo lock. Garantía de linealización: si devolvió `true`,
    /// ningún job de este binding se aplica después (aunque el lote ya haya
    /// salido de la cola, el job comprueba el estado).
    ///
    /// Retorna `true` solo en esa transición; `false` si ya estaba cancelado,
    /// si el nodo se borró o si el árbol se destruyó.
    pub fn cancel(&self) -> bool {
        let Some(sub) = cancel_shared(&self.shared) else {
            return false;
        };
        drop(sub);
        let removed = if let Some(queue) = self.queue.upgrade() {
            let mut inner = queue.inner.lock().unwrap_or_else(|p| p.into_inner());
            let removed = inner.queue.remove(self.shared.job_token);
            inner.pending_compaction.push(self.shared.widget);
            removed
        } else {
            None
        };
        // El job retirado se suelta FUERA del lock de la cola (R03 §A.1).
        drop(removed);
        true
    }
}

impl fmt::Debug for BindingHandle {
    /// Implementación manual: se reportan el token de la suscripción y el
    /// widget (el estado compartido no es `Debug`).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BindingHandle")
            .field("token", &self.shared.sub_token)
            .field("widget", &self.shared.widget)
            .finish_non_exhaustive()
    }
}

/// Vincula un [`Signal<T>`](Signal) al TEXTO de un widget
/// ([`Paint::Text`](crate::tree::Paint::Text)).
///
/// * Al bindear se aplica INMEDIATAMENTE el valor actual de la señal (sin
///   esperar drenaje) y en cada cambio posterior el texto se actualiza durante
///   `drain_ui` (valor consolidado: N sets → un solo apply).
/// * `T` se renderiza con [`fmt::Display`].
/// * La aplicación inicial preserva el estilo del `Paint::Text` actual. Cada
///   actualización posterior cambia SOLO `content` sobre el paint vigente,
///   preservando cualquier estilo aplicado después del bind (p. ej. por hot
///   reload). Si el paint inicial no es `Text`, se usan los defectos:
///   `font_size` 14.0, color `[0.1, 0.1, 0.12, 1.0]`, `family: None` (sans
///   serif del sistema) y `weight: None` (400).
/// * Cambiar el contenido SÍ puede invalidar el layout (el texto mide su
///   shaping): lo decide el árbol vía `set_paint` (spec §10).
///
/// # Panics
/// Si `widget` es un id obsoleto (contrato de [`WidgetTree`]).
pub fn bind_text<T>(tree: &mut WidgetTree, widget: WidgetId, signal: &Signal<T>) -> BindingHandle
where
    T: fmt::Display + Clone + PartialEq + Send + Sync + 'static,
{
    // (1) Capturar a bind-time lo preservado, ANTES de sobrescribir el paint:
    // leer después sería leer lo que nosotros mismos acabamos de escribir.
    let (font_size, color, family, weight) = match tree.paint(widget) {
        Paint::Text {
            font_size,
            color,
            family,
            weight,
            ..
        } => (*font_size, *color, family.clone(), *weight),
        _ => (DEFAULT_TEXT_FONT_SIZE, DEFAULT_TEXT_COLOR, None, None),
    };

    // (2) Valor INICIAL directo (sin drenaje): el widget pinta ya el estado
    // vigente de la señal en el mismo frame en que se construyó la UI.
    let initial = signal.get();
    tree.set_paint(
        widget,
        Paint::Text {
            content: initial.to_string(),
            font_size,
            color,
            family: family.clone(),
            weight,
        },
    );

    // (3) Suscripción: cada entrega (en el hilo UI, durante el drain) encola
    // un job con el texto nuevo. El estilo se lee al aplicar desde el paint
    // vigente para no restaurar valores capturados al montar sobre cambios
    // posteriores (por ejemplo, un hot apply). El job usa un token PROPIO
    // (distinto del token de la suscripción): si la señal cambia dos veces
    // antes de aplicar, la cola deduplica y queda UN job con el texto último.
    let tree_id = tree.id();
    let queue = tree.bindings_mut().queue_weak();
    let job_token = SubToken::next();
    // `new_cyclic` permite que el callback capture el `Weak<BindingShared>`
    // antes de que exista el `Arc` y que el estado se cree ya `Active(sub)`.
    let shared = Arc::new_cyclic(|shared_weak: &Weak<BindingShared>| {
        let shared_weak = shared_weak.clone();
        let queue_cb = queue.clone();
        let callback = move |value: &T| {
            let content = value.to_string();
            let family = family.clone();
            let job_weak = shared_weak.clone();
            let job = ApplyJob(Box::new(move |tree: &mut WidgetTree| {
                // Bajo el lock del estado solo se muta el árbol: linealiza la
                // cancelación con la aplicación del job.
                let Some(shared) = job_weak.upgrade() else {
                    return;
                };
                let state = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                if !matches!(*state, BindingState::Active(_)) {
                    return;
                }
                let widget = shared.widget;
                // Defensa de identidad: jamás aplicar sobre un árbol ajeno.
                if tree.id() != shared.tree {
                    return;
                }
                // Guardia de vigencia: el widget pudo salir del árbol entre
                // el encolado y la aplicación.
                if !tree.contains(widget) {
                    return;
                }
                match tree.paint(widget).clone() {
                    Paint::Text {
                        font_size,
                        color,
                        family,
                        weight,
                        ..
                    } => tree.set_paint(
                        widget,
                        Paint::Text {
                            content,
                            font_size,
                            color,
                            family,
                            weight,
                        },
                    ),
                    _ => tree.set_paint(
                        widget,
                        Paint::Text {
                            content,
                            font_size,
                            color,
                            family,
                            weight,
                        },
                    ),
                }
            }));
            enqueue_binding_job(&queue_cb, &shared_weak, job_token, job);
        };
        let subscription = signal.subscribe(callback);
        let sub_token = subscription.token();
        BindingShared {
            tree: tree_id,
            widget,
            sub_token,
            job_token,
            state: Mutex::new(BindingState::Active(subscription)),
        }
    });

    // (4) Registrar el estado compartido en el árbol y devolver el handle.
    tree.bindings_mut().insert(widget, Arc::clone(&shared));
    BindingHandle { shared, queue }
}

/// Vincula un [`Signal<[f32; 4]>`](Signal) al FONDO del widget
/// ([`Paint::Solid`](crate::tree::Paint::Solid)).
///
/// * Al bindear se aplica INMEDIATAMENTE el color actual de la señal y en cada
///   cambio posterior durante `drain_ui`.
/// * El `corner_radius` del nodo (fuente visual independiente de `Paint`)
///   NO se toca: vive en `WidgetData` y sobrevive a cualquier cambio de color.
/// * CAMBIO SOLO DE PAINT: el color no afecta el measure del nodo, así que
///   `set_paint` NO invalida el layout (spec §10): el frame se limita a
///   re-empaquetar la escena. La transición inicial de variante (p. ej. desde
///   `Paint::None`) sí ensucia el layout, como cualquier cambio de variante.
///
/// # Panics
/// Si `widget` es un id obsoleto (contrato de [`WidgetTree`]).
pub fn bind_background(
    tree: &mut WidgetTree,
    widget: WidgetId,
    signal: &Signal<[f32; 4]>,
) -> BindingHandle {
    // (1) Valor INICIAL directo. El radio del nodo no se toca: no forma parte
    // de `Paint` (vive en `WidgetData`).
    let initial = signal.get();
    tree.set_paint(widget, Paint::Solid { color: initial });

    // (2) Suscripción → job color-only (mismo patrón que `bind_text`).
    let tree_id = tree.id();
    let queue = tree.bindings_mut().queue_weak();
    let job_token = SubToken::next();
    let shared = Arc::new_cyclic(|shared_weak: &Weak<BindingShared>| {
        let shared_weak = shared_weak.clone();
        let queue_cb = queue.clone();
        let callback = move |value: &[f32; 4]| {
            let color = *value;
            let job_weak = shared_weak.clone();
            let job = ApplyJob(Box::new(move |tree: &mut WidgetTree| {
                let Some(shared) = job_weak.upgrade() else {
                    return;
                };
                let state = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                if !matches!(*state, BindingState::Active(_)) {
                    return;
                }
                let widget = shared.widget;
                if tree.id() != shared.tree {
                    return;
                }
                if !tree.contains(widget) {
                    return;
                }
                tree.set_paint(widget, Paint::Solid { color });
            }));
            enqueue_binding_job(&queue_cb, &shared_weak, job_token, job);
        };
        let subscription = signal.subscribe(callback);
        let sub_token = subscription.token();
        BindingShared {
            tree: tree_id,
            widget,
            sub_token,
            job_token,
            state: Mutex::new(BindingState::Active(subscription)),
        }
    });

    // (3) Registrar y devolver el handle.
    tree.bindings_mut().insert(widget, Arc::clone(&shared));
    BindingHandle { shared, queue }
}

/// Vincula un [`Signal<StyleSpec>`](StyleSpec) al estilo FlexBox del widget
/// ([`WidgetTree::set_style`](crate::tree::WidgetTree::set_style)).
///
/// * La señal viaja con [`StyleSpec`] (y NO con `taffy::Style`): el estilo de
///   taffy contiene `CompactLength` (puntero crudo interno) y NO es
///   `Send`/`Sync`, requisito del valor de un [`Signal`](Signal). La
///   traducción a `taffy::Style` ocurre SIEMPRE en el hilo UI: aquí al
///   bindear (valor inicial) y dentro del ApplyJob al aplicar cada cambio.
/// * Al bindear se aplica INMEDIATAMENTE el estilo actual de la señal y en
///   cada cambio posterior durante `drain_ui`.
/// * El estilo se REEMPLAZA completo en cada apply: lo que la [`StyleSpec`]
///   no especifique cae al default de taffy (`StyleSpec::to_taffy`).
/// * A diferencia de [`bind_background`], un cambio de estilo SÍ invalida el
///   layout (`set_style` limpia caches y sube `layout_dirty`): el resultado de
///   taffy puede cambiar (spec §10).
///
/// # Panics
/// Si `widget` es un id obsoleto (contrato de [`WidgetTree`]).
pub fn bind_style(
    tree: &mut WidgetTree,
    widget: WidgetId,
    signal: &Signal<StyleSpec>,
) -> BindingHandle {
    // (1) Valor INICIAL directo (el estilo se reemplaza completo: no hay
    // campos que preservar). La traducción a `taffy::Style` es aquí, hilo UI.
    let initial = signal.get().to_taffy();
    tree.set_style(widget, initial);

    // (2) Suscripción → job que captura la spec (Copy, `Send + Sync` por
    // construcción) y la traduce al aplicarla (hilo UI).
    let tree_id = tree.id();
    let queue = tree.bindings_mut().queue_weak();
    let job_token = SubToken::next();
    let shared = Arc::new_cyclic(|shared_weak: &Weak<BindingShared>| {
        let shared_weak = shared_weak.clone();
        let queue_cb = queue.clone();
        let callback = move |value: &StyleSpec| {
            let spec = *value;
            let job_weak = shared_weak.clone();
            let job = ApplyJob(Box::new(move |tree: &mut WidgetTree| {
                let Some(shared) = job_weak.upgrade() else {
                    return;
                };
                // Traducción fuera del lock de estado (pero en hilo UI).
                let style = spec.to_taffy();
                let state = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                if !matches!(*state, BindingState::Active(_)) {
                    return;
                }
                let widget = shared.widget;
                if tree.id() != shared.tree {
                    return;
                }
                if !tree.contains(widget) {
                    return;
                }
                tree.set_style(widget, style);
            }));
            enqueue_binding_job(&queue_cb, &shared_weak, job_token, job);
        };
        let subscription = signal.subscribe(callback);
        let sub_token = subscription.token();
        BindingShared {
            tree: tree_id,
            widget,
            sub_token,
            job_token,
            state: Mutex::new(BindingState::Active(subscription)),
        }
    });

    // (3) Registrar y devolver el handle.
    tree.bindings_mut().insert(widget, Arc::clone(&shared));
    BindingHandle { shared, queue }
}

/// Suscribe un valor arbitrario y ejecuta `apply` en el hilo UI tras
/// `drain_ui`. El valor inicial no se aplica: el consumidor debe montar el
/// widget con el snapshot inicial.
pub fn bind_with<T>(
    tree: &mut WidgetTree,
    widget: WidgetId,
    signal: &Signal<T>,
    apply: fn(&mut WidgetTree, WidgetId, &T),
) -> BindingHandle
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    bind_with_fn(tree, widget, signal, apply)
}

/// Variante de [`bind_with`] que conserva una función de aplicación con estado.
pub fn bind_with_fn<T>(
    tree: &mut WidgetTree,
    widget: WidgetId,
    signal: &Signal<T>,
    apply: impl Fn(&mut WidgetTree, WidgetId, &T) + Send + Sync + 'static,
) -> BindingHandle
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    let tree_id = tree.id();
    let queue = tree.bindings_mut().queue_weak();
    let job_token = SubToken::next();
    let apply = Arc::new(apply);
    let shared = Arc::new_cyclic(|shared_weak: &Weak<BindingShared>| {
        let shared_weak = shared_weak.clone();
        let queue_cb = queue.clone();
        let apply = Arc::clone(&apply);
        let callback = move |value: &T| {
            let value = value.clone();
            let job_weak = shared_weak.clone();
            let apply = Arc::clone(&apply);
            let job = ApplyJob(Box::new(move |tree: &mut WidgetTree| {
                let Some(shared) = job_weak.upgrade() else {
                    return;
                };
                let state = shared.state.lock().unwrap_or_else(|p| p.into_inner());
                if !matches!(*state, BindingState::Active(_))
                    || tree.id() != shared.tree
                    || !tree.contains(shared.widget)
                {
                    return;
                }
                apply(tree, shared.widget, &value);
            }));
            enqueue_binding_job(&queue_cb, &shared_weak, job_token, job);
        };
        let subscription = signal.subscribe(callback);
        BindingShared {
            tree: tree_id,
            widget,
            sub_token: subscription.token(),
            job_token,
            state: Mutex::new(BindingState::Active(subscription)),
        }
    });
    tree.bindings_mut().insert(widget, Arc::clone(&shared));
    BindingHandle { shared, queue }
}

/// Aplica al árbol los jobs de binding pendientes (DESPUÉS del drain; hilo
/// UI). Retorna `true` si aplicó al menos uno.
///
/// Extrae el lote completo de la cola del ÁRBOL y ejecuta cada job contra
/// `tree` SIN locks del núcleo reactivo ni de bindings tomados (el lote ya
/// salió de la cola). Los snapshots que no sean un [`ApplyJob`] se ignoran en
/// silencio. Los jobs vencidos cuyo widget ya no está en el árbol, o cuyo
/// binding se canceló, también se ignoran (guardias dentro del propio job).
///
/// `runtime` se conserva en la firma por compatibilidad: los bindings de sus
/// señales ya encolaron en la cola del árbol durante `runtime.drain()`. El
/// `outbox` genérico del hub NO se consume ni se vacía aquí.
pub fn apply_bindings(runtime: &StateRuntime, tree: &mut WidgetTree) -> bool {
    let _ = runtime;
    let batch = tree.bindings_mut().take_batch();
    if batch.is_empty() {
        return false;
    }

    // Fase 1 — downcast tipado: se clona el `Arc` de cada snapshot y los
    // originales mueren con el lote al terminar el bucle. Tras el bucle cada
    // job queda con UNA sola referencia fuerte, requisito de `Arc::try_unwrap`
    // (no hay extracción por valor desde `Notif`).
    let mut jobs = Vec::with_capacity(batch.len());
    for notif in batch {
        if let Ok(job) = Arc::clone(notif.snapshot()).downcast::<ApplyJob>() {
            jobs.push(job);
        }
    }

    // Fase 2 — extracción por valor y ejecución, ya sin el lote (ni locks).
    let mut applied = 0;
    for job in jobs {
        if let Ok(job) = Arc::try_unwrap(job) {
            job.run(tree);
            applied += 1;
        }
    }
    applied > 0
}

/// Drena el núcleo reactivo y aplica los bindings al árbol. Retorna `true` si
/// hubo trabajo (el motor debe re-layout / re-empaquetar escena / redraw).
///
/// El orden es fijo y documentado: PRIMERO `StateRuntime::drain` (entrega
/// notificaciones; los callbacks de los bindings ENCOLAN sus jobs en la cola
/// del árbol) y DESPUÉS [`apply_bindings`] (muta el árbol con los locks ya
/// sueltos). En un solo `drain_ui` queda cubierto el circuito completo
/// `set` → entrega → job → árbol. Este es el punto de drenaje que `app.rs`
/// invoca en el hilo UI antes de pintar el frame.
pub fn drain_ui(runtime: &StateRuntime, tree: &mut WidgetTree) -> bool {
    match runtime.drain_outcome() {
        // Rechazado (reentrante/busy/off-thread): no se tocó nada y no debe
        // aplicarse ningún binding encolado.
        DrainOutcome::Rejected(_) => false,
        outcome => {
            let delivered = matches!(outcome, DrainOutcome::Delivered { .. });
            let applied = apply_bindings(runtime, tree);
            delivered || applied
        }
    }
}

/// (test) Extrae el lote de jobs del árbol sin aplicarlo (para U4b).
#[cfg(test)]
pub(crate) fn take_tree_batch(tree: &mut WidgetTree) -> Vec<ApplyJob> {
    let batch = tree.bindings_mut().take_batch();
    let mut arcs = Vec::with_capacity(batch.len());
    for notif in batch {
        if let Ok(job) = Arc::clone(notif.snapshot()).downcast::<ApplyJob>() {
            arcs.push(job);
        }
    }
    // Tras el bucle el lote (y los `Arc` originales) ya murió: cada job queda
    // con una sola referencia fuerte y `try_unwrap` puede extraerlo por valor.
    let mut jobs = Vec::with_capacity(arcs.len());
    for job in arcs {
        if let Ok(job) = Arc::try_unwrap(job) {
            jobs.push(job);
        }
    }
    jobs
}

/// (test) Ejecuta un job extraído previamente (para U4b).
#[cfg(test)]
pub(crate) fn run_job(job: ApplyJob, tree: &mut WidgetTree) {
    job.run(tree);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::runtime::ReactiveHub;
    use crate::taffy::prelude::{Size, length};

    /// Hub aislado propio + runtime acoplado (mismo patrón que los tests
    /// hermanos): los tests corren en paralelo y cada uno usa un hub fresco
    /// para no robarse notificaciones entre sí ni contaminar el hub default.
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

    #[allow(clippy::ptr_arg)]
    fn apply_string(tree: &mut WidgetTree, id: WidgetId, value: &String) {
        tree.set_paint(
            id,
            Paint::Text {
                content: value.clone(),
                font_size: 14.0,
                color: DEFAULT_TEXT_COLOR,
                family: None,
                weight: None,
            },
        );
        GENERIC_APPLIES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    static GENERIC_APPLIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    #[test]
    fn bind_with_applies_latest_snapshot_and_respects_cancel_and_remove() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let id = tree.create_widget(Some(root), Style::default(), Paint::None);
        GENERIC_APPLIES.store(0, std::sync::atomic::Ordering::SeqCst);
        let signal = Signal::new_in(String::from("initial"), Arc::clone(&hub));
        let handle = bind_with(&mut tree, id, &signal, apply_string);
        assert!(matches!(tree.paint(id), Paint::None));

        signal.set(String::from("updated"));
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(text_content(&tree, id), "updated");
        assert_eq!(GENERIC_APPLIES.load(std::sync::atomic::Ordering::SeqCst), 1);

        handle.cancel();
        signal.set(String::from("cancelled"));
        let _ = drain_ui(&runtime, &mut tree);
        assert_eq!(text_content(&tree, id), "updated");
        assert_eq!(GENERIC_APPLIES.load(std::sync::atomic::Ordering::SeqCst), 1);

        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        let second = Signal::new_in(String::from("initial"), Arc::clone(&hub));
        let _binding = bind_with(&mut tree, other, &second, apply_string);
        tree.remove(other);
        second.set(String::from("removed"));
        let _ = drain_ui(&runtime, &mut tree);
        assert_eq!(GENERIC_APPLIES.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Color de un widget [`Paint::Solid`]; entra en pánico si el paint es de
    /// otra variante.
    fn solid_color(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
        match tree.paint(id) {
            Paint::Solid { color } => *color,
            other => panic!("se esperaba Paint::Solid, obtuve {other:?}"),
        }
    }

    /// Comprobación en tiempo de compilación de que `BindingHandle` es
    /// `Send + Sync` (el handle puede soltarse/cancelarse desde cualquier
    /// hilo: solo porta token, id y `Arc` del hub, todos `Send + Sync`).
    fn assert_send_sync<T: Send + Sync>(_: &T) {}

    /// 1. El valor INICIAL se pinta al momento del bind (sin drenar) con los
    ///    campos tipográficos preservados, y un cambio se aplica tras
    ///    `drain_ui`.
    #[test]
    fn bind_text_initial_and_on_drain() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        // Paint de texto PREVIO: bind_text debe preservar sus campos.
        let label = tree.create_widget(
            Some(root),
            Style::default(),
            Paint::Text {
                content: String::from("inicial"),
                font_size: 20.0,
                color: [0.9, 0.2, 0.1, 1.0],
                family: Some(String::from("mono")),
                weight: Some(600.0),
            },
        );

        let signal = Signal::new_in(String::from("hola"), hub);
        let handle = bind_text(&mut tree, label, &signal);
        assert_eq!(handle.widget(), label);
        assert_send_sync(&handle);

        // SIN drain: el valor inicial ya está pintado, con lo preservado.
        match tree.paint(label) {
            Paint::Text {
                content,
                font_size,
                color,
                family,
                weight,
            } => {
                assert_eq!(content, "hola", "valor inicial aplicado sin drenar");
                assert_eq!(*font_size, 20.0, "font_size preservado");
                assert_eq!(*color, [0.9, 0.2, 0.1, 1.0], "color preservado");
                assert_eq!(family.as_deref(), Some("mono"), "family preservada");
                assert_eq!(*weight, Some(600.0), "weight preservado");
            }
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }

        // Cambio → UN drain_ui → texto nuevo.
        assert!(signal.set(String::from("mundo")));
        assert!(drain_ui(&runtime, &mut tree), "había trabajo pendiente");
        assert_eq!(text_content(&tree, label), "mundo");
    }

    /// 2. Diez sets antes del drenaje se consolidan: la entrega deduplica y
    ///    el outbox deduplica por token → UN solo apply con el ÚLTIMO valor.
    #[test]
    fn ten_sets_coalesce() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);

        let signal = Signal::new_in(0_i32, hub);
        let _handle = bind_text(&mut tree, label, &signal);

        for n in 1..=10 {
            signal.set(n);
        }
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(
            text_content(&tree, label),
            "10",
            "UNA entrega consolidada con el ÚLTIMO valor"
        );
    }

    /// 3. El binding de fondo preserva el corner_radius del Solid vigente y
    ///    un cambio SOLO de color NO invalida el layout (spec §10: sin
    ///    re-layout, solo re-escena).
    #[test]
    fn background_preserves_radius_and_skips_layout() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let panel = tree.create_widget(
            Some(root),
            Style::default(),
            Paint::Solid {
                color: [1.0, 0.0, 0.0, 1.0],
            },
        );
        tree.set_corner_radius(panel, 12.0);

        let signal = Signal::new_in([0.0, 0.0, 1.0, 1.0], hub);
        let _handle = bind_background(&mut tree, panel, &signal);
        assert_eq!(
            solid_color(&tree, panel),
            [0.0, 0.0, 1.0, 1.0],
            "valor inicial aplicado"
        );
        assert_eq!(
            tree.corner_radius(panel),
            Some(12.0),
            "corner_radius del nodo intacto"
        );

        tree.compute_layout(root, viewport());
        assert!(!tree.needs_layout(viewport()), "layout recién computado");

        assert!(signal.set([0.0, 1.0, 0.0, 1.0]));
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(
            solid_color(&tree, panel),
            [0.0, 1.0, 0.0, 1.0],
            "color nuevo aplicado"
        );
        assert_eq!(
            tree.corner_radius(panel),
            Some(12.0),
            "color nuevo, corner_radius intacto"
        );
        assert!(
            !tree.needs_layout(viewport()),
            "cambio SOLO de color NO recalcula el layout (spec §10)"
        );
    }

    /// 4. Un cambio de TEXTO (más largo) SÍ marca el layout como sucio: el
    ///    texto mide su shaping y el nodo puede cambiar de tamaño (spec §10).
    #[test]
    fn text_change_marks_layout_dirty() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);

        let signal = Signal::new_in(String::from("corto"), hub);
        let _handle = bind_text(&mut tree, label, &signal);
        tree.compute_layout(root, viewport());
        assert!(!tree.needs_layout(viewport()));

        assert!(signal.set(String::from("un texto bastante más largo que el primero")));
        assert!(drain_ui(&runtime, &mut tree));
        assert!(
            tree.needs_layout(viewport()),
            "cambiar el contenido del texto invalida el layout (spec §10)"
        );
    }

    /// 5. El binding de estilo aplica la spec inicial (traducida a
    ///    `taffy::Style`) al momento del bind —width y flex_shrink incluidos—
    ///    y un cambio SÍ marca el layout como sucio (spec §10).
    #[test]
    fn style_binding_marks_layout_dirty() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let panel = tree.create_widget(Some(root), Style::default(), Paint::None);

        let initial = StyleSpec {
            width: Some(100.0),
            height: Some(24.0),
            flex_shrink: Some(0.0),
        };
        let signal = Signal::new_in(initial, hub);
        let _handle = bind_style(&mut tree, panel, &signal);
        assert_eq!(
            tree.style(panel).size.width,
            length(100.0),
            "estilo inicial aplicado sin drenar"
        );
        assert_eq!(
            tree.style(panel).flex_shrink,
            0.0,
            "flex_shrink de la spec aplicado sin drenar"
        );

        tree.compute_layout(root, viewport());
        assert!(!tree.needs_layout(viewport()));

        signal.set(StyleSpec {
            width: Some(250.0),
            height: Some(24.0),
            flex_shrink: Some(0.0),
        });
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(tree.style(panel).size.width, length(250.0), "estilo nuevo");
        assert!(
            tree.needs_layout(viewport()),
            "set_style invalida el layout (spec §10)"
        );
    }

    /// 6. Al eliminar el widget, el registro PROPIO del árbol cancela sus
    ///    bindings: las suscripciones mueren por RAII, el registro queda sin
    ///    entrada y un set posterior no aplica nada (ni panica).
    #[test]
    fn remove_cancels_tree_bindings() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);

        let text = Signal::new_in(String::from("texto"), Arc::clone(&hub));
        let background = Signal::new_in([0.2, 0.4, 0.8, 1.0], Arc::clone(&hub));
        let _text_binding = bind_text(&mut tree, label, &text);
        let _background_binding = bind_background(&mut tree, label, &background);
        assert_eq!(text.subscriber_count(), 1);
        assert_eq!(background.subscriber_count(), 1);
        assert_eq!(tree.binding_count(), 2);

        // `remove` cancela los bindings del nodo en el registro del árbol.
        tree.remove(label);
        assert_eq!(text.subscriber_count(), 0, "suscripción de texto cancelada");
        assert_eq!(
            background.subscriber_count(),
            0,
            "suscripción de fondo cancelada"
        );
        assert_eq!(tree.binding_count(), 0, "registro sin bindings activos");

        // Set posterior: nadie recibe la entrega → nadie encola jobs → el
        // drenaje corre sin panic y sin tocar el widget muerto.
        assert!(text.set(String::from("nadie me lee")));
        assert!(background.set([1.0; 4]));
        let _ = drain_ui(&runtime, &mut tree);
    }

    /// 7. `cancel` es idempotente y detiene el binding: tras cancelar, un set
    ///    + drain deja el texto intacto.
    #[test]
    fn handle_cancel_is_idempotent_and_stops() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);

        let signal = Signal::new_in(String::from("vivo"), hub);
        let handle = bind_text(&mut tree, label, &signal);
        assert_eq!(text_content(&tree, label), "vivo");

        assert!(handle.cancel(), "la primera cancelación retira el binding");
        assert_eq!(signal.subscriber_count(), 0);

        assert!(signal.set(String::from("fantasma")));
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(
            text_content(&tree, label),
            "vivo",
            "binding cancelado: el texto no cambia"
        );

        assert!(!handle.cancel(), "cancel es idempotente");
    }

    /// 8. Sin cambios en ninguna señal, `drain_ui` no hizo nada: ni cola ni
    ///    outbox (el bind pinta el valor inicial directo, sin encolar).
    #[test]
    fn drain_ui_false_when_idle() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);

        let signal = Signal::new_in(0_i32, hub);
        let _handle = bind_text(&mut tree, label, &signal);

        assert!(!drain_ui(&runtime, &mut tree), "nada pendiente");
        assert!(
            !runtime.has_pending(),
            "sin cambios no queda cursor ni cola"
        );
    }

    /// 9. Dos bindings sobre el MISMO widget conviven en el registro (dos
    ///    suscripciones bajo el widget) y cada uno aplica su propiedad cuando
    ///    SU señal cambia. Como ambos reemplazan el `Paint` completo, el
    ///    último job aplicado gana (ver docs del módulo): aquí el texto manda
    ///    al final y el fondo queda observable mientras solo él cambió.
    #[test]
    fn two_bindings_same_widget() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);

        let counter = Signal::new_in(0_i32, Arc::clone(&hub));
        let tint = Signal::new_in([0.1, 0.2, 0.3, 1.0], Arc::clone(&hub));
        let _text_binding = bind_text(&mut tree, label, &counter);
        let _background_binding = bind_background(&mut tree, label, &tint);
        assert_eq!(counter.subscriber_count(), 1);
        assert_eq!(tint.subscriber_count(), 1);
        assert_eq!(
            tree.binding_count(),
            2,
            "dos suscripciones vivas bajo el MISMO widget"
        );

        // Cambia SOLO el texto: el fondo no encola job (su señal no cambió),
        // así que el texto es observable.
        assert!(counter.set(42));
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(
            text_content(&tree, label),
            "42",
            "binding de texto aplicado"
        );

        // Cambia SOLO el fondo: ahora el Solid es observable.
        assert!(tint.set([0.9, 0.8, 0.7, 1.0]));
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(
            solid_color(&tree, label),
            [0.9, 0.8, 0.7, 1.0],
            "binding de fondo aplicado (el paint vigente era Text)"
        );
        assert_eq!(
            tree.corner_radius(label),
            Some(0.0),
            "el radio del nodo conserva su default"
        );

        // Y el texto vuelve a ganar al cambiar de nuevo (último escritor).
        assert!(counter.set(7));
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(text_content(&tree, label), "7");
    }

    /// 10. Contrato M-01.4: un widget DETACHED vía `set_children` keep-alive
    ///     (vivo: `contains == true`, sin padre) conserva sus bindings, que
    ///     siguen aplicándose a su `WidgetData` — sin efecto visible en la
    ///     escena (la escena recorre desde la raíz), pero el estado del
    ///     widget sí recibe el apply. Solo un `remove` del árbol
    ///     o el drop del hub matan el binding.
    #[test]
    fn binding_on_detached_widget_still_applies() {
        let (hub, runtime) = isolated();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let panel = tree.create_widget(Some(root), Style::default(), Paint::None);
        let label = tree.create_widget(Some(panel), Style::default(), Paint::None);

        let signal = Signal::new_in(String::from("visible"), Arc::clone(&hub));
        let _binding = bind_text(&mut tree, label, &signal);
        assert_eq!(text_content(&tree, label), "visible");

        // Detach con keep-alive: quitar `label` de la lista de `panel`. El
        // nodo queda vivo (identidad y estado conservados), sin padre.
        tree.set_children(panel, &[]);
        assert!(tree.contains(label), "keep-alive: el detached sigue vivo");

        // El binding no fue olvidado (no hubo remove): la suscripción sigue.
        assert_eq!(signal.subscriber_count(), 1);

        // Set + drain_ui: el job se encola y el apply llega al WidgetData del
        // detached (el guard `tree.contains` del job NO lo descarta).
        assert!(signal.set(String::from("aplicado en detached")));
        assert!(
            drain_ui(&runtime, &mut tree),
            "hubo entrega + apply pendientes"
        );
        assert_eq!(
            text_content(&tree, label),
            "aplicado en detached",
            "contrato: detached = vivo; los bindings siguen aplicándose al WidgetData"
        );
    }
}
