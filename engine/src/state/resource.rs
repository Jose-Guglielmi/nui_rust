//! `Resource<T, E>`: estado de operaciones asíncronas (spec §8).
//!
//! Un [`Resource`] es una máquina de estados
//! `Idle → Loading → Ready(T) | Failed(E)` montada sobre una
//! [`Signal`](super::signal::Signal) interna. El motor NO trae runtime async
//! (Rust puro + hilo UI + hilos del usuario): el patrón honesto es una máquina
//! de estados sobre una señal — dedup, entrega diferida y wake del event loop
//! salen gratis de la infraestructura reactiva (la cola del hub), y los
//! trabajadores son hilos std del usuario o el helper [`Resource::load_with`]
//! (`thread::spawn` detached).
//!
//! # Máquina de estados
//!
//! | Desde                 | `start()`                     | `resolve(v)`         | `fail(e)`            |
//! |-----------------------|-------------------------------|----------------------|----------------------|
//! | `Idle`                | → Loading (`true`)            | ignorado (`false`)   | ignorado (`false`)   |
//! | `Loading`             | no-op (`false`, sin época)    | → Ready(v) (`true`)* | → Failed(e) (`true`)* |
//! | `Ready(_)`/`Failed(_)`| → Loading (`true`)            | ignorado (`false`)   | ignorado (`false`)   |
//!
//! \* En `Loading` SOLO si la época de la carga sigue siendo la vigente; con una
//! época ya superada por una apertura posterior (`start`, `start_flight` o
//! `load_with`), el resultado se ignora (`false`). Ver la política stale-guard
//! más abajo.
//!
//! Entrar a Loading **descarta** el valor/error anteriores: un `Ready(v)`
//! deja de ser visible por [`Resource::value`] en cuanto la nueva carga
//! arranca ("última carga gana"). `start` es idempotente EN LA MÁQUINA
//! mientras Loading (D-B-2): no reinicia la carga en curso, no notifica y
//! **no abre una época nueva**; la carga activa sigue siendo la vigente.
//!
//! # Política stale-guard: estado + época
//!
//! [`Resource::resolve`] y [`Resource::fail`] SOLO aplican si **(a)** el estado
//! actual es Loading y **(b)** la época capturada por la carga sigue siendo la
//! vigente; si falla cualquiera de las dos, retornan `false` SIN tocar nada (un
//! `Ready`/`Failed` vigente se conserva tal cual).
//!
//! La época es un `AtomicU64` interno que comparten todos los clones: cada
//! apertura de vuelo (`start`, `start_flight` o `load_with`) la incrementa y
//! ese valor pasa a ser el «vigente». [`Resource::load_with`] captura la época
//! de SU carga al arrancar y entrega el resultado por el camino interno
//! `resolve_with_epoch` / `fail_with_epoch`, que lo descarta si la época ya
//! avanzó. Consecuencia explícita y deliberada: **una apertura posterior
//! invalida el resultado del worker anterior** (política de operaciones
//! obsoletas), aunque la máquina siga en Loading.
//!
//! Los caminos públicos [`Resource::resolve`] / [`Resource::fail`] leen la
//! época VIGENTE en el momento de la llamada: se consideran publicaciones del
//! vuelo actual y aplican en cuanto el estado sea Loading. Ese es el camino de
//! los trabajadores manuales (`start()` + hilo propio + `resolve`/`fail`): no
//! gestionan épocas; su autorización es el par (estado Loading, época vigente).
//! Esa falta de época capturada es una limitación preexistente (D-B-12): la
//! vía segura es [`Resource::start_flight`], que devuelve un [`ManualFlight`]
//! con la época capturada y solo publica mientras esa época siga vigente.
//!
//! Queda una ventana mínima —igual que en `Signal::update`: clonar, decidir y
//! publicar no es un compare-and-swap— entre la comprobación de la época y la
//! escritura; con un solo vuelo en curso es inobservable y, en el peor caso,
//! gana el último escritor (la misma semántica de `Signal::set`).
//!
//! # Volver atrás: `cancel` y `reset`
//!
//! Al entrar en `Loading` el recurso guarda el estado que estaba visible (el
//! *último estable*). Solo existe mientras dura la carga: publicar un resultado
//! lo suelta.
//!
//! * [`Resource::cancel`], un pánico de `load_cancellable` y un plazo vencido
//!   **restauran** el último estable. Es lo correcto dentro de una misma sesión:
//!   cancelar una recarga deja en pantalla lo que ya había. Un pánico o un plazo
//!   vencido dejan además la causa en [`Resource::failure`].
//! * [`Resource::reset`] **no restaura nada**: descarta el valor, el error y el
//!   último estable, invalida todas las operaciones anteriores y deja `Idle`. Es
//!   lo correcto al cerrar sesión o cambiar de cuenta.
//!
//! Escribir la señal a mano (`state().set(..)`) cambia lo visible, y una carga
//! posterior vuelve a eso si se cancela; durante una carga, además, anula lo que
//! esa carga iba a restaurar o publicar. Pero **no** cancela tareas ni invalida
//! un `resolve` manual pendiente: para limpiar entre cuentas existe `reset`.
//!
//! # Dos clases de error
//!
//! * **De negocio**: la operación respondió y dijo que no (credenciales
//!   incorrectas, permiso denegado). Lo define la aplicación con `E` y se publica
//!   como [`ResourceState::Failed`].
//! * **De ejecución**: no hubo respuesta que publicar. Venció el plazo, la tarea
//!   entró en pánico o el ejecutor no la admitió. El estado vuelve al último
//!   estable —un `Ready` anterior sigue en pantalla— y la causa se lee con
//!   [`Resource::failure`].
//!
//! ```ignore
//! let texto = Computed::new(move || match sesion.snapshot_with_failure() {
//!     (ResourceState::Loading, _) => "ingresando…".into(),
//!     (ResourceState::Failed(e), _) => format!("no se pudo ingresar: {e}"),
//!     (_, Some(TaskFailure::TimedOut)) => "el servidor tardó demasiado".into(),
//!     (_, Some(_)) => "error interno; reintentar".into(),
//!     (ResourceState::Ready(s), None) => format!("hola, {s}"),
//!     (ResourceState::Idle, None) => String::new(),
//! });
//! ```
//!
//! # Hilos, cancelación y reintentos
//!
//! * `start` / `resolve` / `fail` son thread-safe como `Signal::set`: solo
//!   escriben la señal y encolan en el hub (jamás corren código de usuario).
//!   `resolve` / `fail` están pensados para el HILO TRABAJADOR.
//! * Los callbacks de suscriptores y la reevaluación de computed corren
//!   SIEMPRE en el hilo UI, durante el drenaje (reglas del módulo `signal`).
//! * [`Resource::load_with`] spawnea un hilo std DETACHED: vive hasta terminar
//!   la tarea (vida efectiva = la del proceso); no hay join.
//! * [`Resource::load_cancellable`] y [`Resource::load_cancellable_in`] usan un
//!   pool acotado, admiten plazo ([`TaskOptions`]) y entregan un
//!   [`TaskHandle`]. Son las recomendadas.
//! * **La cancelación es cooperativa**: cancelar, vencer el plazo, cerrar la
//!   sesión o desmontar el `Scope` dueño (`Scope::own_task`, en `ui`) deciden el
//!   resultado en el acto y nada de esa carga se publica. Si la closure todavía
//!   no había empezado, no corre. Si ya estaba corriendo **no se interrumpe**:
//!   sigue ocupando su worker hasta que retorne, así que conviene que consulte
//!   su [`CancelToken`].
//! * [`Resource::cancel`] descarta la carga en curso; [`Resource::reset`], también
//!   el valor. Ninguna espera a la closure.
//! * **`load_with` no se puede cancelar**: no entrega handle ni token, y su hilo
//!   corre SIEMPRE hasta el final de su `task`. Si para entonces su época ya no
//!   es la vigente, el resultado se DESCARTA. Desmontar un scope suelta el
//!   interés (la `Subscription`), no ese trabajo.
//! * **No hay reintentos automáticos**: una carga ejecuta su `task` UNA sola
//!   vez, como mucho. Reintentar es responsabilidad del llamador (otro `load_with` /
//!   `start` desde un estado distinto de Loading, p. ej. desde el `Failed` ya
//!   publicado).
//! * [`Resource::load_with`] captura el pánico de la `task` con
//!   `catch_unwind`: si la operación del usuario paniquea, el worker NO muere
//!   en silencio ni deja la máquina en Loading PARA SIEMPRE; publica
//!   `Failed("worker panicked")` (por eso `load_with` pide `E: From<String>`).
//!   El panic hook estándar sigue imprimiendo el mensaje en stderr: es global
//!   y silenciarlo afectaría a otros hilos del proceso.
//!
//! # Consumo típico para UI: `Computed` que formatea
//!
//! La forma canónica de pintar un `Resource` es un `Computed<String>` que lee
//! [`Resource::snapshot`] (rastreo automático de dependencias) y formatea el
//! estado para un binding de texto:
//!
//! ```ignore
//! let label = Computed::new(move || match resource.snapshot() {
//!     ResourceState::Idle => "sin carga".into(),
//!     ResourceState::Loading => "cargando…".into(),
//!     ResourceState::Ready(v) => format!("listo: {v}"),
//!     ResourceState::Failed(e) => format!("error: {e}"),
//! });
//! ```
//!
//! La propagación es diferida con UN drain POR SALTO (señal → computed):
//! tras `resolve` hace falta un drenaje del runtime para que el label quede
//! al día. Sin async runtime, sin callbacks fuera del hilo UI.
//!
//! El parámetro de error `E` por defecto es `String` (mensajes de error de UI
//! sin fricción); cualquier tipo con los bounds de la señal interna sirve.
//! [`Resource::load_with`] pide además `E: From<String>` para poder publicar el
//! error del supervisor de pánico (los demás métodos no añaden bounds).

use std::any::Any;
use std::fmt;
use std::ops::Deref;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::Instant;

use super::cleanup;
use super::executor::{self, Admission, RejectReason, SessionHandle, default_executor};
use super::legacy;
use super::runtime::{ReactiveHub, default_hub};
use super::signal::{OnRelease, Signal, WriteSection, inside_reducer};
use super::slot::{self, RetireResult, Slot, SlotCompletion, SlotPlacement, SlotTarget};
use super::task::{
    CancelReason, Interrupted, Publication, SlotOwner, TaskFailure, TaskJob, TaskOptions,
    TaskOutcome, TaskRecord,
};
use super::timer::discard;

/// Mensaje de error que publica el worker de [`Resource::load_with`] cuando la
/// `task` del usuario entra en pánico (requiere `E: From<String>`).
const WORKER_PANIC_ERROR: &str = "worker panicked";

/// Sentinela de tests para «sin override de límite legacy».
#[cfg(test)]
const LEGACY_LIMIT_UNSET: usize = usize::MAX;

/// Estado de un [`Resource`]: la máquina `Idle → Loading → Ready | Failed`.
///
/// Los bounds (`Clone + PartialEq + Send + Sync + 'static`) son los que exige
/// la `Signal` interna: `PartialEq` permite deduplicar transiciones (un
/// `update` que no cambia nada no notifica), `Send + Sync` deja publicar
/// resultados desde hilos trabajadores y `'static` permite cruzar al drenaje
/// como snapshot erasure.
#[derive(Debug, Clone, PartialEq)]
pub enum ResourceState<
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static,
> {
    /// Sin carga iniciada.
    Idle,
    /// Carga en curso.
    Loading,
    /// Carga exitosa con el valor.
    Ready(T),
    /// Carga fallida con el error.
    Failed(E),
}

/// Estado al que vuelve una carga que no llega a publicar.
///
/// Es el `Arc` que la señal tenía al entrar en `Loading`: se captura y se
/// restaura sin clonar `T`.
struct Stable<
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static,
> {
    state: Arc<ResourceState<T, E>>,
    /// Versión de la señal que publicó ese `Loading`. Si la señal ya no está en
    /// esta versión, alguien escribió el estado por fuera de la máquina
    /// (`Resource::state().set(..)`) y lo guardado dejó de ser válido.
    loading_version: u64,
}

/// Fallo del último intento, junto con la publicación que lo acompañó.
///
/// Vale solo mientras la señal siga exactamente en esa publicación: una carga
/// nueva, un resultado o una escritura externa lo invalidan sin borrarlo. Hacen
/// falta las dos marcas: restaurar puede volver a publicar un `Arc` anterior, y
/// una escritura externa reemplaza el `Arc` antes de subir la versión.
struct Noted {
    failure: TaskFailure,
    version: u64,
    /// Dirección del `Arc` publicado; solo se compara.
    state: usize,
}

/// Sección `L_write` en curso. Se abre con el lock tomado y se cierra después de
/// soltarlo, cuando otra pudo haber empezado: por eso solo cierra la propia.
struct OpenSection<'a> {
    counter: &'a AtomicU64,
    id: u64,
}

impl<'a> OpenSection<'a> {
    fn new(counter: &'a AtomicU64) -> Self {
        // El siguiente impar, haya cerrado o no la anterior.
        let id = (counter.load(Ordering::SeqCst) + 1) | 1;
        counter.store(id, Ordering::SeqCst);
        Self { counter, id }
    }
}

impl Drop for OpenSection<'_> {
    fn drop(&mut self) {
        let _ =
            self.counter
                .compare_exchange(self.id, self.id + 1, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// Núcleo compartido de un [`Resource`]: estado, época, último estado estable
/// y contador de propietarios de usuario.
///
/// Vive detrás de un `Arc`. Las referencias internas (`load_with`, futuras
/// tareas del ejecutor) lo comparten **sin** incrementar [`owners`](Self::owners)
/// (D-B-9); solo los clones públicos de [`Resource`] cuentan como propietarios.
pub(crate) struct ResourceCore<
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static,
> {
    /// Señal interna de la máquina: TODA la semántica del `Resource` (dedup,
    /// entrega diferida al hilo UI, wake del event loop) la presta la señal.
    state: Signal<ResourceState<T, E>>,
    /// Época (generación) del vuelo vigente, compartida por todos los clones.
    /// Toda apertura de vuelo la incrementa bajo `L_write`; los workers capturan
    /// su valor al arrancar y solo publican si sigue siendo el vigente. Es
    /// estrictamente monótona: nunca se restaura a un valor previo.
    epoch: AtomicU64,
    /// Último estado estable (`Idle`/`Ready`/`Failed`), capturado al entrar en
    /// `Loading` para que la cancelación y el `OwnerDropped` puedan restaurarlo.
    /// `None` fuera de `Loading`: el recurso no retiene una segunda copia del
    /// valor. Se accede solo bajo `L_write`, a través de [`StateDraft`].
    last_stable: Mutex<Option<Stable<T, E>>>,
    /// Causa del último fallo de ejecución. La escribe solo [`StateDraft`], bajo
    /// `L_write`; leerla toma además `L_value`. Es una hoja.
    ///
    /// Son dos lugares porque la causa se anota antes de publicar el estado que
    /// acompaña: hasta entonces, quien lea debe seguir viendo la vigente.
    noted: Mutex<[Option<Noted>; 2]>,
    /// Slot del ejecutor (activa/pendiente). Se muta solo bajo `L_write`.
    slot: Mutex<Slot>,
    /// Número de la sección de [`Self::with_state`]: impar en curso, par cerrada.
    section: AtomicU64,
    /// Alguna tarea del slot se decidió sin `L_write` ([`TaskRecord::decide`]) y falta
    /// publicarlo. Se escribe después de decidir y se borra dentro de la sección que
    /// lo publica, antes de mirar el slot.
    decided: AtomicBool,
    /// Vuelos legacy vivos abiertos por `load_with` (D-B-9). `OwnerDropped` no
    /// los invalida; `Resource::cancel` sí.
    legacy_flights: AtomicUsize,
    /// Propietarios de usuario. Solo los clones públicos de [`Resource`] lo
    /// incrementan; las referencias internas no.
    owners: AtomicUsize,
    /// Hook exclusivo de tests: observa el drop del último propietario.
    #[cfg(test)]
    owner_drop_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Contador de drops del último propietario (tests).
    #[cfg(test)]
    owner_drops: AtomicUsize,
    /// Límite legacy por `Resource` para tests aislados (`LEGACY_LIMIT_UNSET`
    /// usa el límite instalado del proceso).
    #[cfg(test)]
    legacy_limit_override: AtomicUsize,
    /// Fuerza el siguiente spawn legacy a fallar (G-2/b21/b55).
    #[cfg(test)]
    legacy_spawn_failure: std::sync::atomic::AtomicBool,
    /// Hook de pausa entre la apertura del vuelo legacy y el spawn (b55).
    #[cfg(test)]
    legacy_before_spawn: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// Estado de una operación asíncrona: máquina
/// `Idle → Loading → Ready(T) | Failed(E)` sobre una `Signal` interna.
///
/// * Clonar es barato (`Arc`): todos los clones comparten la MISMA máquina y
///   la MISMA época, y `start` / `resolve` / `fail` son thread-safe (cualquier
///   hilo). Cada clon cuenta como propietario de usuario; las referencias
///   internas del motor no.
/// * El engine no trae runtime async: los trabajadores son hilos std del
///   usuario o [`Resource::load_with`] (que spawnea por ti).
/// * Para UI se consume típicamente vía un `Computed<String>` que formatea
///   [`Resource::snapshot`] y alimenta un binding de texto (ver las docs del
///   módulo).
pub struct Resource<
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static = String,
> {
    core: CoreRef<T, E>,
}

/// Referencia de la aplicación al núcleo. Si era la última, lo que quede dentro pasa por
/// [`discard`]: el hilo de la interfaz no destruye valores que pueden tardar.
struct CoreRef<
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static,
>(Option<Arc<ResourceCore<T, E>>>);

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    Deref for CoreRef<T, E>
{
    type Target = Arc<ResourceCore<T, E>>;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("solo falta mientras se suelta")
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    Drop for CoreRef<T, E>
{
    fn drop(&mut self) {
        if let Some(core) = self.0.take() {
            core.release();
        }
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    ResourceCore<T, E>
{
    fn new(hub: Arc<ReactiveHub>) -> Self {
        Self {
            state: Signal::new_in(ResourceState::Idle, hub),
            epoch: AtomicU64::new(0),
            last_stable: Mutex::new(None),
            noted: Mutex::new([None, None]),
            slot: Mutex::new(Slot::new()),
            section: AtomicU64::new(0),
            decided: AtomicBool::new(false),
            legacy_flights: AtomicUsize::new(0),
            owners: AtomicUsize::new(1),
            #[cfg(test)]
            owner_drop_hook: Mutex::new(None),
            #[cfg(test)]
            owner_drops: AtomicUsize::new(0),
            #[cfg(test)]
            legacy_limit_override: AtomicUsize::new(LEGACY_LIMIT_UNSET),
            #[cfg(test)]
            legacy_spawn_failure: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            legacy_before_spawn: Mutex::new(None),
        }
    }

    fn epoch_now(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Ejecuta `f` en la MISMA sección `L_write` de la señal de estado, con el
    /// `Slot` y el último estable bloqueados. Devuelve el resultado de `f`
    /// aunque el estado no haya cambiado; solo notifica si `f` lo cambió.
    ///
    /// No clona ni compara `T`. Nada del usuario se destruye bajo el lock: los
    /// closures y valores retirados viven en el resultado de `f` o en el
    /// borrador, y se sueltan después de la sección (§7.1, regla 2).
    ///
    /// Antes publica lo que decidió un cierre que encontró el recurso tomado: ninguna
    /// operación posterior a un cierre ve el `Loading` de una tarea ya cancelada.
    fn with_state<R>(&self, f: impl FnOnce(&mut StateDraft<'_, T, E>, &mut Slot) -> R) -> R {
        self.publish_pending();
        self.with_section(self.state.write_section(), f)
    }

    /// Completa las cancelaciones decididas sin `L_write`, si hay alguna.
    fn publish_pending(&self) {
        if self.decided.load(Ordering::SeqCst) {
            self.publish_decided(self.state.write_section(), None);
        }
    }

    fn publish_decided(&self, lock: WriteSection<'_>, record: Option<&TaskRecord>) {
        let done = self.with_section(lock, |state, slot| {
            // Antes de mirar el slot: una decisión posterior vuelve a marcarlo.
            self.decided.swap(false, Ordering::SeqCst);
            let mut view = SlotView {
                state,
                epoch: &self.epoch,
            };
            let done = slot::settle_decided(slot, &mut view, record, Instant::now());
            if let Some(failure) = done.failure {
                state.note_failure(failure);
            }
            done
        });
        Self::after_section(done.promoted, done.discarded);
    }

    /// Lo que un cambio del slot deja para después de soltar `L_write`.
    fn after_section(promoted: Option<Arc<TaskRecord>>, discarded: Vec<TaskJob>) {
        if let Some(promoted) = &promoted {
            let _ = promoted.enqueue_self();
        }
        for job in discarded {
            job.discard();
        }
    }

    /// [`Self::with_state`] con `L_write` ya tomado.
    fn with_section<R>(
        &self,
        lock: WriteSection<'_>,
        f: impl FnOnce(&mut StateDraft<'_, T, E>, &mut Slot) -> R,
    ) -> R {
        // Se cierra después de publicar, también si `f` entra en pánico.
        let mut section = None;
        let ((out, released), retired) = self.state.transact(lock, |current, version| {
            section = Some(OpenSection::new(&self.section));
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            let mut draft = StateDraft {
                current,
                version,
                next: None,
                stable: self
                    .last_stable
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
                released: None,
                noted: &self.noted,
            };
            let out = f(&mut draft, &mut slot);
            (draft.take_next(), (out, draft.released))
        });
        drop(section);
        let states = [
            Some(retired.current),
            retired.replaced,
            released.map(|stable| stable.state),
        ];
        states.into_iter().flatten().for_each(discard_state);
        match retired.displaced.map(Arc::downcast) {
            Some(Ok(state)) => discard_state::<T, E>(state),
            other => discard(other),
        }
        out
    }

    /// Estado vigente y, si lo dejó un fallo de ejecución, su causa. Los dos se
    /// leen de la misma publicación.
    fn read_with_failure(&self) -> (Arc<ResourceState<T, E>>, Option<TaskFailure>) {
        self.state.with_version(|state, version| {
            let noted = self.noted.lock().unwrap_or_else(PoisonError::into_inner);
            let failure = noted
                .iter()
                .flatten()
                .find(|noted| noted.version == version && noted.state == Arc::as_ptr(state).addr())
                .map(|noted| noted.failure);
            (Arc::clone(state), failure)
        })
    }

    /// Anota que el ejecutor rechazó un intento que empezó en la época `since`. No
    /// toca el estado: con una carga en curso, esa carga sigue siendo la que
    /// explica el recurso. Si la época avanzó, hubo un `reset` u otra carga: el
    /// rechazo es de algo anterior y solo lo recibe quien hizo el intento.
    fn note_rejected(&self, since: u64, reason: RejectReason) -> Admission {
        self.with_state(|state, _slot| {
            if self.epoch_now() == since {
                state.note_failure(TaskFailure::Rejected(reason));
            }
        });
        Admission::Rejected(reason)
    }

    /// `true` si un vuelo con esa época puede publicar: su `Loading` sigue
    /// siendo el vigente y nadie escribió el estado por fuera de la máquina.
    fn may_publish(&self, draft: &StateDraft<'_, T, E>, epoch: u64) -> bool {
        self.epoch_now() == epoch && draft.is_own_loading()
    }

    /// Apertura de vuelo manual atómica bajo `L_write` (H-3/D-B-2).
    ///
    /// `require_slot_free` distingue `start`/`start_flight` (slot `Exec` →
    /// `None`, §2.2) de `load_with`, que ignora el slot por D-B-7.
    fn open_flight(&self, require_slot_free: bool) -> Option<u64> {
        self.with_state(|state, slot| {
            if state.is_loading() {
                // D-B-2: una carga en vuelo gana; no se abre época nueva.
                return None;
            }
            if require_slot_free && slot.is_exec() {
                return None;
            }
            let epoch = self.epoch.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
            state.enter_loading();
            Some(epoch)
        })
    }

    /// Apertura de vuelo legacy: como [`Self::open_flight`] pero ignora el
    /// slot (D-B-7) y cuenta el vuelo vivo para D-B-9.
    fn open_legacy_flight(&self) -> Option<u64> {
        self.with_state(|state, _slot| {
            if state.is_loading() {
                return None;
            }
            let epoch = self.epoch.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
            state.enter_loading();
            self.legacy_flights.fetch_add(1, Ordering::SeqCst);
            Some(epoch)
        })
    }

    fn legacy_flight_finished(&self) {
        let _ = self
            .legacy_flights
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                Some(active.saturating_sub(1))
            });
    }

    /// Compensación de un spawn legacy fallido: solo si nadie avanzó la época,
    /// abre una época NUEVA (nunca restaura la anterior) y restaura el estado
    /// (§5.1.4, R-3/R-7).
    fn compensate_failed_legacy(&self, epoch: u64) {
        self.with_state(|state, _slot| {
            if self.epoch_now() == epoch && state.is_loading() {
                let _ = self.epoch.fetch_add(1, Ordering::SeqCst);
                state.restore();
            }
        });
        self.legacy_flight_finished();
    }

    /// Publica un resultado solo si la época capturada sigue vigente y el
    /// `Loading` es el que abrió la máquina. La comprobación y la escritura
    /// ocurren en la misma sección, serializada por el `L_write` de la señal.
    /// Un resultado rechazado se destruye al volver, fuera del lock.
    ///
    /// Lo usan los vuelos con época: `load_with` y [`ManualFlight`].
    fn settle_with_epoch(&self, epoch: u64, outcome: ResourceState<T, E>) -> bool {
        let outcome = Arc::new(outcome);
        self.with_state(|state, _slot| {
            let accepted = self.may_publish(state, epoch);
            if accepted {
                state.settle(Arc::clone(&outcome));
            }
            accepted
        })
    }

    /// Publicación de los caminos históricos `resolve`/`fail`, sin identidad de
    /// vuelo (D-B-12): toma la época vigente al llamar, y el `Loading` puede
    /// haberlo escrito la aplicación. Con una activa del ejecutor devuelve
    /// `false` (§3.5).
    fn settle_current(&self, outcome: ResourceState<T, E>) -> bool {
        let epoch = self.epoch_now();
        let outcome = Arc::new(outcome);
        self.with_state(|state, slot| {
            let accepted = !slot.is_exec() && state.is_loading() && self.epoch_now() == epoch;
            if accepted {
                state.settle(Arc::clone(&outcome));
            }
            accepted
        })
    }

    /// Límite legacy efectivo: override de test si existe; si no, la
    /// configuración instalada del proceso (o su default).
    fn legacy_limit(&self) -> usize {
        #[cfg(test)]
        {
            let override_limit = self.legacy_limit_override.load(Ordering::SeqCst);
            if override_limit != LEGACY_LIMIT_UNSET {
                return override_limit;
            }
        }
        executor::legacy_thread_limit()
    }

    #[cfg(test)]
    fn take_legacy_spawn_failure(&self) -> bool {
        self.legacy_spawn_failure.swap(false, Ordering::SeqCst)
    }

    #[cfg(test)]
    fn run_legacy_before_spawn_hook(&self) {
        let hook = self
            .legacy_before_spawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Paso (b): decide slot/época bajo `L_write` y revalida `closed` con el
    /// flag atómico de la sesión (R-8).
    fn admit(&self, record: Arc<TaskRecord>, session_closed: bool) -> slot::SlotAdmission {
        self.with_state(|state, slot| {
            if session_closed {
                return slot::SlotAdmission {
                    record,
                    placement: None,
                    replaced_pending: false,
                    discarded: Vec::new(),
                    state_changed: false,
                };
            }
            let mut view = SlotView {
                state,
                epoch: &self.epoch,
            };
            let admission = slot::admit_with_slot(slot, &mut view, record);
            if !admission.is_rejected() {
                // Un intento nuevo reemplaza la causa del anterior aunque tenga
                // que esperar sin `Loading` a que la activa retorne.
                state.clear_failure();
            }
            admission
        })
    }

    /// Limpieza del retorno físico de una activa (llamada solo por el worker
    /// cuando el registro ya está `Finished`): restaura si corresponde y
    /// promueve la pendiente, que se encola después de soltar `L_write`.
    fn complete_active(&self, record: &TaskRecord) {
        let completion: SlotCompletion = self.with_state(|state, slot| {
            let mut view = SlotView {
                state,
                epoch: &self.epoch,
            };
            let completion = slot::finish_active(slot, &mut view, record, Instant::now());
            if let Some(failure) = completion.failure {
                state.note_failure(failure);
            }
            completion
        });
        Self::after_section(completion.promoted, completion.discarded);
    }

    /// Retiro único y encolado de la promovida.
    ///
    /// El CAS se hace en la misma sección que la restauración: así el resultado
    /// de la tarea y el estado del recurso se ven a la vez.
    fn retire_record_impl(&self, record: &TaskRecord, interrupted: Interrupted) -> bool {
        // Un cierre pudo decidirla sin llegar todavía a publicarla: quien cancela
        // tiene que encontrar el recurso fuera de `Loading`.
        if record.is_unpublished() {
            self.publish_decided(self.state.write_section(), Some(record));
        } else {
            self.publish_pending();
        }
        self.retire_in(self.state.write_section(), record, interrupted)
    }

    fn retire_in(
        &self,
        lock: WriteSection<'_>,
        record: &TaskRecord,
        interrupted: Interrupted,
    ) -> bool {
        let result: RetireResult = self.with_section(lock, |state, slot| {
            let mut view = SlotView {
                state,
                epoch: &self.epoch,
            };
            let result = slot::retire(slot, &mut view, record, interrupted, Instant::now());
            if let Some(failure) = result.failure {
                state.note_failure(failure);
            }
            result
        });
        Self::after_section(result.promoted, result.discarded);
        result.applied
    }

    /// Invalida un vuelo manual/legacy abriendo una época nueva y restaurando
    /// el último estable (§3.1, §4.1.4).
    fn invalidate_manual(&self) -> bool {
        self.with_state(|state, slot| {
            if !state.is_loading() || slot.is_exec() || slot.pending().is_some() {
                return false;
            }
            let _ = self.epoch.fetch_add(1, Ordering::SeqCst);
            state.restore();
            true
        })
    }

    /// `Resource::reset`: ver el contrato en el método público.
    ///
    /// Punto de linealización: la última sección `L_write` de abajo. Todo lo
    /// anterior queda invalidado en ella; lo posterior es una operación nueva.
    ///
    /// No espera a la aplicación: a quien esté dentro de un `update` o de un `set` del
    /// recurso le quita la sección, y lo que calcule no se publica.
    fn reset_all(&self) -> bool {
        let interrupted = Interrupted::Cancelled(CancelReason::Explicit);
        // Como en `with_state`: antes, lo que decidió un cierre.
        if self.decided.load(Ordering::SeqCst) {
            self.publish_decided(self.state.seize_write_section(), None);
        }
        let lock = self.state.seize_write_section();
        let (applied, version, discarded) = self.with_section(lock, |state, slot| {
            // Siempre abre época, también desde `Idle`: un `ManualFlight` viejo
            // no puede volver a coincidir con la vigente.
            let _ = self.epoch.fetch_add(1, Ordering::SeqCst);
            let (discarded, interrupted_any) = slot::interrupt_all(slot, interrupted);
            // La causa de un fallo anterior también es de lo anterior.
            let cleared = state.clear() | state.clear_failure();
            (interrupted_any || cleared, state.version(), discarded)
        });
        // Una entrega empezada antes del reset no llega a más suscriptores.
        self.state.discard_deliveries_before(version);
        // Los closures liberan su reserva del ejecutor al soltarse: fuera de
        // `L_write` (§7.1, reglas 1 y 3).
        Self::after_section(None, discarded);
        applied
    }

    /// `Resource::cancel`: retira pendiente y activa; sin tarea invalida el
    /// vuelo manual/legacy.
    fn cancel_all(&self) -> bool {
        let (pending, active) =
            self.with_state(|_state, slot| (slot.pending().cloned(), slot.active().cloned()));
        let mut applied = false;
        if let Some(pending) = &pending {
            applied |=
                self.retire_record_impl(pending, Interrupted::Cancelled(CancelReason::Superseded));
        }
        if let Some(active) = &active {
            applied |=
                self.retire_record_impl(active, Interrupted::Cancelled(CancelReason::Explicit));
        }
        if pending.is_none() && active.is_none() {
            applied |= self.invalidate_manual();
        }
        applied
    }

    /// `OwnerDropped`: decide primero la pendiente, que así no se promueve, y después la
    /// activa; sin tarea del ejecutor invalida solo el vuelo manual (el legacy se rige
    /// por D-B-9).
    ///
    /// No espera a quien esté escribiendo el recurso, ni le quita su escritura: puede ser
    /// de un hilo que solo conserva la señal. Al volver, nada de lo que estaba en curso
    /// puede publicar; el estado se actualiza cuando ese hilo suelte el recurso.
    fn owner_dropped(self: &Arc<Self>) {
        let (pending, active) = {
            let slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            (slot.pending().cloned(), slot.active().cloned())
        };
        let tasks = [pending, active];
        for record in tasks.iter().flatten() {
            let _ = record.decide(CancelReason::OwnerDropped);
        }
        for record in tasks.iter().flatten() {
            record.publish_when_free();
        }
        if tasks.iter().all(Option::is_none)
            && self.legacy_flights.load(Ordering::Acquire) == 0
            && matches!(*self.state.snapshot_untracked(), ResourceState::Loading)
        {
            // Con otra época el vuelo manual ya no puede publicar.
            let _ = self.epoch.fetch_add(1, Ordering::SeqCst);
            self.restore_when_free();
        }
    }

    /// Saca al recurso del `Loading` de un vuelo manual abandonado. Si otro hilo lo tiene,
    /// lo hace cuando lo suelte. No espera.
    fn restore_when_free(self: &Arc<Self>) {
        let later = || -> cleanup::Job {
            let core = Arc::clone(self);
            Box::new(move || {
                core.restore_when_free();
                core.release();
            })
        };
        if inside_reducer() {
            // Desde un reductor no se puede escribir ninguna señal.
            cleanup::publish(later());
            return;
        }
        let lock = self.state.try_write_section(|| -> OnRelease {
            let later = later();
            Box::new(move || cleanup::publish(later))
        });
        if let Some(lock) = lock {
            self.with_section(lock, |state, slot| {
                if state.is_loading() && !slot.is_exec() && slot.pending().is_none() {
                    state.restore();
                }
            });
        }
    }

    /// `true` si no queda dentro nada de la aplicación: ni valores ni suscriptores.
    fn is_inert(&self) -> bool {
        let stable = self
            .last_stable
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        stable.is_none()
            && self.state.subscriber_count() == 0
            && matches!(
                *self.state.snapshot_untracked(),
                ResourceState::Idle | ResourceState::Loading
            )
    }

    /// Publica el resultado del worker con su época y el estado `Loading`.
    /// Fuera de esa ventana el resultado se descarta.
    fn finish_job(
        &self,
        record: &TaskRecord,
        result: Result<Result<T, E>, Box<dyn Any + Send>>,
    ) -> TaskOutcome {
        if record.is_due(Instant::now()) {
            // Venció antes de retornar: ni resultado ni panic cuentan.
            return self.settle_failed(
                record,
                TaskOutcome::Cancelled(Interrupted::DeadlineExceeded),
                TaskFailure::TimedOut,
            );
        }
        match result {
            // D-B-3: el panic no toca `E`; restaura el último estable.
            Err(payload) => {
                self.settle_failed(record, record.panicked(payload), TaskFailure::Panicked)
            }
            Ok(Ok(value)) => {
                self.publish(record, ResourceState::Ready(value), TaskOutcome::Completed)
            }
            Ok(Err(error)) => {
                self.publish(record, ResourceState::Failed(error), TaskOutcome::Failed)
            }
        }
    }

    /// Cierra sin resultado la activa que acaba de retornar: restaura el último
    /// estable y anota la causa, si su `Loading` sigue siendo el vigente.
    fn settle_failed(
        &self,
        record: &TaskRecord,
        outcome: TaskOutcome,
        failure: TaskFailure,
    ) -> TaskOutcome {
        self.with_state(|state, _slot| {
            if record.own_epoch() == Some(self.epoch_now())
                && state.is_loading()
                && record.settle_running(outcome.clone())
            {
                state.restore();
                state.note_failure(failure);
            }
        });
        outcome
    }

    /// Intenta publicar el resultado; si no puede, devuelve el motivo leído en la
    /// MISMA sección `L_write` donde se decide el descarte (R-3). Un resultado
    /// descartado se destruye al volver, fuera del lock.
    ///
    /// Aquí se resuelve la carrera con el plazo: gana quien entra primero en
    /// `L_write`, y el reloj se vuelve a leer dentro, de modo que nada se publica
    /// con el plazo ya cumplido.
    fn publish(
        &self,
        record: &TaskRecord,
        next: ResourceState<T, E>,
        outcome: TaskOutcome,
    ) -> TaskOutcome {
        let next = Arc::new(next);
        let discarded =
            |reason: CancelReason| TaskOutcome::Discarded(Interrupted::Cancelled(reason));
        // Chequeo temprano del latch (fuera de `L_write`): si el `Scope` ya se
        // desmontó, no hay nada que publicar. Lo autoritativo es `settle_running`: el
        // desmontaje decide la tarea y no espera a esta sección.
        if record.is_scope_dismounted() {
            return discarded(CancelReason::ScopeDismounted);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        executor::test_support::pause(executor::test_support::PausePoint::PublishAfterLatchCheck);
        self.with_state(|state, _slot| {
            if record.is_scope_dismounted() {
                return discarded(CancelReason::ScopeDismounted);
            }
            let current = record
                .own_epoch()
                .is_some_and(|epoch| self.may_publish(state, epoch));
            if !current {
                return discarded(CancelReason::Superseded);
            }
            if record.is_due(Instant::now()) {
                let expired = TaskOutcome::Cancelled(Interrupted::DeadlineExceeded);
                if record.settle_running(expired.clone()) {
                    state.restore();
                    state.note_failure(TaskFailure::TimedOut);
                }
                return expired;
            }
            // El outcome se fija aquí, junto con el estado: una tarea que ya
            // publicó no puede figurar después como vencida o cancelada. Y al
            // revés: si un cierre, el desmontaje de su `Scope` o el último dueño ya
            // decidió la tarea sin tomar `L_write`, nada de ella se publica.
            if !record.settle_running(outcome.clone()) {
                return discarded(record.cancel_reason().unwrap_or(CancelReason::Shutdown));
            }
            state.settle(Arc::clone(&next));
            outcome
        })
    }

    #[cfg(test)]
    pub(crate) fn owners(&self) -> usize {
        self.owners.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn owner_drops(&self) -> usize {
        self.owner_drops.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn set_owner_drop_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self
            .owner_drop_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    /// Lineariza el drop del último propietario de usuario para tests.
    #[cfg(test)]
    fn note_owner_drop(&self) {
        self.owner_drops.fetch_add(1, Ordering::SeqCst);
        let hook = self
            .owner_drop_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }
}

/// Suelta un estado como [`discard`], sin apartar los que no tienen nada de la
/// aplicación: cerrar una sesión no necesita otro hilo para destruir un `Loading`.
fn discard_state<T, E>(state: Arc<ResourceState<T, E>>)
where
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static,
{
    // Solo recibe el valor quien suelta la última referencia, sin carreras.
    if let Some(state @ (ResourceState::Ready(_) | ResourceState::Failed(_))) =
        Arc::into_inner(state)
    {
        discard(Some(state));
    }
}

/// Borrador del estado dentro de una sección `L_write` (ver
/// [`ResourceCore::with_state`]): lo vigente, lo que se va a publicar y el
/// último estable. Todas las transiciones de la máquina pasan por aquí.
struct StateDraft<
    'a,
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static,
> {
    /// Estado vigente en la señal al entrar en la sección.
    current: &'a Arc<ResourceState<T, E>>,
    /// Versión de `current`.
    version: u64,
    /// Estado a publicar; `None` mientras no haya cambios.
    next: Option<Arc<ResourceState<T, E>>>,
    stable: MutexGuard<'a, Option<Stable<T, E>>>,
    /// Último estable retirado: puede ser la última referencia a un valor del
    /// usuario, así que se suelta fuera de la sección. Una sección retira a lo
    /// sumo uno.
    released: Option<Stable<T, E>>,
    /// Ver [`ResourceCore::noted`].
    noted: &'a Mutex<[Option<Noted>; 2]>,
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    StateDraft<'_, T, E>
{
    fn state(&self) -> &Arc<ResourceState<T, E>> {
        self.next.as_ref().unwrap_or(self.current)
    }

    fn is_loading(&self) -> bool {
        matches!(**self.state(), ResourceState::Loading)
    }

    /// Versión de la señal cuyo valor es (o será) el `Loading` del borrador.
    /// `Loading → Loading` no publica, así que conserva la versión.
    fn loading_version(&self) -> u64 {
        if matches!(**self.current, ResourceState::Loading) {
            self.version
        } else {
            self.version.wrapping_add(1)
        }
    }

    /// `Loading` abierto por la máquina y no reescrito desde afuera.
    fn is_own_loading(&self) -> bool {
        self.is_loading()
            && self
                .stable
                .as_ref()
                .is_some_and(|stable| stable.loading_version == self.loading_version())
    }

    /// Pasa a `Loading` guardando el estado visible como último estable. Si la
    /// máquina ya estaba en `Loading` (supersesión), conserva el que había. Un
    /// `Loading` escrito por fuera se adopta: desde ahora es de este vuelo, y
    /// como no se sabe qué había antes, su último estable es `Idle`.
    fn enter_loading(&mut self) {
        if self.is_own_loading() {
            return;
        }
        let state = if self.is_loading() {
            Arc::new(ResourceState::Idle)
        } else {
            Arc::clone(self.state())
        };
        let stable = Stable {
            state,
            loading_version: self.loading_version(),
        };
        self.release_stable();
        *self.stable = Some(stable);
        self.next = Some(Arc::new(ResourceState::Loading));
    }

    /// Vuelve al último estable. Si el estado se escribió por fuera durante la
    /// carga, lo guardado no vale y el recurso queda en `Idle`.
    fn restore(&mut self) {
        let valid = self.is_own_loading();
        match self.stable.take() {
            Some(stable) if valid => self.next = Some(stable.state),
            other => {
                self.released = other;
                self.next = Some(Arc::new(ResourceState::Idle));
            }
        }
    }

    /// Publica un resultado y suelta el último estable.
    fn settle(&mut self, outcome: Arc<ResourceState<T, E>>) {
        self.release_stable();
        self.next = Some(outcome);
    }

    /// Deja el recurso en `Idle` sin último estable. Devuelve `false` si ya
    /// estaba así: en ese caso no publica nada.
    fn clear(&mut self) -> bool {
        self.release_stable();
        let changed = !matches!(**self.state(), ResourceState::Idle);
        if changed {
            self.next = Some(Arc::new(ResourceState::Idle));
        }
        changed
    }

    /// Anota por qué el recurso queda sin resultado. Debe ser lo último de la
    /// sección. Con una carga en curso no hace nada.
    ///
    /// Si el estado no cambia se vuelve a publicar el mismo: quien observa el
    /// recurso tiene que enterarse. Si tampoco cambia la causa no hay nada que
    /// contar, igual que en un `set` con el mismo valor: así, un observador que
    /// reintenta al ver un rechazo no se realimenta mientras el pool siga lleno.
    fn note_failure(&mut self, failure: TaskFailure) {
        if self.is_loading() {
            return;
        }
        if self.next.is_none() {
            if self.failure() == Some(failure) {
                return;
            }
            self.next = Some(Arc::clone(self.current));
        }
        let next = Noted {
            failure,
            version: self.version(),
            state: Arc::as_ptr(self.state()).addr(),
        };
        let mut noted = self.noted.lock().unwrap_or_else(PoisonError::into_inner);
        // Ocupa el lugar que no es el vigente.
        let free = usize::from(self.is_current(&noted[0]));
        noted[free] = Some(next);
    }

    /// `true` si la causa acompaña al estado que está publicado ahora.
    fn is_current(&self, noted: &Option<Noted>) -> bool {
        noted
            .as_ref()
            .is_some_and(|noted| noted.version == self.version)
    }

    /// Causa vigente al entrar en la sección.
    fn failure(&self) -> Option<TaskFailure> {
        let noted = self.noted.lock().unwrap_or_else(PoisonError::into_inner);
        noted
            .iter()
            .find(|noted| self.is_current(noted))
            .and_then(|noted| noted.as_ref())
            .map(|noted| noted.failure)
    }

    /// Deja sin efecto la causa vigente, si la hay, y devuelve si la había.
    /// Alcanza con que haya otra publicación: si el estado no cambia, vuelve a
    /// publicar el mismo.
    fn clear_failure(&mut self) -> bool {
        let current = self.failure().is_some();
        if current && self.next.is_none() {
            self.next = Some(Arc::clone(self.current));
        }
        current
    }

    fn release_stable(&mut self) {
        if let Some(stable) = self.stable.take() {
            debug_assert!(self.released.is_none(), "dos estables en una sección");
            self.released = Some(stable);
        }
    }

    /// Versión que tendrá la señal al cerrar la sección.
    fn version(&self) -> u64 {
        self.version
            .wrapping_add(u64::from(self.next.is_some() && !self.is_noop()))
    }

    /// `Loading → Loading` (restaurar y promover en la misma sección) no es un
    /// cambio observable.
    fn is_noop(&self) -> bool {
        self.is_loading() && matches!(**self.current, ResourceState::Loading)
    }

    /// Estado que hay que publicar, si el borrador lo cambió.
    fn take_next(&mut self) -> Option<Arc<ResourceState<T, E>>> {
        if self.is_noop() {
            None
        } else {
            self.next.take()
        }
    }
}

/// Vista del borrador que implementa [`SlotTarget`] dentro de una sección
/// `L_write`.
struct SlotView<
    'a,
    'b,
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static,
> {
    state: &'a mut StateDraft<'b, T, E>,
    epoch: &'a AtomicU64,
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    SlotTarget for SlotView<'_, '_, T, E>
{
    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    fn loading_epoch(&self) -> Option<u64> {
        self.state
            .is_loading()
            .then(|| self.epoch.load(Ordering::SeqCst))
    }

    fn restore_last_stable(&mut self) {
        self.state.restore();
    }

    fn open_loading_epoch(&mut self) -> u64 {
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        self.state.enter_loading();
        epoch
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    SlotOwner for ResourceCore<T, E>
{
    fn retire_record(&self, record: &TaskRecord, interrupted: Interrupted) -> bool {
        self.retire_record_impl(record, interrupted)
    }

    fn try_expire_record(&self, record: &TaskRecord, on_release: &dyn Fn() -> OnRelease) -> bool {
        if self.decided.load(Ordering::SeqCst) && !self.try_publish_decided(record, on_release) {
            return false;
        }
        let Some(lock) = self.state.try_write_section(on_release) else {
            return false;
        };
        self.retire_in(lock, record, Interrupted::DeadlineExceeded);
        true
    }

    fn note_decided(&self) {
        self.decided.store(true, Ordering::SeqCst);
    }

    fn try_publish_decided(&self, record: &TaskRecord, on_release: &dyn Fn() -> OnRelease) -> bool {
        let Some(lock) = self.state.try_write_section(on_release) else {
            return false;
        };
        self.publish_decided(lock, Some(record));
        true
    }

    fn release(self: Arc<Self>) {
        // Uno vacío no necesita otro hilo que lo destruya.
        if let Some(core) = Arc::into_inner(self)
            && !core.is_inert()
        {
            discard(Some(core));
        }
    }

    fn is_active(&self, record: &TaskRecord) -> bool {
        self.with_state(|_state, slot| {
            slot.active()
                .is_some_and(|active| std::ptr::eq(active.as_ref(), record))
        })
    }

    fn finish_record(&self, record: &TaskRecord) {
        self.complete_active(record);
    }

    fn is_sensitive(&self) -> bool {
        self.state.is_sensitive()
    }

    fn publication(&self) -> Publication {
        let version = self.state.version();
        // Con el `Release` de `transact`: quien ve la versión nueva ya no puede
        // leer el valor anterior.
        fence(Ordering::Acquire);
        Publication {
            version,
            section: self.section.load(Ordering::SeqCst),
        }
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    Resource<T, E>
{
    /// Resource en estado Idle sobre el hub por defecto del proceso.
    #[must_use]
    pub fn new() -> Self {
        Self::new_in(default_hub())
    }

    /// (crate) Resource sobre un hub explícito (tests / aislamiento).
    ///
    /// `pub(crate)` porque `ReactiveHub` es `pub(crate)` (mismo patrón que
    /// `Signal::new_in`).
    #[must_use]
    pub(crate) fn new_in(hub: Arc<ReactiveHub>) -> Self {
        Self {
            core: CoreRef(Some(Arc::new(ResourceCore::new(hub)))),
        }
    }

    /// (interno) Referencia al núcleo que **no** cuenta como propietario de
    /// usuario. La usan los vuelos internos (por ejemplo `load_with`) para
    /// sobrevivir al último drop de usuario sin alterar `owners` (D-B-9).
    pub(crate) fn share_internal(&self) -> Arc<ResourceCore<T, E>> {
        Arc::clone(&self.core)
    }

    /// Override aislado del límite legacy para tests (sin tocar la config
    /// global del proceso).
    #[cfg(test)]
    pub(crate) fn set_test_legacy_limit(&self, limit: usize) {
        self.core
            .legacy_limit_override
            .store(limit, Ordering::SeqCst);
    }

    /// Fuerza que el próximo `load_with` falle al crear el hilo (G-2).
    #[cfg(test)]
    pub(crate) fn fail_next_legacy_spawn(&self) {
        self.core.legacy_spawn_failure.store(true, Ordering::SeqCst);
    }

    /// Instala una pausa entre la apertura del vuelo legacy y el spawn (b55).
    #[cfg(test)]
    pub(crate) fn set_test_legacy_before_spawn_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self
            .core
            .legacy_before_spawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    /// Señal de estado (para `Computed` que formatean y para bindings).
    ///
    /// Leerla con `get()` —directa o vía [`Resource::snapshot`]— bajo un
    /// `Computed` la registra como dependencia: el computed se reevalúa en el
    /// drenaje siguiente a cada transición. También sirve para `subscribe`
    /// (los callbacks corren en el hilo UI, durante el drenaje).
    ///
    /// Escribirla directamente no es una forma segura de cambiar de cuenta: no
    /// cancela tareas ni invalida operaciones. Para eso, [`Resource::reset`].
    #[must_use]
    pub fn state(&self) -> &Signal<ResourceState<T, E>> {
        &self.core.state
    }

    /// Marca el inicio de una carga: pasa el estado a [`ResourceState::Loading`]
    /// y, si transita, abre una ÉPOCA nueva (invalida los workers anteriores).
    ///
    /// * Retorna `true` si transitó (desde Idle/Ready/Failed).
    /// * Es idempotente mientras Loading (D-B-2): retorna `false` SIN
    ///   reiniciar la carga en curso, sin notificar y **sin abrir época**. La
    ///   carga activa sigue siendo la vigente; para supersederla existe
    ///   [`Resource::start_flight`] desde un estado estable o (en B-U2) la
    ///   cancelación explícita. El estado sigue en Loading: alguien debe
    ///   publicar el resultado (`resolve`/`fail`) o completar el vuelo.
    /// * Entrar a Loading DESCARTA el valor/error anteriores: un `Ready(v)`
    ///   previo deja de ser accesible por [`Resource::value`] en cuanto la
    ///   nueva carga arranca. Quien quiera conservarlo, que clone el snapshot
    ///   antes de llamar `start`.
    pub fn start(&self) -> bool {
        self.core.open_flight(true).is_some()
    }

    /// Abre un vuelo manual seguro con la época capturada (D-B-12).
    ///
    /// Devuelve `None` si no puede abrir el vuelo (ya está `Loading`). En otro
    /// caso incrementa la época bajo `L_write`, publica `Loading` y entrega un
    /// [`ManualFlight`] que solo publicará mientras esa época siga vigente.
    /// Soltar el `ManualFlight` sin publicar no cambia nada.
    #[must_use]
    pub fn start_flight(&self) -> Option<ManualFlight<T, E>> {
        let epoch = self.core.open_flight(true)?;
        Some(ManualFlight {
            core: CoreRef(Some(self.share_internal())),
            epoch,
        })
    }

    /// Publica el valor de la carga (SOLO si el estado actual es Loading y la
    /// época sigue siendo la vigente).
    ///
    /// Stale-guard: si el estado ya NO es Loading (la carga fue reiniciada,
    /// ya terminó o nunca empezó), o si una apertura posterior abrió una época
    /// nueva, el resultado se IGNORA: retorna `false` sin tocar nada — el
    /// `Ready`/`Failed` vigente se conserva tal cual. Ver la política de
    /// épocas en las docs del módulo.
    ///
    /// Este camino lee la época VIGENTE: es la publicación del vuelo actual.
    /// Toma esta decisión: el trabajador manual que llamó `start` y luego
    /// `resolve` queda autorizado mientras la máquina siga en Loading, sin
    /// gestionar épocas a mano. Esa falta de época capturada es la limitación
    /// preexistente documentada (D-B-12); para publicaciones seguras usar
    /// [`Resource::start_flight`] / [`ManualFlight`].
    ///
    /// Thread-safe: pensado para el hilo trabajador (`load_with` usa el camino
    /// interno `resolve_with_epoch` desde su hilo spawned). Retorna `true` si
    /// aplicó.
    pub fn resolve(&self, value: T) -> bool {
        self.core.settle_current(ResourceState::Ready(value))
    }

    /// Publica el error de la carga (SOLO si el estado actual es Loading y la
    /// época sigue siendo la vigente).
    ///
    /// Stale-guard idéntico al de [`Resource::resolve`]: fuera de Loading —o
    /// con una época ya superada por una apertura posterior— retorna `false`
    /// sin tocar nada. Thread-safe: pensado para el hilo trabajador. Retorna
    /// `true` si aplicó. Conserva la limitación sin época de D-B-12.
    pub fn fail(&self, error: E) -> bool {
        self.core.settle_current(ResourceState::Failed(error))
    }

    /// Helper de carga heredado: reserva el cupo legacy, arranca la máquina y
    /// crea un hilo `thread::spawn` detached que corre `task` y publica su
    /// `Result` (vía el camino interno con época).
    ///
    /// * Reserva atómica del cupo global de proceso **antes** de tocar estado o
    ///   crear el hilo (§5.1). Sin cupo o con `legacy_threads = 0` (D-B-8)
    ///   retorna `false` sin abrir época ni cambiar el estado (I-23).
    /// * Retorna `false` si ya estaba `Loading` (D-B-2) o si el `Resource` está
    ///   en `Loading`; el permiso reservado se libera al volver (I-22, b44).
    /// * Si `Builder::spawn` falla, el permiso se libera una sola vez (G-2) y,
    ///   si nadie avanzó la época, se abre una época NUEVA y se restaura
    ///   `last_stable`; la función retorna `false` sin pánico (§5.1.4).
    /// * El hilo es DETACHED: vive hasta terminar la tarea aunque el `Resource`
    ///   original se suelte. El worker retiene una referencia **interna** al
    ///   núcleo (`share_internal`) que NO cuenta como propietario de usuario,
    ///   por eso sigue publicando tras el último drop (D-B-9).
    /// * El worker captura la época de SU carga y solo publica si sigue siendo
    ///   la vigente: una apertura posterior descarta su resultado.
    /// * Supervisor de pánico: la `task` se envuelve en
    ///   `catch_unwind(AssertUnwindSafe(..))`. Si paniquea, el worker publica
    ///   `Failed("worker panicked")` —por eso se pide `E: From<String>`— y la
    ///   máquina sale de Loading (no se queda colgada). El panic hook estándar
    ///   sigue escribiendo en stderr.
    /// * No usa el slot del ejecutor (D-B-7): puede coexistir con una activa
    ///   cancelada físicamente viva; la época decide qué publicación vale.
    pub fn load_with(&self, task: impl FnOnce() -> Result<T, E> + Send + 'static) -> bool
    where
        E: From<String>,
    {
        let Some(permit) = legacy::try_acquire_legacy_permit(self.core.legacy_limit()) else {
            return false;
        };
        let Some(epoch) = self.core.open_legacy_flight() else {
            // Rechazo por `Loading`/cupo: el guard libera el permiso al volver.
            return false;
        };
        #[cfg(test)]
        self.core.run_legacy_before_spawn_hook();
        // Referencia interna: mantiene vivo el núcleo sin contar como owner.
        let worker = self.share_internal();
        let compensator = Arc::clone(&worker);
        let body = move || {
            // El permiso vive en el hilo: se libera al terminar o al panic.
            let _permit = permit;
            // `AssertUnwindSafe`: el closure es `Send + 'static` pero NO
            // `UnwindSafe` por diseño (un `FnOnce` de usuario puede capturar
            // `&mut`/interiores mutables). Aceptamos esa aserción a
            // sabiendas porque tras un pánico NO reutilizamos nada de la
            // tarea: solo se publica un `Failed` en la máquina.
            let outcome = panic::catch_unwind(AssertUnwindSafe(task));
            match outcome {
                Ok(Ok(value)) => {
                    let _ = worker.settle_with_epoch(epoch, ResourceState::Ready(value));
                }
                Ok(Err(error)) => {
                    let _ = worker.settle_with_epoch(epoch, ResourceState::Failed(error));
                }
                Err(_) => {
                    // El pánico no puede dejar la máquina en Loading eterno.
                    let error = E::from(String::from(WORKER_PANIC_ERROR));
                    let _ = worker.settle_with_epoch(epoch, ResourceState::Failed(error));
                }
            }
            // D-B-9: el vuelo legacy deja de contar al terminar.
            worker.legacy_flight_finished();
        };
        #[cfg(test)]
        let injected_failure = self.core.take_legacy_spawn_failure();
        #[cfg(not(test))]
        let injected_failure = false;
        let spawned = if injected_failure {
            // `Builder::spawn` destruye el closure al fallar; el Drop del
            // permiso lo libera exactamente una vez (G-2).
            drop(body);
            Err(std::io::Error::other("spawn legacy inyectado"))
        } else {
            thread::Builder::new()
                .name(String::from("nui-legacy-load"))
                .spawn(body)
        };
        if spawned.is_err() {
            compensator.compensate_failed_legacy(epoch);
            return false;
        }
        true
    }

    /// Admite una tarea cancelable en la sesión headless del proceso.
    ///
    /// Firmas exactas de §12. Usa el vuelo del ejecutor (slot + época): el
    /// worker publica solo si su registro sigue siendo el `Loading` vigente.
    /// `Rejected` no deja reserva ni cambia el estado; si no hay otra carga en
    /// curso, la causa queda en [`Resource::failure`].
    ///
    /// Con [`TaskOptions::deadline`] la carga vence sola aunque `task` siga
    /// bloqueada. `task` puede consultar `CancelToken::check` para dejar de
    /// trabajar; si no lo hace, su resultado se descarta igual.
    pub fn load_cancellable(
        &self,
        options: TaskOptions,
        task: impl FnOnce(&CancelToken) -> Result<T, E> + Send + 'static,
    ) -> Admission {
        let since = self.core.epoch_now();
        match default_executor() {
            Ok(executor) => self.load_cancellable_in(&executor.headless_session(), options, task),
            Err(reason) => self.core.note_rejected(since, reason),
        }
    }

    /// Admite una tarea cancelable en una sesión explícita (§6.1).
    pub fn load_cancellable_in(
        &self,
        session: &SessionHandle,
        options: TaskOptions,
        task: impl FnOnce(&CancelToken) -> Result<T, E> + Send + 'static,
    ) -> Admission {
        let core = Arc::clone(&self.core);
        let since = core.epoch_now();
        // El enganche de promoción necesita el registro; el closure se crea
        // antes que él (el ejecutor lo construye), así que se rellena aquí y el
        // job no corre hasta después (activa o promoción).
        let record_slot: Arc<OnceLock<Weak<TaskRecord>>> = Arc::new(OnceLock::new());
        let job = {
            let core = Arc::clone(&core);
            let record_slot = Arc::clone(&record_slot);
            Box::new(move || {
                let Some(record) = record_slot.get().and_then(Weak::upgrade) else {
                    return TaskOutcome::Failed;
                };
                let token = CancelToken {
                    record: Arc::clone(&record),
                };
                let result = panic::catch_unwind(AssertUnwindSafe(|| task(&token)));
                core.finish_job(&record, result)
            })
        };
        let reservation = match executor::reserve_and_register(session, options, job) {
            Ok(reservation) => reservation,
            Err(reason) => return self.core.note_rejected(since, reason),
        };
        #[cfg(test)]
        executor::test_support::pause(executor::test_support::PausePoint::AfterReserve);
        let record = reservation.record();
        let owner_core: Arc<ResourceCore<T, E>> = Arc::clone(&self.core);
        let owner: Arc<dyn SlotOwner> = owner_core;
        record.set_owner(Arc::downgrade(&owner));
        drop(owner);
        let _ = record_slot.set(Arc::downgrade(&record));

        let closed = session.is_closed();
        let decision = core.admit(Arc::clone(&record), closed);
        if decision.is_rejected() {
            drop(reservation);
            // Compensación sin cambio visible; el CAS libera la reserva.
            let _ = record.cancel_with(CancelReason::Superseded);
            return self.core.note_rejected(since, RejectReason::ShuttingDown);
        }
        if decision.placement == Some(SlotPlacement::Active) {
            // N-5: si la sesión se cerró entre (b) y (c), el retiro ya restauró
            // `last_stable`; la admisión no puede responder `Accepted`.
            return match executor::enqueue_checked(reservation) {
                Ok(admission) => {
                    session.arm_deadline(&record);
                    admission
                }
                Err(reason) => {
                    // Solo es un fallo del recurso si lo retiró el cierre y nada
                    // lo cambió después: un `cancel` o un `reset` en medio no lo
                    // son. Se decide bajo `L_write`, el mismo lock que toman.
                    core.with_state(|state, _slot| {
                        if record.cancel_reason() == Some(CancelReason::Shutdown)
                            && record.own_epoch() == Some(core.epoch_now())
                        {
                            state.note_failure(TaskFailure::Rejected(reason));
                        }
                    });
                    Admission::Rejected(reason)
                }
            };
        }
        // Pendiente: no se encola hasta la promoción (F-2); la reserva queda
        // retenida por el guard dentro del job.
        drop(reservation);
        session.arm_deadline(&record);
        let handle = super::task::TaskHandle::from_record(record);
        if decision.replaced_pending {
            Admission::Replaced(handle)
        } else {
            Admission::Accepted(handle)
        }
    }

    /// Cancela la activa y la pendiente del ejecutor; sin tarea del ejecutor
    /// invalida el vuelo manual/legacy (§3.1, R-6).
    ///
    /// Devuelve `true` si canceló la activa, la pendiente o invalidó el vuelo.
    ///
    /// **Restaura el último estado estable**: si antes de la carga había un
    /// `Ready(v)`, vuelve a verse `v`. Para no conservar nada de lo anterior
    /// (cierre de sesión, cambio de cuenta) usar [`Resource::reset`].
    ///
    /// A diferencia de `reset`, espera a quien esté escribiendo el recurso.
    pub fn cancel(&self) -> bool {
        self.core.cancel_all()
    }

    /// Vacía el recurso e invalida todo lo anterior: queda en `Idle`, sin valor,
    /// sin error y sin último estado estable que restaurar.
    ///
    /// Es la operación para cerrar sesión o cambiar de cuenta. A diferencia de
    /// [`Resource::cancel`], que vuelve a lo que había antes de la carga, después
    /// de `reset` ninguna cancelación, pánico ni plazo puede recuperar datos
    /// anteriores.
    ///
    /// Cuando `reset` retorna, y para **todos los clones** del recurso:
    ///
    /// * Ninguna operación anterior con identidad puede publicar: tareas de
    ///   `load_cancellable` (en cola, en curso o pendientes), hilos de
    ///   `load_with` y cada [`ManualFlight`] abierto. Su resultado se descarta.
    /// * Las tareas en cola se retiran sin ejecutarse. Las que ya corren ven la
    ///   cancelación en su [`CancelToken`] con motivo `Explicit`; no se las
    ///   interrumpe ni se espera a que terminen.
    /// * Ningún suscriptor empieza a recibir un estado anterior, aunque su
    ///   entrega ya estuviera en marcha. Recibe una sola notificación de `Idle`,
    ///   o ninguna si el recurso ya estaba en `Idle` y sin fallo.
    /// * [`Resource::failure`] vuelve a `None`, y ninguna operación anterior —ni
    ///   su plazo, ni su pánico— puede volver a fijarlo.
    /// * Ninguna escritura directa de [`Resource::state`] que ya hubiera empezado se
    ///   aplica, aunque siga en curso: su `set` devuelve `false` y su `update`, `None`.
    ///   Si otro hilo está dentro del reductor, este termina sobre su propia copia,
    ///   que se descarta.
    /// * La marca de [`Signal::mark_sensitive`] se conserva.
    ///
    /// Devuelve `true` si había algo que descartar (un estado distinto de `Idle`,
    /// un fallo o una tarea viva). Llamarla de nuevo es seguro y no notifica.
    ///
    /// # Después de `reset`
    ///
    /// Se pueden iniciar operaciones nuevas enseguida. Si una tarea anterior del
    /// ejecutor sigue corriendo porque ignora la cancelación, conserva su lugar
    /// hasta que retorne: mientras tanto `load_cancellable` queda a la espera (el
    /// estado sigue en `Idle` hasta que arranca) y `start`/`start_flight`
    /// devuelven `false`/`None`. `load_with`, o un `Resource` nuevo, no esperan.
    ///
    /// # Lo que no cubre
    ///
    /// * [`Resource::resolve`] y [`Resource::fail`] no llevan identidad: si un
    ///   hilo viejo los llama cuando ya hay otra carga manual abierta, publican en
    ///   ella. Usar [`Resource::start_flight`]. Lo mismo vale para una escritura de
    ///   [`Resource::state`] que un hilo viejo empiece después del `reset`.
    /// * No alcanza a las copias que ya tenga la aplicación (`snapshot`, `value`,
    ///   otras señales, un `Computed` hasta que se propague: un drenaje por nivel) ni
    ///   a lo que retenga una tarea que sigue viva, y no sobrescribe memoria liberada.
    ///   `ui::nav::Navigator::switch_session` espera esa propagación.
    ///
    /// # Hilos y reentrancia
    ///
    /// Thread-safe. No espera a código de la aplicación: ni a quien esté escribiendo
    /// el recurso ni a sus tareas. Puede llamarse desde un callback de suscriptor
    /// o desde la propia tarea. Como cualquier escritura de señal, entra en
    /// pánico dentro de un reductor.
    ///
    /// No clona ni compara `T`: su costo no depende del tamaño del valor, salvo
    /// destruirlo si esta era la última referencia. En el hilo de la interfaz, con la
    /// aplicación corriendo, lo destruye otro hilo.
    pub fn reset(&self) -> bool {
        self.core.reset_all()
    }

    /// Valor actual si el estado es Ready (clon); `None` en cualquier otro
    /// estado (Idle/Loading/Failed no tienen valor).
    #[must_use]
    pub fn value(&self) -> Option<T> {
        match self.core.state.get() {
            ResourceState::Ready(value) => Some(value),
            _ => None,
        }
    }

    /// `true` mientras hay una carga en curso.
    #[must_use]
    pub fn is_loading(&self) -> bool {
        matches!(self.core.state.get(), ResourceState::Loading)
    }

    /// Estado completo (clon) — la forma canónica de consumir el `Resource`
    /// desde un `Computed` que formatea (ver el patrón en las docs del
    /// módulo). Bajo un contexto de rastreo activo registra la señal interna
    /// como dependencia (igual que `Signal::get`).
    #[must_use]
    pub fn snapshot(&self) -> ResourceState<T, E> {
        self.core.state.get()
    }

    /// Por qué el último intento terminó sin resultado: venció su plazo, entró en
    /// pánico o el ejecutor no lo admitió. `None` en cualquier otro caso.
    ///
    /// No es el error de negocio, que viaja en [`ResourceState::Failed`]. Tras uno
    /// de estos fallos el estado vuelve al último estable, así que un `Ready`
    /// anterior puede seguir en pantalla junto con la causa.
    ///
    /// * Es reactivo: bajo un `Computed` o un `Effect` registra la señal del
    ///   recurso, y todo cambio de la causa notifica a sus suscriptores, aunque el
    ///   estado sea el mismo. Un rechazo repetido por el mismo motivo no cambia
    ///   nada y no notifica: quien reintenta debe mirar la
    ///   [`Admission`](super::task::Admission) que recibe.
    /// * Se limpia al aceptar otra carga, con cualquier cambio de estado y con
    ///   [`Resource::reset`]. Una operación anterior no puede fijarlo sobre una
    ///   posterior.
    /// * Cancelar no es un fallo: queda `None`. El motivo está en
    ///   [`TaskHandle::outcome`](super::task::TaskHandle::outcome).
    /// * No contiene texto: es seguro mostrarlo o registrarlo aunque el recurso
    ///   sea sensible.
    /// * `load_with` y los vuelos manuales no pasan por el ejecutor: no tienen
    ///   plazo ni usan esta vía.
    ///
    /// Para leerlo junto con el estado, sin que cambie entre una lectura y la
    /// otra, usar [`Resource::snapshot_with_failure`].
    #[must_use]
    pub fn failure(&self) -> Option<TaskFailure> {
        self.core.read_with_failure().1
    }

    /// [`Resource::snapshot`] y [`Resource::failure`] del mismo instante.
    #[must_use]
    pub fn snapshot_with_failure(&self) -> (ResourceState<T, E>, Option<TaskFailure>) {
        let (state, failure) = self.core.read_with_failure();
        ((*state).clone(), failure)
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    Default for Resource<T, E>
{
    /// Resource en estado Idle (hub por defecto del proceso).
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    Clone for Resource<T, E>
{
    /// Un clon público incrementa `owners`: es un propietario de usuario más.
    fn clone(&self) -> Self {
        self.core.owners.fetch_add(1, Ordering::SeqCst);
        Self {
            core: CoreRef(Some(self.share_internal())),
        }
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    Drop for Resource<T, E>
{
    /// Decrementa `owners`; cuando llega a cero se lineariza el drop del último
    /// propietario de usuario una sola vez, sin esperar a quien esté escribiendo el
    /// recurso. El vuelo interno que conserve una
    /// referencia a [`ResourceCore`] no cuenta: el núcleo sigue vivo (D-B-9).
    fn drop(&mut self) {
        if self.core.owners.fetch_sub(1, Ordering::SeqCst) == 1 {
            // OwnerDropped: retira activa/pendiente (sin nidos de locks) o
            // invalida el vuelo manual; el legacy se rige por D-B-9.
            self.core.owner_dropped();
            #[cfg(test)]
            self.core.note_owner_drop();
        }
    }
}

/// Vuelo manual con la época capturada (D-B-12).
///
/// Lo entrega [`Resource::start_flight`]. [`ManualFlight::resolve`] y
/// [`ManualFlight::fail`] solo publican si la época capturada sigue vigente y
/// el estado sigue `Loading`; en caso contrario devuelven `false` sin tocar
/// nada. Soltarlo sin publicar no cambia ningún estado.
///
/// Es `Send` (y `Sync`) cuando `T`/`E` lo son, porque solo contiene un `Arc` al
/// núcleo interno y la época.
pub struct ManualFlight<
    T: Clone + PartialEq + Send + Sync + 'static,
    E: Clone + PartialEq + Send + Sync + 'static,
> {
    core: CoreRef<T, E>,
    epoch: u64,
}

impl<T: Clone + PartialEq + Send + Sync + 'static, E: Clone + PartialEq + Send + Sync + 'static>
    ManualFlight<T, E>
{
    /// Publica el valor solo si la época capturada sigue vigente y el estado es
    /// `Loading`.
    #[must_use]
    pub fn resolve(self, value: T) -> bool {
        self.core
            .settle_with_epoch(self.epoch, ResourceState::Ready(value))
    }

    /// Publica el error solo si la época capturada sigue vigente y el estado es
    /// `Loading`.
    #[must_use]
    pub fn fail(self, error: E) -> bool {
        self.core
            .settle_with_epoch(self.epoch, ResourceState::Failed(error))
    }
}

/// Token de cancelación/deadline que recibe la tarea de
/// [`Resource::load_cancellable`] (§12).
///
/// Solo consulta: la cancelación la decide el `CAS` del `TaskRecord`; el token
/// refleja el motivo/outcome ya fijado y el deadline absoluto.
pub struct CancelToken {
    record: Arc<TaskRecord>,
}

impl CancelToken {
    /// `true` si la tarea ya tiene una cancelación lógica fijada.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.record
            .outcome()
            .is_some_and(|outcome| matches!(outcome, TaskOutcome::Cancelled(_)))
    }

    /// Deadline absoluto de la tarea, si lo tiene.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.record.deadline()
    }

    /// Devuelve la interrupción si la tarea ya fue cancelada o venció.
    pub fn check(&self) -> Result<(), Interrupted> {
        if let Some(TaskOutcome::Cancelled(interrupted)) = self.record.outcome() {
            return Err(interrupted);
        }
        if self
            .deadline()
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(Interrupted::DeadlineExceeded);
        }
        Ok(())
    }
}

impl fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancelToken")
            .field("deadline", &self.deadline())
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl<T, E> fmt::Debug for Resource<T, E>
where
    T: Clone + PartialEq + Send + Sync + 'static + fmt::Debug,
    E: Clone + PartialEq + Send + Sync + 'static + fmt::Debug,
{
    /// Muestra el estado actual de la máquina, sin locks tomados: formatear
    /// nunca debe poder bloquearse.
    ///
    /// Si la señal está marcada como sensible no imprime el valor, el error ni
    /// la fase, y no llega a invocar el `Debug` de `T` ni el de `E`. La marca no
    /// alcanza a las copias: un [`ResourceState`] obtenido con `snapshot` se
    /// imprime completo.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.core.state.with(|state| {
            // Se consulta DESPUÉS de leer el estado: una marca puesta antes de
            // publicar el valor nunca se pasa por alto.
            let mut out = f.debug_struct("Resource");
            if self.core.state.is_sensitive() {
                out.field("state", &format_args!("<sensible>"));
            } else {
                out.field("state", state);
            }
            out.finish()
        })
    }
}

#[cfg(test)]
mod reset_tests;

#[cfg(test)]
mod tests {
    use std::sync::{Barrier, Condvar, mpsc};
    use std::time::{Duration, Instant};

    use crate::state::computed::Computed;
    use crate::state::executor::PoolConfig;
    use crate::state::legacy::legacy_test_guard;
    use crate::state::runtime::StateRuntime;
    use crate::state::task::TaskPhase;

    use super::*;

    /// Hub propio + runtime acoplado: los tests corren en paralelo y el hub
    /// por defecto de proceso es compartido, así que cada test usa un hub
    /// fresco para no robarse notificaciones entre sí (mismo patrón que los
    /// tests de `signal.rs`).
    fn isolated() -> (Arc<ReactiveHub>, StateRuntime) {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        (hub, runtime)
    }

    /// Espera acotada a que el Resource salga de Loading (sleeps cortos para
    /// no quemar CPU). Retorna `true` si salió de Loading dentro del timeout.
    fn wait_until_settled<T, E>(resource: &Resource<T, E>, timeout: Duration) -> bool
    where
        T: Clone + PartialEq + Send + Sync + 'static,
        E: Clone + PartialEq + Send + Sync + 'static,
    {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if !resource.is_loading() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        !resource.is_loading()
    }

    /// Drena hasta que la cola del hub quede vacía (acotado a 16 pasadas:
    /// techo de seguridad). La cadena señal → computed necesita UN drain POR
    /// SALTO, así que drenar hasta que `drain()` retorne false deja el grafo
    /// al día (entrega downstream incluida).
    fn drain_until_settled(runtime: &StateRuntime) {
        for _ in 0..16 {
            if !runtime.drain() {
                return;
            }
        }
    }

    /// Comprobación estática en tiempo de compilación (Send + Sync).
    fn assert_send_sync<T: Send + Sync>(_: &T) {}

    /// Comprobación estática en tiempo de compilación (Send + Sync + Clone).
    fn assert_send_sync_clone<T: Send + Sync + Clone>(_: &T) {}

    /// 1. Ciclo básico: new → Idle; start → true + Loading; resolve → true +
    ///    Ready con valor visible por `value()`. `Default` también nace Idle.
    #[test]
    fn starts_idle_and_loads() {
        let (hub, _runtime) = isolated();
        let resource = Resource::<String, String>::new_in(hub);

        assert_eq!(resource.snapshot(), ResourceState::Idle, "nace Idle");
        assert!(!resource.is_loading());
        assert_eq!(resource.value(), None);

        assert!(resource.start(), "start desde Idle transita");
        assert!(resource.is_loading());
        assert_eq!(resource.snapshot(), ResourceState::Loading);
        assert_eq!(resource.value(), None, "Loading no tiene valor");

        assert!(resource.resolve(String::from("hola")));
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready(String::from("hola"))
        );
        assert_eq!(resource.value(), Some(String::from("hola")));
        assert!(!resource.is_loading(), "Ready ya no está cargando");

        // `Default` (hub por defecto) nace igual: Idle.
        let by_default: Resource<i32> = Resource::default();
        assert_eq!(by_default.snapshot(), ResourceState::Idle);
    }

    /// 2. Stale-guard: resolve sobre un estado Ready se IGNORA — retorna false
    ///    y el snapshot SIGUE siendo Ready(v1). El resultado de una carga que
    ///    ya terminó jamás pisa el estado vigente.
    #[test]
    fn stale_guard_resolve_after_ready_is_ignored() {
        let (hub, _runtime) = isolated();
        let resource = Resource::<i32, String>::new_in(hub);

        assert!(resource.start());
        assert!(resource.resolve(1));
        assert_eq!(resource.snapshot(), ResourceState::Ready(1));

        assert!(
            !resource.resolve(2),
            "stale-guard: resolve fuera de Loading retorna false"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready(1),
            "el Ready vigente queda INTACTO"
        );
        assert_eq!(resource.value(), Some(1));
    }

    /// 3. `fail` solo aplica durante Loading: Loading → fail → true +
    ///    Failed(e); un segundo fail (ya Failed) retorna false SIN tocar el
    ///    error vigente; y un resolve tras Failed también es ignorado.
    #[test]
    fn fail_only_during_loading() {
        let (hub, _runtime) = isolated();
        let resource = Resource::<i32, String>::new_in(hub);

        assert!(resource.start());
        assert!(resource.fail(String::from("e1")));
        assert_eq!(
            resource.snapshot(),
            ResourceState::Failed(String::from("e1"))
        );
        assert_eq!(resource.value(), None, "Failed no tiene valor");

        assert!(
            !resource.fail(String::from("e2")),
            "fail sobre Failed: stale-guard, false"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Failed(String::from("e1")),
            "el error vigente queda INTACTO"
        );

        assert!(
            !resource.resolve(5),
            "resolve sobre Failed: stale-guard, false"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Failed(String::from("e1"))
        );
    }

    /// 4. `start` reinicia desde cualquier estado: tras Ready → start →
    ///    true + Loading (el Ready anterior queda descartado, documentado) →
    ///    resolve nuevo → Ready nuevo. También reinicia desde Failed.
    #[test]
    fn start_restarts_from_any_state() {
        let (hub, _runtime) = isolated();
        let resource = Resource::<i32, String>::new_in(hub);

        // Idle → Loading → Ready(1).
        assert!(resource.start());
        assert!(resource.resolve(1));
        assert_eq!(resource.snapshot(), ResourceState::Ready(1));

        // Ready → Loading: reinicio permitido, valor anterior DESCARTADO.
        assert!(resource.start(), "start desde Ready reinicia");
        assert_eq!(
            resource.snapshot(),
            ResourceState::Loading,
            "el Ready(1) anterior queda descartado al entrar en Loading"
        );
        assert_eq!(resource.value(), None);

        // El nuevo vuelo publica su propio resultado.
        assert!(resource.resolve(2));
        assert_eq!(resource.snapshot(), ResourceState::Ready(2));
        assert_eq!(resource.value(), Some(2));

        // Failed → Loading: también reinicia.
        assert!(resource.start());
        assert!(resource.fail(String::from("boom")));
        assert!(resource.start(), "start desde Failed reinicia");
        assert_eq!(resource.snapshot(), ResourceState::Loading);
    }

    /// 5. `start` es idempotente mientras Loading: retorna false y NO reinicia
    ///    (la versión de la señal no sube: la señal no fue tocada).
    #[test]
    fn start_is_idempotent_while_loading() {
        let (hub, _runtime) = isolated();
        let resource = Resource::<i32, String>::new_in(hub);

        let version0 = resource.state().version();
        assert!(resource.start());
        assert_eq!(
            resource.state().version(),
            version0 + 1,
            "el primer start es un cambio real"
        );

        assert!(
            !resource.start(),
            "start mientras Loading es idempotente: false"
        );
        assert_eq!(
            resource.state().version(),
            version0 + 1,
            "el segundo start NO tocó la señal (sin reinicio ni notificación)"
        );
        assert_eq!(resource.snapshot(), ResourceState::Loading);
        assert!(resource.is_loading());
    }

    /// 6. Camino feliz REAL con hilo trabajador: `load_with` spawnea, marca
    ///    Loading AL INSTANTE (antes de que el hilo termine) y el resultado
    ///    viaja desde el hilo worker vía `resolve` (stale-guard lo admite
    ///    porque el estado sigue Loading). El hilo es detached: el test solo
    ///    espera con un spin acotado (~2 s).
    #[test]
    fn load_with_resolves_from_worker_thread() {
        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Resource::<&'static str, String>::new_in(hub);
        resource.set_test_legacy_limit(16);

        assert!(
            resource.load_with(|| {
                thread::sleep(Duration::from_millis(50));
                Ok("dato")
            }),
            "load_with desde Idle debía aplicar (start + spawn)"
        );
        assert!(
            resource.is_loading(),
            "Loading queda marcado AL INSTANTE, sin esperar al hilo"
        );

        assert!(
            wait_until_settled(&resource, Duration::from_secs(2)),
            "el hilo trabajador debió resolver en ~50 ms"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready("dato"),
            "el valor publicado por el worker es visible"
        );
        assert_eq!(resource.value(), Some("dato"));
    }

    /// 7. Camino de error REAL con hilo trabajador: `load_with` de una tarea
    ///    que falla termina en `Failed(e)` (vía `fail` desde el worker).
    #[test]
    fn load_with_failure_path() {
        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Resource::<&'static str, String>::new_in(hub);
        resource.set_test_legacy_limit(16);

        // El worker espera a que el test haya comprobado `Loading`: sin esta
        // coordinación la aserción compite con un worker que falla al
        // instante (carrera observada bajo carga en la suite completa).
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        assert!(resource.load_with(move || {
            let _ = go_rx.recv_timeout(Duration::from_secs(5));
            Err(String::from("boom"))
        }));
        assert!(resource.is_loading());
        go_tx.send(()).expect("el worker sigue esperando");

        assert!(
            wait_until_settled(&resource, Duration::from_secs(2)),
            "la tarea falla al instante: debió salir de Loading"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Failed(String::from("boom"))
        );
        assert_eq!(resource.value(), None);
    }

    /// 8. `Resource` es Send + Sync + Clone; clonar comparte el MISMO estado
    ///    interno (Arc): un resolve vía el clon es visible desde el original.
    #[test]
    fn resource_is_send_sync_clone() {
        let (hub, _runtime) = isolated();
        let resource = Resource::<i32, String>::new_in(hub);

        // Asserts estáticos: el handle cruza hilos (worker lo recibe por move)
        // y el estado de la máquina también.
        assert_send_sync_clone(&resource);
        assert_send_sync(&resource.snapshot());

        // Clone comparte: resolver vía el clon aplica sobre la misma máquina.
        let clone = resource.clone();
        assert!(resource.start());
        assert!(
            clone.resolve(7),
            "el resolve del clon aplica sobre el estado compartido"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready(7),
            "el original ve el resultado publicado vía el clon"
        );
        assert_eq!(clone.value(), Some(7));
    }

    /// 9. Patrón de consumo para UI: un `Computed<String>` que lee
    ///    `resource.snapshot()` (rastreo automático) formatea la máquina para
    ///    un binding de texto. La propagación es diferida con UN drain POR
    ///    SALTO: tras cada transición hace falta drenar para que el label
    ///    quede al día.
    #[test]
    fn formatted_computed_pattern() {
        let (hub, runtime) = isolated();
        let resource = Resource::<String, String>::new_in(Arc::clone(&hub));
        let resource_for_compute = resource.clone();
        let label = Computed::new(move || match resource_for_compute.snapshot() {
            ResourceState::Idle => String::from("sin carga"),
            ResourceState::Loading => String::from("cargando…"),
            ResourceState::Ready(value) => format!("listo: {value}"),
            ResourceState::Failed(error) => format!("error: {error}"),
        });

        assert_eq!(
            label.get(),
            String::from("sin carga"),
            "evaluación eager sobre el estado Idle"
        );

        // Idle → Loading: la señal interna notifica; el computed queda STALE
        // hasta el drenaje (un salto = un drain).
        assert!(resource.start());
        assert_eq!(
            label.get(),
            String::from("sin carga"),
            "STALE entre drenajes: get no reevalúa"
        );
        drain_until_settled(&runtime);
        assert_eq!(label.get(), String::from("cargando…"));

        // Loading → Ready: mismo circuito, el label toma el valor nuevo.
        assert!(resource.resolve(String::from("datos")));
        drain_until_settled(&runtime);
        assert_eq!(label.get(), String::from("listo: datos"));
    }

    /// 10. El Debug manual muestra el estado actual de la máquina (Idle,
    ///     Loading y el valor de Ready).
    #[test]
    fn debug_shows_current_state() {
        let (hub, _runtime) = isolated();
        let resource = Resource::<i32, String>::new_in(hub);

        let rendered = format!("{resource:?}");
        assert!(rendered.contains("Idle"), "obtuvo: {rendered}");

        assert!(resource.start());
        let rendered = format!("{resource:?}");
        assert!(rendered.contains("Loading"), "obtuvo: {rendered}");

        assert!(resource.resolve(3));
        let rendered = format!("{resource:?}");
        assert!(
            rendered.contains("Ready(3)"),
            "el Debug muestra el estado con el valor; obtuvo: {rendered}"
        );
    }

    /// 11. ⭐ Época anti-pisado: un worker OBSOLETO no pisa una carga nueva.
    ///     A se lanza con `load_with` y queda BLOQUEADO en un canal; una
    ///     publicación histórica deja el estado estable y un `start` posterior
    ///     abre una época nueva; al soltar A, su `resolve_with_epoch` llega con
    ///     la época VIEJA y se descarta. Determinista y sin sleeps: la
    ///     liberación va por canal y la finalización del hilo se observa
    ///     contando clones del `Arc<ResourceCore>` (la referencia interna del
    ///     worker se suelta al terminar).
    #[test]
    fn outdated_worker_result_does_not_overwrite_newer_start() {
        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Resource::<&'static str, String>::new_in(hub);
        resource.set_test_legacy_limit(16);

        // Guardia de vida del worker: `resource` (1) + esta guarda (1).
        let core_guard = resource.share_internal();
        let base = Arc::strong_count(&core_guard);
        assert_eq!(base, 2, "dos referencias: la del Resource y esta guarda");

        let (release_tx, release_rx) = mpsc::channel::<()>();
        assert!(
            resource.load_with(move || {
                // Bloquea el worker hasta que el test lo libere.
                let _ = release_rx.recv();
                Ok("A")
            }),
            "load_with desde Idle arranca la carga A"
        );
        assert!(resource.is_loading(), "A deja la máquina en Loading");
        assert_eq!(
            Arc::strong_count(&core_guard),
            base + 1,
            "el worker vivo mantiene su referencia interna al núcleo"
        );

        // Publicación histórica: deja el estado estable sin consumir la época
        // de A; después `start` abre una época nueva (D-B-2 solo aplica sobre
        // Loading).
        assert!(
            resource.resolve("B"),
            "la publicación histórica aplica sobre Loading"
        );
        assert_eq!(resource.snapshot(), ResourceState::Ready("B"));
        assert!(resource.start(), "start desde Ready abre el vuelo nuevo");
        assert_eq!(resource.snapshot(), ResourceState::Loading);

        // Suelta A: resolverá tarde, con su época ya superada.
        let _ = release_tx.send(());

        // Espera determinista (yields, sin sleeps) a que el worker termine: al
        // salir del hilo suelta la referencia interna.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&core_guard) > base && Instant::now() < deadline {
            thread::yield_now();
        }
        assert_eq!(
            Arc::strong_count(&core_guard),
            base,
            "el worker A debió terminar dentro del techo"
        );

        // El resultado obsoleto NO pisó la época nueva.
        assert_eq!(
            resource.snapshot(),
            ResourceState::Loading,
            "el resultado de A se descartó: la época vigente es la nueva"
        );
        assert_eq!(resource.value(), None, "A no publicó valor alguno");
        assert!(resource.is_loading(), "el vuelo nuevo sigue vigente");

        // Y la época vigente sigue autorizada a publicar (camino público).
        assert!(resource.resolve("C"), "el vuelo vigente sí publica");
        assert_eq!(resource.snapshot(), ResourceState::Ready("C"));
    }

    /// 12. ⭐ Supervisor de pánico: si la `task` del usuario paniquea, el
    ///     `catch_unwind` del worker lo captura y publica
    ///     `Failed("worker panicked")`; la máquina NO se queda en Loading
    ///     eterno. Determinista y sin sleeps: un canal retiene al worker hasta
    ///     que el test ha visto el Loading, y la finalización del hilo se
    ///     observa contando clones del `Arc<ResourceCore>`.
    #[test]
    fn worker_panic_marks_failed() {
        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Resource::<&'static str, String>::new_in(hub);
        resource.set_test_legacy_limit(16);

        let core_guard = resource.share_internal();
        let base = Arc::strong_count(&core_guard);

        let (release_tx, release_rx) = mpsc::channel::<()>();
        assert!(
            resource.load_with(move || -> Result<&'static str, String> {
                // Retención por canal: el test ve el Loading ANTES del pánico
                // (si el worker corriera libre, el assert de Loading podría
                // llegar después del fallo).
                let _ = release_rx.recv();
                panic!("fallo catastrófico de la op del usuario");
            }),
            "load_with arranca la carga"
        );
        assert!(resource.is_loading(), "la carga arranca en Loading");
        let _ = release_tx.send(());

        // El panic hook estándar imprime en stderr (global, no lo silenciamos);
        // lo que importa es que el hilo TERMINA y la máquina sale de Loading.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&core_guard) > base && Instant::now() < deadline {
            thread::yield_now();
        }
        assert_eq!(
            Arc::strong_count(&core_guard),
            base,
            "el worker paniqueado debió terminar (no queda colgado)"
        );

        assert_eq!(
            resource.snapshot(),
            ResourceState::Failed(String::from("worker panicked")),
            "el pánico se publica como Failed, jamás como Loading eterno"
        );
        assert!(!resource.is_loading(), "la máquina salió de Loading");
        assert_eq!(resource.value(), None, "Failed no tiene valor");
    }

    /// b30 — `owners` cuenta solo los clones públicos de usuario. La referencia
    /// interna de `load_with` no lo incrementa y el drop del último propietario
    /// se observa por el hook `cfg(test)`; el worker interno sigue publicando
    /// después (D-B-9).
    #[test]
    fn b30_owner_count_excludes_internal_refs() {
        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Resource::<&'static str, String>::new_in(hub);
        resource.set_test_legacy_limit(16);
        let core = resource.share_internal();
        assert_eq!(core.owners(), 1, "el Resource inicial es un propietario");

        let (hook_tx, hook_rx) = mpsc::channel::<()>();
        core.set_owner_drop_hook(Arc::new(move || {
            let _ = hook_tx.send(());
        }));

        let clone = resource.clone();
        assert_eq!(core.owners(), 2, "un clon público cuenta como owner");
        assert!(hook_rx.try_recv().is_err(), "aún queda un propietario");

        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        assert!(resource.load_with(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            Ok("A")
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el worker entra en task");
        assert_eq!(
            core.owners(),
            2,
            "la referencia interna del vuelo no cuenta como owner"
        );

        drop(clone);
        assert_eq!(core.owners(), 1);
        assert!(
            hook_rx.try_recv().is_err(),
            "el hook no dispara antes de tiempo"
        );

        // Último propietario de usuario: el hook lo observa y el worker sigue.
        let state = resource.state().clone();
        drop(resource);
        hook_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el hook observa el drop del último propietario");
        assert_eq!(core.owners(), 0);
        assert_eq!(core.owner_drops(), 1, "el último drop se lineariza una vez");

        let _ = release_tx.send(());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(state.get(), ResourceState::Ready("A")) && Instant::now() < deadline {
            thread::yield_now();
        }
        assert_eq!(
            state.get(),
            ResourceState::Ready("A"),
            "el vuelo interno publica tras el último drop de usuario (D-B-9)"
        );
    }

    /// Espera acotada con `yield_now`; el techo es solo watchdog.
    fn wait_until(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if predicate() {
                return true;
            }
            thread::yield_now();
        }
        predicate()
    }

    /// b20/I-23 — al límite legacy, `load_with` devuelve `false` sin abrir
    /// época ni cambiar el estado; `legacy_threads = 0` lo desactiva (D-B-8).
    #[test]
    fn b20_legacy_limit_rejects_cleanly() {
        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Resource::<u32, String>::new_in(hub);
        resource.set_test_legacy_limit(1);

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(resource.load_with(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
            Ok(1)
        }));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el primer vuelo legacy arranca");
        assert_eq!(legacy::active_legacy_threads(), 1);
        assert_eq!(resource.snapshot(), ResourceState::Loading);

        let executed = Arc::new(AtomicUsize::new(0));
        let rejected = {
            let executed = Arc::clone(&executed);
            resource.load_with(move || {
                executed.fetch_add(1, Ordering::SeqCst);
                Ok(2)
            })
        };
        assert!(!rejected, "sin cupo legacy no se acepta");
        assert_eq!(
            executed.load(Ordering::SeqCst),
            0,
            "no se ejecuta el closure"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Loading,
            "el rechazo no abre época ni cambia el estado"
        );
        assert_eq!(
            legacy::active_legacy_threads(),
            1,
            "el rechazo no retiene cupo"
        );

        let _ = release_tx.send(());
        assert!(wait_until_settled(&resource, Duration::from_secs(5)));
        assert_eq!(resource.snapshot(), ResourceState::Ready(1));
        assert!(
            wait_until(
                || legacy::active_legacy_threads() == 0,
                Duration::from_secs(5)
            ),
            "el hilo legacy libera su permiso al terminar"
        );

        // D-B-8: 0 desactiva la API sin abrir época ni spawn.
        resource.set_test_legacy_limit(0);
        assert!(
            !resource.load_with(|| Ok(3)),
            "legacy_threads = 0 siempre devuelve false"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready(1),
            "D-B-8 no toca el estado"
        );
        assert_eq!(legacy::active_legacy_threads(), 0);
    }

    /// b44/I-27 — los rechazos por `Loading` de `load_with` no filtran el
    /// permiso legacy: tras la ráfaga queda exactamente el ganador y al
    /// terminar, el contador vuelve a cero.
    #[test]
    fn b44_pre_spawn_rejections_release_legacy_permits() {
        const CALLERS: usize = 8;

        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Arc::new(Resource::<usize, String>::new_in(hub));
        resource.set_test_legacy_limit(CALLERS);
        let start = Arc::new(Barrier::new(CALLERS + 1));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let accepted_value = Arc::new(Mutex::new(None::<usize>));

        let mut callers = Vec::with_capacity(CALLERS);
        for index in 0..CALLERS {
            let resource = Arc::clone(&resource);
            let start = Arc::clone(&start);
            let gate = Arc::clone(&gate);
            let accepted_value = Arc::clone(&accepted_value);
            callers.push(thread::spawn(move || {
                start.wait();
                let task_gate = Arc::clone(&gate);
                let accepted = resource.load_with(move || {
                    let (lock, cvar) = &*task_gate;
                    let mut open = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    while !*open {
                        open = cvar.wait(open).unwrap_or_else(PoisonError::into_inner);
                    }
                    Ok(index)
                });
                if accepted {
                    *accepted_value
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(index);
                }
                accepted
            }));
        }

        start.wait();
        let mut accepted_count = 0;
        for caller in callers {
            if caller.join().expect("join del llamador") {
                accepted_count += 1;
            }
        }
        assert_eq!(accepted_count, 1, "exactamente un vuelo legacy gana");
        assert_eq!(
            legacy::active_legacy_threads(),
            1,
            "solo el ganador retiene permiso; los rechazos lo liberaron"
        );

        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cvar.notify_all();
        }
        let winner = accepted_value
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .expect("hubo un ganador");
        assert!(wait_until(
            || resource.snapshot() == ResourceState::Ready(winner),
            Duration::from_secs(5)
        ));
        assert!(
            wait_until(
                || legacy::active_legacy_threads() == 0,
                Duration::from_secs(5)
            ),
            "el ganador libera el permiso al terminar"
        );
    }

    /// b21/I-24/G-2 — fallo de spawn inyectado: compensa abriendo una época
    /// nueva, restaura `last_stable`, libera el permiso una sola vez y
    /// devuelve `false` (sin pánico).
    #[test]
    fn b21_legacy_spawn_failure_compensates() {
        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Resource::<&'static str, String>::new_in(hub);
        resource.set_test_legacy_limit(4);
        assert!(resource.start());
        assert!(resource.resolve("estable"));

        resource.fail_next_legacy_spawn();
        assert!(
            !resource.load_with(|| Ok("nuevo")),
            "un fallo de spawn devuelve false"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready("estable"),
            "restaura last_stable sin Loading huérfano"
        );
        assert_eq!(
            legacy::active_legacy_threads(),
            0,
            "el permiso se libera exactamente una vez"
        );

        // El mismo Resource sigue aceptando un spawn normal.
        assert!(resource.load_with(|| Ok("nuevo")));
        assert!(wait_until_settled(&resource, Duration::from_secs(5)));
        assert_eq!(resource.snapshot(), ResourceState::Ready("nuevo"));
        assert!(wait_until(
            || legacy::active_legacy_threads() == 0,
            Duration::from_secs(5)
        ));
    }

    /// b55/I-49 — si una admisión supersede el vuelo legacy antes de que su
    /// spawn falle, la compensación pierde el CAS de época: no restaura, no
    /// publica y libera el permiso una sola vez.
    #[test]
    fn b55_legacy_spawn_failure_after_supersede() {
        let _pool = executor::test_support::pool_serial_guard();
        let _legacy = legacy_test_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, _runtime) = isolated();
        let resource = Arc::new(Resource::<&'static str, String>::new_in(hub));
        resource.set_test_legacy_limit(4);
        resource.fail_next_legacy_spawn();

        let barrier = Arc::new(Barrier::new(2));
        let (reached_tx, reached_rx) = mpsc::channel();
        let hook_barrier = Arc::clone(&barrier);
        resource.set_test_legacy_before_spawn_hook(Arc::new(move || {
            let _ = reached_tx.send(());
            hook_barrier.wait();
        }));

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let loader = {
            let resource = Arc::clone(&resource);
            thread::spawn(move || resource.load_with(|| Ok("legacy")))
        };
        reached_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el vuelo legacy se abrió antes del spawn");
        assert!(resource.is_loading());

        let active =
            match resource.load_cancellable_in(&session, TaskOptions::default(), move |_| {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                Ok("activo")
            }) {
                Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
                Admission::Rejected(reason) => panic!("la admisión debía superseder: {reason:?}"),
            };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la tarea nueva arranca");

        // Libera el spawn fallido: la compensación llega con otra época.
        barrier.wait();
        assert!(!loader.join().expect("join del legacy"));
        assert_eq!(
            legacy::active_legacy_threads(),
            0,
            "el permiso se libera una sola vez"
        );
        assert_eq!(
            resource.snapshot(),
            ResourceState::Loading,
            "la compensación no restaura el estado de la admisión"
        );

        let _ = release_tx.send(());
        assert!(wait_until(|| active.is_finished(), Duration::from_secs(5)));
        assert!(wait_until(
            || resource.snapshot() == ResourceState::Ready("activo"),
            Duration::from_secs(5)
        ));
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// Un panic en el hilo legacy libera su permiso y la máquina publica
    /// `Failed("worker panicked")`; después se puede abrir otra carga.
    #[test]
    fn panic_in_legacy_thread_releases_permit() {
        let _legacy = legacy_test_guard();
        let (hub, _runtime) = isolated();
        let resource = Resource::<u32, String>::new_in(hub);
        resource.set_test_legacy_limit(1);

        assert!(resource.load_with(|| -> Result<u32, String> {
            panic!("boom legacy de prueba");
        }));
        assert!(wait_until_settled(&resource, Duration::from_secs(5)));
        assert_eq!(
            resource.snapshot(),
            ResourceState::Failed(String::from(WORKER_PANIC_ERROR))
        );
        assert!(
            wait_until(
                || legacy::active_legacy_threads() == 0,
                Duration::from_secs(5)
            ),
            "el panic libera el permiso una sola vez"
        );

        assert!(resource.load_with(|| Ok(7)));
        assert!(wait_until_settled(&resource, Duration::from_secs(5)));
        assert_eq!(resource.snapshot(), ResourceState::Ready(7));
        assert!(wait_until(
            || legacy::active_legacy_threads() == 0,
            Duration::from_secs(5)
        ));
    }

    /// N-5 — cierre de sesión entre (b) y (c): la admisión devuelve
    /// `Rejected(ShuttingDown)` y el retiro restaura `last_stable` por época,
    /// sin `Loading` huérfano ni job retenido.
    #[test]
    fn n5_enqueue_after_session_close_rejects_and_restores() {
        let _pool = executor::test_support::pool_serial_guard();
        struct ClearPauses;
        impl Drop for ClearPauses {
            fn drop(&mut self) {
                executor::test_support::clear();
            }
        }
        let _pauses = ClearPauses;
        executor::test_support::clear();
        let gate = executor::test_support::PauseGate::new();
        executor::test_support::install(
            executor::test_support::PausePoint::AfterRegister,
            Arc::clone(&gate),
        );

        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, _runtime) = isolated();
        let resource = Arc::new(Resource::<u32, String>::new_in(hub));
        assert!(resource.start());
        assert!(resource.resolve(7));

        let loader = {
            let resource = Arc::clone(&resource);
            let session = session.clone();
            thread::spawn(move || {
                resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(9))
            })
        };
        gate.wait_reached();
        let _report = session.close(Duration::from_secs(1));
        gate.release();

        match loader.join().expect("join de la admisión") {
            Admission::Rejected(RejectReason::ShuttingDown) => {}
            other => panic!("esperaba Rejected(ShuttingDown): {other:?}"),
        }
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready(7),
            "el retiro restaura el último estable por época"
        );
        assert!(!resource.is_loading());
        let counters = executor.counters();
        assert_eq!(counters.queued, 0, "no queda reserva de cola");
        assert_eq!(counters.enqueued, 0, "el job no se retiene en la cola");
        assert_eq!(counters.executing, 0);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// DA-3/N-5 — cancelación entre (b) y (c) de `load_cancellable`: la
    /// admisión rechaza en vez de devolver `Accepted` sobre un registro ya
    /// terminado, y el retiro del ganador libera la reserva una sola vez.
    #[test]
    fn da3_cancel_between_b_and_c_rejects() {
        let _pool = executor::test_support::pool_serial_guard();
        struct ClearPauses;
        impl Drop for ClearPauses {
            fn drop(&mut self) {
                executor::test_support::clear();
            }
        }
        let _pauses = ClearPauses;
        executor::test_support::clear();
        let gate = executor::test_support::PauseGate::new();
        executor::test_support::install(
            executor::test_support::PausePoint::AfterRegister,
            Arc::clone(&gate),
        );

        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, _runtime) = isolated();
        let resource = Arc::new(Resource::<u32, String>::new_in(hub));
        assert!(resource.start());
        assert!(resource.resolve(7));

        let loader = {
            let resource = Arc::clone(&resource);
            let session = session.clone();
            thread::spawn(move || {
                resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(9))
            })
        };
        gate.wait_reached();
        assert!(
            resource.cancel(),
            "la activa ya está instalada y se cancela antes del encolado"
        );
        gate.release();

        match loader.join().expect("join de la admisión") {
            Admission::Rejected(RejectReason::ShuttingDown) => {}
            other => panic!("esperaba Rejected(ShuttingDown): {other:?}"),
        }
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready(7),
            "el retiro restaura last_stable por época"
        );
        let counters = executor.counters();
        assert_eq!(counters.queued, 0, "sin cupo retenido tras el rechazo");
        assert_eq!(counters.enqueued, 0, "el job retirado no se encola");
        assert_eq!(counters.executing, 0);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// DB-2 — 50 rechazos con el registro ya inscrito en la sesión (cierre
    /// entre (a) y (b)): cada uno elimina el registro de `session_state.tasks`
    /// y libera su cupo; después una admisión nueva se acepta.
    #[test]
    fn db2_repeated_registered_rejections_release_quota() {
        let _pool = executor::test_support::pool_serial_guard();
        struct ClearPauses;
        impl Drop for ClearPauses {
            fn drop(&mut self) {
                executor::test_support::clear();
            }
        }
        let _pauses = ClearPauses;
        executor::test_support::clear();

        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let base_sessions = executor.session_count();
        let (hub, _runtime) = isolated();
        let resource = Arc::new(Resource::<u32, String>::new_in(hub));

        for _ in 0..50 {
            let session = executor.open_session();
            let gate = executor::test_support::PauseGate::new();
            executor::test_support::install(
                executor::test_support::PausePoint::AfterReserve,
                Arc::clone(&gate),
            );
            let loader = {
                let resource = Arc::clone(&resource);
                let session = session.clone();
                thread::spawn(move || {
                    resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(1))
                })
            };
            gate.wait_reached();
            let report = session.close(Duration::from_secs(5));
            assert_eq!(report.still_running, 0);
            gate.release();
            match loader.join().expect("join de la admisión") {
                Admission::Rejected(RejectReason::ShuttingDown) => {}
                other => panic!("esperaba Rejected(ShuttingDown): {other:?}"),
            }
            let counters = executor.counters();
            assert_eq!(counters.queued, 0, "cupo liberado tras cada rechazo");
            assert_eq!(counters.enqueued, 0);
            assert_eq!(counters.executing, 0);
        }
        assert_eq!(
            executor.session_count(),
            base_sessions,
            "no quedan sesiones ni registros residuales"
        );

        executor::test_support::clear();
        let session = executor.open_session();
        match resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(5)) {
            Admission::Accepted(_) | Admission::Replaced(_) => {}
            Admission::Rejected(reason) => {
                panic!("la admisión nueva debía aceptarse: {reason:?}")
            }
        }
        assert!(
            wait_until_settled(&resource, Duration::from_secs(5)),
            "la admisión nueva termina"
        );
        assert_eq!(resource.snapshot(), ResourceState::Ready(5));
        let counters = executor.counters();
        assert_eq!(counters.queued, 0);
        assert_eq!(counters.executing, 0);
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// El ÚLTIMO propietario de usuario se suelta dentro de un callback de
    /// suscripción que observa `Loading`. `owner_dropped` retira la pendiente y
    /// lógica la activa desde el propio drenaje, sin deadlock ni el panic de
    /// «escritura desde reductor» (§A.1): el callback NO es un reductor.
    #[test]
    fn last_owner_drop_inside_subscription_callback() {
        let _pool = executor::test_support::pool_serial_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, runtime) = isolated();
        let resource = Resource::<u32, String>::new_in(hub);
        let state = resource.state().clone();

        // El callback toma y suelta el último handle. El test conserva solo la
        // señal (no cuenta como propietario) para observar el estado final.
        let holder: Arc<Mutex<Option<Resource<u32, String>>>> = Arc::new(Mutex::new(None));
        let dropped = Arc::new(AtomicUsize::new(0));
        let callback_holder = Arc::clone(&holder);
        let callback_dropped = Arc::clone(&dropped);
        let _subscription = state.subscribe(move |snapshot| {
            if matches!(snapshot, ResourceState::Loading) {
                let last = callback_holder
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(resource) = last {
                    callback_dropped.fetch_add(1, Ordering::SeqCst);
                    drop(resource);
                }
            }
        });

        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let active =
            match resource.load_cancellable_in(&session, TaskOptions::default(), move |_| {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                Ok(1)
            }) {
                Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
                Admission::Rejected(reason) => panic!("la activa debía admitirse: {reason:?}"),
            };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la activa arranca y queda bloqueada en el canal");

        let pending =
            match resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(2)) {
                Admission::Accepted(handle) => handle,
                other => panic!("la segunda tarea debía quedar pendiente: {other:?}"),
            };
        assert_eq!(pending.phase(), TaskPhase::Queued);

        // Último handle de usuario: queda dentro del callback.
        *holder.lock().unwrap_or_else(PoisonError::into_inner) = Some(resource);
        drain_until_settled(&runtime);

        assert_eq!(
            dropped.load(Ordering::SeqCst),
            1,
            "el callback observó Loading y soltó el último propietario"
        );
        assert!(
            wait_until(|| pending.is_finished(), Duration::from_secs(5)),
            "la pendiente se retira sin esperar a la activa"
        );
        assert_eq!(
            pending.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::OwnerDropped
            )))
        );
        assert_eq!(active.phase(), TaskPhase::Running, "fin físico pendiente");
        assert_eq!(
            active.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::OwnerDropped
            ))),
            "la activa recibe OwnerDropped al soltarse el último handle"
        );
        assert!(
            !matches!(state.get(), ResourceState::Loading),
            "no queda un Loading huérfano tras el drop en el callback"
        );

        let _ = release_tx.send(());
        assert!(
            wait_until(|| active.is_finished(), Duration::from_secs(5)),
            "la activa termina al liberar el canal"
        );
        assert_eq!(
            active.report().map(|report| report.outcome),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::OwnerDropped
            )))
        );
        assert!(
            wait_until(
                || {
                    let counters = executor.counters();
                    counters.queued == 0 && counters.enqueued == 0 && counters.executing == 0
                },
                Duration::from_secs(5)
            ),
            "los cupos de cola y ejecución vuelven a cero"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// El ÚLTIMO propietario se suelta dentro del closure de la tarea activa.
    /// No hay deadlock ni panic: el worker termina y el registro conserva el
    /// `OwnerDropped` que fijó el retiro; la pendiente también se retira y los
    /// cupos quedan en cero.
    #[test]
    fn last_owner_drop_inside_worker_closure() {
        let _pool = executor::test_support::pool_serial_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, _runtime) = isolated();
        let resource = Resource::<u32, String>::new_in(hub);

        let holder: Arc<Mutex<Option<Resource<u32, String>>>> = Arc::new(Mutex::new(None));
        let worker_holder = Arc::clone(&holder);
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (drop_tx, drop_rx) = mpsc::channel::<()>();
        let active =
            match resource.load_cancellable_in(&session, TaskOptions::default(), move |_| {
                let _ = started_tx.send(());
                let _ = drop_rx.recv_timeout(Duration::from_secs(5));
                let last = worker_holder
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                drop(last);
                Ok(1)
            }) {
                Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
                Admission::Rejected(reason) => panic!("la activa debía admitirse: {reason:?}"),
            };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la activa arranca y espera el handle");

        let pending =
            match resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(2)) {
                Admission::Accepted(handle) => handle,
                other => panic!("la segunda tarea debía quedar pendiente: {other:?}"),
            };
        assert_eq!(pending.phase(), TaskPhase::Queued);

        // El closure recibe el único handle de usuario y lo suelta dentro.
        *holder.lock().unwrap_or_else(PoisonError::into_inner) = Some(resource);
        let _ = drop_tx.send(());

        assert!(
            wait_until(|| active.is_finished(), Duration::from_secs(5)),
            "el worker termina sin deadlock"
        );
        assert!(
            wait_until(|| pending.is_finished(), Duration::from_secs(5)),
            "la pendiente se retira al caer el último propietario"
        );
        assert_eq!(
            pending.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::OwnerDropped
            )))
        );
        assert_eq!(
            active.report().map(|report| report.outcome),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::OwnerDropped
            ))),
            "el retiro del owner dentro del closure fija OwnerDropped"
        );
        assert!(
            wait_until(
                || {
                    let counters = executor.counters();
                    counters.queued == 0 && counters.enqueued == 0 && counters.executing == 0
                },
                Duration::from_secs(5)
            ),
            "los cupos de cola y ejecución vuelven a cero"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// U3a/I-43 — marcar el latch `ScopeDismounted` de una tarea `Running`
    /// descarta su publicación posterior (el estado estable no se pisa), fija
    /// el motivo en el outcome, es idempotente y no tiene efectos una vez
    /// terminada la tarea.
    #[test]
    fn u3a_scope_latch_discards_running_publication_and_is_idempotent() {
        let _pool = executor::test_support::pool_serial_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, _runtime) = isolated();
        let resource = Resource::<u32, String>::new_in(hub);
        assert!(resource.start());
        assert!(resource.resolve(7));

        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let active =
            match resource.load_cancellable_in(&session, TaskOptions::default(), move |_| {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                Ok(9)
            }) {
                Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
                Admission::Rejected(reason) => panic!("la activa debía admitirse: {reason:?}"),
            };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la activa arranca bloqueada");

        // Orden latch→cancelación: la marca se aplica antes de completar la
        // cancelación y el outcome queda con el motivo correcto.
        assert!(active.cancel_scope_dismounted());
        assert_eq!(
            active.phase(),
            TaskPhase::Running,
            "el fin físico no se adelanta"
        );
        assert_eq!(
            active.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::ScopeDismounted
            )))
        );
        // Cancelar `Running` restaura `last_stable`.
        assert_eq!(resource.snapshot(), ResourceState::Ready(7));
        // Idempotente: la segunda llamada no aplica.
        assert!(!active.cancel_scope_dismounted());

        let _ = release_tx.send(());
        assert!(
            wait_until(|| active.is_finished(), Duration::from_secs(5)),
            "la activa termina al liberar el canal"
        );
        // La publicación del worker leyó el latch y se descartó.
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready(7),
            "el resultado posterior a la marca no se publica"
        );
        assert_eq!(
            active.report().map(|report| report.outcome),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::ScopeDismounted
            )))
        );
        // Tarea terminada: `false` sin efectos.
        assert!(!active.cancel_scope_dismounted());
        assert_eq!(
            active.report().map(|report| report.outcome),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::ScopeDismounted
            )))
        );
        assert!(
            wait_until(
                || {
                    let counters = executor.counters();
                    counters.queued == 0 && counters.enqueued == 0 && counters.executing == 0
                },
                Duration::from_secs(5)
            ),
            "los cupos vuelven a cero"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// U3a/I-43 — el latch también retira una pendiente `Queued` con
    /// `ScopeDismounted` y libera su cupo sin ejecutar el closure.
    #[test]
    fn u3a_scope_latch_cancels_queued_pending() {
        let _pool = executor::test_support::pool_serial_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, _runtime) = isolated();
        let resource = Resource::<u32, String>::new_in(hub);

        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let active =
            match resource.load_cancellable_in(&session, TaskOptions::default(), move |_| {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                Ok(1)
            }) {
                Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
                Admission::Rejected(reason) => panic!("la activa debía admitirse: {reason:?}"),
            };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la activa arranca");

        let pending =
            match resource.load_cancellable_in(&session, TaskOptions::default(), |_| Ok(2)) {
                Admission::Accepted(handle) => handle,
                other => panic!("la segunda tarea debía quedar pendiente: {other:?}"),
            };
        assert_eq!(pending.phase(), TaskPhase::Queued);
        assert!(pending.cancel_scope_dismounted());
        assert!(pending.is_finished(), "la pendiente se retira por CAS");
        assert_eq!(
            pending.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::ScopeDismounted
            )))
        );

        let _ = release_tx.send(());
        assert!(
            wait_until(|| active.is_finished(), Duration::from_secs(5)),
            "la activa termina"
        );
        assert!(
            wait_until(
                || {
                    let counters = executor.counters();
                    counters.queued == 0 && counters.enqueued == 0 && counters.executing == 0
                },
                Duration::from_secs(5)
            ),
            "los cupos vuelven a cero"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// U3a/I-43 — el latch por sí solo (sin cancelar) descarta la publicación:
    /// el estado sigue `Loading` y la época vigente, pero el resultado no se
    /// aplica y el outcome lo reporta como `Discarded(ScopeDismounted)`.
    #[test]
    fn u3a_scope_latch_alone_discards_publication_without_cancel() {
        let _pool = executor::test_support::pool_serial_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 8,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, _runtime) = isolated();
        let resource = Resource::<u32, String>::new_in(hub);
        assert!(resource.start());
        assert!(resource.resolve(7));

        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let active =
            match resource.load_cancellable_in(&session, TaskOptions::default(), move |_| {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
                Ok(9)
            }) {
                Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
                Admission::Rejected(reason) => panic!("la activa debía admitirse: {reason:?}"),
            };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la activa arranca bloqueada");

        // Solo el latch: NO se cancela, la época y el estado quedan intactos.
        active.record_for_test().mark_scope_dismounted();
        assert!(active.record_for_test().is_scope_dismounted());
        assert_eq!(active.phase(), TaskPhase::Running);
        assert_eq!(active.outcome(), None, "marcar no fija el outcome");
        assert_eq!(resource.snapshot(), ResourceState::Loading);

        let _ = release_tx.send(());
        assert!(
            wait_until(|| active.is_finished(), Duration::from_secs(5)),
            "la activa termina"
        );
        assert_eq!(
            active.report().map(|report| report.outcome),
            Some(TaskOutcome::Discarded(Interrupted::Cancelled(
                CancelReason::ScopeDismounted
            ))),
            "la publicación se descarta por el latch, no por época/cancelación"
        );
        // La limpieza de retorno físico (`notify_slot_finished`, posterior a
        // `Finished`) restaura `last_stable` (§3.3, C-2): se espera el estado
        // terminal en lugar de suponer que ya ocurrió.
        assert!(
            wait_until(
                || resource.snapshot() == ResourceState::Ready(7),
                Duration::from_secs(5)
            ),
            "restaura el último estable tras el retorno físico: {:?}",
            resource.snapshot()
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// TAREA 010-C (2) — tarea cooperativa: el cierre sin espera retorna en
    /// cuanto cancela; la tarea ve el token, retorna y el aviso residual llega
    /// sin que el `Resource` quede en `Loading`.
    #[test]
    fn t010c_cooperative_task_after_detached_close() {
        let _pool = executor::test_support::pool_serial_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let session = executor.open_session();
        let (hub, _runtime) = isolated();
        let resource = Arc::new(Resource::<u32, String>::new_in(hub));
        assert!(resource.start());
        assert!(resource.resolve(7));
        let (started_tx, started_rx) = mpsc::channel();
        let (seen_tx, seen_rx) = mpsc::channel();
        // La tarea ve la cancelación pero no retorna hasta que el cierre haya
        // contado sus residuales. Sin esta retención, una tarea que retorna
        // dentro del propio `close_detached` deja `still_running == 0` y el
        // aviso se suelta sin llamarse (comportamiento por diseño, ver
        // `t010c_close_without_tasks`), con lo que el test fallaba a veces.
        let (return_tx, return_rx) = mpsc::channel::<()>();
        let handle =
            match resource.load_cancellable_in(&session, TaskOptions::default(), move |token| {
                let _ = started_tx.send(());
                while !token.is_cancelled() {
                    thread::yield_now();
                }
                let _ = seen_tx.send(());
                let _ = return_rx.recv_timeout(Duration::from_secs(5));
                Ok(9)
            }) {
                Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
                Admission::Rejected(reason) => panic!("rechazada: {reason:?}"),
            };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("arranca");
        let (done_tx, done_rx) = mpsc::channel();
        let report = session.close_detached(Box::new(move |done| {
            let _ = done_tx.send(done);
        }));
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.still_running, 1, "retorno físico todavía pendiente");
        assert_eq!(
            resource.snapshot(),
            ResourceState::Ready(7),
            "restaura al cancelar"
        );
        return_tx.send(()).expect("permitir el retorno");
        seen_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("ve la cancelación");
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("aviso residual");
        assert!(handle.is_finished());
        assert_eq!(resource.snapshot(), ResourceState::Ready(7));
        let _ = executor.shutdown(Duration::from_secs(5));
    }

    /// TAREA 010-C (9) — la tarea de la generación cerrada termina después de
    /// abrir otra sesión: su resultado no se publica ni toca la señal, y el
    /// `Resource` de la generación nueva no se ve afectado.
    #[test]
    fn t010c_late_result_of_closed_generation_is_discarded() {
        let _pool = executor::test_support::pool_serial_guard();
        let executor = executor::test_executor(PoolConfig {
            workers: 1,
            queue_capacity: 4,
            legacy_threads: 0,
        });
        let (hub, _runtime) = isolated();
        let old_session = executor.open_session();
        let old = Arc::new(Resource::<u32, String>::new_in(Arc::clone(&hub)));
        assert!(old.start());
        assert!(old.resolve(7));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let late = match old.load_cancellable_in(&old_session, TaskOptions::default(), move |_| {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
            Ok(99)
        }) {
            Admission::Accepted(handle) | Admission::Replaced(handle) => handle,
            Admission::Rejected(reason) => panic!("rechazada: {reason:?}"),
        };
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("arranca");
        let (done_tx, done_rx) = mpsc::channel();
        let _ = old_session.close_detached(Box::new(move |done| {
            let _ = done_tx.send(done);
        }));
        let version = old.state().version();

        // Generación nueva en el mismo proceso, con su propio Resource.
        // El único worker sigue ocupado por el residual: la generación nueva
        // publica por la vía manual del Resource.
        let new_session = executor.open_session();
        assert!(!new_session.is_closed());
        let new = Arc::new(Resource::<u32, String>::new_in(hub));
        assert!(new.start());
        assert!(new.resolve(5));
        assert_eq!(new.snapshot(), ResourceState::Ready(5));

        release_tx.send(()).expect("liberar");
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("aviso residual");
        assert!(late.is_finished());
        assert_eq!(
            late.outcome(),
            Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
                CancelReason::Shutdown
            ))),
            "un solo resultado: el de la cancelación"
        );
        assert_eq!(old.snapshot(), ResourceState::Ready(7), "no publica 99");
        assert_eq!(old.state().version(), version, "ni escribe la señal");
        assert_eq!(
            new.snapshot(),
            ResourceState::Ready(5),
            "la nueva no cambia"
        );
        let _ = executor.shutdown(Duration::from_secs(5));
    }
}
