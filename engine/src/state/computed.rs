//! Valores derivados automáticos ([`Computed`]) y efectos laterales ([`Effect`])
//! (spec §8/§4 del núcleo reactivo).
//!
//! Un `Computed<T>` envuelve una función `compute` cuyo resultado se publica en
//! una `Signal<T>` interna. Las señales que la función lee con `get()` se
//! rastrean automáticamente (vía el módulo interno `tracking`) y se convierten
//! en dependencias: cuando una dependencia cambia durante el drenaje, el
//! computed se reevalúa. Es la capa que alimenta bindings y efectos sin que el
//! autor de UI cablee nada a mano.
//!
//! # Las siete reglas de oro
//!
//! 1. **El valor derivado ES una `Signal<T>`.** El output interno es una señal
//!    real, no un valor suelto: los computed se ENCADENAN (un computed puede
//!    leer a otro con `get()` y queda rastreado como dependencia) y alimentan
//!    bindings y suscriptores directamente (ver el `Deref` a `Signal`).
//! 2. **Evaluación inicial EAGER.** `Computed::new` evalúa `compute` al
//!    instante y publica el resultado: el ejemplo clásico `precio * cantidad`
//!    retorna 300 sin ningún drenaje intermedio.
//! 3. **Propagación DIFERIDA, un drenaje por salto.** Un `set` en una fuente
//!    solo ENCOLA; la reevaluación ocurre durante el drenaje del runtime y
//!    cada salto de cadena necesita UN drenaje: si `total` depende de `iva` y
//!    `iva` de `base`, tras `base.set` hacen falta DOS drenajes para que
//!    `total` esté al día. Nunca se evalúa en cascada síncrona dentro del
//!    propio `set`. Para esperar a que un cambio llegue hasta el final hay una
//!    barrera: [`StateRuntime::barrier`](super::StateRuntime::barrier) y
//!    [`settle_ui`](super::settle_ui).
//! 4. **`get()` entre drenajes retorna el ÚLTIMO valor computado**
//!    (posiblemente stale); leer NUNCA dispara reevaluación (lecturas baratas
//!    y predecibles). `Computed::refresh()` fuerza la reevaluación síncrona:
//!    es CPU puro (el `compute` del usuario), seguro desde cualquier hilo, y
//!    es NO-OP sobre un computed desechado (regla 8).
//! 5. **Skip por igualdad.** Si la reevaluación produce un valor IGUAL al
//!    vigente, `output.set` no notifica (semántica de `Signal::set`) y los
//!    computed/efectos de abajo ni se enteran. Es el mecanismo de selectores
//!    de la spec §6 y la razón por la que [`Effect`] —que computa `()`—
//!    jamás notifica hacia abajo: `() == ()` siempre.
//! 6. **Dependencias DINÁMICAS.** Cada reevaluación re-rastrea desde cero y,
//!    antes de terminar, deja suscritas exactamente las señales que leyó: da de
//!    alta las nuevas, conserva las que siguen y da de baja las demás. No hace
//!    falta ningún acceso posterior (`refresh`, `dependency_count`) para que un
//!    cambio de una dependencia nueva llegue. Si una señal cambia entre su
//!    lectura y su suscripción, el computed se reevalúa en el próximo drenaje
//!    (ver "Cambio de dependencias").
//! 7. **Ciclos: guard `turn`.** Una reevaluación reentrante (p. ej. un
//!    `refresh()` dentro del propio `compute`) encuentra el turno tomado y
//!    es NO-OP documentado: no cuelga, no panea, y el valor queda estable.
//!    Contra ciclos INDIRECTOS entre dos computed (`A = f(B)`, `B = g(A)` con
//!    valores que alternan) —que el guard `turn` NO detecta, porque son
//!    computed distintos— cada publicación (`output.set`) incrementa el
//!    contador de saltos (`hop`) de la notificación downstream (módulo
//!    `notification`) y el drenador corta la cadena al superar `HOP_LIMIT`
//!    (módulo `runtime`): el ciclo termina en vez de consumir frames infinitos
//!    al 100% CPU.
//! 8. **Dispose es IRREVERSIBLE (anti-revive).** Tras [`Computed::dispose`],
//!    el flag `disposed` hace que `recompute` y `refresh` sean no-op (sin
//!    reinstalar dependencias), `dependency_count` retorne 0 y las
//!    notificaciones tardías en vuelo (callbacks aún instalados en fuentes que
//!    llegan después del dispose) NO revivan al computed. El valor derivado
//!    queda congelado como señal estática legible.
//!
//! # ¿En qué hub vive la salida?
//!
//! La señal interna nace en el MISMO hub de las fuentes: `Computed::new` toma
//! el hub de la PRIMERA dependencia rastreada en la evaluación eager (cada
//! `tracking::Dependency` anota el hub de la señal leída) y publica ahí su
//! salida. Así, el `set` de la fuente y la re-notificación downstream viajan
//! por la MISMA cola: el runtime que drena ese hub basta para propagar la
//! cadena completa (un `Computed::new` cuyo output naciera en otro hub jamás
//! vería drenada su notificación downstream: los computed encadenados se
//! quedarían stale para siempre). Si el compute no lee nada (sin
//! dependencias), la salida vive en el hub por defecto de proceso: sin
//! fuentes no hay notificaciones que drenar y el valor es estático. Si el
//! compute lee señales de VARIOS hubs, gana el de la primera lectura; las
//! fuentes de otros hubs igual disparan la reevaluación (cada una en su
//! propio drenaje), pero la salida encola downstream en el hub elegido.
//!
//! El hub de la salida no se elige a mano: SIEMPRE es el hub de las fuentes
//! (el de la PRIMERA dependencia rastreada en la evaluación eager; el por
//! defecto de proceso si el compute no lee nada). Para aislar el mecanismo
//! en un runtime propio basta con crear las fuentes en un hub aparte: la
//! salida nace allí y encola downstream en ese mismo hub.
//!
//! # Cambio de dependencias (regla 6 en detalle)
//!
//! Orden dentro de una reevaluación:
//!
//! 1. Evaluar `compute` con rastreo. Cada lectura anota la versión de la señal
//!    ANTES de leer el valor.
//! 2. Si lo leído coincide con lo suscrito, no se toca nada (churn cero, el caso
//!    común). Si difiere: suscribirse a las señales nuevas, comprobar si alguna
//!    cambió desde su lectura y, recién entonces, dar de baja las que ya no se
//!    leen. Una señal leída está cubierta en todo momento por su suscripción o
//!    por la comprobación de versión.
//! 3. Publicar el valor y terminar el turno (`turn`).
//! 4. Si hace falta, pedir otra reevaluación para el próximo drenaje.
//!
//! El paso 4 cubre los dos casos en que un aviso no serviría de nada:
//!
//! * **La señal cambió entre la lectura y la suscripción** y su aviso se entregó
//!   en el medio, a los suscriptores de entonces. Solo ocurre si se evalúa fuera
//!   del drenaje (`Computed::new`, `refresh`) o si la señal es de otro hub: en el
//!   hilo que drena, todo aviso posterior a la lectura se entrega después de la
//!   suscripción.
//! * **El aviso llegó mientras otro hilo evaluaba.** El guard impide evaluar dos
//!   veces a la vez, así que el aviso queda anotado en `turn` y quien está
//!   evaluando pide la reevaluación al terminar.
//!
//! La reevaluación se pide encolando un aviso propio en el hub de la salida
//! ([`Recheck`]). Es una notificación más: despierta al event loop, se deduplica y
//! lleva su contador de saltos, de modo que un `compute` que cambie en cada pasada
//! lo que acaba de leer también se corta en `HOP_LIMIT`. No se repite la evaluación
//! ahí mismo porque una fuente que no deja de cambiar retendría al hilo.
//!
//! # Política de locks
//!
//! La entrega de una señal trabaja sobre una INSTANTÁNEA: clona la lista bajo
//! `L_struct`, suelta ese lock y solo entonces toma el `L_cb` de cada entrada
//! (R03 §A.1/§A.4). Por eso suscribirse o darse de baja en la fuente que está
//! entregando, desde su propio callback, no se bloquea y no altera la entrega en
//! curso. Antes la lista quedaba tomada durante toda la entrega y las altas y
//! bajas tenían que diferirse a un punto seguro; diferirlas perdía el primer
//! cambio de cada dependencia nueva (ASYNC-036).
//!
//! Los locks propios (`deps`, `recheck`) son breves, no se toman juntos y se
//! sueltan antes de ejecutar `compute`, publicar, suscribirse, darse de baja o
//! destruir algo.
//!
//! La comparación de identidades es SIEMPRE por token de SEÑAL. Cada
//! dependencia instalada guarda el par [`ActiveDep`] entre el token de la
//! señal (el que acuña la propia señal y anota el rastreo) y la
//! `Subscription` creada por su fábrica — cuyo propio token es del
//! SUSCRIPTOR (lo acuña el registro interno de la señal al instalar el
//! callback), una identidad DISTINTA que jamás coincide con la de la señal.
//! Comparar el token de suscriptor contra el token de señal jamás matchea.
//!
//! `output.set` SÍ es seguro dentro de un callback: `Signal::set` solo escribe
//! el valor y encola (garantía del módulo `signal`), y la cola deduplica: N
//! reevaluaciones entre drenajes producen UNA sola re-ejecución downstream con
//! el último valor (así funciona el `Effect`: 10 sets → 1 re-ejecución).
//!
//! # Por qué `Weak` en los callbacks y atómicos en el guard
//!
//! * Los callbacks instalados en las fuentes capturan un
//!   `Weak<ComputedInner>` (nunca el `Arc` fuerte): si el `Computed` se
//!   descarta, los callbacks huérfanos se autodescartan en el próximo intento
//!   (`upgrade() → None`) y no retienen memoria.
//! * El guard anti-ciclos (`turn`) es atómico y no `Cell`: `Arc<T>` solo es
//!   `Sync` si `T: Sync` y `Cell` no lo es; `Computed` debe poder cruzar
//!   hilos. Sin `unsafe`, sin excepciones. El mismo motivo aplica al flag
//!   `disposed` (regla 8): un `AtomicBool` compartido por todos los clones del
//!   handle, consultado antes de reevaluar y levantado por `dispose`.
//!
//! # `Effect`
//!
//! [`Effect`] es un `Computed<()>` opaco: corre `f` una vez al crearse (eager,
//! regla 2) y re-corre cuando cambian las señales que `f` lee. Su salida `()`
//! es siempre igual a sí misma, así que por la regla 5 jamás notifica hacia
//! abajo: un efecto es un SUMIDERO de cambios, no una fuente.

use std::any::Any;
use std::fmt;
use std::io::Write as _;
use std::ops::Deref;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::barrier::{EvaluationGuard, Origin, OriginGuard};
use super::id::SubToken;
use super::notification::{HopGuard, current_hop};
use super::runtime::{ReactiveHub, default_hub};
use super::signal::{Signal, registered_name};
use super::subscriber::Subscription;
use super::tracking::{Dependency, TrackingGuard};

/// Callback erasure que las dependencias esperan (misma forma que el parámetro
/// de `Signal::subscribe_erased`): recibe el snapshot como `&dyn Any`.
type ErasedCallback = Box<dyn FnMut(&dyn Any) + Send>;

/// Dependencia INSTALADA: el par (identidad de la SEÑAL dependida,
/// suscripción activa en ella).
///
/// Los dos tokens NO son intercambiables: `signal_token` es el token de
/// identidad de la señal (el que acuña la señal y guarda
/// `tracking::Dependency`); `Subscription::token()` es el token del
/// SUSCRIPTOR (lo acuña `SubscriberList::register` al registrar el callback).
/// TODA comparación contra el conjunto rastreado se hace contra `signal_token`:
/// parear el token de señal con SU suscripción en una sola entrada es lo que
/// permite dar de alta y de baja solo lo que cambió.
struct ActiveDep {
    /// Identidad de la SEÑAL dependida (el `Dependency.token` rastreado).
    signal_token: SubToken,
    /// Suscripción RAII creada por la fábrica de la señal; su `Drop` cancela
    /// en la lista de esa señal.
    subscription: Subscription,
}

/// Aviso propio de un computed: una señal sin datos con el callback de siempre
/// como único suscriptor. Encolar su token pide una reevaluación en el próximo
/// drenaje, con el despertar, la deduplicación y el límite de saltos de cualquier
/// notificación.
struct Recheck {
    /// Suscripción del computed a `_signal`.
    active: ActiveDep,
    /// Mantiene registrado el receptor de entrega en el hub.
    _signal: Signal<()>,
}

/// Valor de [`ComputedInner::turn`] cuando nadie está evaluando.
const IDLE: u32 = 0;
/// Valor de [`ComputedInner::turn`] durante una evaluación. `BUSY + hop` indica
/// que, además, llegó un aviso con ese contador de saltos.
const BUSY: u32 = 1;

/// Estado interno compartido de un [`Computed`] (todos los clones del handle
/// apuntan al mismo `Arc`).
///
/// Los locks son cortos y nunca se solapan entre sí ni se sostienen mientras
/// se suscribe o cancela en una fuente (ver la política de locks del módulo).
struct ComputedInner<T: Clone + PartialEq + Send + Sync + 'static> {
    /// El valor derivado ES una señal (regla 1): por aquí encadenan los
    /// computed, se suscriben los consumidores downstream y salen los bindings.
    /// Nace en el hub de las fuentes (o el por defecto de proceso si el
    /// compute no lee nada): ver "¿En qué hub vive la salida?" en las docs
    /// del módulo.
    output: Signal<T>,
    /// Hub de `output`, donde también se encola el aviso propio.
    hub: Arc<ReactiveHub>,
    /// Función de derivación del usuario. CPU puro: puede correr dentro del
    /// drenaje (desde los callbacks de dependencias) y fuera de él.
    compute: Box<dyn Fn() -> T + Send + Sync>,
    /// Dependencias suscritas: las señales que leyó la última evaluación, en
    /// orden de lectura. Cada entrada parea el token de SEÑAL con su suscripción
    /// ([`ActiveDep`]). Solo la modifican quien tiene el turno y `dispose`.
    deps: Mutex<Vec<ActiveDep>>,
    /// Aviso propio, creado la primera vez que hace falta. La mayoría de los
    /// computed no lo necesita nunca.
    recheck: Mutex<Option<Recheck>>,
    /// Turno de evaluación (regla 7): [`IDLE`], [`BUSY`] o `BUSY + hop` si durante
    /// la evaluación llegó un aviso. Atómico y no `Cell` porque `Computed` debe ser
    /// `Sync` (ver módulo).
    turn: AtomicU32,
    /// Flag anti-revive (regla 8): `dispose()` lo levanta y a partir de ahí
    /// `recompute`/`refresh` son no-op, `dependency_count` retorna 0 y las
    /// notificaciones tardías en vuelo no reinstalan dependencias. `AtomicBool`
    /// por el mismo motivo que `turn` (los clones cruzan hilos).
    disposed: AtomicBool,
}

/// Toma un lock propio y recupera el poison, como el resto del módulo `state`.
fn lock<V>(mutex: &Mutex<V>) -> MutexGuard<'_, V> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl<T: Clone + PartialEq + Send + Sync + 'static> ComputedInner<T> {
    /// Reevalúa el computed: rastreo fresco, cambio de dependencias y publicación
    /// con skip por igualdad. Retorna `true` si el VALOR cambió.
    ///
    /// `delivery` es `None` para los accesos públicos (`refresh`). En una entrega
    /// lleva el contador de saltos capturado al ENTRAR al callback: la publicación
    /// (`output.set`) re-encola downstream con ese mismo hop, que el drenador ya
    /// incrementó; es el incremento que corta en `HOP_LIMIT` los ciclos indirectos
    /// (regla 7).
    fn recompute(self: &Arc<Self>, delivery: Option<u32>) -> bool {
        // Regla 8 (anti-revive): un computed desechado NO reevalúa ni
        // reinstala dependencias; una notificación tardía en vuelo no lo
        // revive.
        if self.disposed.load(Ordering::SeqCst) {
            return false;
        }
        // Una entrega la espera quien drena; de una evaluación fuera de ella, en
        // cualquier hilo, solo se entera una barrera si queda anotada.
        let evaluation =
            (delivery.is_none()).then(|| self.hub.barriers.evaluation(self.identity()));
        // Regla 7 (guard anti-ciclos): si ya hay una evaluación en curso, la
        // reentrada es NO-OP documentado: no cuelga ni panea. Si quien llega es
        // un aviso, queda anotado para quien está evaluando.
        if !self.begin_turn(delivery) {
            return false;
        }
        let hop = delivery.unwrap_or_else(current_hop);
        // Se captura el panic (también el de un `PartialEq` al publicar) solo para
        // terminar el turno; después sigue su camino.
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            // Regla 6: rastreo desde cero en cada reevaluación. Lo que `compute`
            // lea con `get()` queda registrado como conjunto fresco, lea lo mismo
            // que la vez anterior o no. Guard RAII: si el compute paniquea a
            // mitad, el `Drop` cierra el contexto y el stack de rastreo queda en
            // su profundidad previa (sin dependencias fantasma posteriores).
            let tracking_guard = TrackingGuard::open();
            let value = (self.compute)();
            let changed_unnoticed = self.adopt(tracking_guard.close());
            // Un `dispose` durante la evaluación congela el valor (regla 8).
            if self.disposed.load(Ordering::SeqCst) {
                return (false, false);
            }
            // Regla 5 (skip por igualdad): si el valor es el mismo, `set` no
            // notifica y el downstream ni se entera. Regla 7 (hop): la
            // re-encolada downstream nace con `hop` (el guard instala/restaura el
            // hop vigente alrededor del `set`).
            let _hop_guard = HopGuard::install(hop);
            (self.output.set(value), changed_unnoticed)
        }));
        self.end_turn(matches!(outcome, Ok((_, true))), hop, evaluation.as_ref());
        match outcome {
            Ok((changed, _)) => changed,
            Err(payload) => resume_unwind(payload),
        }
    }

    /// Identidad de este computed mientras alguien lo evalúa.
    fn identity(&self) -> usize {
        std::ptr::from_ref(self).cast::<()>() as usize
    }

    /// Toma el turno de evaluación. `false` si ya hay una en curso; en ese caso, si
    /// `delivery` trae un aviso, lo deja anotado con el menor contador de saltos.
    fn begin_turn(&self, delivery: Option<u32>) -> bool {
        let take = |noted: Option<u32>| {
            self.turn
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |turn| {
                    match (turn, noted) {
                        (IDLE, _) => Some(BUSY),
                        (_, None) => None,
                        (BUSY, noted) => noted,
                        (earlier, Some(noted)) => Some(earlier.min(noted)),
                    }
                })
                == Ok(IDLE)
        };
        if take(None) {
            return true;
        }
        let Some(hop) = delivery else { return false };
        let noted = Some(BUSY + hop.max(1));
        (self.hub.barriers).note(self.identity(), || take(noted))
    }

    /// Devuelve el turno y pide otra evaluación si durante este llegó un aviso o si
    /// `changed_unnoticed` indica que una dependencia nueva cambió sin que se sepa.
    ///
    /// Con el turno ya devuelto, un aviso posterior evalúa por su cuenta: ninguno
    /// queda entre los dos.
    ///
    /// La reevaluación pedida deriva de lo mismo que esta (`evaluation`, si ocurre
    /// fuera de una entrega) y de los avisos anotados.
    fn end_turn(
        self: &Arc<Self>,
        changed_unnoticed: bool,
        hop: u32,
        evaluation: Option<&EvaluationGuard<'_>>,
    ) {
        let release = || self.turn.swap(IDLE, Ordering::SeqCst);
        let (turn, origin) = match evaluation {
            Some(evaluation) => evaluation.finish(release),
            None => (release(), Origin::current()),
        };
        let _origin_guard = OriginGuard::install(origin);
        if turn > BUSY {
            self.request_recheck(turn - BUSY);
        } else if changed_unnoticed {
            self.request_recheck(hop);
        }
    }

    /// Encola el aviso propio en el hub de la salida, con `hop` saltos.
    ///
    /// Se encola directamente y no con `Signal::set`: `Computed::new` está permitido
    /// dentro de un reductor (R03 §A.2) y una escritura ahí paniquea.
    fn request_recheck(self: &Arc<Self>, hop: u32) {
        let Some(token) = self.recheck_token() else {
            return;
        };
        let (was_empty, displaced) = {
            let _hop_guard = HopGuard::install(hop);
            self.hub.enqueue(token, Arc::new(()), 0)
        };
        drop(displaced);
        self.hub.after_enqueue(token, was_empty);
    }

    /// Token del aviso propio; lo crea si hace falta. `None` si el computed ya se
    /// desechó.
    fn recheck_token(self: &Arc<Self>) -> Option<SubToken> {
        let token = |recheck: &Recheck| recheck.active.signal_token;
        if let Some(token) = lock(&self.recheck).as_ref().map(token) {
            return Some(token);
        }
        let signal = Signal::new_in((), Arc::clone(&self.hub));
        let tracking_guard = TrackingGuard::open();
        let () = signal.get();
        let dep = tracking_guard.close().pop()?;
        let mut fresh = Some(Recheck {
            active: self.install(&dep),
            _signal: signal,
        });
        // `fresh` se suelta, si sobra, después del lock: se declaró antes.
        let mut slot = lock(&self.recheck);
        // Con el lock tomado: `dispose` levanta el flag antes de vaciarlo.
        if self.disposed.load(Ordering::SeqCst) {
            return None;
        }
        if slot.is_none() {
            *slot = fresh.take();
        }
        slot.as_ref().map(token)
    }

    /// Deja suscritas exactamente las señales leídas: da de alta las nuevas,
    /// conserva las que siguen y da de baja las demás, en ese orden.
    ///
    /// Retorna `true` si una señal recién suscrita cambió después de leerla y ese
    /// aviso pudo entregarse antes del alta (ver "Cambio de dependencias" en las
    /// docs del módulo).
    ///
    /// Es seguro dentro del callback de cualquiera de las señales implicadas: la
    /// entrega no sostiene la lista de suscriptores.
    fn adopt(self: &Arc<Self>, reads: Vec<Dependency>) -> bool {
        // Caso común: las mismas señales en el mismo orden.
        let same = |deps: &[ActiveDep], reads: &[Dependency]| {
            deps.len() == reads.len()
                && deps
                    .iter()
                    .zip(reads)
                    .all(|(active, read)| active.signal_token == read.token)
        };
        if same(&lock(&self.deps), &reads) {
            return false;
        }
        // Primera lectura de cada señal, que es la que anotó la versión más
        // antigua: (token, posición en `reads`), ordenadas por token.
        let mut first_reads: Vec<(SubToken, usize)> = reads
            .iter()
            .enumerate()
            .map(|(position, read)| (read.token, position))
            .collect();
        first_reads.sort_unstable();
        first_reads.dedup_by_key(|(token, _)| *token);
        let mut active: Vec<SubToken> = lock(&self.deps)
            .iter()
            .map(|active| active.signal_token)
            .collect();
        active.sort_unstable();
        // Altas sin locks propios tomados. La versión se comprueba después de cada
        // una: lo que cambie desde el alta ya llega como aviso.
        let mut changed_unnoticed = false;
        let mut installed: Vec<ActiveDep> = Vec::new();
        for (token, position) in &first_reads {
            if active.binary_search(token).is_err() {
                let read = &reads[*position];
                installed.push(self.install(read));
                changed_unnoticed |= read.changed_unnoticed();
            }
        }
        {
            let mut deps = lock(&self.deps);
            // Con el lock tomado: `dispose` levanta el flag antes de vaciar `deps`,
            // así que o ve estas altas o aquí se ve el flag.
            if !self.disposed.load(Ordering::SeqCst) {
                installed.append(&mut deps);
                // Las leídas primero, en orden de lectura; al final, las que sobran.
                installed.sort_by_cached_key(|dep| {
                    first_reads
                        .binary_search_by_key(&dep.signal_token, |(token, _)| *token)
                        .map_or(usize::MAX, |found| first_reads[found].1)
                });
                let unread = installed.split_off(first_reads.len());
                *deps = std::mem::replace(&mut installed, unread);
            }
        }
        // Bajas (lo que sobró) sin locks propios tomados.
        drop(installed);
        changed_unnoticed
    }

    /// Suscribe UNA dependencia y retorna el par instalado ([`ActiveDep`]:
    /// token de SEÑAL de la dependencia + handle RAII que produjo su fábrica).
    /// El callback captura un `Weak` (no el `Arc` fuerte): si el `Computed`
    /// muere, el callback se autodescarta en el próximo intento y no filtra
    /// memoria.
    fn install(self: &Arc<Self>, dep: &Dependency) -> ActiveDep {
        let weak = Arc::downgrade(self);
        let token = dep.token;
        let callback: ErasedCallback = Box::new(move |_: &dyn Any| {
            if let Some(inner) = weak.upgrade() {
                // Regla 8 (anti-revive): una notificación tardía en vuelo
                // (callback aún instalado en la fuente, entregada después del
                // dispose) NO reevalúa ni reinstala dependencias.
                if inner.disposed.load(Ordering::SeqCst) {
                    return;
                }
                // Hop capturado al ENTRAR: el drenador lo instaló con el hop
                // del item entregante; `recompute` lo instala alrededor de su
                // `output.set`. Reevaluación síncrona: es CPU puro (el
                // compute del usuario), seguro dentro del drenaje; `output.set`
                // encola el downstream para el próximo drenaje (un salto = un
                // drain, regla 3).
                let trigger_hop = current_hop();
                // R03 §A.5 / D-R03-14: un panic del compute en una entrega
                // automática NO se propaga al drenaje. Ningún lock de
                // `Computed` está tomado durante `compute` (el turno y el
                // contexto de rastreo ya se restauraron al desenrollar), así
                // que se puede desechar el computed completo conservando el
                // último valor publicado.
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    inner.recompute(Some(trigger_hop));
                }));
                if outcome.is_err() {
                    inner.dispose_inner();
                    // Un efecto no guarda ningún valor: detenido, no engaña a nadie.
                    if std::mem::size_of::<T>() > 0 {
                        inner.hub.barriers.stopped(inner.output.liveness());
                    }
                    let name = registered_name(&token);
                    let _ = writeln!(
                        std::io::stderr(),
                        "engine::state: panic en compute de Computed/Effect \
                         durante la entrega; computed desechado, valor previo \
                         conservado (señal = {:?}, nombre = {:?}); ver \
                         contrato R03 §A.5",
                        token,
                        name
                    );
                }
            }
        });
        ActiveDep {
            signal_token: dep.token,
            subscription: (dep.subscribe)(callback),
        }
    }

    /// Desecho IRREVERSIBLE del estado interno (R03 §A.5, D-R03-14): levanta
    /// `disposed`, mueve las suscripciones fuera de sus locks y las
    /// cancela/libera SIN sostener ningún lock de `Computed` (los `Drop` de
    /// las `Subscription` toman `L_struct` de fuentes ajenas).
    ///
    /// Lo comparten [`Computed::dispose`] (llamada del usuario) y el callback
    /// interno de `install` cuando el compute paniquea en una entrega
    /// automática: el computed se desecha COMPLETO (no solo la suscripción que
    /// disparó) conservando el último valor publicado en la señal de salida.
    fn dispose_inner(&self) {
        self.disposed.store(true, Ordering::SeqCst);

        // Se MUEVEN las suscripciones fuera de sus locks y se sueltan los locks
        // ANTES de cancelar/soltar (R03 §A.1 regla 3): el `Drop`/`cancel` de
        // cada `Subscription` toma `L_struct` de su fuente, así que hacerlo con
        // `deps` tomado invertiría el orden y produciría el ABBA de E11D.
        let active = std::mem::take(&mut *lock(&self.deps));
        let recheck = lock(&self.recheck).take();

        // Sin locks de `Computed` tomados: cancelar (no espera a `L_cb`) y
        // liberar las capturas fuera del lock estructural.
        for mut installed in active {
            installed.subscription.cancel();
        }
        drop(recheck);
    }
}

/// Valor derivado automático: una función `compute` cuyo resultado se publica
/// en una `Signal<T>` interna y cuyas lecturas (`get()`) se convierten en
/// dependencias rastreadas.
///
/// * Clonar comparte el MISMO estado (clon barato vía `Arc`).
/// * La evaluación inicial es eager y la propagación es diferida: ver las
///   siete reglas de oro en las docs del módulo.
/// * La señal interna vive en el hub de las fuentes (o el por defecto de
///   proceso si no hay fuentes): ver "¿En qué hub vive la salida?".
/// * El `Deref` a [`Signal`] expone `get` / `subscribe` / `version` /
///   `subscriber_count` de forma transparente.
#[derive(Clone)]
pub struct Computed<T: Clone + PartialEq + Send + Sync + 'static> {
    /// Estado interno compartido por todos los clones del handle.
    inner: Arc<ComputedInner<T>>,
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Computed<T> {
    /// Crea un computed: evalúa `compute` AL INSTANTE (regla 2, eager) con el
    /// rastreo activado, publica el resultado en la señal interna e instala
    /// las suscripciones de las dependencias detectadas directamente (este
    /// constructor corre fuera de todo callback: suscribir aquí es seguro).
    ///
    /// La señal interna nace en el hub de la PRIMERA dependencia rastreada
    /// (el hub de las fuentes); si el compute no lee nada, nace en el hub por
    /// defecto de proceso (sin fuentes no hay notificaciones que drenar y el
    /// valor es estático).
    #[must_use]
    pub fn new(compute: impl Fn() -> T + Send + Sync + 'static) -> Self {
        // (1) Evaluación eager con rastreo: lo que `compute` lee queda como
        // conjunto inicial de dependencias. Guard RAII: un panic del compute
        // aquí cerraría el contexto y propagaría el panic sin dejar contextos
        // abiertos.
        let tracking_guard = TrackingGuard::open();
        let value = compute();
        let initial_deps = tracking_guard.close();

        // (2) La salida vive en el HUB DE LAS FUENTES: si naciera en otro hub
        // (p. ej. el default de proceso), la notificación downstream jamás se
        // drenaría con el runtime de las fuentes y los computed encadenados
        // quedarían stale para siempre. Sin dependencias, default (documentado).
        let hub = initial_deps
            .first()
            .map(|dep| Arc::clone(&dep.hub))
            .unwrap_or_else(default_hub);

        Self::build(hub, value, initial_deps, compute)
    }

    /// Constructor interno de `new`: publica el valor ya evaluado en una
    /// señal sobre `hub` e se suscribe a las dependencias de esa
    /// primera evaluación.
    fn build(
        hub: Arc<ReactiveHub>,
        value: T,
        initial_deps: Vec<Dependency>,
        compute: impl Fn() -> T + Send + Sync + 'static,
    ) -> Self {
        let inner = Arc::new(ComputedInner {
            output: Signal::new_in(value, Arc::clone(&hub)),
            hub,
            compute: Box::new(compute),
            deps: Mutex::new(Vec::new()),
            recheck: Mutex::new(None),
            // La construcción es la primera evaluación: un aviso que llegue
            // mientras se instalan las dependencias queda anotado.
            turn: AtomicU32::new(BUSY),
            disposed: AtomicBool::new(false),
        });
        let changed_unnoticed = inner.adopt(initial_deps);
        inner.end_turn(changed_unnoticed, current_hop(), None);

        Self { inner }
    }

    /// Fuerza la reevaluación síncrona y retorna el valor fresco.
    ///
    /// Es CPU puro (solo corre `compute` y publica el resultado): seguro desde
    /// cualquier hilo. No hace falta para seguir a las dependencias, tampoco a
    /// las que acaban de cambiar (regla 6). Si otro hilo ya está evaluando, no
    /// espera: retorna el último valor publicado. La lectura final NO se
    /// rastrea: llamar `refresh()` dentro de un `compute` (el caso cíclico de la
    /// regla 7) no debe convertir la salida propia en dependencia del computed.
    ///
    /// Es seguro desde el callback de una de sus PROPIAS fuentes, pero ahí no hace
    /// falta: el computed ya se reevalúa con esa entrega.
    ///
    /// Regla 8: sobre un computed desechado es NO-OP (el valor queda
    /// congelado): retorna la señal tal cual, sin reevaluar.
    pub fn refresh(&self) -> T {
        if !self.inner.disposed.load(Ordering::SeqCst) {
            let _ = self.inner.recompute(None);
        }
        // Lectura SIN rastreo: el contexto empujado se descarta al soltarse el
        // guard, así que esta `get` jamás registra dependencias (evita la
        // auto-referencia cuando un compute cíclico refresca a su propio
        // computed).
        let _guard = TrackingGuard::open();
        self.inner.output.get()
    }

    /// La señal interna del valor derivado (para bindings explícitos).
    ///
    /// Es la MISMA señal que se alcanza por `Deref`; existe como accessor
    /// nominado para los casos en que se quiere pasarla como `Signal<T>` sin
    /// depender del deref impl.
    #[must_use]
    pub fn signal(&self) -> &Signal<T> {
        &self.inner.output
    }

    /// Cantidad de dependencias ACTIVAS (diagnóstico/tests): señales distintas que
    /// leyó la última evaluación. Consultarla no modifica nada.
    ///
    /// Regla 8: sobre un computed desechado retorna 0.
    #[must_use]
    pub fn dependency_count(&self) -> usize {
        if self.inner.disposed.load(Ordering::SeqCst) {
            return 0;
        }
        lock(&self.inner.deps).len()
    }

    /// Desecha el computed: cancela todas sus suscripciones, de modo que DEJA de
    /// reevaluar para siempre. El valor derivado sigue legible como `Signal`
    /// estática (por `Deref` o [`Computed::signal`]). Es la pieza que vuelve
    /// desechables a los [`Effect`] (ver `Effect::dispose`).
    ///
    /// Es seguro desde cualquier hilo y también durante una entrega o una
    /// evaluación. No espera a la evaluación en curso: si esta ya había comprobado
    /// el flag, todavía puede publicar ese último valor.
    ///
    /// Regla 8: el dispose es IRREVERSIBLE. Levanta el flag `disposed` ANTES
    /// de cancelar, de modo que cualquier notificación tardía en vuelo (un
    /// callback que llegue después) encuentre el flag y sea no-op: jamás
    /// reviva al computed ni reinstale dependencias.
    pub fn dispose(&self) {
        self.inner.dispose_inner();
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Deref for Computed<T> {
    type Target = Signal<T>;

    /// Delegación transparente: `get`, `subscribe`, `version` y
    /// `subscriber_count` funcionan directo sobre el computed (NO se
    /// redeclaran: el deref hace el trabajo).
    fn deref(&self) -> &Signal<T> {
        &self.inner.output
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static> fmt::Debug for Computed<T> {
    /// Implementación manual (sin bound `T: Debug`): reporta versión, cantidad
    /// de consumidores y dependencias suscritas, nunca el valor.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Computed")
            .field("version", &self.inner.output.version())
            .field("dependents", &self.inner.output.subscriber_count())
            .field("active_deps", &lock(&self.inner.deps).len())
            .finish()
    }
}

/// Efecto lateral: corre `f` una vez al crearse y RE-CORRE cuando cambian las
/// señales que `f` lee (rastreo automático, igual que un computed).
///
/// Jamás notifica hacia abajo: su salida es `()`, siempre igual por
/// `PartialEq`, así que el skip por igualdad (regla 5) suprime cualquier
/// propagación. Un efecto es un SUMIDERO de cambios, no una fuente.
pub struct Effect(Computed<()>);

impl Effect {
    /// Crea el efecto y lo ejecuta UNA vez al instante (eager, regla 2).
    /// Después se re-ejecuta UNA vez por drenaje en el que alguna de sus
    /// dependencias cambió, con el último valor (la cola deduplica). La señal
    /// interna nace en el hub de las fuentes que `f` lea (ver
    /// "¿En qué hub vive la salida?" en las docs del módulo).
    #[must_use]
    pub fn new(f: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Computed::new(move || {
            f();
        }))
    }

    /// Desecha el efecto: deja de re-correr (cancela sus dependencias). El
    /// efecto ya ejecutado no se "deshace": solo deja de reaccionar.
    pub fn dispose(&self) {
        self.0.dispose();
    }

    /// Cuántas dependencias rastrea (diagnóstico/tests).
    #[must_use]
    pub fn dependency_count(&self) -> usize {
        self.0.dependency_count()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::state::runtime::{HOP_LIMIT, ReactiveHub, StateRuntime};

    /// Hub propio + runtime acoplado: los tests corren en paralelo y el hub
    /// por defecto de proceso es compartido, así que cada test usa un hub
    /// fresco para no robarse notificaciones entre sí (mismo patrón que los
    /// tests de `signal.rs`).
    fn isolated() -> (Arc<ReactiveHub>, StateRuntime) {
        let hub = Arc::new(ReactiveHub::new());
        let runtime = StateRuntime::with_hub(Arc::clone(&hub));
        (hub, runtime)
    }

    /// Drena la cola `n` veces: la propagación necesita UN drain POR SALTO de
    /// la cadena (regla 3 del módulo), y entregar a un suscriptor downstream
    /// del computed necesita el drain siguiente al que reevaluó.
    fn drain_n(runtime: &StateRuntime, n: usize) {
        for _ in 0..n {
            runtime.drain();
        }
    }

    /// Comprobación estática en tiempo de compilación (Send + Sync + Clone).
    fn assert_send_sync_clone<T: Send + Sync + Clone>(_: &T) {}

    /// 1. El ejemplo literal de la spec: `total = precio × cantidad` retorna
    ///    300 AL INSTANTE, sin ningún drenaje (evaluación eager, regla 2).
    ///    Constructor público `Computed::new`: la salida nace en el hub de las
    ///    fuentes (derivado de la primera dependencia).
    #[test]
    fn spec_example_price_times_quantity() {
        let (hub, _runtime) = isolated();
        let price = Signal::new_in(100_i32, Arc::clone(&hub));
        let qty = Signal::new_in(3_i32, Arc::clone(&hub));
        let total = Computed::new(move || price.get() * qty.get());

        assert_eq!(total.get(), 300, "eager: 100×3 sin ningún drain");
        assert_eq!(total.version(), 0, "la señal interna nació ya con el valor");
    }

    /// 2. La propagación es DIFERIDA: tras `price.set` el computed sigue
    ///    retornando el último valor (STALE, regla 4) y un ÚNICO drain lo pone
    ///    al día (un salto = un drain, regla 3). El valor propagado es
    ///    250×3=750 (la variante "250" del ejemplo clásico usa cantidad 1; la
    ///    invariante que se prueba es stale → propagado con un drain).
    ///    Fuentes y computed en el MISMO hub aislado (el hub de las fuentes,
    ///    derivado de la primera dependencia): la salida encola en el hub
    ///    que este runtime drena.
    #[test]
    fn propagation_is_deferred_per_hop() {
        let (hub, runtime) = isolated();
        let price = Signal::new_in(100_i32, Arc::clone(&hub));
        let qty = Signal::new_in(3_i32, Arc::clone(&hub));
        let (price_in, qty_in) = (price.clone(), qty.clone());
        let total = Computed::new(move || price_in.get() * qty_in.get());
        assert_eq!(total.get(), 300);

        assert!(price.set(250));
        assert_eq!(total.get(), 300, "STALE entre drenajes: get NO reevalúa");
        drain_n(&runtime, 1);
        assert_eq!(total.get(), 750, "250×3 tras UN drain (un salto)");
    }

    /// 3. Skip por igualdad (regla 5): dos fuentes distintas que derivan el
    ///    MISMO valor (7/2 = 3 y 6/2 = 3) no notifican al downstream; un cambio
    ///    que SÍ deriva otro valor notifica exactamente una vez. Sin el
    ///    pareo (token de señal, suscripción) este test colgaba: el retiro
    ///    comparaba el token de SUSCRIPTOR contra el token de la fuente
    ///    entregante, jamás matcheaba, cancelaba dentro del callback de la
    ///    propia fuente y se deadlockeaba con el lock de `notify`.
    #[test]
    fn equality_skip_no_downstream() {
        let (hub, runtime) = isolated();
        let s = Signal::new_in(6_i32, Arc::clone(&hub));
        let s_in = s.clone();
        let half = Computed::new(move || s_in.get() / 2);
        assert_eq!(half.get(), 3);

        let count = Arc::new(AtomicUsize::new(0));
        let count_in = Arc::clone(&count);
        let _keep = half.subscribe(move |_: &i32| {
            count_in.fetch_add(1, Ordering::SeqCst);
        });

        // 6 → 7: 7/2 = 3, IGUAL al vigente → output.set no notifica. Ni siquiera
        // con dos drains (no hay nada que entregar downstream).
        assert!(s.set(7));
        drain_n(&runtime, 2);
        assert_eq!(half.get(), 3);
        assert_eq!(
            count.load(Ordering::SeqCst),
            0,
            "skip: el downstream no se entera"
        );

        // 7 → 9: 9/2 = 4 → cambió. Un drain reevalúa y encola la salida; el
        // segundo entrega al suscriptor downstream (un salto = un drain).
        assert!(s.set(9));
        drain_n(&runtime, 2);
        assert_eq!(half.get(), 4);
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "una sola notificación real"
        );
    }

    /// 4. Cadena a → c1 → c2: cada salto necesita SU PROPIO drain. Tras el
    ///    primer drain c1 está al día y c2 sigue stale (latencia documentada,
    ///    regla 3); el segundo drain completa la cadena. Ambos computed viven
    ///    en el hub de sus fuentes (el hub aislado, derivado de la primera
    ///    dependencia): la salida de c1 (fuente de c2) encola en el hub que
    ///    este runtime drena; con el bug original (salida en el hub default)
    ///    la notificación del salto 2 jamás se drenaba y c2 quedaba stale
    ///    para siempre.
    #[test]
    fn chain_needs_one_drain_per_hop() {
        let (hub, runtime) = isolated();
        let a = Signal::new_in(2_i32, Arc::clone(&hub));
        let a_in = a.clone();
        let c1 = Computed::new(move || a_in.get() * 10);
        let c1_in = c1.clone();
        let c2 = Computed::new(move || c1_in.get() + 1);
        assert_eq!(c1.get(), 20);
        assert_eq!(c2.get(), 21);

        assert!(a.set(5));
        drain_n(&runtime, 1);
        assert_eq!(c1.get(), 50, "salto 1 propagado con el primer drain");
        assert_eq!(
            c2.get(),
            21,
            "salto 2 TODAVÍA stale: necesita su propio drain"
        );
        drain_n(&runtime, 1);
        assert_eq!(c2.get(), 51, "salto 2 propagado con el segundo drain");
    }

    /// 5. Dependencias dinámicas: el conjunto se re-rastrea en cada
    ///    reevaluación. Tras alternar el flag pasa de {flag, x} a {flag, y}; los
    ///    cambios de la dependencia retirada (x) dejan de afectar y los de la
    ///    nueva (y) se propagan.
    #[test]
    fn dynamic_deps_change_tracking_set() {
        let (hub, runtime) = isolated();
        let flag = Signal::new_in(true, Arc::clone(&hub));
        let x = Signal::new_in(1_i32, Arc::clone(&hub));
        let y = Signal::new_in(100_i32, Arc::clone(&hub));
        let (f_in, x_in, y_in) = (flag.clone(), x.clone(), y.clone());
        let c = Computed::new(move || if f_in.get() { x_in.get() } else { y_in.get() });
        assert_eq!(c.get(), 1);
        assert_eq!(
            c.dependency_count(),
            2,
            "deps iniciales {{flag, x}} instaladas en new()"
        );

        assert!(flag.set(false));
        drain_n(&runtime, 1);
        assert_eq!(c.get(), 100);
        assert_eq!(
            c.dependency_count(),
            2,
            "pending aplicado: {{flag, y}} (x retirada, misma cantidad)"
        );

        assert!(x.set(999));
        drain_n(&runtime, 1);
        assert_eq!(
            c.get(),
            100,
            "x ya NO es dependencia: su cambio no altera el valor"
        );

        assert!(y.set(200));
        drain_n(&runtime, 1);
        assert_eq!(c.get(), 200, "y ahora ES dependencia y se propaga");
    }

    /// 6. Un cambio de la dependencia retirada (x), sin consultar nada en el
    ///    medio, no altera el valor (flag=false → lee y). Antes de 014-B2.2 las
    ///    altas y bajas quedaban pendientes y x todavía provocaba una
    ///    reevaluación de más; ahora x ya no está suscrita.
    #[test]
    fn over_notification_between_pending_is_still_correct() {
        let (hub, runtime) = isolated();
        let flag = Signal::new_in(true, Arc::clone(&hub));
        let x = Signal::new_in(1_i32, Arc::clone(&hub));
        let y = Signal::new_in(100_i32, Arc::clone(&hub));
        let (f_in, x_in, y_in) = (flag.clone(), x.clone(), y.clone());
        let c = Computed::new(move || if f_in.get() { x_in.get() } else { y_in.get() });
        assert_eq!(c.get(), 1);

        assert!(flag.set(false));
        drain_n(&runtime, 1);
        assert_eq!(c.get(), 100);
        // SIN dependency_count: no hace falta para que el conjunto esté al día.

        assert!(x.set(50));
        drain_n(&runtime, 1);
        assert_eq!(
            c.get(),
            100,
            "reevaluó por la vieja dep x, pero el compute lee flag=false → y=100 → skip"
        );
    }

    /// 7. `Effect` corre UNA vez al crearse y, aunque la fuente cambie 10 veces
    ///    antes del drenaje, re-corre EXACTAMENTE una vez con el último valor
    ///    (la cola deduplica por señal: regla de `Signal` + regla 5).
    #[test]
    fn effect_runs_once_per_drain() {
        let (hub, runtime) = isolated();
        let n = Signal::new_in(0_i32, Arc::clone(&hub));
        let log: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
        let (n_in, log_in) = (n.clone(), Arc::clone(&log));
        // El binding vive hasta el final del test: sus dependencias quedan
        // activas durante los sets y el drain de abajo.
        let _effect = Effect::new(move || {
            log_in.lock().unwrap().push(n_in.get());
        });

        assert_eq!(
            *log.lock().unwrap(),
            vec![0],
            "corre UNA vez al crearse (eager)"
        );

        for i in 1..=10 {
            assert!(n.set(i));
        }
        drain_n(&runtime, 1);
        assert_eq!(
            *log.lock().unwrap(),
            vec![0, 10],
            "10 sets → UNA sola re-ejecución con el último valor"
        );
    }

    /// 8. Un `Computed<()>` —exactamente la mecánica interna de `Effect`—
    ///    jamás notifica hacia abajo: `() == ()` siempre, así que el skip por
    ///    igualdad suprime toda propagación por más drains que se hagan.
    #[test]
    fn effect_never_notifies_downstream() {
        let (hub, runtime) = isolated();
        let n = Signal::new_in(0_i32, Arc::clone(&hub));
        let n_in = n.clone();
        let unit = Computed::new(move || {
            let _ = n_in.get();
        });

        let count = Arc::new(AtomicUsize::new(0));
        let count_in = Arc::clone(&count);
        let _keep = unit.subscribe(move |_: &()| {
            count_in.fetch_add(1, Ordering::SeqCst);
        });

        for i in 1..=5 {
            let _ = n.set(i);
        }
        drain_n(&runtime, 2);
        assert_eq!(
            count.load(Ordering::SeqCst),
            0,
            "() siempre es igual a (): skip permanente (así es opaco un Effect)"
        );
    }

    /// 9. `dispose` vuelve desechable al efecto: tras cancelar, los cambios de
    ///    sus fuentes no lo re-ejecutan (el contador no se mueve).
    #[test]
    fn dispose_stops_effect() {
        let (hub, runtime) = isolated();
        let n = Signal::new_in(0_i32, Arc::clone(&hub));
        let runs = Arc::new(AtomicUsize::new(0));
        let (n_in, runs_in) = (n.clone(), Arc::clone(&runs));
        let effect = Effect::new(move || {
            let _ = n_in.get();
            runs_in.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(runs.load(Ordering::SeqCst), 1, "corre al crearse");

        effect.dispose();
        assert!(n.set(1));
        drain_n(&runtime, 2);
        assert_eq!(
            runs.load(Ordering::SeqCst),
            1,
            "tras dispose NO vuelve a correr"
        );
    }

    /// 10. Anti-deadlock al cambiar de dependencias dentro del drenaje: el flujo
    ///     completo del test 5 sin consultar nada (solo drains y UN get final).
    ///     La reevaluación corre DENTRO del callback de `flag`, y ahí mismo se da
    ///     de alta y; el test COMPLETA sin colgarse.
    #[test]
    fn retire_no_deadlock_on_dynamic_change_inside_drain() {
        let (hub, runtime) = isolated();
        let flag = Signal::new_in(true, Arc::clone(&hub));
        let x = Signal::new_in(1_i32, Arc::clone(&hub));
        let y = Signal::new_in(100_i32, Arc::clone(&hub));
        let (f_in, x_in, y_in) = (flag.clone(), x.clone(), y.clone());
        let c = Computed::new(move || if f_in.get() { x_in.get() } else { y_in.get() });
        assert_eq!(c.get(), 1);

        assert!(flag.set(false));
        drain_n(&runtime, 1);
        assert!(x.set(999));
        drain_n(&runtime, 1); // x ya no es dependencia: nadie se entera
        assert!(y.set(200));
        drain_n(&runtime, 1); // y sí lo es

        assert_eq!(
            c.get(),
            200,
            "el test completa sin colgar: retiro diferido OK"
        );
    }

    /// 11. Ciclos: un computed que se refresca a sí mismo dentro del compute
    ///     encuentra el turno tomado → el refresh reentrante es
    ///     NO-OP: el test termina (no cuelga), el valor queda estable y el
    ///     compute bloqueado no suma llamada.
    #[test]
    fn cycle_guard_is_noop() {
        let (hub, runtime) = isolated();
        let base = Signal::new_in(7_i32, Arc::clone(&hub));
        let cell: Arc<OnceLock<Computed<i32>>> = Arc::new(OnceLock::new());
        let calls = Arc::new(AtomicUsize::new(0));

        let (base_in, cell_in, calls_in) = (base.clone(), Arc::clone(&cell), Arc::clone(&calls));
        // El compute captura `cell` ANTES de crear `c`; el OnceLock se llena
        // justo después (el handle se guarda vía Clone, que comparte el Arc).
        let c = Computed::new(move || {
            calls_in.fetch_add(1, Ordering::SeqCst);
            if let Some(me) = cell_in.get() {
                // Ciclo: reevaluarse a sí mismo dentro del propio compute.
                let _ = me.refresh();
            }
            base_in.get()
        });
        assert!(
            cell.set(c.clone()).is_ok(),
            "el OnceLock guarda el computed"
        );

        assert_eq!(c.get(), 7);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "solo la evaluación eager");

        assert!(base.set(8));
        drain_n(&runtime, 1);
        assert_eq!(
            c.get(),
            8,
            "el guard convirtió el ciclo en no-op: valor estable"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "el refresh interno fue bloqueado por el guard (no reentró ni sumó llamada)"
        );
    }

    /// 12. `Computed` es Send + Sync + Clone (comparte Arc), el Deref expone
    ///     version/subscriber_count/get de forma transparente y `signal()`
    ///     retorna la misma señal interna (misma versión).
    #[test]
    fn computed_is_send_sync_clone_and_derefs() {
        let (hub, _runtime) = isolated();
        let a = Signal::new_in(1_i32, hub);
        let c = Computed::new(move || a.get() + 1);

        assert_send_sync_clone(&c);

        let clone = c.clone();
        assert_eq!(
            clone.get(),
            2,
            "Clone comparte el Arc: mismo valor derivado"
        );

        // Deref transparente (get/version/subscriber_count sin redeclarar):
        let version_via_deref: u64 = c.version();
        let subs_via_deref: usize = c.subscriber_count();
        assert_eq!(version_via_deref, 0);
        assert_eq!(subs_via_deref, 0);
        assert_eq!(c.get(), 2);

        assert_eq!(
            c.signal().version(),
            c.version(),
            "signal() retorna la MISMA señal interna"
        );
        assert_eq!(c.signal().get(), 2);
    }

    /// 13. El conteo inicial de dependencias coincide con lo que el compute
    ///     leyó en la evaluación eager (dos señales → dos dependencias).
    #[test]
    fn dependency_count_initial_matches_reads() {
        let (hub, _runtime) = isolated();
        let a = Signal::new_in(1_i32, Arc::clone(&hub));
        let b = Signal::new_in(2_i32, hub);
        let c = Computed::new(move || a.get() + b.get());

        assert_eq!(c.dependency_count(), 2, "lee exactamente dos señales");
        assert_eq!(c.get(), 3);
    }

    /// 14. BUG 1 (regresión): la salida de `Computed::new` nace en el hub de
    ///     sus FUENTES (derivado de la primera dependencia rastreada). Fuente
    ///     en hub aislado → set → un drain reevalúa (get actualizado) y el
    ///     drain siguiente entrega al suscriptor downstream POR EL MISMO hub.
    ///     Con el bug original (output en el hub DEFAULT del proceso) la
    ///     notificación downstream jamás se drenaba: el contador quedaba en 0
    ///     y los computed encadenados, stale para siempre.
    #[test]
    fn computed_output_lives_in_the_sources_hub() {
        let (hub, runtime) = isolated();
        let n = Signal::new_in(1_i32, Arc::clone(&hub));
        let n_in = n.clone();
        let c = Computed::new(move || n_in.get() * 2);
        assert_eq!(c.get(), 2, "eager: 1×2 sin ningún drain");

        let count = Arc::new(AtomicUsize::new(0));
        let count_in = Arc::clone(&count);
        let _keep = c.subscribe(move |_: &i32| {
            count_in.fetch_add(1, Ordering::SeqCst);
        });

        assert!(n.set(2));
        drain_n(&runtime, 1);
        assert_eq!(c.get(), 4, "un drain reevalúa el computed (salto 1)");

        drain_n(&runtime, 1);
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "la salida notifica en el hub de la fuente: el MISMO drain-runtime la entrega (salto 2)"
        );
    }

    /// 15. Regla 8: `refresh()` sobre un computed desechado es NO-OP: retorna
    ///     el valor congelado y NO reevalúa el compute (contador de llamadas
    ///     inmóvil). La firma pública no cambia.
    #[test]
    fn refresh_after_dispose_is_noop() {
        let (hub, _runtime) = isolated();
        let s = Signal::new_in(1_i32, Arc::clone(&hub));
        let calls = Arc::new(AtomicUsize::new(0));
        let (s_in, calls_in) = (s.clone(), Arc::clone(&calls));
        let c = Computed::new(move || {
            calls_in.fetch_add(1, Ordering::SeqCst);
            s_in.get() * 10
        });
        assert_eq!(c.get(), 10);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        c.dispose();

        // refresh mantiene su firma pero ya no reevalúa: valor congelado.
        let value = c.refresh();
        assert_eq!(value, 10, "refresh tras dispose retorna el valor congelado");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "refresh tras dispose NO reevalúa el compute"
        );

        // Y sigue sin reevaluar aunque la fuente cambie y se drene.
        assert!(s.set(2));
        let _ = c.refresh();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// 16. Regla 8 (anti-revive): una notificación TARDÍA en vuelo que llega
    ///     después del dispose NO reevalúa el computed. Se simula la carrera
    ///     dispose/entrega con una dependencia instalada a mano y NO cancelada
    ///     por dispose (su callback sobrevive y recibe la entrega tardía): el
    ///     callback verifica `disposed` antes de recomputar y es no-op.
    #[test]
    fn late_notification_after_dispose_does_not_revive() {
        use crate::state::tracking;

        let (hub, runtime) = isolated();
        let s = Signal::new_in(1_i32, Arc::clone(&hub));
        let calls = Arc::new(AtomicUsize::new(0));
        let (s_in, calls_in) = (s.clone(), Arc::clone(&calls));
        let c = Computed::new(move || {
            calls_in.fetch_add(1, Ordering::SeqCst);
            s_in.get() * 10
        });
        assert_eq!(c.get(), 10);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Dependencia huérfana: la captura con rastreo y la instala a mano
        // SIN pasarla por dispose (queda suscrita a la señal, como podría
        // quedarla una carrera entre dispose y una entrega ya en vuelo).
        let orphan_dep = {
            let guard = tracking::TrackingGuard::open();
            let _ = s.get();
            guard
                .close()
                .pop()
                .expect("get rastreó exactamente una dependencia")
        };
        // `_orphan` vive hasta el final del test: su suscripción sigue activa
        // durante la entrega tardía de abajo.
        let _orphan = c.inner.install(&orphan_dep);

        c.dispose();

        // Notificación tardía: la señal cambia DESPUÉS del dispose y drena.
        assert!(s.set(2));
        drain_n(&runtime, 1);

        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "la notificación tardía NO reevalúa al computed desechado"
        );
        assert_eq!(
            c.get(),
            10,
            "valor congelado: la entrega tardía no lo altera"
        );
        assert_eq!(
            c.dependency_count(),
            0,
            "la entrega tardía tampoco reinstala dependencias"
        );
    }

    /// 17. Regla 8: `dependency_count()` sobre un computed desechado retorna
    ///     0 (ni activas, ni instala lo pendiente, ni revive nada), y sigue en
    ///     0 después de que sus fuentes cambien y se drenen.
    #[test]
    fn dependency_count_after_dispose_is_zero() {
        let (hub, runtime) = isolated();
        let a = Signal::new_in(1_i32, Arc::clone(&hub));
        let b = Signal::new_in(2_i32, Arc::clone(&hub));
        let (a_in, b_in) = (a.clone(), b.clone());
        let c = Computed::new(move || a_in.get() + b_in.get());
        assert_eq!(c.get(), 3);
        assert_eq!(
            c.dependency_count(),
            2,
            "antes del dispose cuenta sus activas"
        );

        c.dispose();
        assert_eq!(
            c.dependency_count(),
            0,
            "tras el dispose: cero, sin tocar generaciones"
        );

        // Ni una entrega tardía posterior lo revive.
        assert!(a.set(10));
        assert!(b.set(20));
        drain_n(&runtime, 2);
        assert_eq!(
            c.dependency_count(),
            0,
            "sigue en cero tras la entrega tardía"
        );
        assert_eq!(c.get(), 3, "el valor derivado quedó congelado");
    }

    /// 18. Anti-livelock (regla 7, ciclos INDIRECTOS): `A = semilla + B` y
    ///     `B = A + 1` se re-encolan mutuamente con valores alternantes. Cada
    ///     drain reevalúa al otro y encola el siguiente salto con hop + 1; al
    ///     superar `HOP_LIMIT` el drenador corta la cadena y el bucle de
    ///     drenajes TERMINA (antes de este fix, cada drain re-encolaría al
    ///     otro para siempre: frames infinitos al 100% CPU). Al cortarse, la
    ///     última ecuación del ciclo quedó consistente: B reevaluó último, así
    ///     que `B = A + 1`.
    #[test]
    fn indirect_computed_cycle_terminates() {
        let (hub, runtime) = isolated();
        let seed = Signal::new_in(1_i32, Arc::clone(&hub));
        let a_cell: Arc<OnceLock<Computed<i32>>> = Arc::new(OnceLock::new());
        let b_cell: Arc<OnceLock<Computed<i32>>> = Arc::new(OnceLock::new());

        // A = semilla + B (mientras B no exista aún, contribuye 0).
        let (seed_in, b_cell_in) = (seed.clone(), Arc::clone(&b_cell));
        let a = Computed::new(move || seed_in.get() + b_cell_in.get().map_or(0, |b| b.get()));
        assert!(a_cell.set(a.clone()).is_ok(), "OnceLock guarda A");

        // B = A + 1 (alternante: cada reevaluación de A produce un B nuevo).
        let a_cell_in = Arc::clone(&a_cell);
        let b = Computed::new(move || a_cell_in.get().map_or(0, |a| a.get()) + 1);
        assert!(b_cell.set(b.clone()).is_ok(), "OnceLock guarda B");

        // Semilla del ciclo: la notificación de la semilla reevalúa a A, que
        // reencola a B, que reencola a A, ... (sin límite: livelock).
        assert!(seed.set(2));

        let mut drains = 0_usize;
        for _ in 0..(HOP_LIMIT as usize + 16) {
            if !runtime.drain() {
                break;
            }
            drains += 1;
        }
        assert!(
            !runtime.has_pending(),
            "el ciclo no debe dejar trabajo pendiente tras el corte"
        );
        assert!(drains > 0, "el ciclo necesitó al menos un drain");
        assert!(
            drains <= HOP_LIMIT as usize + 4,
            "terminó en ~HOP_LIMIT drains (un salto por drain), obtuvo {drains}"
        );

        // Estados consistentes: el corte dejó el ciclo en un estado válido
        // del propio ciclo. Cuál de las dos ecuaciones vale depende de quién
        // reevaluó último (el salto que encoló se descartó, el otro computed
        // quedó congelado en su valor vigente):
        // * si A reevaluó último: A = semilla + B (con el B vigente).
        // * si B reevaluó último: B = A + 1 (con el A vigente).
        let (a_val, b_val) = (a.get(), b.get());
        assert!(
            a_val == 2 + b_val || b_val == a_val + 1,
            "estado consistente del ciclo: obtuvo A={a_val}, B={b_val} (semilla=2)"
        );
        assert!(
            a_val > 2 && b_val > 2,
            "el ciclo propagó valores alternantes antes de cortarse (A={a_val}, B={b_val})"
        );
    }

    /// 19. El límite de saltos no afecta el tráfico sano: una cadena profunda
    ///     pero lineal señal → C1 → C2 → C3 propaga completo con hops bajos
    ///     (un salto por eslabón), termina en pocos drains y los valores
    ///     finales son los esperados.
    #[test]
    fn deep_healthy_chain_still_works() {
        let (hub, runtime) = isolated();
        let a = Signal::new_in(1_i32, Arc::clone(&hub));
        let a_in = a.clone();
        let c1 = Computed::new(move || a_in.get() + 1);
        let c1_in = c1.clone();
        let c2 = Computed::new(move || c1_in.get() + 1);
        let c2_in = c2.clone();
        let c3 = Computed::new(move || c2_in.get() + 1);
        assert_eq!(c1.get(), 2);
        assert_eq!(c2.get(), 3);
        assert_eq!(c3.get(), 4);

        assert!(a.set(10));
        for _ in 0..(HOP_LIMIT as usize + 16) {
            if !runtime.drain() {
                break;
            }
        }
        assert!(
            !runtime.has_pending(),
            "una cadena sana de 3 eslabones no deja trabajo pendiente"
        );

        assert_eq!(c1.get(), 11, "salto 1 propagado");
        assert_eq!(c2.get(), 12, "salto 2 propagado");
        assert_eq!(c3.get(), 13, "salto 3 propagado: cadena sana intacta");
    }

    /// 20. Contrato M-02.7 (diamante): consistencia por-señal garantizada,
    ///     consistencia TRANSVERSAL no. Diamante base → (c1, c2) → obs, donde
    ///     c1 es un salto directo y c2 pasa por `mid` (dos saltos): la
    ///     propagación necesita UN drain POR SALTO, así que tras dos drains
    ///     `obs` reevaluó leyendo c1 FRESCO (20) con c2 TODAVÍA STALE (100) →
    ///     120, un valor que jamás existió en ningún estado consistente. El
    ///     tercer drain completa la propagación y obs = 220 (consistente).
    ///     Quien necesite consistencia multi-derived coordina su propio drain.
    #[test]
    fn diamond_may_show_stale_branch_between_drains() {
        let (hub, runtime) = isolated();
        let base = Signal::new_in(1_i32, Arc::clone(&hub));
        let b1 = base.clone();
        let c1 = Computed::new(move || b1.get() * 10);
        let b2 = base.clone();
        let mid = Computed::new(move || b2.get() * 100);
        let m = mid.clone();
        let c2 = Computed::new(move || m.get());
        let (a1, a2) = (c1.clone(), c2.clone());
        let obs = Computed::new(move || a1.get() + a2.get());
        assert_eq!(c1.get(), 10);
        assert_eq!(c2.get(), 100);
        assert_eq!(obs.get(), 110);

        assert!(base.set(2));

        // Drain 1 (un salto): c1 y mid frescos; c2 y obs siguen stale.
        drain_n(&runtime, 1);
        assert_eq!(c1.get(), 20);
        assert_eq!(mid.get(), 200);
        assert_eq!(c2.get(), 100, "c2 necesita su propio salto");
        assert_eq!(obs.get(), 110, "obs todavía stale");

        // Drain 2: obs reevaluó leyendo c1 FRESCO con c2 STALE → inconsistencia
        // transversal observable (120 no existe en ningún estado consistente).
        drain_n(&runtime, 1);
        assert_eq!(c2.get(), 200, "c2 ya propagado");
        assert_eq!(
            obs.get(),
            120,
            "inconsistencia transversal: 20 (c1 fresco) + 100 (c2 stale)"
        );

        // Drain 3: la propagación completa llega y el diamante queda consistente.
        drain_n(&runtime, 1);
        assert_eq!(obs.get(), 220, "20 + 200: consistencia restaurada");
    }
}

#[cfg(test)]
mod dinamicas;
#[cfg(test)]
mod generativas;
#[cfg(test)]
mod internas;
#[cfg(test)]
mod recursos;
