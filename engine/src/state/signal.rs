//! `Signal<T>`: valor observable con suscriptores (spec §3.1 del núcleo reactivo).
//!
//! Un `Signal` es la unidad mínima de estado reactivo: un valor compartible
//! (clon barato vía `Arc`) que notifica cambios a sus suscriptores **sin**
//! tocar widgets ni conocer plataformas. Es una capa independiente de wgpu /
//! winit / winit-event-loop: solo usa `std`.
//!
//! Cada señal admite además un *nombre de diagnóstico* opcional
//! (`set_name` / `name`) que DevTools muestra en el historial de cambios.
//!
//! Además de la suscripción tipada (`subscribe`), cada señal guarda una
//! *fábrica* de suscripción con callback erasure (`tracking::SubscribeErasedFn`,
//! cuyo callback recibe el snapshot como `&dyn Any`): es la pieza que permite
//! a `Computed`/`Effect` suscribirse a dependencias de tipos distintos en una
//! misma lista, registradas automáticamente por el rastreo (un `get` bajo un
//! contexto activo anota token + fábrica + hub).
//!
//! # Reglas del módulo
//!
//! 1. **`set` es hilo-seguro desde cualquier thread productor.** Los hilos
//!    (workers, red, audio…) pueden mutar la señal cuando quieran: el método
//!    solo escribe el valor y encola una notificación en el hub reactivo.
//!    Excepción: `set`/`update`/`dispatch` **desde un reductor** (otra sección
//!    `L_write`) entra en pánico con el diagnóstico de §A.2.
//! 2. **Los callbacks de suscriptores SOLO corren en el hilo UI, durante el
//!    drenaje del runtime.** El hilo que llama a `set` jamás ejecuta código de
//!    usuario; únicamente despierta al event loop.
//! 3. **Jamás se invoca un callback con locks del valor tomados.** El `RwLock`
//!    del valor se suelta antes de encolar, y el drenaje entrega el snapshot
//!    después de extraer el lote de la cola. Por eso un callback puede llamar
//!    a `get` / `set` / `update` (incluso sobre la misma señal) sin
//!    bloquearse; lo que encole se entregará en un drenaje posterior. La
//!    prohibición de escribir rige solo DENTRO de un reductor (§A.2), no en
//!    los callbacks de entrega.
//!
//! # Flujo completo: `set` → push → wake → drain → notify
//!
//! 1. `set(new)`: toma `L_write` (serializa escritores), compara y reemplaza
//!    el `Arc` bajo un lock breve de `L_value`; DENTRO de la sección
//!    incrementa `version` y encola `hub.enqueue(token, snapshot, version)`.
//!    Al soltar `L_write`, invoca los hooks con `hub.after_enqueue` (R03
//!    §A.1–§A.3).
//! 2. El encolado deduplica por versión en la cola del hub: si la cola pasó
//!    de vacía a pendiente, `after_enqueue` clona el hook de despertar fuera
//!    del lock y lo invoca, de modo que el event loop programe un nuevo
//!    frame.
//! 3. El hilo UI reacciona al despertar y llama al drenaje del runtime
//!    (`StateRuntime::drain`), que extrae TODO el lote sin locks tomados.
//! 4. Por cada notificación, el runtime busca el receptor registrado en
//!    `hub.delivery` para ese token. El receptor de esta señal (registrado
//!    UNA vez en `Signal::new_in`) hace downcast del snapshot a `T` y entrega
//!    sobre una **instantánea** de la lista (`L_struct` se suelta antes de
//!    invocar): cada entrada activa pasa por su punto de admisión y los
//!    callbacks admitidos corren en orden de registro, en el hilo UI
//!    (R03 §A.4).
//!
//! La cola deduplica por token: N cambios de la misma señal entre drenajes
//! producen **una sola entrega** con el **último** valor (los intermedios no
//! interesan al widget).
//!
//! # Por qué `get` clona
//!
//! El valor vive en un `RwLock<Arc<T>>` (R03 §A.6): `get` clona el `Arc` bajo
//! el read lock y suelta el lock, y recién entonces clona `T` y devuelve el
//! valor sin exponer ningún guard. Exponer el guard permitiría mantener el
//! lock vivo en manos del llamador, bloqueando `set` desde otros hilos
//! mientras tanto, y semántica de guard entre hilos es exactamente el tipo de
//! trampa que el núcleo reactivo quiere evitar. El diseño asume valores de UI
//! pequeños y baratos de clonar (flags, enums, estilos, texto corto); para
//! datos grandes se recomienda envolverlos en `Arc` dentro del propio `T`.
//!
//! # Por qué `update` clona ANTES de mutar
//!
//! Para decidir si hubo cambio hay que comparar, y comparar exige una copia
//! candidata. `update` toma `L_write` (serializa escritores de esa señal),
//! clona el candidato UNA vez y aplica `f` sobre él sin `L_value` tomado; al
//! terminar compara y publica. Esto compra dos propiedades: (a) no se sostiene
//! el lock del valor mientras corre código de usuario; (b) los `update` que no
//! alteran nada se descartan sin notificación ni wake. El costo es un clon por
//! llamada, aceptable para datos de UI.
//!
//! # Reentrancia y límites
//!
//! * `get` / `set` / `update` son seguros de llamar desde dentro de un
//!   callback: en el momento de la entrega no hay locks del valor ni de la
//!   cola tomados.
//! * **No se puede escribir desde un reductor** (R03 §A.2, D-R03-2): un
//!   `set`/`update`/`dispatch` sobre la misma u otra señal dentro de la
//!   sección `L_write` de cualquier señal entra en pánico con un diagnóstico
//!   antes de adquirir el siguiente `L_write`. Devolver el dato desde el
//!   reductor y escribir después.
//! * Los callbacks de suscriptores se invocan SIN `L_struct` tomado: se
//!   entrega sobre una instantánea (clon de la lista bajo `L_struct`, que se
//!   suelta de inmediato). Por eso `subscribe`, `subscriber_count` y
//!   `Subscription::cancel`/`Drop` son seguros incluso desde el callback de la
//!   MISMA señal: cancelar no espera a la invocación en curso y las altas/bajas
//!   afectan desde la admisión siguiente (R03 §A.4, E4–E6).
//! * La reentrada en la MISMA entrada desde su propio callback (p. ej. un
//!   drenaje anidado) se omite con un diagnóstico: `L_cb` no es reentrante.
//!
//! # Política de locks
//!
//! Igual que el resto del módulo `state`: todos los locks se recuperan del
//! poison con `unwrap_or_else(|poison| poison.into_inner())`. Si otro hilo
//! entró en pánico sosteniendo el lock, un motor de UI prefiere recuperar los
//! datos (estructuralmente siguen válidos) antes que propagar el pánico al
//! hilo UI.

use std::any::Any;
use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::io::Write as _;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};

use super::id::SubToken;
use super::runtime::{DeliveryCursor, ReactiveHub, Step, default_hub};
use super::subscriber::Subscription;
use super::tracking;
use super::write_gate::{Permit, Phase, WriteGate};

/// Mensaje EXACTO del rechazo de escritura desde un reductor (R03 §A.2). Es
/// parte del contrato de diagnóstico: los tests de aceptación lo comparan.
const REDUCER_WRITE_PANIC: &str = "engine::state: escritura de señal desde un \
    reductor (set/update/dispatch dentro de update/dispatch); ver contrato R03 §A.2";

thread_local! {
    /// Contador por hilo de secciones `L_write` activas (R03 §A.2, D-R03-2).
    /// Se incrementa al adquirir `L_write` de CUALQUIER señal y se restaura por
    /// guard también en unwind. Mientras sea > 0, cualquier `set`/`update`
    /// (y por tanto `dispatch` y el `output.set` de un `Computed::refresh`)
    /// se rechaza ANTES de adquirir el siguiente `L_write`.
    static WRITE_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Sección `L_write` en curso, con la marca de reductor del hilo.
///
/// En unwind el `Drop` corre igual y restaura el contador.
pub(crate) struct WriteSection<'a> {
    gate: &'a WriteGate,
    permit: Permit,
    /// Ver [`SignalInner::awaited`].
    awaited: &'a AtomicBool,
    token: SubToken,
    /// La marca es del hilo que entró: la sección no cambia de hilo.
    _thread: PhantomData<*const ()>,
}

impl<'a> WriteSection<'a> {
    /// Levanta la marca de reductor del hilo, con `L_write` recién tomado.
    fn entered<T: Clone + PartialEq + Send + Sync + 'static>(
        inner: &'a SignalInner<T>,
        permit: Permit,
    ) -> Self {
        WRITE_DEPTH.with(|depth| depth.set(depth.get().saturating_add(1)));
        Self {
            gate: &inner.write,
            permit,
            awaited: &inner.awaited,
            token: inner.token,
            _thread: PhantomData,
        }
    }

    /// Terminó el código de la aplicación: lo que sigue es publicar. `false` si un
    /// [`Signal::seize_write_section`] dejó sin efecto esta escritura.
    fn commit(&mut self) -> bool {
        match self.gate.commit(self.permit) {
            Some(permit) => {
                self.permit = permit;
                true
            }
            None => false,
        }
    }
}

impl Drop for WriteSection<'_> {
    fn drop(&mut self) {
        // Primero se libera `L_write` y recién después baja la marca.
        let left = self.gate.leave(self.permit);
        let _ = WRITE_DEPTH.try_with(|depth| depth.set(depth.get().saturating_sub(1)));
        // `SeqCst`, con `try_write_section`: o quien espera encuentra el lock ya libre, o
        // esta lectura ve que espera. A quien le quitaron la sección no le toca avisar.
        if left && self.awaited.load(Ordering::SeqCst) {
            announce_release(self.awaited, self.token);
        }
    }
}

/// Lo que dejó de usar un [`Signal::transact`]. Puede contener la última referencia a
/// un valor de la aplicación, y hay hilos que no deben ejecutar su `Drop`: decide
/// quien llama.
pub(crate) struct Retired<T> {
    /// El que estaba vigente al entrar.
    pub(crate) current: Arc<T>,
    /// El que se reemplazó, si `f` publicó otro. Es el mismo que `current`.
    pub(crate) replaced: Option<Arc<T>>,
    /// El que esperaba entrega en la cola.
    pub(crate) displaced: Option<Arc<dyn Any + Send + Sync>>,
}

/// Aviso de que se soltó un `L_write`. Corre en el hilo que lo soltó, también
/// durante un unwind: no debe bloquearse, entrar en pánico ni tocar señales.
pub(crate) type OnRelease = Box<dyn FnOnce() + Send>;

/// Quién espera que se suelte el `L_write` de cada señal. Es global, como los
/// nombres, para que una señal que nadie espera no pague más que una marca.
fn release_waiters() -> MutexGuard<'static, HashMap<SubToken, Vec<OnRelease>>> {
    static WAITERS: OnceLock<Mutex<HashMap<SubToken, Vec<OnRelease>>>> = OnceLock::new();
    WAITERS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[cold]
fn announce_release(awaited: &AtomicBool, token: SubToken) {
    let waiters = {
        let mut waiters = release_waiters();
        awaited.store(false, Ordering::SeqCst);
        waiters.remove(&token)
    };
    for on_release in waiters.into_iter().flatten() {
        on_release();
    }
}

/// `true` si el hilo actual está dentro de una sección `L_write` de cualquier
/// señal (reductor, `PartialEq` o `Clone` de `T`). El drenaje la consulta para
/// rechazar la reentrada desde un reductor (R03 §A.4).
pub(crate) fn inside_reducer() -> bool {
    WRITE_DEPTH.try_with(Cell::get).unwrap_or(0) > 0
}

/// Rechaza una escritura anidada ANTES de adquirir el siguiente `L_write`
/// (R03 §A.2, D-R03-2). El panic no se captura aquí: llega al llamador de
/// `set`/`update`/`dispatch` con el mensaje de diagnóstico del contrato.
fn reject_write_from_reducer() {
    if inside_reducer() {
        panic!("{REDUCER_WRITE_PANIC}");
    }
}

/// Callback de suscripción con erasure: el callback recibe el snapshot como
/// `&dyn Any` y hace su propio downcast. Es el tipo de argumento de la
/// fábrica [`tracking::SubscribeErasedFn`] (alias local para no repetir el
/// tipo complejo en la firma del closure).
pub(crate) type ErasedCallback = Box<dyn FnMut(&dyn Any) + Send>;

/// Callback de un suscriptor TIPADO (R03 §A.4): recibe el snapshot como `&T`.
/// Alias local para no repetir el tipo complejo en `Entry` ni en
/// `register_entry` (clippy `type_complexity`).
type TypedCallback<T> = Box<dyn FnMut(&T) + Send>;

/// Estado de una entrada de suscripción (R03 §A.4): solo `Active` admite.
const ACTIVE: u8 = 0;
/// Estado de una entrada cancelada: ninguna admisión posterior comienza.
const CANCELLED: u8 = 1;

/// Una suscripción dentro de la lista interna de la señal.
///
/// `state` es el punto de admisión atómico (cancel vs. entrega, `SeqCst`);
/// `cb` es `L_cb`, el mutex por entrada que serializa la invocación de SU
/// callback y que NUNCA se toma al cancelar (cancelar no espera).
///
/// Es `pub(crate)` porque [`snapshot_cursor`] (usado desde el registro de
/// entrega de la señal) aparece en su firma con visibilidad de crate.
pub(crate) struct Entry<T> {
    /// Identidad del suscriptor dentro de la lista (distinta del token de la
    /// señal).
    token: SubToken,
    /// `ACTIVE` o `CANCELLED` (lectura/escritura atómica, `SeqCst`).
    state: AtomicU8,
    /// `L_cb`: callback y exclusión de su invocación. `Mutex` (no `RwLock`):
    /// `FnMut` exige acceso exclusivo.
    cb: Mutex<TypedCallback<T>>,
}

/// Lista interna de suscriptores de una señal (R03 §A.1, `L_struct`). El `Arc`
/// permite a los handles de cancelación referenciarla por `Weak`.
type SharedEntries<T> = Arc<Mutex<Vec<Arc<Entry<T>>>>>;

thread_local! {
    /// Entradas cuya invocación ya está en curso en ESTE hilo. Se identifican
    /// por la dirección del `Arc<Entry>`: si una entrega alcanza una entrada
    /// que el hilo ya está invocando (drenaje anidado en el mismo hilo), la
    /// omite con diagnóstico en vez de autobloquearse en `L_cb`.
    static IN_FLIGHT: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Marca de invocación en curso para el `thread_local IN_FLIGHT`. Se retira en
/// `Drop`, también si el callback paniquea (el `catch_unwind` por invocación es
/// A-U4; aquí solo se evita dejar la marca pegada tras unwind).
struct InFlightGuard {
    key: usize,
}

impl InFlightGuard {
    fn enter(key: usize) -> Self {
        IN_FLIGHT.with(|stack| stack.borrow_mut().push(key));
        Self { key }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let _ = IN_FLIGHT.try_with(|stack| {
            if let Ok(mut stack) = stack.try_borrow_mut()
                && let Some(index) = stack.iter().rposition(|key| *key == self.key)
            {
                let _ = stack.remove(index);
            }
        });
    }
}

/// `true` si el hilo actual ya está invocando la entrada `key`.
fn already_invoking(key: usize) -> bool {
    IN_FLIGHT
        .try_with(|stack| stack.borrow().contains(&key))
        .unwrap_or(false)
}

/// Registra un callback en la lista interna (sección breve de `L_struct`) y
/// retorna su token de suscriptor. Orden de registro preservado.
fn register_entry<T>(list: &Mutex<Vec<Arc<Entry<T>>>>, callback: TypedCallback<T>) -> SubToken
where
    T: 'static,
{
    let token = SubToken::next();
    let entry = Arc::new(Entry {
        token,
        state: AtomicU8::new(ACTIVE),
        cb: Mutex::new(callback),
    });
    list.lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .push(entry);
    token
}

/// Cancela por token (R03 §A.4): marca `CANCELLED` (`SeqCst`) y retira la
/// entrada de `L_struct` a una local, que se suelta FUERA del lock. No toma
/// `L_cb`, no espera a la invocación en curso. `true` si estaba activa.
fn cancel_entry<T>(list: &Mutex<Vec<Arc<Entry<T>>>>, token: SubToken) -> bool {
    // (1) Marca de cancelación ANTES de tocar la estructura: desde la
    // escritura `SeqCst` ninguna admisión posterior puede comenzar, aunque el
    // retiro de `L_struct` espere un instante a otra alta/baja.
    let entry = {
        let guard = list.lock().unwrap_or_else(|poison| poison.into_inner());
        guard.iter().find(|entry| entry.token == token).cloned()
    };
    let Some(entry) = entry else {
        return false;
    };
    let was_active = entry.state.swap(CANCELLED, Ordering::SeqCst) == ACTIVE;
    // (2) Retiro de la estructura en una sección breve; la entrada sale a una
    // variable local y sus capturas se liberan al soltarla, FUERA de `L_struct`
    // (la última `Arc` puede caer aquí o al terminar una instantánea en vuelo).
    let removed = {
        let mut guard = list.lock().unwrap_or_else(|poison| poison.into_inner());
        guard
            .iter()
            .position(|entry| entry.token == token)
            .map(|index| guard.remove(index))
    };
    drop(removed);
    was_active
}

/// Cursor de entrega sobre una instantánea FIJA de la lista de una señal
/// (R03 §A.4). Se crea al empezar a entregar una notificación: clona
/// `Vec<Arc<Entry>>` bajo `L_struct` y suelta el lock, de modo que las altas y
/// bajas posteriores no alteran esta entrega.
struct SnapshotCursor<T: Clone + PartialEq + Send + Sync + 'static> {
    /// Snapshot tipado-erasure del valor entregado. El cursor lo posee para
    /// sobrevivir como cursor pendiente entre drenajes sin clonar `T`.
    snapshot: Arc<dyn Any + Send + Sync>,
    /// Instantánea de entradas fijada al crear el cursor.
    entries: Vec<Arc<Entry<T>>>,
    /// Referencia débil a la lista de la señal (`L_struct`): permite retirar
    /// una entrada cuyo callback paniqueó (R03 §A.5) sin que el cursor
    /// mantenga viva la señal.
    list: Weak<Mutex<Vec<Arc<Entry<T>>>>>,
    /// Token de la SEÑAL (no del suscriptor): nombre de diagnóstico en el
    /// aviso de panic.
    signal_token: SubToken,
    /// Siguiente entrada por admitir/invocar.
    index: usize,
    /// Versión de la notificación que se está entregando.
    version: u64,
    /// Piso de entrega de la señal (ver [`Signal::discard_deliveries_before`]):
    /// si `version` queda por debajo, lo que falta entregar se descarta.
    floor: Arc<AtomicU64>,
}

impl<T: Clone + PartialEq + Send + Sync + 'static> SnapshotCursor<T> {
    /// Toma la instantánea de la lista y la fija para este cursor.
    fn new(
        list: &SharedEntries<T>,
        signal_token: SubToken,
        snapshot: Arc<dyn Any + Send + Sync>,
        version: u64,
        floor: Arc<AtomicU64>,
    ) -> Self {
        let entries = {
            let guard = list.lock().unwrap_or_else(|poison| poison.into_inner());
            guard.clone()
        };
        Self {
            snapshot,
            entries,
            list: Arc::downgrade(list),
            signal_token,
            index: 0,
            version,
            floor,
        }
    }
}

/// (crate) Crea el cursor de entrega de una señal a partir del snapshot
/// erasure de la notificación (R03 §A.4). La instantánea de entradas queda
/// tomada en este instante.
pub(crate) fn snapshot_cursor<T>(
    list: &SharedEntries<T>,
    signal_token: SubToken,
    snapshot: Arc<dyn Any + Send + Sync>,
    version: u64,
    floor: Arc<AtomicU64>,
) -> Box<dyn DeliveryCursor>
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    Box::new(SnapshotCursor::new(
        list,
        signal_token,
        snapshot,
        version,
        floor,
    ))
}

impl<T: Clone + PartialEq + Send + Sync + 'static> DeliveryCursor for SnapshotCursor<T> {
    /// Avanza UNA entrada: aplica su punto de admisión (con `L_cb` tomado) y,
    /// si sigue `Active`, invoca el callback una vez. Las canceladas y las
    /// reentrantes se saltan; al agotar la instantánea retorna `Done`.
    fn step(&mut self) -> Step {
        if self.index >= self.entries.len() {
            return Step::Done;
        }
        // Entrega invalidada: el valor es anterior al piso de la señal.
        if self.version < self.floor.load(Ordering::SeqCst) {
            self.index = self.entries.len();
            return Step::Done;
        }
        let entry = Arc::clone(&self.entries[self.index]);
        self.index += 1;
        let Some(value) = self.snapshot.downcast_ref::<T>() else {
            // Erasure incoherente: no hay nada que entregar.
            self.index = self.entries.len();
            return Step::Done;
        };
        if invoke_entry(&entry, value, &self.list, self.signal_token) {
            Step::Invoked
        } else {
            Step::Skipped
        }
    }

    fn is_done(&self) -> bool {
        self.index >= self.entries.len()
    }
}

/// Invoca UNA entrada de la instantánea aplicando el punto de admisión.
///
/// Toma `L_cb` de la entrada (bloqueante, poison recuperado; la cancelación NO
/// lo toma) y comprueba `state == ACTIVE` con `L_cb` tomado (`SeqCst`). Si el
/// hilo ya está invocando esa misma entrada (drenaje anidado), la omite con
/// diagnóstico. Retorna `true` solo si el callback corrió.
///
/// R03 §A.5: el callback corre bajo `catch_unwind` DENTRO del guard de `L_cb`,
/// de modo que un panic de código de usuario no envenena el mutex. Tras el
/// primer panic la entrada se marca `CANCELLED`, se retira de `L_struct` (vía
/// [`cancel_entry`], con el `Weak` de la lista) y se emite un diagnóstico con
/// el token del suscriptor y el nombre registrado de la señal; el resto de la
/// instantánea y del lote continúa (el drenaje nunca se desenrolla).
fn invoke_entry<T: Clone + PartialEq + Send + Sync + 'static>(
    entry: &Arc<Entry<T>>,
    value: &T,
    list: &Weak<Mutex<Vec<Arc<Entry<T>>>>>,
    signal_token: SubToken,
) -> bool {
    let key = Arc::as_ptr(entry) as usize;
    if already_invoking(key) {
        let _ = writeln!(
            std::io::stderr(),
            "engine::state: entrega reentrante de la misma suscripción \
             omitida (token = {:?}, hilo = {:?})",
            entry.token,
            std::thread::current().id()
        );
        return false;
    }
    let mut callback = entry.cb.lock().unwrap_or_else(|poison| poison.into_inner());
    // Punto de admisión: con `L_cb` tomado, la lectura `SeqCst` decide si
    // esta invocación puede comenzar (R03 §A.4).
    if entry.state.load(Ordering::SeqCst) != ACTIVE {
        drop(callback);
        return false;
    }
    let _in_flight = InFlightGuard::enter(key);
    // El panic se captura ANTES de soltar `L_cb`: el mutex no queda envenenado
    // y la invocación cuenta como ejecutada (`Step::Invoked`).
    let outcome = catch_unwind(AssertUnwindSafe(|| (callback)(value)));
    if outcome.is_err() {
        // Desde esta escritura `SeqCst` ninguna admisión posterior comienza.
        entry.state.store(CANCELLED, Ordering::SeqCst);
    }
    drop(callback);
    if outcome.is_err() {
        // Retiro de `L_struct` FUERA de `L_cb`; la entrada removida se libera
        // fuera del lock estructural (dentro de `cancel_entry`).
        if let Some(list) = list.upgrade() {
            let _ = cancel_entry(&list, entry.token);
        }
        let name = registered_name(&signal_token);
        let _ = writeln!(
            std::io::stderr(),
            "engine::state: panic en callback de suscriptor; suscripción \
             cancelada (suscriptor = {:?}, señal = {:?}, nombre = {:?}, \
             hilo = {:?}); ver contrato R03 §A.5",
            entry.token,
            signal_token,
            name,
            std::thread::current().id()
        );
    }
    true
}

/// Registro global de nombres de señales (DevTools los muestra en el
/// historial de cambios). Clave: token de la señal; valor: nombre registrado.
///
/// Los tokens son únicos por señal, así que nunca colisionan entre señales.
/// La entrada se retira en `SignalInner::drop`: no sobrevive a la señal que la
/// registró (evita un leak por cada señal nombrada).
static NAMES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<SubToken, String>>> =
    std::sync::OnceLock::new();

/// Acceso único al registro de nombres (inicialización perezosa: el mapa solo
/// existe si alguien registra o consulta un nombre).
fn names_registry() -> &'static std::sync::Mutex<std::collections::HashMap<SubToken, String>> {
    NAMES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// (crate) Nombre registrado de una señal por su token (DevTools).
pub(crate) fn registered_name(token: &SubToken) -> Option<String> {
    names_registry()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(token)
        .cloned()
}

/// (test) Cantidad de nombres registrados actualmente. Permite verificar que
/// el registro global no filtra entradas de señales dropeadas.
#[cfg(test)]
pub(crate) fn names_len_for_test() -> usize {
    names_registry()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .len()
}

/// Valor observable y compartible (clon barato vía `Arc`).
///
/// Requisitos de `T`:
///
/// * `Clone`: `get` clona el valor y cada cambio publica un snapshot propio.
/// * `PartialEq`: `set` / `update` saltan la notificación si el valor no
///   cambió realmente.
/// * `Send + Sync + 'static`: el snapshot cruza hilos como
///   `Arc<dyn Any + Send + Sync>` hasta el drenaje en el hilo UI.
///
/// Clonar el `Signal` comparte el MISMO estado interno: escribir desde
/// cualquier clon notifica a los suscriptores registrados sobre cualquiera de
/// ellos. Para las reglas de hilos y el flujo completo, ver las docs del
/// módulo.
///
/// # Vida de los suscriptores y señales dropeadas
///
/// Un [`Subscription`] guarda solo una referencia **débil** a la lista de
/// suscriptores: no mantiene viva la señal ni sus callbacks. Cuando el último
/// clon de la señal se dropea, la lista (y los callbacks registrados con
/// `subscribe`) se libera con ella; cancelar después es un no-op silencioso
/// (`Subscription::cancel` retorna `false`).
///
/// Consecuencia observable en el grafo reactivo: si una señal fuente muere, los
/// `Computed` que se habían suscrito a ella dejan de recibir notificaciones y
/// se quedan con el último valor calculado (*stale*) — ya no hay quien los
/// despierte. La política de descarte / reconstrucción de esos `Computed` vive
/// en la documentación de `computed.rs`.
#[derive(Clone)]
pub struct Signal<T: Clone + PartialEq + Send + Sync + 'static> {
    /// Estado interno compartido por todos los clones del handle.
    inner: Arc<SignalInner<T>>,
}

/// Referencia débil a un [`Signal`], que no mantiene vivo su estado.
///
/// `upgrade` devuelve un handle si todavía existe al menos un `Signal`
/// fuerte. Es útil para registros de larga vida que necesitan observar una
/// señal mientras su dueño la conserva, sin convertir ese registro en dueño.
pub struct WeakSignal<T: Clone + PartialEq + Send + Sync + 'static> {
    inner: Weak<SignalInner<T>>,
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Clone for WeakSignal<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Weak::clone(&self.inner),
        }
    }
}

/// Estado interno compartido de un `Signal`.
struct SignalInner<T: Clone + PartialEq + Send + Sync + 'static> {
    /// Puntero al valor vigente (R03 §A.1, §A.6). El `Arc` se clona o
    /// reemplaza bajo un lock breve y NUNCA se sostiene mientras corre código
    /// de usuario: `get` clona el `Arc` y clona `T` fuera; las escrituras
    /// reemplazan el puntero y comparten el mismo `Arc` con la notificación.
    value: RwLock<Arc<T>>,
    /// `L_write`: serializa `set`, `update` y `dispatch` de esta señal
    /// (R03 §A.1–§A.2). Bajo él corren el reductor, el `PartialEq` y el
    /// `Clone` de `T` (excepción explícita del contrato), y mientras corren se le
    /// puede quitar a esa escritura ([`Signal::seize_write_section`]). No protege
    /// datos: un pánico no deja nada que recuperar.
    write: WriteGate,
    /// Veces que se quitó o reemplazó todo lo anterior. Una escritura que empezó con otro
    /// número no se aplica, tampoco si todavía esperaba su turno.
    resets: AtomicU64,
    /// Alguien encontró `L_write` tomado y espera el aviso de que se soltó
    /// ([`Signal::try_write_section`]). Se escribe con [`release_waiters`] tomado.
    awaited: AtomicBool,
    /// +1 por cada cambio REAL desde la creación (tests/diagnóstico).
    /// `Relaxed`: la decisión de notificar no depende de este contador, y la
    /// sincronización real la hacen los locks de valor y de cola. `Arc` porque
    /// lo comparten las dependencias rastreadas, que no retienen la señal.
    version: Arc<AtomicU64>,
    /// Primera versión que todavía se puede entregar a suscriptores. Solo sube
    /// ([`Signal::discard_deliveries_before`]); en `0` no descarta nada. `Arc`
    /// porque lo comparten los cursores de entrega, que no retienen la señal.
    delivery_floor: Arc<AtomicU64>,
    /// Marca de dato sensible (ver [`Signal::mark_sensitive`]). Solo pasa de
    /// `false` a `true`: vive y muere con la señal, sin registro global.
    sensitive: AtomicBool,
    /// Identidad de la señal para la cola del hub (dedup por señal: N sets
    /// entre drenajes = UNA entrega con el último valor).
    token: SubToken,
    /// Suscriptores. `Arc` (y no mutex plano) para que `subscribe` pueda
    /// capturar el mutex en el closure de cancelación RAII de cada handle
    /// —por `Weak`, de modo que el handle no retiene la lista—, que puede
    /// soltarse en cualquier hilo. `L_struct`: solo alta, baja e instantánea;
    /// nunca se sostiene durante un callback (R03 §A.1/§A.4).
    list: SharedEntries<T>,
    /// Fábrica de suscripciones con callback erasure: la que el rastreo
    /// automático guarda como dependencia para que Computed/Effect se
    /// suscriban sin conocer `T`. Captura el `Arc` de la lista (factory →
    /// list, NUNCA factory → inner): no hay ciclo de Arcs. Los handles de
    /// cancelación que produce guardan la lista por `Weak`.
    factory: tracking::SubscribeErasedFn,
    /// Hub compartido: cola de pendientes + hook de despertar + registro de
    /// entrega por token.
    hub: Arc<ReactiveHub>,
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Drop for SignalInner<T> {
    /// Retira el receptor de entrega del hub y el nombre de diagnóstico del
    /// registro global cuando la señal muere. Tras soltar la señal no queda
    /// nada que pueda encolar su token, ni ninguna entrada de `NAMES` viva:
    /// las notificaciones ya pendientes se ignoran en silencio durante el
    /// drenaje (comportamiento documentado del runtime para tokens sin
    /// receptor).
    fn drop(&mut self) {
        self.hub
            .delivery
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&self.token);
        // El nombre solo tiene sentido mientras viva la señal (DevTools): sin
        // esta retirada cada señal nombrada dejaría un String huérfano en el
        // registro global.
        names_registry()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&self.token);
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Signal<T> {
    /// Crea una señal sobre el hub por defecto del proceso.
    ///
    /// Los cambios se encolan en la cola compartida con cualquier otro
    /// `Signal::new` y los entrega el runtime que drena ese hub
    /// (`StateRuntime::new`).
    #[must_use]
    pub fn new(value: T) -> Self {
        Self::new_in(value, default_hub())
    }

    /// Crea un handle débil que no mantiene viva esta señal.
    #[must_use]
    pub fn downgrade(&self) -> WeakSignal<T> {
        WeakSignal {
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Crea una señal sobre un hub explícito (tests / aislamiento / embedding).
    ///
    /// Es `pub(crate)` porque `ReactiveHub` es `pub(crate)`: exponerlo en una
    /// firma pública sería "private type in public interface" (E0446).
    #[must_use]
    pub(crate) fn new_in(value: T, hub: Arc<ReactiveHub>) -> Self {
        // La lista se crea primero: la fábrica erasure captura SU `Arc`
        // (factory → list, no factory → inner), así que suscribirse desde
        // una dependencia rastreada no forma ningún ciclo de Arcs.
        let list: SharedEntries<T> = Arc::new(Mutex::new(Vec::new()));

        // Fábrica erasure: registra el callback en la MISMA lista que
        // `subscribe` (misma política de poison, mismo orden de entrega) y
        // retorna el handle RAII equivalente. La entrega del drenaje ya hizo
        // downcast del snapshot a `T`, de modo que el callback erasure
        // siempre recibe una `&T` disfrazada de `&dyn Any`.
        let list_for_factory = Arc::clone(&list);
        let factory: tracking::SubscribeErasedFn = Arc::new(move |mut callback: ErasedCallback| {
            let token = register_entry(
                &list_for_factory,
                Box::new(move |value: &T| callback(value)),
            );
            // Handle de cancelación con referencia DÉBIL: no mantiene
            // viva la lista (ni sus callbacks) si la señal muere antes
            // que la suscripción; en ese caso `upgrade()` falla y
            // cancelar es un no-op silencioso.
            let list_for_cancel = Arc::downgrade(&list_for_factory);
            Subscription::new(
                token,
                Box::new(move || match list_for_cancel.upgrade() {
                    Some(list) => cancel_entry(&list, token),
                    None => false,
                }),
            )
        });

        let inner = Arc::new(SignalInner {
            value: RwLock::new(Arc::new(value)),
            write: WriteGate::default(),
            resets: AtomicU64::new(0),
            awaited: AtomicBool::new(false),
            version: Arc::new(AtomicU64::new(0)),
            delivery_floor: Arc::new(AtomicU64::new(0)),
            sensitive: AtomicBool::new(false),
            token: SubToken::next(),
            list,
            factory,
            hub,
        });

        // Registro de entrega, UNA vez por señal: el drenaje pide a este
        // receptor un CURSOR sobre el snapshot; el cursor fija la instantánea
        // de la lista y aplica el punto de admisión entrada a entrada (R03
        // §A.4). El closure captura el `Arc` de la lista, no la señal, así que
        // no hay ciclo de referencias y el Drop de la señal puede retirar el
        // registro sin problemas.
        let list = Arc::clone(&inner.list);
        let floor = Arc::clone(&inner.delivery_floor);
        let signal_token = inner.token;
        inner
            .hub
            .delivery
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(
                inner.token,
                // `Arc` (y no `Box`): el drenaje clona el receptor bajo el
                // lock del mapa y lo ejecuta fuera, de modo que este insert
                // (o el `remove` del `Drop`) nunca se bloquea con un cursor
                // en ejecución.
                Arc::new(move |any: Arc<dyn Any + Send + Sync>, version: u64| {
                    snapshot_cursor(&list, signal_token, any, version, Arc::clone(&floor))
                }),
            );

        Self { inner }
    }

    /// Clona el valor actual.
    ///
    /// Toma `L_value` solo para clonar el `Arc` vigente y suelta el lock
    /// ANTES de clonar `T` (R03 §A.6): el clon del valor corre sin ningún
    /// lock tomado, así que un `T: Clone` lento no bloquea escrituras ni
    /// lecturas. NO expone ningún guard (ver "Por qué `get` clona" en las
    /// docs del módulo).
    ///
    /// No toma `L_write`: un reductor en curso no bloquea lecturas, y un
    /// `get` dentro del reductor devuelve el valor ANTERIOR a la escritura en
    /// curso (R03 §A.2).
    ///
    /// Bajo un contexto de rastreo activo (evaluación de un `Computed` o
    /// `Effect`), `get` TAMBIÉN registra esta señal como dependencia del
    /// contexto: su token y su fábrica de suscripción erasure. Fuera de esos
    /// contextos el coste es un solo branch sobre un `thread_local`: el hot
    /// path no paga nada más.
    #[must_use]
    pub fn get(&self) -> T {
        // Rastreo automático de dependencias (Fase 4): ANTES del read lock,
        // sin locks propios tomados durante el registro.
        if tracking::is_tracking() {
            tracking::record(
                self.inner.token,
                Arc::clone(&self.inner.factory),
                Arc::clone(&self.inner.hub),
                Arc::clone(&self.inner.version),
            );
        }
        // Clona el `Arc` bajo el lock y suéltalo de inmediato: el clon de
        // `T` corre FUERA del lock (R03 §A.6).
        let snapshot = {
            let guard = self
                .inner
                .value
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            Arc::clone(&*guard)
        };
        (*snapshot).clone()
    }

    /// Ejecuta `f` sobre el valor actual SIN clonarlo y sin sostener ningún
    /// lock mientras corre.
    ///
    /// Es la lectura recomendada para proyectar estados grandes (R03 §A.6):
    /// clona el `Arc` vigente bajo `L_value`, SUELTA el lock y recién entonces
    /// llama a `f(&*snapshot)`. El valor no se copia y ningún lock queda
    /// tomado durante `f`.
    ///
    /// Bajo un contexto de rastreo activo (evaluación de un `Computed` o
    /// `Effect`), igual que [`get`](Signal::get), registra esta señal como
    /// dependencia del contexto.
    ///
    /// # Reentrancia
    ///
    /// Durante `f` no hay locks tomados: se puede llamar a `get`, a `with` o a
    /// `subscribe` sobre la MISMA señal sin bloquearse (R03 §A.9, R-ops).
    /// `f` **no debe escribir señales** si es llamado dentro de un reductor:
    /// rige el rechazo de escrituras anidadas de §A.2. Devolver el dato desde
    /// el reductor y escribir después.
    #[must_use]
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        // Mismo registro de rastreo que `get`, ANTES del read lock y sin
        // locks propios tomados durante el registro.
        if tracking::is_tracking() {
            tracking::record(
                self.inner.token,
                Arc::clone(&self.inner.factory),
                Arc::clone(&self.inner.hub),
                Arc::clone(&self.inner.version),
            );
        }
        // Clona el `Arc` bajo el lock y lo suelta de inmediato: `f` corre SIN
        // ningún lock tomado (R03 §A.6).
        let snapshot = {
            let guard = self
                .inner
                .value
                .read()
                .unwrap_or_else(|poison| poison.into_inner());
            Arc::clone(&*guard)
        };
        f(&snapshot)
    }

    /// (crate) `Arc` del valor vigente, sin clonar `T` y SIN registrar
    /// dependencia de rastreo.
    ///
    /// Cada cambio efectivo publica un `Arc` nuevo, de modo que conservar el
    /// anterior y comparar con `Arc::ptr_eq` detecta cambios con exactitud (lo
    /// usa la persistencia para no depender del drenaje). La excepción es
    /// [`transact`](Self::transact), que puede volver a publicar un `Arc`
    /// anterior: el valor es entonces el mismo.
    pub(crate) fn snapshot_untracked(&self) -> Arc<T> {
        let guard = self
            .inner
            .value
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(&*guard)
    }

    /// Escribe un nuevo valor y encola la notificación si cambió.
    ///
    /// * Si `new` es igual al valor actual (según `PartialEq`) retorna `false`
    ///   SIN notificar a nadie: ni wake, ni version, ni cola.
    /// * Si cambió: dentro de la sección `L_write` compara, reemplaza el `Arc`
    ///   bajo un lock breve de `L_value`, incrementa `version` y encola el
    ///   snapshot (el mismo `Arc`, sin clonar `T`). Después de soltar la
    ///   sección invoca los hooks (`inspector`/`wake`) vía
    ///   `ReactiveHub::after_enqueue`.
    ///
    /// Las escrituras de una misma señal se SERIALIZAN con `L_write`
    /// (R03 §A.1–§A.2): a diferencia del antiguo last-writer-wins, todas las
    /// escrituras concurrentes se aplican en algún orden total, sin pisarse.
    /// El snapshot encolado es siempre el de la última versión.
    ///
    /// Thread-safe: puede llamarse desde cualquier hilo, incluidos los
    /// callbacks de entrega (no hay locks del valor ni de la cola tomados
    /// durante la entrega). Retorna `true` si el valor cambió.
    ///
    /// En la señal de un `Resource`, un [`Resource::reset`](super::Resource::reset)
    /// deja sin efecto las escrituras que empezaron antes: `new` se descarta y
    /// retorna `false`.
    ///
    /// # Pánico desde un reductor
    ///
    /// Llamar a `set` (o `update`/`dispatch`) desde dentro de un reductor
    /// —incluido el `PartialEq` o el `Clone` de `T` de otra escritura— entra
    /// en pánico ANTES de adquirir el siguiente `L_write` (R03 §A.2,
    /// D-R03-2). Devolver el dato desde el reductor y escribir después.
    pub fn set(&self, new: T) -> bool {
        // Rechazo antes de tomar L_write (R03 §A.2): una escritura anidada
        // en la sección de escritura de cualquier señal es un error de uso.
        reject_write_from_reducer();
        // `pending`, `replaced` y `displaced` se declaran ANTES de la sección
        // para que sus `Drop` corran DESPUÉS de soltar `L_write`, también en
        // unwind (R03 §A.1: el valor entrante descartado, el `Arc`
        // reemplazado y el snapshot desplazado por la coalescencia no se
        // destruyen bajo `L_write` ni `L_queue`).
        // `current` también: si le quitan la sección puede ser la última referencia.
        let mut pending: Option<T> = Some(new);
        let current: Arc<T>;
        let mut replaced: Option<Arc<T>> = None;
        let mut displaced: Option<Arc<dyn Any + Send + Sync>> = None;
        let mut changed = false;
        let mut was_empty = false;
        let Some(mut section) = self.app_section() else {
            return false;
        };
        {
            current = self.snapshot_untracked();
            // `PartialEq` corre dentro de la sección (excepción del contrato).
            if *current != *pending.as_ref().unwrap() && section.commit() {
                // Sin clon de `T`: el valor entrante se mueve al `Arc` nuevo.
                let stored: Arc<T> = Arc::new(pending.take().unwrap());
                {
                    let mut guard = self
                        .inner
                        .value
                        .write()
                        .unwrap_or_else(|poison| poison.into_inner());
                    replaced = Some(std::mem::replace(&mut *guard, Arc::clone(&stored)));
                }
                // Versión y encolado DENTRO de la sección: el orden de la cola
                // por señal coincide con el de versiones (R03 §A.3).
                let version = self
                    .inner
                    .version
                    .fetch_add(1, Ordering::Relaxed)
                    .wrapping_add(1);
                let (empty, old_snapshot) =
                    self.inner.hub.enqueue(self.inner.token, stored, version);
                was_empty = empty;
                displaced = old_snapshot;
                changed = true;
            }
        }
        // Hooks FUERA de `L_write` y de `L_queue` (R03 §A.1 regla 4).
        drop(section);
        if changed {
            self.inner.hub.after_enqueue(self.inner.token, was_empty);
        }
        // El `Arc` viejo (y `pending` si quedó el valor igual) se suelta aquí;
        // el snapshot desplazado por la coalescencia se suelta FUERA de
        // `L_queue` y de `L_write` (R03 §A.1).
        drop(replaced);
        drop(displaced);
        changed
    }

    /// Muta el valor con `f` y notifica solo si el resultado difiere.
    ///
    /// Toma `L_write` (serializa la escritura), lee el `Arc` vigente, clona
    /// `T` UNA vez como candidato, ejecuta `f` sobre el candidato sin
    /// `L_value` tomado (R03 §A.2) y compara con el vigente:
    ///
    /// * Si difiere: reemplaza el `Arc`, incrementa `version`, encola el
    ///   snapshot dentro de la sección y retorna `Some(r)` con el resultado de
    ///   `f`; los hooks corren después de soltarla.
    /// * Si no difiere: retorna `None` sin tocar nada (sin version, sin cola,
    ///   sin wake). El candidato descartado se suelta fuera de la sección.
    ///
    /// Es un RMW atómico respecto de otras escrituras de la misma señal: el
    /// clon + `f` + comparación + publicación ocurren bajo `L_write`, así que
    /// dos `|v| *v += 1` concurrentes NO pierden incrementos (R03 §A.10).
    ///
    /// Llamar a `update` (o `set`/`dispatch`) desde dentro de un reductor
    /// entra en pánico antes de adquirir el siguiente `L_write` (R03 §A.2).
    ///
    /// En la señal de un `Resource`, un [`Resource::reset`](super::Resource::reset)
    /// deja sin efecto las escrituras que empezaron antes: retorna `None`. Si `f` ya
    /// corría, termina, pero lo que hizo se descarta; si esperaba su turno, no corre.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        reject_write_from_reducer();
        // Candidato y `Arc` reemplazado declarados ANTES de la sección: su
        // `Drop` ocurre después de soltar `L_write`, también si `f`,
        // `PartialEq` o `Clone` paniquean (R03 §A.1).
        let mut candidate: Option<T>;
        let current: Arc<T>;
        let mut replaced: Option<Arc<T>> = None;
        // Snapshot desplazado por la coalescencia de `L_queue`: se suelta
        // fuera de `L_write` y de `L_queue` (R03 §A.1).
        let mut displaced: Option<Arc<dyn Any + Send + Sync>> = None;
        // El resultado de `f` descartado (sin cambio) también se suelta
        // fuera de la sección. Se asigna SIEMPRE dentro del bloque, así que
        // llega inicializado a la liberación posterior (a diferencia de un
        // `= None` inicial, que nunca se lee).
        let mut discarded: Option<R>;
        let mut changed = false;
        let mut was_empty = false;
        let mut result: Option<R> = None;
        let mut section = self.app_section()?;
        {
            current = self.snapshot_untracked();
            // Único clon de `T` por escritura; el candidato vive en una
            // variable previa a la sección para liberarse fuera de ella.
            candidate = Some((*current).clone());
            // El resultado de `f` se guarda DE INMEDIATO en `discarded`
            // (declarado antes de la sección) para que su `Drop` corra después
            // de soltar `L_write`, también si el `PartialEq` de abajo
            // paniquea (R03 §A.1: destrucción administrada fuera de la
            // sección, incl. unwind).
            discarded = Some(f(candidate.as_mut().unwrap()));
            if *current != *candidate.as_ref().unwrap() && section.commit() {
                let stored: Arc<T> = Arc::new(candidate.take().unwrap());
                {
                    let mut guard = self
                        .inner
                        .value
                        .write()
                        .unwrap_or_else(|poison| poison.into_inner());
                    replaced = Some(std::mem::replace(&mut *guard, Arc::clone(&stored)));
                }
                let version = self
                    .inner
                    .version
                    .fetch_add(1, Ordering::Relaxed)
                    .wrapping_add(1);
                let (empty, old_snapshot) =
                    self.inner.hub.enqueue(self.inner.token, stored, version);
                was_empty = empty;
                displaced = old_snapshot;
                changed = true;
                // Con cambio, el resultado se traslada al retorno; el slot
                // queda vacío y no se suelta nada extra al final.
                result = discarded.take();
            }
            // Sin cambio, `produced` queda en `discarded` para soltarse tras
            // la sección.
        }
        drop(section);
        if changed {
            self.inner.hub.after_enqueue(self.inner.token, was_empty);
        }
        drop(replaced);
        drop(displaced);
        drop(candidate);
        drop(discarded);
        result
    }

    /// (crate) Referencia débil sin tipo: dice si el valor todavía se puede leer.
    pub(crate) fn liveness(&self) -> Weak<dyn Any + Send + Sync> {
        let inner: Arc<dyn Any + Send + Sync> = self.inner.clone();
        Arc::downgrade(&inner)
    }

    /// Toma `L_write` para una escritura que ejecuta código de la aplicación. `None` si
    /// mientras esperaba su turno se dejó sin efecto todo lo anterior.
    fn app_section(&self) -> Option<WriteSection<'_>> {
        let resets = self.inner.resets.load(Ordering::SeqCst);
        let section = WriteSection::entered(&self.inner, self.inner.write.enter(Phase::App));
        (self.inner.resets.load(Ordering::SeqCst) == resets).then_some(section)
    }

    /// (crate) Toma `L_write` para [`Self::transact`], esperando si hace falta.
    pub(crate) fn write_section(&self) -> WriteSection<'_> {
        reject_write_from_reducer();
        WriteSection::entered(&self.inner, self.inner.write.enter(Phase::Engine))
    }

    /// (tests) Hilos esperando su turno para escribir.
    #[cfg(test)]
    pub(crate) fn writers_waiting(&self) -> usize {
        self.inner.write.waiting()
    }

    /// (crate) Toma `L_write` para dejar sin efecto todo lo anterior, sin esperar código
    /// de la aplicación.
    ///
    /// Si otro hilo está en el reductor de un `update`, o comparando para un `set`, le
    /// quita la sección: esa escritura no se publica y devuelve `None` o `false`. Tampoco
    /// se aplica ninguna que ya esperaba su turno. Solo se espera a una que esté
    /// publicando, que no ejecuta código ajeno.
    ///
    /// Es correcto porque una escritura trabaja sobre copias suyas hasta publicar.
    pub(crate) fn seize_write_section(&self) -> WriteSection<'_> {
        reject_write_from_reducer();
        let section = WriteSection::entered(&self.inner, self.inner.write.seize());
        // Con la sección tomada: quien entre después ya lo ve.
        self.inner.resets.fetch_add(1, Ordering::SeqCst);
        section
    }

    /// (crate) Como [`Self::write_section`], sin esperar. Si otro hilo tiene
    /// `L_write` devuelve `None`, y ese hilo llamará a `on_release` al soltarlo.
    /// El aviso puede llegar antes de que esta función retorne, y también si al
    /// final se obtuvo la sección.
    pub(crate) fn try_write_section(
        &self,
        on_release: impl FnOnce() -> OnRelease,
    ) -> Option<WriteSection<'_>> {
        reject_write_from_reducer();
        let attempt = || {
            let permit = self.inner.write.try_enter(Phase::Engine)?;
            Some(WriteSection::entered(&self.inner, permit))
        };
        if let Some(section) = attempt() {
            return Some(section);
        }
        {
            let mut waiters = release_waiters();
            waiters
                .entry(self.inner.token)
                .or_default()
                .push(on_release());
            self.inner.awaited.store(true, Ordering::SeqCst);
        }
        // Quien lo tenía pudo soltarlo antes de la anotación y no haberla visto.
        attempt()
    }

    /// (tests) `true` si alguien espera que se suelte `L_write`.
    #[cfg(test)]
    pub(crate) fn is_awaited(&self) -> bool {
        self.inner.awaited.load(Ordering::SeqCst)
    }

    /// (crate) Transacción sobre el `Arc` vigente: decide y publica en una sola
    /// sección `L_write`, sin clonar ni comparar `T`.
    ///
    /// `f` recibe el `Arc` vigente y su versión. Si devuelve `Some`, ese `Arc`
    /// reemplaza al vigente, sube la versión y se encola la notificación; si
    /// devuelve `None`, no cambia nada. A diferencia de [`update`](Self::update),
    /// quien llama decide si hubo cambio: no se ejecuta `Clone` ni `PartialEq`
    /// de `T`, y el costo no depende del tamaño del valor.
    ///
    /// `section` es de esta señal: [`Self::write_section`],
    /// [`Self::try_write_section`] o [`Self::seize_write_section`].
    ///
    /// `f` corre con `L_write` tomado: rigen las reglas de un reductor (§A.2) y
    /// no debe soltar valores de usuario. Lo que deja de usarse vuelve en
    /// [`Retired`], ya fuera de la sección.
    ///
    /// Un pánico del despertador no llega a quien llama, a diferencia de `set` y
    /// `update`: lo que falta de la transición (encolar una promovida, devolver
    /// capacidad) no puede depender de código ajeno.
    pub(crate) fn transact<R>(
        &self,
        section: WriteSection<'_>,
        f: impl FnOnce(&Arc<T>, u64) -> (Option<Arc<T>>, R),
    ) -> (R, Retired<T>) {
        // Declarados antes de la sección para soltarse después de ella, también
        // en unwind (mismo patrón que `set`/`update`).
        let current: Arc<T>;
        let mut replaced: Option<Arc<T>> = None;
        let mut displaced: Option<Arc<dyn Any + Send + Sync>> = None;
        let mut was_empty = false;
        let section = section;
        current = self.snapshot_untracked();
        let (next, result) = f(&current, self.inner.version.load(Ordering::Relaxed));
        let changed = next.is_some();
        if let Some(stored) = next {
            let version = {
                let mut guard = self
                    .inner
                    .value
                    .write()
                    .unwrap_or_else(|poison| poison.into_inner());
                replaced = Some(std::mem::replace(&mut *guard, Arc::clone(&stored)));
                // Con el guard tomado: `with_version` lee el par completo.
                // `Release` por `ResourceCore::publication`, que mira la versión
                // sin tomar el lock.
                self.inner
                    .version
                    .fetch_add(1, Ordering::Release)
                    .wrapping_add(1)
            };
            (was_empty, displaced) = self.inner.hub.enqueue(self.inner.token, stored, version);
        }
        drop(section);
        if changed
            && let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
                self.inner.hub.after_enqueue(self.inner.token, was_empty);
            }))
        {
            // Su `Drop` también es código ajeno.
            std::mem::forget(payload);
        }
        let retired = Retired {
            current,
            replaced,
            displaced,
        };
        (result, retired)
    }

    /// (crate) Lee juntos el `Arc` vigente y su versión, y registra la
    /// dependencia de rastreo igual que [`get`](Self::get).
    ///
    /// El par es coherente frente a [`transact`](Self::transact). `set` y
    /// `update` suben la versión después de reemplazar el valor: durante ese
    /// instante se ve el valor nuevo con la versión anterior.
    ///
    /// `f` corre con `L_value` tomado: no debe leer ni escribir señales, ni
    /// clonar o destruir `T`.
    pub(crate) fn with_version<R>(&self, f: impl FnOnce(&Arc<T>, u64) -> R) -> R {
        if tracking::is_tracking() {
            tracking::record(
                self.inner.token,
                Arc::clone(&self.inner.factory),
                Arc::clone(&self.inner.hub),
                Arc::clone(&self.inner.version),
            );
        }
        let guard = self
            .inner
            .value
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        f(&guard, self.inner.version.load(Ordering::Relaxed))
    }

    /// (crate) Descarta las entregas de versiones anteriores a `version`.
    ///
    /// La cola del hub ya reemplaza la notificación pendiente por la más nueva,
    /// pero un drenaje pudo haber extraído una anterior: su lote en curso o el
    /// cursor que quedó a medias por presupuesto la entregarían después. Al
    /// volver de esta llamada, ninguna invocación NUEVA de un suscriptor recibe
    /// un valor anterior a `version`; una invocación ya iniciada no se
    /// interrumpe ni se espera.
    pub(crate) fn discard_deliveries_before(&self, version: u64) {
        self.inner
            .delivery_floor
            .fetch_max(version, Ordering::SeqCst);
    }

    /// Cantidad de cambios REALES acumulados desde la creación
    /// (diagnóstico/tests). No participa en la decisión de notificar: esa
    /// corre por cuenta de `PartialEq` en `set` / `update`.
    #[must_use]
    pub fn version(&self) -> u64 {
        self.inner.version.load(Ordering::Relaxed)
    }

    /// Registra un callback que se ejecutará en el hilo UI durante el
    /// drenaje, en orden de registro respecto a los demás suscriptores.
    ///
    /// El handle [`Subscription`] es RAII: al soltarlo —o al llamar
    /// `Subscription::cancel`— el callback deja de recibirse. Varios
    /// suscriptores de la misma señal reciben TODOS cada entrega. El closure
    /// de cancelación captura la lista por `Arc` **débil**: el handle puede
    /// vivir y morir en cualquier hilo y NO mantiene viva la señal (si el
    /// último clon muere antes, cancelar es un no-op y la lista se libera con
    /// la señal).
    ///
    /// Es seguro llamarla desde un callback de la MISMA señal (R03 §A.4): la
    /// entrega toma `L_struct` solo para la instantánea. La entrada nueva no
    /// recibe la entrega en curso y sí las siguientes.
    pub fn subscribe(&self, callback: impl FnMut(&T) + Send + 'static) -> Subscription {
        let token = register_entry(&self.inner.list, Box::new(callback));
        let list = Arc::downgrade(&self.inner.list);
        Subscription::new(
            token,
            Box::new(move || match list.upgrade() {
                Some(list) => cancel_entry(&list, token),
                None => false,
            }),
        )
    }

    /// Cantidad de suscriptores activos (entradas `Active` de la lista).
    ///
    /// Es seguro llamarla desde un callback de esta misma señal: solo toma
    /// `L_struct` de forma breve, sin esperar a ningún `L_cb`.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.inner
            .list
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .filter(|entry| entry.state.load(Ordering::SeqCst) == ACTIVE)
            .count()
    }

    /// Registra un nombre de diagnóstico para esta señal (DevTools lo muestra
    /// en el historial de cambios). Re-registrar reemplaza.
    pub fn set_name(&self, name: impl Into<String>) {
        let token = self.inner.token;
        names_registry()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(token, name.into());
    }

    /// Nombre registrado para esta señal, si lo hay.
    #[must_use]
    pub fn name(&self) -> Option<String> {
        registered_name(&self.inner.token)
    }

    /// Marca el contenido como sensible (contraseña, token, documento...).
    ///
    /// Los mecanismos automáticos que conservan estado (hot reload, rebuild de
    /// `nui dev` y la futura restauración) consultan esta marca y excluyen la
    /// señal: no la serializan ni escriben en ella un valor guardado.
    ///
    /// * La comparten todos los clones del handle.
    /// * No cambia el valor vivo, no notifica y no oculta el texto en pantalla.
    /// * Es irreversible mientras la señal viva.
    /// * No alcanza a copias: otra señal, un `Computed` o la persistencia
    ///   propia de la aplicación requieren su propia protección.
    ///
    /// Conviene llamarla al crear la señal, antes de registrarla en ningún
    /// mecanismo. Un editor de `view!` con `secure: true` o `sensitive: true`
    /// marca por sí mismo la señal enlazada.
    pub fn mark_sensitive(&self) {
        self.inner.sensitive.store(true, Ordering::SeqCst);
    }

    /// Indica si la señal está marcada con [`Self::mark_sensitive`].
    #[must_use]
    pub fn is_sensitive(&self) -> bool {
        self.inner.sensitive.load(Ordering::SeqCst)
    }

    /// Dirección del estado compartido: agrupa handles de una misma señal viva.
    /// No es una identidad estable ni debe guardarse.
    #[doc(hidden)]
    #[must_use]
    pub fn state_address(&self) -> usize {
        Arc::as_ptr(&self.inner) as usize
    }

    /// Indica si dos handles comparten la misma señal subyacente.
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static> WeakSignal<T> {
    /// Intenta recuperar un handle fuerte. Devuelve `None` si la señal murió.
    #[must_use]
    pub fn upgrade(&self) -> Option<Signal<T>> {
        self.inner.upgrade().map(|inner| Signal { inner })
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static + fmt::Debug> fmt::Debug for Signal<T> {
    /// Muestra el valor actual. Clona vía `get` para formatear SIN locks
    /// tomados: formatear nunca debe poder bloquearse. Una señal sensible no
    /// imprime su contenido.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_sensitive() {
            return f
                .debug_struct("Signal")
                .field("value", &format_args!("<sensible>"))
                .finish();
        }
        let value = self.get();
        f.debug_struct("Signal").field("value", &value).finish()
    }
}

#[cfg(test)]
mod sensitive_tests {
    use super::Signal;

    #[test]
    fn p053_la_marca_se_comparte_no_toca_el_valor_y_redacta_debug() {
        let signal = Signal::new(String::from("QA_SECRET_013B2_7F92_XYZ"));
        let clone = signal.clone();
        let version = signal.version();
        assert!(!signal.is_sensitive());
        assert!(format!("{signal:?}").contains("QA_SECRET"));

        clone.mark_sensitive();

        assert!(
            signal.is_sensitive(),
            "la marca pertenece al estado compartido"
        );
        assert_eq!(signal.get(), "QA_SECRET_013B2_7F92_XYZ");
        assert_eq!(signal.version(), version, "marcar no es un cambio de valor");
        assert!(!format!("{signal:?}").contains("QA_SECRET"));
        assert!(signal.downgrade().upgrade().unwrap().is_sensitive());
        assert!(
            !Signal::new(signal.get()).is_sensitive(),
            "una copia es otra señal"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::thread;

    use super::*;
    use crate::state::computed::Computed;
    use crate::state::runtime::StateRuntime;

    #[test]
    fn signal_ptr_eq_tracks_shared_inner_across_clones() {
        let original = Signal::new(1_u32);
        let clone = original.clone();
        let separate = Signal::new(1_u32);
        assert!(original.ptr_eq(&clone));
        assert!(!original.ptr_eq(&separate));
    }

    #[test]
    fn weak_signal_does_not_keep_the_signal_alive() {
        let signal = Signal::new(1_u32);
        let weak = signal.downgrade();
        let upgraded = weak.upgrade().expect("señal viva");
        assert!(signal.ptr_eq(&upgraded));
        drop(upgraded);
        drop(signal);
        assert!(weak.upgrade().is_none());
    }

    /// Hub propio + runtime acoplado: los tests corren en paralelo y el hub
    /// por defecto de proceso es compartido, así que cada test usa un hub
    /// fresco para no robarse notificaciones entre sí (ni contaminar el hub
    /// default que ejercitan los tests del runtime).
    fn isolated() -> (Arc<ReactiveHub>, StateRuntime) {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        (hub, runtime)
    }

    /// Alias local del hook de despertar (misma forma que `WakeFn` del
    /// runtime: `Arc<dyn Fn() + Send + Sync>`).
    type WakeHook = Arc<dyn Fn() + Send + Sync>;

    /// Alias local del callback de prueba (`subscribe` acepta cualquier
    /// `impl FnMut(&T) + Send + 'static`; un `Box<dyn FnMut>` lo cumple).
    type CountingCb<T> = Box<dyn FnMut(&T) + Send>;

    /// Hook de wake que cuenta cuántas veces despierta el event loop.
    fn counting_wake() -> (Arc<AtomicUsize>, WakeHook) {
        let counter = Arc::new(AtomicUsize::new(0));
        let hook = Arc::clone(&counter);
        (
            counter,
            Arc::new(move || {
                hook.fetch_add(1, Ordering::SeqCst);
            }),
        )
    }

    /// Callback que cuenta entregas.
    fn counting_callback() -> (Arc<AtomicUsize>, CountingCb<i32>) {
        let counter = Arc::new(AtomicUsize::new(0));
        let cb = Arc::clone(&counter);
        (
            counter,
            Box::new(move |_value: &i32| {
                cb.fetch_add(1, Ordering::SeqCst);
            }),
        )
    }

    /// Comprobación en tiempo de compilación de que `Signal<T>` es
    /// `Send + Sync` (requisito para hacer `set` desde hilos productores).
    fn assert_send_sync<T: Send + Sync>(_: &T) {}

    /// 1. set cambia get; update muta y retorna Some; update SIN cambio
    ///    retorna None y no sube la versión; set al mismo valor es `false`.
    #[test]
    fn set_get_and_update_basics() {
        let (hub, _runtime) = isolated();
        let signal = Signal::new_in(1_i32, hub);

        assert_eq!(signal.get(), 1);
        assert_eq!(signal.version(), 0);

        assert!(signal.set(2), "cambio real 1 → 2 debe retornar true");
        assert_eq!(signal.get(), 2);
        assert_eq!(signal.version(), 1);

        // update muta y devuelve el resultado de `f`.
        let sum = signal.update(|value| {
            *value += 5;
            *value
        });
        assert_eq!(sum, Some(7));
        assert_eq!(signal.get(), 7);
        assert_eq!(signal.version(), 2);

        // update SIN cambio real: None, sin version ni notificación.
        assert_eq!(signal.update(|_value| {}), None);
        assert_eq!(signal.get(), 7);
        assert_eq!(signal.version(), 2);

        // set con el mismo valor: false y sin cambios.
        assert!(!signal.set(7), "set con el mismo valor debe retornar false");
        assert_eq!(signal.version(), 2);
    }

    /// 2. set con el mismo valor no notifica: ni wake, ni version, ni
    ///    callback repetido en drenajes posteriores.
    #[test]
    fn same_value_skips_notification() {
        let (hub, runtime) = isolated();
        let (wake_count, wake) = counting_wake();
        runtime.set_wake(wake);

        let signal = Signal::new_in(0_i32, hub);
        let (counter, callback) = counting_callback();
        // `subscribe` retorna un handle RAII: el `Drop` de `Subscription`
        // cancela la suscripción. Si el handle se descarta como statement
        // (o con `let _ = ...`, que dropea al instante IGUAL), el callback
        // se da de baja antes del drenaje y el drain entrega 0 veces.
        // Bindearlo a una variable VIVA (`_keep`, que vive hasta el final
        // del test) es lo que mantiene la suscripción activa durante el
        // `set` + `drain` de abajo.
        let _keep = signal.subscribe(callback);

        // 0 → 5: cambio real, un solo wake.
        assert!(signal.set(5));
        assert_eq!(wake_count.load(Ordering::SeqCst), 1);
        assert!(runtime.drain(), "había una notificación pendiente");
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // Mismo valor: set no-op. Ni wake, ni version, ni cola.
        assert!(!signal.set(5), "set con el mismo valor debe retornar false");
        assert_eq!(wake_count.load(Ordering::SeqCst), 1, "sin wake redundante");
        assert_eq!(signal.version(), 1, "sin cambio real no sube la versión");
        assert!(!runtime.drain(), "un no-op no deja nada pendiente");
        assert!(!runtime.has_pending(), "un no-op no deja cursor ni cola");
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "el callback no se repite"
        );
    }

    /// 3. La entrega es DEFERIDA: set actualiza el valor al momento pero el
    ///    callback solo corre durante el drenaje.
    #[test]
    fn delivery_is_deferred_to_drain() {
        let (hub, runtime) = isolated();
        let signal = Signal::new_in(0_i32, hub);

        let seen: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        // El handle RAII debe vivir hasta el final del test: bindearlo fuera
        // del bloque evita que `Subscription::drop` cancele la suscripción al
        // cerrarse `{ }` y que el drain entregue 0 veces.
        let _keep = {
            let seen = Arc::clone(&seen);
            signal.subscribe(move |value: &i32| {
                seen.lock().unwrap().push(*value);
            })
        };

        assert!(signal.set(7));
        assert_eq!(
            *seen.lock().unwrap(),
            Vec::<i32>::new(),
            "set NO ejecuta callbacks"
        );
        assert_eq!(
            signal.get(),
            7,
            "el valor YA está actualizado antes del drenaje"
        );

        assert!(runtime.drain(), "había una notificación pendiente");
        assert_eq!(*seen.lock().unwrap(), vec![7], "el drenaje entregó &7");
    }

    /// 4. Diez sets antes del drenaje se consolidan: UN wake, UNA entrega con
    ///    el ÚLTIMO valor, y version cuenta los 10 cambios reales.
    #[test]
    fn ten_sets_coalesce_into_one_delivery() {
        let (hub, runtime) = isolated();
        let (wake_count, wake) = counting_wake();
        runtime.set_wake(wake);

        let signal = Signal::new_in(0_i32, hub);
        let seen: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        // Handle RAII vivo hasta el final del test (ver
        // `same_value_skips_notification`): dentro de un bloque `{ }` el Drop
        // de `Subscription` cancelaría la suscripción antes del drain.
        let _keep = {
            let seen = Arc::clone(&seen);
            signal.subscribe(move |value: &i32| {
                seen.lock().unwrap().push(*value);
            })
        };

        for n in 1..=10 {
            assert!(signal.set(n), "el set de {n} debe cambiar el valor");
        }

        assert_eq!(signal.version(), 10, "un cambio real por set");
        assert_eq!(
            wake_count.load(Ordering::SeqCst),
            1,
            "un solo despertar para toda la ráfaga"
        );

        assert!(runtime.drain(), "había una notificación pendiente");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![10],
            "UNA sola entrega, con el ÚLTIMO valor"
        );
    }

    /// 5. Todos los suscriptores activos reciben cada entrega, en orden de
    ///    registro.
    #[test]
    fn all_subscribers_receive_updates() {
        let (hub, runtime) = isolated();
        let signal = Signal::new_in(0_i32, hub);

        let log: Arc<Mutex<Vec<(&'static str, i32)>>> = Arc::new(Mutex::new(Vec::new()));
        // Los 3 handles RAII se acumulan aquí y viven hasta el final del
        // test: descartarlos los habría cancelado al instante (el Drop de
        // `Subscription` da de baja el callback) y ni `subscriber_count`
        // ni el drain habrían visto ningún suscriptor.
        let mut _keep: Vec<crate::state::Subscription> = Vec::new();
        for name in ["a", "b", "c"] {
            let log = Arc::clone(&log);
            _keep.push(signal.subscribe(move |value: &i32| {
                log.lock().unwrap().push((name, *value));
            }));
        }
        assert_eq!(signal.subscriber_count(), 3);

        assert!(signal.set(99));
        assert!(runtime.drain(), "había una notificación pendiente");

        assert_eq!(
            *log.lock().unwrap(),
            vec![("a", 99), ("b", 99), ("c", 99)],
            "los 3 callbacks recibieron el valor, en orden de registro"
        );
    }

    /// 6. Cancelación explícita y RAII por drop: cada baja elimina al
    ///    suscriptor de la lista y deja de recibir entregas.
    #[test]
    fn cancel_stops_delivery_and_drop_is_raii() {
        let (hub, runtime) = isolated();
        let signal = Signal::new_in(0_i32, hub);

        let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let mut s1 = {
            let log = Arc::clone(&log);
            signal.subscribe(move |_value: &i32| {
                log.lock().unwrap().push("s1");
            })
        };
        let s2 = {
            let log = Arc::clone(&log);
            signal.subscribe(move |_value: &i32| {
                log.lock().unwrap().push("s2");
            })
        };
        assert_eq!(signal.subscriber_count(), 2);

        // Cancelación explícita de s1 (idempotente): solo queda s2.
        assert!(s1.cancel(), "la primera cancelación quita al suscriptor");
        assert!(!s1.cancel(), "cancel es idempotente");
        assert_eq!(signal.subscriber_count(), 1);

        assert!(signal.set(1));
        assert!(runtime.drain(), "había una notificación pendiente");
        assert_eq!(*log.lock().unwrap(), vec!["s2"], "s1 ya no recibe; s2 sí");

        // RAII: soltar s2 SIN cancel() lo quita igual (Drop cancela).
        drop(s2);
        assert_eq!(
            signal.subscriber_count(),
            0,
            "el drop canceló la suscripción"
        );

        assert!(signal.set(2));
        assert!(
            runtime.drain(),
            "la notificación se encola aunque la lista esté vacía"
        );
        assert_eq!(*log.lock().unwrap(), vec!["s2"], "nadie recibe la entrega");
    }

    /// 7. `set` desde otro hilo despierta el hook del event loop; el hilo UI
    ///    drena y entrega. Sin panics ni deadlocks.
    #[test]
    fn cross_thread_set_wakes_ui() {
        let (hub, runtime) = isolated();

        let wake_flag = Arc::new(AtomicBool::new(false));
        let (wake_count, wake) = counting_wake();
        {
            let flag = Arc::clone(&wake_flag);
            runtime.set_wake(Arc::new(move || {
                wake();
                flag.store(true, Ordering::SeqCst);
            }));
        }

        let signal = Signal::new_in(0_i32, hub);
        assert_send_sync(&signal);

        let seen: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        // Handle RAII vivo hasta el final del test y bindeado ANTES del
        // spawn: si el handle muriera dentro del bloque `{ }`, el Drop de
        // `Subscription` cancelaría la suscripción antes del drain del hilo
        // UI y la entrega sería 0.
        let _keep = {
            let seen = Arc::clone(&seen);
            signal.subscribe(move |value: &i32| {
                seen.lock().unwrap().push(*value);
            })
        };

        // Signal es Clone + Send + Sync: el clon cruza al hilo productor.
        let producer = signal.clone();
        let handle = thread::spawn(move || {
            assert!(producer.set(42), "0 → 42 debe notificar");
        });

        // Spin acotado: espera el wake sin poder colgar el test.
        let mut woke = false;
        for _ in 0..1_000_000 {
            if wake_flag.load(Ordering::SeqCst) {
                woke = true;
                break;
            }
            thread::yield_now();
        }
        assert!(
            woke,
            "el set desde otro hilo debió disparar el hook de wake"
        );
        handle
            .join()
            .expect("el hilo productor no debe entrar en pánico");

        assert_eq!(wake_count.load(Ordering::SeqCst), 1);
        assert_eq!(signal.get(), 42, "el valor es visible en el hilo UI");
        assert!(runtime.drain(), "había una notificación pendiente");
        assert_eq!(*seen.lock().unwrap(), vec![42]);
        assert_eq!(signal.version(), 1);
    }

    /// 8. Cuatro hilos hacen set simultáneos sobre la misma señal: nada
    ///    paniqueó, la cola deduplica (a lo sumo un wake por transición
    ///    vacía→pendiente), un solo drenaje entrega UNA vez.
    #[test]
    fn concurrent_sets_are_safe_and_coalesce() {
        let (hub, runtime) = isolated();
        let (wake_count, wake) = counting_wake();
        runtime.set_wake(wake);

        let signal = Signal::new_in(0_i32, hub);
        let seen: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        // Handle RAII vivo hasta el final del test y bindeado ANTES de
        // spawnear los productores (ver `cross_thread_set_wakes_ui`): el
        // Drop de `Subscription` dentro de un bloque `{ }` cancelaría la
        // suscripción antes del drain consolidado.
        let _keep = {
            let seen = Arc::clone(&seen);
            signal.subscribe(move |value: &i32| {
                seen.lock().unwrap().push(*value);
            })
        };

        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for n in 1..=4_i32 {
            let barrier = Arc::clone(&barrier);
            let signal = signal.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                assert!(signal.set(n), "el set de {n} debe cambiar el valor");
            }));
        }
        for handle in handles {
            handle
                .join()
                .expect("los productores no deben entrar en pánico");
        }

        assert_eq!(signal.version(), 4, "cuatro cambios reales");
        let wakes = wake_count.load(Ordering::SeqCst);
        assert!(
            (1..=4).contains(&wakes),
            "el hook despertó en cada transición vacía→pendiente (dedup): {wakes}"
        );

        assert!(
            runtime.drain(),
            "la notificación consolidada está pendiente"
        );
        let entregas = seen.lock().unwrap().clone();
        assert_eq!(entregas.len(), 1, "UNA sola entrega tras el drenaje");
        let entregado = entregas[0];
        assert!(
            (1..=4).contains(&entregado),
            "el snapshot entregado es uno de los valores escritos: {entregado}"
        );
        let actual = signal.get();
        assert!(
            (1..=4).contains(&actual),
            "el valor final es uno de los escritos: {actual}"
        );
    }

    /// 9. El Debug de `Signal` muestra el valor actual y nunca se bloquea.
    #[test]
    fn debug_shows_current_value() {
        let (hub, _runtime) = isolated();
        let signal = Signal::new_in(String::from("hola mundo"), hub);

        let rendered = format!("{signal:?}");
        assert!(
            rendered.contains("hola mundo"),
            "el Debug debe mostrar el valor actual; obtuvo: {rendered}"
        );

        assert!(signal.set(String::from("otro texto")));
        let rendered = format!("{signal:?}");
        assert!(
            rendered.contains("otro texto"),
            "el Debug debe reflejar el valor vigente; obtuvo: {rendered}"
        );
    }

    /// 10. Bajo un contexto de rastreo activo, `get` registra la señal como
    ///     dependencia (token + fábrica + hub): con esto Computed/Effect
    ///     descubren sus dependencias sin declararlas a mano. El stack es
    ///     thread-local, así que el test no interfiere con los demás.
    #[test]
    fn get_under_tracking_context_registers_token() {
        let (hub, _runtime) = isolated();
        let signal = Signal::new_in(7_i32, hub);

        tracking::push_context();
        let _ = signal.get();
        let deps = tracking::pop_context();

        assert_eq!(
            deps.len(),
            1,
            "un get bajo tracking registra exactamente UNA dependencia"
        );
        assert_eq!(
            deps[0].token, signal.inner.token,
            "el token registrado es el de la señal leída"
        );
        assert!(!tracking::is_tracking(), "el contexto quedó cerrado");
    }

    /// 11. `set_name` registra el nombre de diagnóstico: visible vía `name()`
    ///     y vía `registered_name` por token (camino de DevTools); otra señal
    ///     sin nombre devuelve `None`. No hace falta TEST_LOCK: los tokens son
    ///     únicos por señal, así que el registro global no colisiona entre
    ///     tests que corren en paralelo.
    #[test]
    fn set_and_get_name() {
        let (hub, _runtime) = isolated();
        let s = Signal::new_in(0_i32, Arc::clone(&hub));
        let otra = Signal::new_in(0_i32, hub);

        assert_eq!(s.name(), None, "sin registrar no hay nombre");
        assert_eq!(otra.name(), None);

        s.set_name("contador");
        assert_eq!(s.name(), Some(String::from("contador")));
        assert_eq!(
            registered_name(&s.inner.token),
            Some(String::from("contador")),
            "el nombre también se lee por token (camino de DevTools)"
        );
        assert_eq!(otra.name(), None, "otra señal no comparte el nombre");
    }

    /// 12. Re-registrar reemplaza: el último nombre escrito es el vigente
    ///     (también en la lectura por token de DevTools).
    #[test]
    fn re_register_replaces() {
        let (hub, _runtime) = isolated();
        let s = Signal::new_in(0_i32, hub);

        s.set_name("a");
        assert_eq!(s.name(), Some(String::from("a")));

        s.set_name("b");
        assert_eq!(s.name(), Some(String::from("b")), "re-registrar reemplaza");
        assert_eq!(
            registered_name(&s.inner.token),
            Some(String::from("b")),
            "el reemplazo también vale para la lectura por token"
        );
    }

    /// 13. El registro global de nombres no filtra: al dropear una señal
    ///     nombrada, su entrada en `NAMES` desaparece con ella. Varias pruebas
    ///     registran nombres en paralelo, así que la comprobación por token es
    ///     la fuente de verdad y la de longitud se reintenta de forma acotada
    ///     (otro test puede soltar los suyos durante la ventana).
    #[test]
    fn names_map_does_not_leak_dropped_signals() {
        let baseline = names_len_for_test();

        let mut tokens = Vec::new();
        {
            let (hub, _runtime) = isolated();
            let mut signals = Vec::new();
            for index in 0..50_i32 {
                let signal = Signal::new_in(index, Arc::clone(&hub));
                signal.set_name(format!("señal-{index}"));
                tokens.push(signal.inner.token);
                signals.push(signal);
            }
            assert!(
                tokens.iter().all(|token| registered_name(token).is_some()),
                "las 50 señales nombradas deben estar registradas"
            );
        } // Los 50 handles mueren aquí: cada Drop retira su nombre.

        for token in &tokens {
            assert_eq!(
                registered_name(token),
                None,
                "el nombre de una señal dropeada no debe sobrevivirla"
            );
        }

        // Reintento acotado: otro test concurrente puede estar soltando sus
        // propias señales nombradas mientras corremos.
        let mut len = names_len_for_test();
        for _ in 0..100_000 {
            if len <= baseline {
                break;
            }
            thread::yield_now();
            len = names_len_for_test();
        }
        assert!(
            len <= baseline,
            "el registro no debe crecer con señales dropeadas (baseline {baseline}, actual {len})"
        );
    }

    /// 14. Cancelar (o soltar) una `Subscription` cuya señal ya murió es un
    ///     no-op seguro: el handle guarda un `Weak`, el `upgrade()` falla y no
    ///     se toca ninguna lista inexistente.
    #[test]
    fn subscription_cancel_after_signal_drop_is_safe() {
        let (hub, _runtime) = isolated();
        let signal = Signal::new_in(0_i32, hub);

        let mut explicit = signal.subscribe(|_value: &i32| {});
        let raii = signal.subscribe(|_value: &i32| {});
        assert_eq!(signal.subscriber_count(), 2);

        drop(signal);

        assert!(
            !explicit.cancel(),
            "sin lista viva, cancel es un no-op silencioso"
        );
        assert!(!explicit.cancel(), "y sigue siendo idempotente");
        // El Drop RAII tampoco debe paniquear con la fuente ya muerta.
        drop(raii);
    }

    /// 15. La lista de suscriptores (y con ella los callbacks) muere con la
    ///     señal: la `Subscription` solo la referencia por `Weak`, así que no
    ///     la retiene. El `Weak` testigo permite observarlo.
    #[test]
    fn subscriber_list_is_freed_when_signal_drops() {
        let (hub, _runtime) = isolated();
        let signal = Signal::new_in(0_i32, hub);
        let witness = Arc::downgrade(&signal.inner.list);

        let _subscription = signal.subscribe(|_value: &i32| {});
        assert!(
            witness.upgrade().is_some(),
            "mientras la señal vive, la lista también"
        );

        drop(signal);

        assert!(
            witness.upgrade().is_none(),
            "la suscripción no debe mantener viva la lista de una señal dropeada"
        );
    }

    /// 16. R03 §A.2/§A.10: `update` es un RMW SERIALIZADO por `L_write`.
    ///     Cuatro hilos hacen `|v| *v += 1` simultáneos (Barrier FUERA del
    ///     reductor) sobre la MISMA señal: cada sección lee, muta, compara y
    ///     publica sin soltar `L_write`, así que NO se pierden incrementos.
    ///     El valor final es SIEMPRE 4 y la versión SIEMPRE 4 (antes se
    ///     perdían escrituras por last-writer-wins).
    #[test]
    fn concurrent_updates_are_serialized() {
        let (hub, runtime) = isolated();
        let signal = Signal::new_in(0_i32, hub);

        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let barrier = Arc::clone(&barrier);
            let signal = signal.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                signal.update(|value| *value += 1);
            }));
        }
        for handle in handles {
            handle
                .join()
                .expect("los productores no deben entrar en pánico");
        }

        assert_eq!(
            signal.get(),
            4,
            "las 4 escrituras se serializaron: no se pierde ningún incremento"
        );
        assert_eq!(signal.version(), 4, "una versión por cambio real");

        // Tras drenar: UNA entrega consolidada con el snapshot de MAYOR
        // versión (el valor 4), que es también el vigente.
        let seen: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let keep_in = Arc::clone(&seen);
        let _keep = signal.subscribe(move |value: &i32| {
            keep_in.lock().unwrap().push(*value);
        });
        assert!(
            runtime.drain(),
            "la notificación consolidada está pendiente"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![4],
            "UNA sola entrega con el valor final serializado"
        );
    }

    /// 17. Contrato M-02.5: la entrega es el ÚLTIMO push encolado, no el
    ///     último VALOR. Secuencia A→B→A (con valores distinguibles por el
    ///     camino: 1→2→1) antes del drenaje: la cola deduplica por token
    ///     conservando el ÚLTIMO snapshot, así que hay UNA sola entrega con el
    ///     valor A final (aunque A ya había sido escrito y "visto" antes).
    ///     Bindings que exijan exactitud releen con `get` en el callback.
    #[test]
    fn aba_sequence_delivers_last_value_once() {
        let (hub, runtime) = isolated();

        let signal = Signal::new_in(0_i32, hub);
        let seen: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        // Handle RAII vivo hasta el final del test (patrón de los tests 4/8).
        let _keep = {
            let seen = Arc::clone(&seen);
            signal.subscribe(move |value: &i32| {
                seen.lock().unwrap().push(*value);
            })
        };

        // A→B→A: el valor final (1) coincide con uno INTERMEDIO de la ráfaga.
        assert!(signal.set(1));
        assert!(signal.set(2));
        assert!(signal.set(1));
        assert_eq!(signal.version(), 3, "tres cambios reales");
        assert_eq!(signal.get(), 1, "el valor vigente es el último escrito (A)");

        assert!(runtime.drain(), "había una notificación pendiente");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![1],
            "UNA sola entrega, con el ÚLTIMO snapshot (A final), pese al rebote A→B→A"
        );
        assert!(!runtime.drain(), "nada más pendiente tras la entrega");
        assert!(!runtime.has_pending(), "no queda cursor ni cola");
    }

    /// 18. Contrato M-02.5 (entrega ≠ re-lectura): el callback recibe el
    ///     SNAPSHOT capturado al push, pero la entrega corre FUERA de todo
    ///     lock, así que un suscriptor que llama `get()` DENTRO del callback
    ///     ve el valor VIGENTE (que puede ser más nuevo que el snapshot si
    ///     otro hilo escribió entre el push y el drenaje). Aquí el snapshot y
    ///     el vigente coinciden (no hay escritor concurrente): fija que leer
    ///     dentro del callback es seguro y no está prohibido.
    #[test]
    fn callback_get_inside_delivery_sees_current_value() {
        let (hub, runtime) = isolated();
        let signal = Signal::new_in(0_i32, hub);

        let observed: Arc<Mutex<Vec<(i32, i32)>>> = Arc::new(Mutex::new(Vec::new()));
        let reader = signal.clone();
        let _keep = {
            let observed = Arc::clone(&observed);
            signal.subscribe(move |snapshot: &i32| {
                // Relectura segura dentro del callback (sin locks tomados).
                let current = reader.get();
                observed.lock().unwrap().push((*snapshot, current));
            })
        };

        assert!(signal.set(42));
        assert!(runtime.drain(), "había una notificación pendiente");

        assert_eq!(
            *observed.lock().unwrap(),
            vec![(42, 42)],
            "snapshot entregado 42 y valor vigente 42: get() dentro del callback es seguro y ve el vigente"
        );
    }

    /// 19. `with` registra la dependencia igual que `get`: un `Computed` que
    ///     lee con `with` se recalcula cuando la señal cambia (R03 §A.6/§A.9).
    #[test]
    fn with_registers_tracking_and_recomputes() {
        let (hub, runtime) = isolated();
        let signal = Signal::new_in(3_i32, hub);

        let source = signal.clone();
        let computed = Computed::new(move || source.with(|value| value * 2));
        assert_eq!(computed.get(), 6, "evaluación eager vía with");
        assert_eq!(
            computed.dependency_count(),
            1,
            "with registra la señal como dependencia, igual que get"
        );

        assert!(signal.set(5), "3 → 5 debe notificar");
        assert!(runtime.drain(), "reevaluación pendiente del computed");
        assert_eq!(
            computed.get(),
            10,
            "el computed que leyó con with se recalculó"
        );
    }

    /// 20. `with` ejecuta `f` SIN locks del valor: dentro de `f` se pueden
    ///     llamar `get` y `with` de la MISMA señal sin bloquearse (R03 §A.6).
    #[test]
    fn with_runs_without_value_lock() {
        let (hub, _runtime) = isolated();
        let signal = Signal::new_in(7_i32, hub);

        let observed = signal.with(|value| {
            // Si `with` sostuviera `L_value`, estas dos lecturas podrían
            // bloquearse contra el lock ya tomado en el mismo hilo.
            let via_get = signal.get();
            let via_with = signal.with(|again| *again);
            (*value, via_get, via_with)
        });

        assert_eq!(
            observed,
            (7, 7, 7),
            "f corre sin locks: get/with anidados devuelven el valor vigente"
        );
    }
}
