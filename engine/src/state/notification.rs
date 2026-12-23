//! Cola de notificaciones pendientes del núcleo reactivo (spec §3.3).
//!
//! # Flujo general
//!
//! Los [`Signal`](super::signal) **no** modifican widgets directamente. Cuando un
//! valor cambia, cada suscriptor interesado se encola aquí una notificación que
//! transporta el snapshot del nuevo valor. El hilo UI, después del ciclo de
//! mutación, drena la cola completa con [`NotificationQueue::take_batch`] y
//! aplica los cambios a los widgets correspondientes (el receptor hace el
//! downcast tipado del snapshot).
//!
//! # Deduplicación
//!
//! Si el mismo suscriptor acumula N cambios antes del drenaje, la cola conserva
//! **una sola entrada** con el **último** snapshot: los valores intermedios son
//! irrelevantes porque el widget solo necesita el estado final. Esto evita
//! re-renderes redundantes y mantiene el orden FIFO por *primera* aparición del
//! token, de modo que el batch es determinista.
//!
//! # Type erasure
//!
//! La cola no conoce el tipo `T` del valor: los snapshots viajan como
//! `Arc<dyn Any + Send + Sync>` y el suscriptor receptor recupera el dato
//! concreto vía `downcast_ref::<T>()`.
//!
//! # Contador de saltos (`hop`) anti-livelock
//!
//! Cada notificación viaja con un contador de saltos (`hop`): cuántas
//! re-encoladas en cadena la produjeron. Un `set` externo normal estampa hop 0
//! (o el hop vigente del hilo). El drenador (módulo `runtime`) instala el hop
//! del item ENTREGADO + 1 mientras corre cualquier callback de entrega, así
//! que TODA escritura hecha durante una entrega —no solo la reevaluación de un
//! `Computed`— nace con ese hop + 1. El drenador descarta los items cuyo hop
//! supera [`HOP_LIMIT`]: es la protección contra ciclos INDIRECTOS de
//! Computeds/Effects que se re-encolan
//! mutuamente (p. ej. `A = f(B)`, `B = g(A)` con valores alternantes), donde
//! sin límite cada drain re-encolaría al otro para siempre (frames infinitos
//! al 100% CPU). El contador vive en un thread-local ([`CURRENT_HOP`]) porque
//! todo el flujo de encolado y entrega de un hub ocurre en un solo hilo a la
//! vez.

use std::any::Any;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use super::barrier::Origin;
use super::id::SubToken;

thread_local! {
    /// Hop VIGENTE del hilo: lo estampa el drenador antes de entregar cada
    /// item y lo incrementa el `Computed` alrededor de su `output.set`. Los
    /// items que se encolan mientras tanto nacen con este contador. Falso
    /// positivo de clippy 1.98 solo en target aarch64-linux-android: el
    /// initializer YA es const.
    #[allow(clippy::missing_const_for_thread_local)]
    pub(crate) static CURRENT_HOP: Cell<u32> = const { Cell::new(0) };
}

/// (crate) Hop vigente del hilo (lo que llevaría un item encolado AHORA).
pub(crate) fn current_hop() -> u32 {
    CURRENT_HOP.with(Cell::get)
}

/// (crate) Fija el hop vigente del hilo.
pub(crate) fn set_current_hop(hop: u32) {
    CURRENT_HOP.with(|cell| cell.set(hop));
}

/// Guard RAII del hop vigente: instala `hop` al crearse y RESTAURA el valor
/// anterior al soltarse (también durante un unwind). El drenador lo usa antes
/// de cada entrega y el `Computed` alrededor de su `output.set`.
pub(crate) struct HopGuard {
    /// Hop que había antes de la instalación; se restaura en `Drop`.
    previous: u32,
}

impl HopGuard {
    /// (crate) Instala `hop` como hop vigente del hilo.
    pub(crate) fn install(hop: u32) -> Self {
        let previous = current_hop();
        set_current_hop(hop);
        Self { previous }
    }
}

impl Drop for HopGuard {
    fn drop(&mut self) {
        set_current_hop(self.previous);
    }
}

/// Notificación pendiente: token del suscriptor + snapshot del valor que disparó el cambio
/// + contador de saltos (ver "Contador de saltos" en las docs del módulo)
/// + versión interna de la escritura (R03 §A.3; 0 para pushes sin versión).
pub struct Notif {
    token: SubToken,
    snapshot: Arc<dyn Any + Send + Sync>,
    hop: u32,
    /// Versión de la última escritura que produjo el snapshot. La usa la
    /// coalescencia para conservar el snapshot de MAYOR versión.
    version: u64,
    /// Escritura de la que deriva (módulo `barrier`).
    origin: Origin,
}

impl Notif {
    /// (crate) Crea una notificación con hop, versión y origen explícitos.
    fn new_versioned(
        token: SubToken,
        snapshot: Arc<dyn Any + Send + Sync>,
        hop: u32,
        version: u64,
        origin: Origin,
    ) -> Self {
        Self {
            token,
            snapshot,
            hop,
            version,
            origin,
        }
    }

    /// Token del suscriptor destinatario.
    pub fn token(&self) -> SubToken {
        self.token
    }

    /// Snapshot tipado-erasure del valor (el receptor hace downcast a T).
    pub fn snapshot(&self) -> &Arc<dyn Any + Send + Sync> {
        &self.snapshot
    }

    /// Contador de saltos de esta notificación (anti-livelock; ver módulo).
    pub fn hop(&self) -> u32 {
        self.hop
    }

    /// (crate) Versión de la escritura que produjo el snapshot (0 si el push
    /// no la estampó). La usan la coalescencia, la continuación del drenaje y
    /// los tests de coalescencia: no hay API pública nueva de versión
    /// entregada (R03 §A.3).
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// (crate) Escritura de la que deriva esta notificación.
    pub(crate) fn origin(&self) -> Origin {
        self.origin
    }
}

impl fmt::Debug for Notif {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notif")
            .field("token", &self.token)
            .field("hop", &self.hop)
            .field("version", &self.version)
            .field("snapshot", &"opaque snapshot")
            .finish()
    }
}

/// Cola FIFO de notificaciones pendientes, deduplicada por token.
///
/// - `order` guarda el orden de **primera aparición** de cada token.
/// - `entries` mapea token → notificación; un re-push **reemplaza** el snapshot
///   (queda el último) y **conserva** la posición original del token.
pub struct NotificationQueue {
    order: Vec<SubToken>,
    entries: HashMap<SubToken, Notif>,
}

impl NotificationQueue {
    /// Crea una cola vacía.
    pub fn new() -> Self {
        Self {
            order: Vec::new(),
            entries: HashMap::new(),
        }
    }

    /// Encola una notificación con versión 0. Retorna `true` si la cola estaba
    /// VACÍA (el llamador lo usa para decidir si despertar el event loop).
    ///
    /// Si el token ya estaba encolado, se conserva su posición y se reemplaza
    /// el snapshot por el último valor. El item nace con el hop VIGENTE del
    /// hilo ([`current_hop`]): ver "Contador de saltos" en las docs del módulo.
    ///
    /// `NotificationQueue` no tiene lock propio: el snapshot desplazado se
    /// suelta aquí dentro (al retornar) sin violar la garantía §A.1. Quien
    /// llame a la cola **bajo un lock del motor** (p. ej. `L_queue` o el lock
    /// de la cola de bindings) debe usar `push_versioned` y soltar el
    /// desplazado FUERA de ese lock.
    pub fn push(&mut self, token: SubToken, snapshot: Arc<dyn Any + Send + Sync>) -> bool {
        let (was_empty, displaced) =
            self.push_versioned_with_hop(token, snapshot, current_hop(), 0, Origin::current());
        drop(displaced);
        was_empty
    }

    /// (crate) Encola una notificación VERSIONADA (R03 §A.3) con el hop
    /// vigente del hilo. La coalescencia conserva la posición de la primera
    /// aparición y reemplaza el snapshot (y su hop) solo si `version` es
    /// **mayor o igual** que la de la entrada existente: el snapshot entregado
    /// es siempre el de la última escritura encolada.
    ///
    /// Retorna `(was_empty, displaced)`: `was_empty` indica si la cola estaba
    /// VACÍA antes del push y `displaced` es el snapshot que la cola dejó de
    /// retener (la entrada anterior o, si una versión menor se ignora, el
    /// snapshot ENTRANTE). El llamador debe soltarlo FUERA de `L_queue`
    /// (R03 §A.1: destrucción fuera de locks estructurales).
    pub(crate) fn push_versioned(
        &mut self,
        token: SubToken,
        snapshot: Arc<dyn Any + Send + Sync>,
        version: u64,
    ) -> (bool, Option<Arc<dyn Any + Send + Sync>>) {
        self.push_versioned_with_hop(token, snapshot, current_hop(), version, Origin::current())
    }

    /// Implementación común de todos los pushes. Devuelve el snapshot
    /// desplazado (ver [`push_versioned`](Self::push_versioned)) en vez de
    /// destruirlo bajo el lock del llamador.
    fn push_versioned_with_hop(
        &mut self,
        token: SubToken,
        snapshot: Arc<dyn Any + Send + Sync>,
        hop: u32,
        version: u64,
        origin: Origin,
    ) -> (bool, Option<Arc<dyn Any + Send + Sync>>) {
        let was_empty = self.entries.is_empty();
        let mut displaced = None;
        match self.entries.get_mut(&token) {
            Some(entry) => {
                // La entrega fusionada cubre las dos escrituras: responde por la
                // más antigua.
                entry.origin = entry.origin.oldest(origin);
                // Coalescencia por versión: una versión anterior NUNCA pisa
                // el snapshot de una escritura más nueva (el orden de la cola
                // por señal coincide con el de versiones).
                if version >= entry.version {
                    displaced = Some(std::mem::replace(&mut entry.snapshot, snapshot));
                    entry.hop = hop;
                    entry.version = version;
                } else {
                    // La escritura entrante se descarta: también sale al
                    // llamador para soltarse fuera del lock.
                    displaced = Some(snapshot);
                }
            }
            None => {
                // Primera aparición del token en este ciclo: fijar posición FIFO.
                let notif = Notif::new_versioned(token, snapshot, hop, version, origin);
                self.entries.insert(token, notif);
                self.order.push(token);
            }
        }
        (was_empty, displaced)
    }

    /// Extrae TODO el lote pendiente en orden de primera aparición y vacía la cola.
    pub fn take_batch(&mut self) -> Vec<Notif> {
        let batch: Vec<Notif> = self
            .order
            .iter()
            .filter_map(|token| self.entries.remove(token))
            .collect();
        self.order.clear();
        batch
    }

    /// (crate) Como [`take_batch`](Self::take_batch), solo con lo que deriva de
    /// escrituras hechas hasta `wave`, y a lo sumo `max` notificaciones: sacar y
    /// devolver una cola larga puede costar más que entregar una parte. El resto queda
    /// en la cola, en su orden.
    pub(crate) fn take_batch_until(&mut self, wave: u64, max: usize) -> Vec<Notif> {
        let mut batch = Vec::new();
        self.order.retain(|token| {
            if batch.len() >= max {
                return true;
            }
            let old = (self.entries.get(token)).is_some_and(|notif| notif.origin.wave <= wave);
            if old {
                batch.extend(self.entries.remove(token));
            }
            !old
        });
        batch
    }

    /// (crate) `true` si queda algo que deriva de escrituras hechas hasta `wave`.
    pub(crate) fn has_until(&self, wave: u64) -> bool {
        self.entries.values().any(|notif| notif.origin.wave <= wave)
    }

    /// Devuelve al FRENTE de la cola un lote que ya había sido extraído (R03
    /// §A.4: presupuesto agotado antes de empezar estos ítems).
    ///
    /// El lote conserva su orden y queda delante de lo encolado durante el
    /// drenaje. Si la cola ya contiene una notificación del MISMO token (una
    /// escritura hecha mientras se drenaba), ambas se fusionan en la posición
    /// del ítem devuelto conservando el snapshot de **mayor versión**, y la
    /// entrada posterior se elimina. Retorna las notificaciones descartadas
    /// por la fusión para que el llamador las suelte FUERA de `L_queue`.
    pub(crate) fn requeue_front(&mut self, front: Vec<Notif>) -> Vec<Notif> {
        if front.is_empty() {
            return Vec::new();
        }
        let mut order: Vec<SubToken> = front.iter().map(|notif| notif.token).collect();
        let mut discarded = Vec::new();
        for mut notif in front {
            if let Some(mut later) = self.entries.remove(&notif.token) {
                let origin = later.origin.oldest(notif.origin);
                // La escritura nueva gana el snapshot, pero conserva la posición del
                // ítem devuelto (era anterior).
                if later.version >= notif.version {
                    std::mem::swap(&mut notif, &mut later);
                }
                notif.origin = origin;
                discarded.push(later);
            }
            self.entries.insert(notif.token, notif);
        }
        // El resto de la cola (lo encolado durante el drenaje), en su orden. Solo hay
        // repetidos si algo se fusionó.
        if discarded.is_empty() {
            order.append(&mut self.order);
        } else {
            let front_tokens: HashSet<SubToken> = order.iter().copied().collect();
            order.extend((self.order.iter()).filter(|token| !front_tokens.contains(token)));
        }
        self.order = order;
        discarded
    }

    /// Quita la notificación de `token` (si existe) y su posición en `order`.
    ///
    /// Retorna la notificación retirada (con su snapshot) para que el llamador
    /// la suelte FUERA del lock que protege la cola. Lo usa el registro de
    /// bindings al cancelar para retirar el job pendiente del árbol.
    pub(crate) fn remove(&mut self, token: SubToken) -> Option<Notif> {
        let notif = self.entries.remove(&token)?;
        self.order.retain(|queued| *queued != token);
        Some(notif)
    }

    /// (crate) `true` si hay una notificación pendiente de `token`.
    pub(crate) fn contains(&self, token: SubToken) -> bool {
        self.entries.contains_key(&token)
    }

    /// Cantidad de notificaciones pendientes (distintas por token).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` si no hay notificaciones pendientes.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Default for NotificationQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for NotificationQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationQueue")
            .field("len", &self.len())
            .field("tokens", &self.order)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Token de prueba construido a partir de `next()` (el índice es solo para legibilidad).
    fn tok() -> SubToken {
        SubToken::next()
    }

    #[test]
    fn push_take_fifo_order() {
        let a = tok();
        let b = tok();
        let c = tok();

        let mut queue = NotificationQueue::new();
        // Tres tokens distintos, intercalados con repetición.
        queue.push(a, Arc::new(1_i32));
        queue.push(b, Arc::new(2_i32));
        queue.push(a, Arc::new(3_i32));
        queue.push(c, Arc::new(4_i32));
        queue.push(b, Arc::new(5_i32));

        let batch = queue.take_batch();
        assert_eq!(batch.len(), 3);
        assert_eq!(batch[0].token(), a);
        assert_eq!(batch[1].token(), b);
        assert_eq!(batch[2].token(), c);
        // La cola queda vacía tras el drenaje.
        assert_eq!(queue.len(), 0);
        assert!(queue.is_empty());
    }

    #[test]
    fn dedup_keeps_last_snapshot_and_first_position() {
        let a = tok();
        let b = tok();

        let mut queue = NotificationQueue::new();
        let v1 = Arc::new(1_i32);
        let v2 = Arc::new(2_i32);
        let v3 = Arc::new(3_i32);

        let was_empty_flags = Vec::from_iter([
            queue.push(a, v1.clone()),
            queue.push(b, v1.clone()),
            queue.push(a, v2.clone()),
            queue.push(a, v3.clone()),
            queue.push(b, v2.clone()),
        ]);

        // `was_empty` solo fue true en el primer push.
        assert_eq!(was_empty_flags, vec![true, false, false, false, false]);

        let batch = queue.take_batch();
        assert_eq!(batch.len(), 2);

        // Posición: A antes que B (orden de primera aparición).
        assert_eq!(batch[0].token(), a);
        assert_eq!(batch[1].token(), b);

        // Snapshots: A quedó con el último (v3), B con v2.
        assert_eq!(
            batch[0].snapshot().downcast_ref::<i32>(),
            Some(&3),
            "dedup debe conservar el ÚLTIMO snapshot"
        );
        assert_eq!(
            batch[1].snapshot().downcast_ref::<i32>(),
            Some(&2),
            "dedup debe conservar el ÚLTIMO snapshot"
        );
    }

    #[test]
    fn empty_batch_and_len() {
        let mut queue = NotificationQueue::new();
        assert!(queue.is_empty());
        assert_eq!(queue.len(), 0);

        let batch = queue.take_batch();
        assert!(batch.is_empty());

        queue.push(tok(), Arc::new("hola".to_string()));
        assert_eq!(queue.len(), 1);
        assert!(!queue.is_empty());
    }

    #[test]
    fn snapshots_share_arc() {
        let token = tok();
        let snapshot: Arc<dyn Any + Send + Sync> = Arc::new(42_i32);
        assert_eq!(Arc::strong_count(&snapshot), 1);

        let mut queue = NotificationQueue::new();
        queue.push(token, Arc::clone(&snapshot));
        assert_eq!(Arc::strong_count(&snapshot), 2);

        let batch = queue.take_batch();
        assert_eq!(batch.len(), 1);
        // La cola no clona datos: el Arc sigue compartido (2 referencias vivas).
        assert_eq!(Arc::strong_count(&snapshot), 2);
        assert_eq!(batch[0].snapshot().downcast_ref::<i32>(), Some(&42));
    }

    #[test]
    fn debug_output_mentions_tokens() {
        let a = tok();
        let b = tok();

        let mut queue = NotificationQueue::new();
        queue.push(a, Arc::new(1_i32));
        queue.push(b, Arc::new(2_i32));

        let debug = format!("{queue:?}");
        assert!(
            debug.contains("len") || debug.contains('2'),
            "el Debug debe incluir len; obtuvo: {debug}"
        );
        // Sin panic ante snapshots opacos.
        let notif_debug = format!("{:?}", queue.take_batch()[0]);
        assert!(notif_debug.contains("opaque snapshot"));
    }

    /// 6. El hop VIGENTE del hilo se estampa en los items encolados: con el
    ///    thread-local a cero (default) los items nacen con hop 0, y con
    ///    [`HopGuard::install`] activo nacen con el hop instalado. Al soltarse
    ///    el guard, el hop vigente se restaura y los items nuevos vuelven a 0.
    #[test]
    fn push_stamps_current_hop() {
        assert_eq!(current_hop(), 0, "default: hop vigente 0");

        let mut queue = NotificationQueue::new();
        let a = tok();
        let b = tok();
        let c = tok();

        queue.push(a, Arc::new(1_i32));
        let batch = queue.take_batch();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].hop(), 0, "sin guard, los items nacen con hop 0");

        {
            let _guard = HopGuard::install(7);
            assert_eq!(current_hop(), 7);
            queue.push(b, Arc::new(2_i32));
        }
        assert_eq!(
            current_hop(),
            0,
            "el Drop del guard restaura el valor previo"
        );

        queue.push(c, Arc::new(3_i32));
        let batch = queue.take_batch();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].token(), b);
        assert_eq!(
            batch[0].hop(),
            7,
            "el item encolado bajo el guard lleva hop 7"
        );
        assert_eq!(batch[1].token(), c);
        assert_eq!(batch[1].hop(), 0, "tras el guard, hop de nuevo 0");
    }

    /// 7. Coalescencia VERSIONADA (R03 §A.3): conserva la posición de la
    ///    primera aparición y solo reemplaza el snapshot si la versión nueva
    ///    es mayor o igual que la existente. Una versión MENOR no pisa una
    ///    escritura más nueva (el orden de la cola por señal coincide con el
    ///    de versiones).
    #[test]
    fn versioned_coalescence_keeps_highest_version_snapshot() {
        let a = tok();
        let b = tok();

        let mut queue = NotificationQueue::new();
        queue.push_versioned(a, Arc::new(1_i32), 5);
        queue.push_versioned(b, Arc::new(2_i32), 1);
        // Versión MENOR para `a`: se ignora (snapshot, hop y versión intactos).
        queue.push_versioned(a, Arc::new(9_i32), 3);

        let batch = queue.take_batch();
        assert_eq!(batch[0].token(), a, "posición de la PRIMERA aparición");
        assert_eq!(batch[0].version(), 5);
        assert_eq!(
            batch[0].snapshot().downcast_ref::<i32>(),
            Some(&1),
            "una versión menor no reemplaza el snapshot"
        );
        assert_eq!(batch[1].token(), b);

        // Misma versión (>=) o mayor: reemplaza el snapshot.
        queue.push_versioned(a, Arc::new(10_i32), 1);
        queue.push_versioned(a, Arc::new(11_i32), 2);
        queue.push_versioned(a, Arc::new(12_i32), 2);
        let batch = queue.take_batch();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].version(), 2);
        assert_eq!(
            batch[0].snapshot().downcast_ref::<i32>(),
            Some(&12),
            "gana el último snapshot de la versión más alta"
        );
    }

    /// 8. R03-A §A.1: la coalescencia devuelve al llamador el snapshot
    ///    desplazado (y el entrante cuando una versión menor se ignora) en vez
    ///    de destruirlo bajo el lock de la cola. Así el motor puede soltarlo
    ///    FUERA de `L_queue`.
    #[test]
    fn versioned_coalescence_returns_displaced_snapshot() {
        let token = tok();
        let mut queue = NotificationQueue::new();

        let first: Arc<dyn Any + Send + Sync> = Arc::new(1_i32);
        let (was_empty, displaced) = queue.push_versioned(token, Arc::clone(&first), 1);
        assert!(was_empty, "primer push: la cola estaba vacía");
        assert!(displaced.is_none(), "primer push no desplaza nada");
        assert_eq!(Arc::strong_count(&first), 2, "valor del test + cola");

        let second: Arc<dyn Any + Send + Sync> = Arc::new(2_i32);
        let (was_empty, displaced) = queue.push_versioned(token, Arc::clone(&second), 2);
        assert!(!was_empty, "la cola ya tenía el token");
        assert_eq!(
            Arc::strong_count(&first),
            2,
            "la cola soltó el snapshot viejo: solo quedan el valor del test y el desplazado"
        );
        let displaced = displaced.expect("la coalescencia devuelve el snapshot desplazado");
        assert_eq!(
            displaced.downcast_ref::<i32>(),
            Some(&1),
            "el desplazado es el snapshot ANTERIOR"
        );

        // Una versión menor se ignora: lo descartado es el snapshot ENTRANTE.
        let stale: Arc<dyn Any + Send + Sync> = Arc::new(9_i32);
        let (_, rejected) = queue.push_versioned(token, Arc::clone(&stale), 1);
        let rejected = rejected.expect("la versión menor se devuelve al llamador");
        assert_eq!(rejected.downcast_ref::<i32>(), Some(&9));
        drop(rejected);
        assert_eq!(
            Arc::strong_count(&stale),
            1,
            "la cola no retiene el snapshot de versión menor"
        );

        let batch = queue.take_batch();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].version(), 2);
        assert_eq!(batch[0].snapshot().downcast_ref::<i32>(), Some(&2));

        // El llamador controla cuándo se destruye el desplazado.
        drop(displaced);
        assert_eq!(
            Arc::strong_count(&first),
            1,
            "el desplazado muere cuando el llamador lo suelta"
        );
    }
}
