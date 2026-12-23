//! `Scope`: ownership RAII de los recursos de un componente (F-01).
//!
//! El motor NO tiene fase de ownership (contrato vigente en
//! `design/contratos-fase-b.md`, punto 9): `WidgetTree::create_widget` devuelve
//! un [`WidgetId`] y quien lo creó es responsable de
//! llamar `remove`. Este módulo aporta ESE dueño: un [`Scope`] registra
//! nodos, listeners, suscripciones, handles de persistencia y callbacks de
//! limpieza, y los libera todos —en orden fijo— con [`Scope::dismount`].
//!
//! # Orden de cleanup (CONTRACTUAL)
//!
//! `dismount` ejecuta, sobre el scope y recursivamente sobre sus subscopes:
//!
//! 1. **Marca `disposed`** — desde ese momento
//!    [`Scope::disposed`](Scope::disposed) retorna `true` y `dismount` se
//!    vuelve no-op (idempotente).
//! 2. **Marca y cancela las tareas** registradas con [`Scope::own_task`] que
//!    todavía no tienen resultado: cada
//!    [`TaskHandle`](engine::state::TaskHandle) recibe `cancel_scope_dismounted`
//!    (latch + `ScopeDismounted`) ANTES que subscopes, listeners, nodos,
//!    persistencia y cleanups, de modo que ninguna publicación posterior al
//!    latch se aplica (I-43). No espera a quien esté escribiendo el recurso.
//! 3. **Desmonta los subscopes** (recursivo): los hijos se desmontan ANTES
//!    que el propio padre (post-orden, igual que `WidgetTree::remove`).
//! 4. **Remueve los listeners propios** con `WidgetTree::remove_listener`
//!    (idempotente: `false` si el nodo ya murió, está fuera del subárbol o el
//!    id ya se había quitado). Va ANTES de remover los widgets del scope para
//!    que ningún callback propio pueda correr durante el desmonte del
//!    subárbol.
//! 5. **Remueve los widgets owned VIVOS** con guard
//!    `WidgetTree::contains`: un id ya removido manualmente se ignora en
//!    silencio (sin pánico de stale-id). OJO: `remove` destruye el SUBÁRBOL
//!    completo del nodo — los hijos *no* registrados como owned también
//!    mueren con él; el scope solo garantiza que sus propios ids reciben
//!    `remove` (con guard), no que el árbol conservará descendientes ajenos.
//! 6. **Suelta suscripciones y persistencia**: las
//!    [`Subscription`] se dropean (su RAII
//!    cancela la suscripción en la señal); los
//!    [`PersistHandle`] se desconectan de forma
//!    explícita — su contrato NO es RAII: descartar el handle NO desactiva el
//!    auto-guardado (la suscripción vive en un registro global del motor),
//!    solo desconectar la retira (y el Drop de la `Subscription` retirada la
//!    cancela). La política es la de [`PersistOnDismount`]: por defecto se
//!    CONSERVA el último estado confirmado (`detach_and_save`, que lo entrega
//!    al worker sin esperar al disco). Es idempotente, así que es seguro
//!    aunque el usuario ya hubiera desconectado. Lo que un cleanup del paso 7
//!    escriba en un Store persistido ya no se guarda.
//! 7. **Ejecuta los cleanups en LIFO** (último registrado, primero
//!    ejecutado) y los VACÍA: `dismount` dos veces no los corre dos veces.
//!
//! # Si algo entra en pánico
//!
//! Un cleanup de la app, o el destructor de lo que capturó un listener, un nodo
//! o una suscripción, puede entrar en pánico. **El desmontaje termina igual**, en
//! el mismo orden: cada tarea, listener, nodo, suscripción, persistencia y
//! cleanup es una unidad aparte, en este scope y en todos sus subscopes. Solo se
//! pierde lo que faltaba de la unidad que falló.
//!
//! Después `dismount` **propaga el primer pánico**, con su valor original. Los
//! demás ya los informó el panic hook del proceso, que no se toca. Si el hilo ya
//! estaba propagando otro pánico, se propaga aquel: lanzar un segundo terminaría
//! el proceso.
//!
//! Que el recorrido termine no repara la app: el pánico le llega a quien llamó, y
//! en Android pone la app en cuarentena. Allí, además, las persistencias que
//! quedaban por desconectar guardan lo confirmado **antes** de empezar el
//! desmontaje: lo que cambió después lo pudo dejar a medias el cleanup que falló.
//! En el resto de las plataformas guardan el último estado, como siempre.
//!
//! No se puede contener un pánico dentro de un destructor que corre mientras se
//! propaga otro, ni nada con `panic = "abort"`: terminan el proceso.
//!
//! # Drop de `Scope` sin `dismount` — solo diagnóstico en debug
//!
//! No existe `impl Drop for Scope` (el `Drop` vive en el estado interno,
//! `ScopeInner`, y corre al morir el ÚLTIMO `Rc`): soltar un handle no
//! desmonta el scope, no remueve nodos ni listeners y no ejecuta cleanups.
//! Mientras viva otro clon —o el padre, que guarda referencias fuertes a sus
//! subscopes— el estado interno y sus `Subscription` siguen intactos. Solo al
//! morir el ÚLTIMO `Rc` se libera el estado interno: entonces las
//! `Subscription` se dropean (y cancelan por RAII) y los `PersistHandle` se
//! dropean SIN desconectar (su contrato no es RAII); los nodos owned y los
//! listeners quedan vivos en el árbol (el `ListenerId` no es RAII).
//!
//! En builds de debug, si ese último `Rc` muere con el scope montado y con
//! registros, `ScopeInner::drop` emite por `stderr` UN diagnóstico con los
//! conteos (nodos, listeners, cleanups pendientes, suscripciones y
//! persistencia). Es SOLO un aviso: no remedia nada, no hace panic y calla
//! durante el unwinding. Los conteos son de recursos REGISTRADOS: sin el
//! árbol no se puede afirmar que los nodos o listeners sigan vivos. En
//! release no emite nada. El desmonte explícito es siempre `dismount`; clonar
//! un `Scope` NO duplica el estado: ambos clones comparten la misma identidad
//! (`Rc`), así que `dismount` en uno desmonta para todos.
//!
//! # `dismount` es la única operación de ciclo de vida completa
//!
//! [`Scope::dismount`] es la ÚNICA operación que libera el ciclo de vida
//! completo: subscopes, listeners, nodos, suscripciones, persistencia y
//! cleanups. [`WidgetTree::remove`](engine::tree::WidgetTree::remove) NO la
//! sustituye: borra un subárbol (y sus bindings), pero deja intactos el scope,
//! sus registros (ids ya muertos) y sus cleanups pendientes. Destruir el
//! último clon sin `dismount` descarta esos cleanups sin ejecutarlos, cancela
//! las suscripciones por RAII y, solo en debug, emite el diagnóstico de
//! abandono.
//!
//! # Jerarquía de scopes
//!
//! `child()` crea un subscope registrado en el padre: el dismount del padre
//! alcanza a todos los hijos vivos (propagación descendente: el padre guarda
//! referencias FUERTES a sus hijos y recorre esa lista al desmontar). No hay
//! enlaces hijo→padre, así que dropear al padre no bloquea la memoria de los
//! hijos (ver test `detached_scope_child_survives_parent_drop`).
//!
//! # Procedencia de árbol (2D.0 §5.2/§5.3)
//!
//! Toda la familia (un scope raíz y sus `child()`) comparte un único vínculo
//! permanente al [`TreeId`] del árbol donde se montó,
//! guardado en una celda `Rc` creada por [`Scope::new`] y clonada por
//! `child()`. [`Scope::bind`] es la ÚNICA primitiva que crea ese vínculo:
//!
//! 1. Scope desmontado → [`ScopeBindError::Disposed`], sin efectos.
//! 2. Familia sin vínculo → queda vinculada a `tree.id()` y devuelve `Ok`.
//! 3. Mismo árbol → `Ok` (idempotente).
//! 4. Otro árbol → [`ScopeBindError::TreeMismatch`], sin efectos salvo el
//!    contador diagnóstico de la familia.
//!
//! [`Scope::own_in`] y [`Scope::own_listener_in`] son `bind` + registro. Los
//! montajes internos de `ui` las usan para que todo lo registrado por la capa
//! quede vinculado. `Scope::own` y `own_listener` NO vinculan (compatibilidad).
//!
//! `dismount`/`try_dismount` **nunca** vinculan. Si la familia no tiene
//! procedencia o está vinculada a otro árbol, `dismount` es un no-op TOTAL en
//! release (no toca nodos, listeners, recursos ni subscopes) y en debug falla
//! con `debug_assert!`; `try_dismount` devuelve
//! [`ScopeTreeError::Unbound`] o [`ScopeTreeError::TreeMismatch`] sin efectos.
//! El scope ya desmontado se comprueba PRIMERO: es un no-op idempotente
//! (dismount) o `Ok` (try_dismount), sin diagnóstico ni error.
//!
//! Los rechazos por árbol se cuentan en
//! [`Scope::rejected_tree_operations`] (contador de FAMILIA, solo
//! diagnóstico). No forma parte de [`ScopeStats`] y no incrementa
//! `rejected_after_dispose`, cuya semántica de 1F no cambia.
//!
//! Nombres del contrato §5.9: el tipo separado `ScopeUnbound` corresponde a
//! [`ScopeTreeError::Unbound`], y `TreeMismatch` a la variante homónima de
//! [`ScopeBindError`] y [`ScopeTreeError`].
//!
//! El padre NO poda automáticamente a los hijos desmontados: quedan
//! registrados (inertes) hasta el `dismount` del padre o hasta una llamada
//! explícita a [`Scope::prune_disposed_children`]. `child`, `stats` y
//! `dismount` no invocan esa poda (tampoco hay `Drop` propio del handle
//! `Scope`); los
//! consumidores que
//! no quieran acumular historial de ciclos (por ejemplo `Show` al ocultar o
//! `KeyedList` al eliminar items) la piden ellos mismos.
//!
//! # Scope desmontado: limpieza inmediata (CONTRACTUAL)
//!
//! Un `Scope` desmontado es TERMINAL y además **limpia al instante** lo que se
//! le registre tarde: no hay buffering silencioso de recursos que nadie volverá
//! a liberar. Sobre un scope con `disposed == true`:
//!
//! * [`Scope::on_cleanup`] ejecuta el callback EN EL ACTO (no se retiene y un
//!   `dismount` posterior no lo repite) — mismo efecto que el paso 6.
//! * [`Scope::own_subscription`] dropea la suscripción en el acto (RAII:
//!   cancela en la señal) y [`Scope::own_persist`] desconecta en el acto,
//!   igual que el paso 5 de `dismount`.
//! * [`Scope::own`] y [`Scope::own_listener`] **rechazan** el registro: no lo
//!   retienen (el `dismount` ya no volvería a pasarlos) y devuelven el id
//!   intacto. Sin `&mut WidgetTree` NO pueden remover el nodo/listener ya
//!   creados —el nodo podría pertenecer a otro owner—, así que el llamador
//!   conserva la responsabilidad de removerlo. Cada rechazo se contabiliza en
//!   [`ScopeStats::rejected_after_dispose`]. Es exactamente lo que evitan las
//!   `mount_*` de [`crate::compose`] consultando `disposed()` ANTES de crear.
//! * [`Scope::child`] devuelve un subscope YA desmontado (no se registra en el
//!   padre): no nace un huérfano operativo.
//!
//! `dismount` sigue siendo idempotente: tras la primera llamada, cualquier
//! registro nuevo se limpia con estas reglas inmediatas, no con un desmonte
//! futuro.
//!
//! # Cancelación del interés ≠ cancelación del trabajo
//!
//! `dismount` cancela el INTERÉS en resultados asíncronos, no el trabajo en
//! sí: un hilo detached puede seguir computando y un `Signal::set` desde él
//! sigue entregando — pero si el receptor consulta
//! [`Scope::disposed`](Scope::disposed) antes de aplicar, descarta el
//! resultado. El consumidor del resultado tardío decide: consultar
//! `disposed()` antes de mutar el árbol es el patrón contractual.
//!
//! # Hilos y reentrancia
//!
//! El estado vive en `Rc<RefCell<...>>`: el scope es de hilo UI (no `Send`),
//! igual que el `WidgetTree` que muta.
//!
//! **Ningún callback externo corre con el `RefCell` prestado**: `dismount`
//! extrae los campos bajo el lock y lo suelta ANTES de desmontar subscopes,
//! quitar listeners/nodos, dropear suscripciones, desconectar persistencia y
//! ejecutar cleanups; los registros tardíos (`on_cleanup`, Drop de
//! `Subscription`, `detach`) hacen lo mismo. Por eso un cleanup puede reentrar
//! sin pánico en `on_cleanup`/`own`/`child`/`dismount` del MISMO scope ya
//! disposed (son no-op/rechazo/limpieza inmediata). Lo único que sigue siendo
//! un error es que el LLAMADOR mantenga un préstamo (mutable o no) sobre el
//! estado interno y, dentro de ese préstamo, se reentre en el scope: entonces
//! el `RefCell` paniquea como cualquier estado compartido.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::{Rc, Weak};

use engine::ListenerId;
use engine::state::{OwnedTasks, PersistHandle, Subscription, TaskHandle};
use engine::tree::{TreeId, WidgetId, WidgetTree};
use engine::unwind::FirstPanic;

use crate::identity::Identity;
use crate::restore::{RestorationRegistry, WeakRegistry};

/// Vínculo compartido por TODA la familia de scopes: árbol de procedencia y
/// contador diagnóstico de rechazos por árbol. Se crea una vez en
/// [`Scope::new`] y `child()` clona el `Rc`; vincular a cualquier miembro
/// vincula a la familia completa.
struct ScopeFamily {
    /// `None` hasta el primer `bind`; después, permanente.
    tree: Cell<Option<TreeId>>,
    /// Rechazos por árbol de la familia (solo diagnóstico; no está en
    /// [`ScopeStats`]).
    rejected: Cell<usize>,
    /// Registro de restauración de la app, si lo activó. Débil: un scope no
    /// prolonga la vida del registro ni al revés.
    restoration: OnceCell<WeakRegistry>,
    /// Listas montadas que tienen nombre, repartidas por hash. Solo se llena
    /// cuando se construyen identidades.
    lists: RefCell<HashMap<u64, Vec<Rc<Identity>>>>,
}

/// Qué hacer, al desmontar un [`Scope`], con los cambios confirmados que su
/// persistencia todavía no guardó.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PersistOnDismount {
    /// Guardar el último estado, sin bloquear el hilo UI
    /// ([`PersistHandle::detach_and_save`]).
    #[default]
    Save,
    /// Descartarlo ([`PersistHandle::detach`]); p. ej. un borrador que el
    /// usuario canceló.
    Discard,
}

impl PersistOnDismount {
    /// `after_panic`: ya falló código de la app en este desmontaje.
    fn apply(self, mut handle: PersistHandle, after_panic: bool) {
        match self {
            Self::Save if after_panic && saves_only_captured() => handle.detach_captured(),
            Self::Save => handle.detach_and_save(),
            Self::Discard => handle.detach(),
        };
    }
}

/// ¿Se guarda, después de un pánico, solo lo confirmado antes de empezar?
///
/// En Android el proceso sobrevive y el motor aplica la misma regla a los demás guardados:
/// quien falló pudo confirmar solo una parte de sus cambios. En el resto, el pánico termina
/// la app y es la última oportunidad de guardar.
fn saves_only_captured() -> bool {
    #[cfg(test)]
    if ANDROID_RULES.with(Cell::get) {
        return true;
    }
    cfg!(target_os = "android")
}

#[cfg(test)]
thread_local! {
    /// Aplica las reglas de Android en este hilo.
    static ANDROID_RULES: Cell<bool> = const { Cell::new(false) };
}

/// Error de [`Scope::bind`], [`Scope::own_in`] y
/// [`Scope::own_listener_in`].
///
/// `#[non_exhaustive]`: pueden añadirse variantes sin romper a los
/// consumidores. Implementa `Display`/`Error` para poder propagarlo.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeBindError {
    /// El scope ya está desmontado (`dismount` ya corrió): un scope muerto no
    /// adquiere procedencia.
    Disposed,
    /// La familia ya estaba vinculada a otro árbol. Sin efectos (solo
    /// incrementa [`Scope::rejected_tree_operations`]).
    TreeMismatch {
        /// Árbol al que la familia ya estaba vinculada.
        expected: TreeId,
        /// Árbol del `bind` rechazado.
        found: TreeId,
    },
}

impl fmt::Display for ScopeBindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disposed => f.write_str("el scope está desmontado"),
            Self::TreeMismatch { expected, found } => write!(
                f,
                "la familia de scopes pertenece a otro árbol ({expected:?} ≠ {found:?})"
            ),
        }
    }
}

impl std::error::Error for ScopeBindError {}

/// Error de [`Scope::try_dismount`]: desmontaje rechazado sin efectos.
///
/// `ScopeUnbound` del contrato §5.9 se representa con
/// [`ScopeTreeError::Unbound`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeTreeError {
    /// La familia nunca se vinculó a un árbol: no hay procedencia.
    Unbound,
    /// La familia está vinculada a otro árbol.
    TreeMismatch {
        /// Árbol al que la familia está vinculada.
        expected: TreeId,
        /// Árbol recibido por `try_dismount`.
        found: TreeId,
    },
}

impl fmt::Display for ScopeTreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unbound => f.write_str("scope sin procedencia: nunca se vinculó a un árbol"),
            Self::TreeMismatch { expected, found } => write!(
                f,
                "el scope pertenece a otro árbol ({expected:?} ≠ {found:?})"
            ),
        }
    }
}

impl std::error::Error for ScopeTreeError {}

/// Limpieza registrada en un scope, en orden de registro.
enum Cleanup {
    /// De la app ([`Scope::on_cleanup`]): solo corre al desmontar.
    App(Box<dyn FnOnce()>),
    /// De `ui` ([`Scope::on_release`]): retira entradas de registros globales y
    /// no llama a la app. También corre si el árbol ya no se puede usar.
    Release(Box<dyn FnOnce()>),
}

/// Estado interno compartido de un [`Scope`] (identidad vía `Rc`).
struct ScopeInner {
    /// Vínculo de árbol compartido por toda la familia (creado por el scope
    /// raíz y copiado a los hijos). Vive DENTRO del estado del heap para que
    /// `size_of::<Scope>()` siga siendo el de un único `Rc` (8 B).
    family: Rc<ScopeFamily>,
    /// `true` tras `dismount`: congela el scope (idempotencia del desmonte y
    /// bandera para resultados tardíos).
    disposed: bool,
    /// Subscopes registrados via `child()`; el dismount del padre los
    /// desmonta recursivamente.
    children: Vec<Rc<RefCell<ScopeInner>>>,
    /// Nodos cuyo `remove` es responsabilidad de este scope. Se remueven con
    /// guard `contains` (un id ya muerto se ignora, sin pánico).
    widgets: Vec<WidgetId>,
    /// Listeners registrados con [`Scope::own_listener`]. Solo se guarda el
    /// `ListenerId` (Copy): el callback vive en el árbol, así que no hay
    /// ciclos `Rc`. `dismount` los quita con `remove_listener`, incluso si su
    /// nodo está fuera del subárbol del scope o ya murió (`false` es válido).
    listeners: Vec<ListenerId>,
    /// Tareas registradas con [`Scope::own_task`] que aún no tienen resultado:
    /// las demás se retiran solas. Al desmontar se marcan y cancelan con
    /// `ScopeDismounted` ANTES del resto de recursos. `None` hasta la primera.
    tasks: Option<OwnedTasks>,
    /// Suscripciones RAII: su Drop cancela (paso 5 del dismount y liberación
    /// del último `Rc`).
    subscriptions: Vec<Subscription>,
    /// Handles de persistencia: su contrato NO es RAII; en cleanup se
    /// desconectan explícitamente, cada uno según su política.
    persist_handles: Vec<(PersistHandle, PersistOnDismount)>,
    /// Callbacks de limpieza, LIFO (se extraen con `take` al ejecutarse:
    /// idempotentes por vaciado).
    cleanups: Vec<Cleanup>,
    /// Diagnóstico: registros `own`/`own_listener` RECHAZADOS por llegar a un
    /// scope ya desmontado. Solo cuenta (no retiene ni toca el árbol).
    rejected_after_dispose: usize,
    /// Instancia a la que pertenece el scope; los hijos la heredan. Hoy solo la
    /// usa el hot reload, así que release no la paga.
    identity: Option<Rc<Identity>>,
}

impl ScopeInner {
    /// Estado interno fresco, montado (`disposed == false`), con su propia
    /// familia de vínculo (scope raíz).
    fn new() -> Self {
        Self::with_family(Rc::new(ScopeFamily {
            tree: Cell::new(None),
            rejected: Cell::new(0),
            restoration: OnceCell::new(),
            lists: RefCell::default(),
        }))
    }

    /// Estado interno fresco que COMPARTE la familia `family` (subscope).
    fn with_family(family: Rc<ScopeFamily>) -> Self {
        Self {
            family,
            disposed: false,
            children: Vec::new(),
            widgets: Vec::new(),
            listeners: Vec::new(),
            tasks: None,
            subscriptions: Vec::new(),
            persist_handles: Vec::new(),
            cleanups: Vec::new(),
            rejected_after_dispose: 0,
            identity: None,
        }
    }
}

// Contador de diagnósticos de scope abandonado emitidos en el HILO actual.
//
// Solo existe en tests: permite verificar el `Drop` de [`ScopeInner`] sin
// capturar `stderr` (y evitar carreras entre tests paralelos). Se incrementa
// junto al diagnóstico, es decir, solo en builds con `debug_assertions`; en
// release queda siempre en 0 porque el diagnóstico no se emite.
#[cfg(test)]
thread_local! {
    static ABANDONED_DIAGNOSTICS: Cell<usize> = const { Cell::new(0) };
}

/// Diagnósticos de scope abandonado emitidos en el hilo actual (tests).
#[cfg(test)]
fn abandoned_diagnostics() -> usize {
    ABANDONED_DIAGNOSTICS.with(|counter| counter.get())
}

/// Reinicia el contador de diagnósticos del hilo actual (tests).
#[cfg(test)]
fn reset_abandoned_diagnostics() {
    ABANDONED_DIAGNOSTICS.with(|counter| counter.set(0));
}

/// Diagnóstico de scope abandonado (contrato 2D §8).
///
/// Corre SOLO al destruirse el último `Rc<RefCell<ScopeInner>>`: soltar un
/// clon con otro vivo (o un subscope retenido por el padre) no lo ejecuta.
/// En debug, si el scope sigue montado y conserva registros, emite UN mensaje
/// por `stderr` con los conteos. No hace panic —un fallo de escritura se
/// ignora—, no ejecuta cleanups ni toca el árbol, y calla durante el unwinding
/// (`std::thread::panicking()`). En release el bloque completo no se compila.
impl Drop for ScopeInner {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        {
            if self.disposed || std::thread::panicking() {
                return;
            }
            let widgets = self.widgets.len();
            let listeners = self.listeners.len();
            let cleanups = self.cleanups.len();
            let subscriptions = self.subscriptions.len();
            let persist = self.persist_handles.len();
            if widgets + listeners + cleanups + subscriptions + persist == 0 {
                return;
            }
            #[cfg(test)]
            ABANDONED_DIAGNOSTICS.with(|counter| {
                counter.set(counter.get().saturating_add(1));
            });
            // `writeln!` a `stderr` IGNORA el error (a diferencia de
            // `eprintln!`, que panica si el fd 2 no tiene lector —p. ej. una
            // tubería cerrada—): el diagnóstico no debe tumbar el Drop.
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "ui::Scope destruido sin desmontar: {widgets} nodos y {listeners} listeners \
                 registrados (no se verifica si siguen en el árbol), {cleanups} cleanups no \
                 ejecutados, {subscriptions} suscripciones, {persist} persistencias"
            );
        }
        #[cfg(not(debug_assertions))]
        {
            let _ = self;
        }
    }
}

/// Instantánea de diagnóstico de los recursos registrados en un [`Scope`].
///
/// # Alcance
///
/// * Son conteos **DIRECTOS** del scope consultado: no suman los recursos de
///   sus subscopes ni de los subscopes de estos.
/// * `children` incluye los hijos directos YA desmontados que sigan
///   registrados en el padre (los retenidos hasta su propio `dismount` o
///   hasta una poda explícita con [`Scope::prune_disposed_children`]);
///   `live_children` cuenta solo los hijos directos cuyo flag `disposed` es
///   `false` en el momento del snapshot. Ni `stats` ni la liberación del
///   último `Rc` podan: `children` solo baja de tamaño con `dismount` del
///   padre o con esa poda explícita.
/// * `widgets` son ids **registrados** con [`Scope::own`]; un id que el
///   llamador removió manualmente del árbol sigue contando hasta el desmonte.
/// * `tasks` son las tareas registradas con [`Scope::own_task`] que **todavía no
///   tienen resultado**, o sea las que se cancelarían al desmontar. Una tarea
///   deja de contarse sola en cuanto termina, se cancela o vence, aunque su
///   closure siga corriendo.
/// * `subscriptions` y `persist_handles` son **handles retenidos**, no una
///   medida de suscripciones/auto-guardados activos: el scope no sondea el
///   registro global del motor.
/// * `cleanups` cuenta los callbacks pendientes (se vacían al desmontar).
/// * `rejected_after_dispose` es un acumulado de diagnóstico: registros
///   `own`/`own_listener` rechazados tras el desmonte.
///
/// Es una operación EXPLÍCITA de diagnóstico, no pensada para cada frame:
/// calcular `live_children` recorre los hijos directos y toma prestado el
/// estado interno de cada uno, O(children). Como el estado vive en
/// `Rc<RefCell<...>>`, un `borrow_mut` activo sobre el mismo scope en el
/// momento de la llamada haría entrar en pánico al `borrow` (no ocurre en los
/// métodos públicos actuales, que no retienen préstamos a través de
/// callbacks). `stats` no muta el scope ni ejecuta cleanups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScopeStats {
    /// `true` si este scope ya fue desmontado.
    pub disposed: bool,
    /// Subscopes directos retenidos (incluye los ya desmontados que sigan
    /// registrados: `stats` no los poda).
    pub children: usize,
    /// Subscopes directos NO desmontados en el snapshot.
    pub live_children: usize,
    /// Widgets registrados como owned (ids, sin comprobar liveness en el árbol).
    pub widgets: usize,
    /// Tareas registradas con [`Scope::own_task`] que no tienen resultado.
    pub tasks: usize,
    /// Handles de suscripción retenidos (no necesariamente activos).
    pub subscriptions: usize,
    /// Handles de persistencia retenidos (no necesariamente activos).
    pub persist_handles: usize,
    /// Callbacks de limpieza pendientes.
    pub cleanups: usize,
    /// Registros `own`/`own_listener` RECHAZADOS por llegar a un scope ya
    /// desmontado (no se retuvieron ni se tocó el árbol). Diagnóstico
    /// acumulativo: no baja con `dismount` ni con la poda.
    pub rejected_after_dispose: usize,
}

/// Owner RAII de los recursos de un componente: nodos, listeners,
/// suscripciones, persistencia y cleanups (ver la doc del módulo para el
/// contrato completo).
///
/// Clonable barato: clonar comparte identidad (mismo `Rc` interno). La vía
/// normal de vida es `Scope::new` → registrar recursos → `dismount`, la única
/// operación de ciclo de vida completa (`WidgetTree::remove` no la sustituye).
/// No hay `impl Drop` sobre `Scope`: dropear handles sin `dismount` no remueve nodos,
/// listeners ni ejecuta cleanups; solo al morir el último `Rc` se libera el
/// estado interno (con la cancelación RAII de sus suscripciones).
///
/// # Diagnóstico de abandono
///
/// El `Drop` del estado interno, en builds de debug, avisa por `stderr` si el
/// último `Rc` muere con el scope montado y con registros: UN mensaje con los
/// conteos de nodos y listeners **registrados**, cleanups no ejecutados,
/// suscripciones y persistencias. No hace panic, calla durante el unwinding y
/// no emite nada en release. Es un aviso, no una garantía: el `Drop` no recibe
/// el árbol, así que **no verifica si esos nodos o listeners siguen en él**
/// (un id removido a mano sigue contado hasta el `dismount`).
#[derive(Clone)]
pub struct Scope {
    /// Identidad compartida del scope (incluye la familia de vínculo).
    inner: Rc<RefCell<ScopeInner>>,
}

/// Referencia que no mantiene vivo el scope.
#[derive(Clone)]
pub(crate) struct WeakScope(Weak<RefCell<ScopeInner>>);

impl WeakScope {
    /// ¿Sigue existiendo y montado? Es falso desde que empieza el desmontaje.
    pub(crate) fn is_mounted(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|inner| !inner.borrow().disposed)
    }

    /// Filas con identidad bajo este scope, sin entrar en filas ni en páginas:
    /// la identidad de cada una y su primer nodo (propio o de un scope hijo,
    /// como el de un componente). Solo lee; `visit` no debe tocar scopes.
    pub(crate) fn visit_rows(&self, visit: &mut dyn FnMut(&Rc<Identity>, Option<WidgetId>)) {
        fn walk(
            inner: &RefCell<ScopeInner>,
            visit: &mut dyn FnMut(&Rc<Identity>, Option<WidgetId>),
        ) {
            let inner = inner.borrow();
            for child in &inner.children {
                let scope = child.borrow();
                if scope.disposed {
                    continue;
                }
                match &scope.identity {
                    Some(identity) if identity.is_row() => {
                        // El nodo de la fila puede ser de un scope hijo (un
                        // componente): el primero con nodos.
                        let first = scope.widgets.first().copied();
                        let identity = Rc::clone(identity);
                        drop(scope);
                        visit(&identity, first.or_else(|| first_widget(child)));
                    }
                    Some(identity) if identity.is_page() => {}
                    _ => {
                        drop(scope);
                        walk(child, visit);
                    }
                }
            }
        }
        fn first_widget(inner: &RefCell<ScopeInner>) -> Option<WidgetId> {
            let inner = inner.borrow();
            (inner.children.iter())
                .filter(|child| !child.borrow().disposed)
                .find_map(|child| {
                    child
                        .borrow()
                        .widgets
                        .first()
                        .copied()
                        .or_else(|| first_widget(child))
                })
        }
        if let Some(inner) = self.0.upgrade() {
            walk(&inner, visit);
        }
    }
}

/// Desmonte recursivo (pasos 1–7 del contrato, ver la doc del módulo).
///
/// Libre función sobre `&Rc<...>` para poder recorrer los hijos sin pelearse
/// con el borrow de `self`; el guard del `RefCell` se suelta ANTES de
/// recurrir y de correr cleanups (evita reentrar con lock tomado).
///
/// Todo lo que puede ejecutar código de la app corre como unidad aparte de
/// `panics`: si una falla, siguen las demás. Lo que comparten —el árbol y el
/// registro de persistencias— termina cada operación aunque ese código falle.
fn dismount_inner(inner: &Rc<RefCell<ScopeInner>>, tree: &mut WidgetTree, panics: &mut FirstPanic) {
    // (1) Marca disposed + extrae TODO el contenido en una sola sección
    // con lock: después del bloque nadie vuelve a pedir el borrow para el
    // resto del desmonte.
    let (tasks, children, widgets, listeners, subscriptions, persist_handles, cleanups) = {
        let mut this = inner.borrow_mut();
        if this.disposed {
            // Idempotente: segunda llamada = no-op.
            return;
        }
        this.disposed = true;
        (
            this.tasks.take(),
            std::mem::take(&mut this.children),
            std::mem::take(&mut this.widgets),
            std::mem::take(&mut this.listeners),
            std::mem::take(&mut this.subscriptions),
            std::mem::take(&mut this.persist_handles),
            std::mem::take(&mut this.cleanups),
        )
    };

    // (2) Tareas: se decide su cancelación con `ScopeDismounted`. Va ANTES de
    // subscopes, listeners, nodos, persistencia y cleanups: ninguna publicación
    // posterior se aplica (I-43). `cancel_scope_dismounted` es idempotente.
    cancel_tasks(tasks, panics);

    // (3) Subscopes primero (post-orden: hijos antes que el propio padre).
    for child in children {
        dismount_inner(&child, tree, panics);
    }

    // (4) Listeners propios ANTES de tocar los widgets: `remove_listener` es
    // tolerante a ids muertos, ajenos al subárbol o ya quitados (`false` sin
    // pánico), así que ningún nodo del subárbol dispara un callback propio
    // durante el desmonte.
    for listener in listeners {
        panics.run(|| {
            let _ = tree.remove_listener(listener);
        });
    }

    // (5) Nodos owned vivos; ids ya muertos se ignoran en silencio (guard
    // `contains` contra el pánico de stale-id del contrato del árbol).
    for id in widgets {
        panics.run(|| {
            if tree.contains(id) {
                tree.remove(id);
            }
        });
    }

    // (6) Suscripciones: el Drop de cada `Subscription` cancela. Persist:
    // desconexión explícita — el contrato del handle NO desmonta por Drop (la
    // suscripción vive en el registro global del motor). Ninguna política
    // espera al disco.
    for subscription in subscriptions {
        panics.run(|| drop(subscription));
    }
    for (handle, policy) in persist_handles {
        let after_panic = panics.happened();
        panics.run(|| policy.apply(handle, after_panic));
    }

    // (7) Cleanups LIFO (la lista ya se vació con `take`: no re-corren).
    for cleanup in cleanups.into_iter().rev() {
        match cleanup {
            Cleanup::App(cleanup) | Cleanup::Release(cleanup) => panics.run(cleanup),
        }
    }
}

fn cancel_tasks(tasks: Option<OwnedTasks>, panics: &mut FirstPanic) {
    for task in tasks.iter().flat_map(OwnedTasks::take) {
        panics.run(|| {
            let _ = task.cancel_scope_dismounted();
        });
    }
}

/// Desmonta y, cuando no queda nada por liberar, propaga el primer pánico.
fn dismount_and_resume(inner: &Rc<RefCell<ScopeInner>>, tree: &mut WidgetTree) {
    let mut panics = FirstPanic::new();
    if saves_only_captured() {
        capture_persisted(inner, &mut panics);
    }
    dismount_inner(inner, tree, &mut panics);
    panics.resume();
}

/// Entrega al worker lo confirmado en todo el subárbol, antes de ejecutar código de la app.
fn capture_persisted(inner: &Rc<RefCell<ScopeInner>>, panics: &mut FirstPanic) {
    // Fuera del scope mientras tanto: capturar puede destruir un estado anterior, que es
    // código de la app.
    let (mut handles, children) = {
        let mut this = inner.borrow_mut();
        if this.disposed {
            return;
        }
        (
            std::mem::take(&mut this.persist_handles),
            this.children.clone(),
        )
    };
    for (handle, policy) in &handles {
        if *policy == PersistOnDismount::Save {
            panics.run(|| handle.capture());
        }
    }
    {
        let mut this = inner.borrow_mut();
        handles.append(&mut this.persist_handles);
        this.persist_handles = handles;
    }
    for child in &children {
        capture_persisted(child, panics);
    }
}

/// Suelta el scope y sus hijos sin tocar el árbol ni llamar a la app.
///
/// Para una app dañada por un panic contenido: sin esto, los registros globales
/// (persistencias y flujos de `view!`) la retendrían en la generación siguiente.
/// Las limpiezas de la app se descartan. El motor ya renunció a lo que esas
/// persistencias no habían capturado, así que no se guarda estado a medias.
///
/// Soltar una captura también ejecuta su destructor: si falla, lo demás se suelta igual.
fn abandon_inner(inner: &Rc<RefCell<ScopeInner>>, panics: &mut FirstPanic) {
    let (tasks, children, subscriptions, persist_handles, cleanups) = {
        let mut this = inner.borrow_mut();
        if this.disposed {
            return;
        }
        this.disposed = true;
        this.widgets.clear();
        this.listeners.clear();
        (
            this.tasks.take(),
            std::mem::take(&mut this.children),
            std::mem::take(&mut this.subscriptions),
            std::mem::take(&mut this.persist_handles),
            std::mem::take(&mut this.cleanups),
        )
    };
    cancel_tasks(tasks, panics);
    for child in children {
        abandon_inner(&child, panics);
    }
    for subscription in subscriptions {
        panics.run(|| drop(subscription));
    }
    for (handle, policy) in persist_handles {
        panics.run(|| policy.apply(handle, false));
    }
    for cleanup in cleanups.into_iter().rev() {
        match cleanup {
            Cleanup::Release(release) => panics.run(release),
            Cleanup::App(discarded) => panics.run(|| drop(discarded)),
        }
    }
}

impl Scope {
    /// Scope raíz (sin padre, montado, sin recursos registrados y SIN
    /// procedencia de árbol hasta el primer [`Scope::bind`]).
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(ScopeInner::new())),
        }
    }

    /// Subscope registrado en `self`: desmontar al padre desmonta a los
    /// hijos (post-orden, hijos antes que el propio padre). El enlace es
    /// fuerte solo padre→hijo: el hijo no referencia al padre, sin ciclos.
    ///
    /// El hijo HEREDA la celda de vínculo de árbol de la familia: vincular a
    /// cualquier miembro (padre o hijo) vincula a todos.
    ///
    /// Si el padre ya está `disposed`, el subscope devuelto nace YA desmontado
    /// y NO se registra en el padre (limpieza inmediata, ver la doc del
    /// módulo): no se crea un huérfano operativo que nadie alcanzaría.
    #[must_use]
    pub fn child(&self) -> Scope {
        let family = Rc::clone(&self.inner.borrow().family);
        let child = Rc::new(RefCell::new(ScopeInner::with_family(family)));
        child.borrow_mut().identity = self.inner.borrow().identity.clone();
        {
            let mut this = self.inner.borrow_mut();
            if this.disposed {
                drop(this);
                child.borrow_mut().disposed = true;
                return Scope { inner: child };
            }
            this.children.push(Rc::clone(&child));
        }
        Scope { inner: child }
    }

    /// [`Scope::child`] para una instancia de componente con `key` declarada en
    /// `view!`. En release equivale a `child`.
    #[doc(hidden)]
    #[must_use]
    pub fn child_component(&self, key: &str) -> Scope {
        let child = self.child();
        if self.tracks_identity() {
            child.set_identity(Identity::component(self.identity().as_ref(), key));
        }
        child
    }

    /// [`Scope::child`] para la clave que escribe la app con
    /// [`UiContext::with_key`](crate::UiContext::with_key).
    pub(crate) fn child_explicit(&self, key: &str) -> Scope {
        let child = self.child();
        if self.tracks_identity() {
            child.set_identity(Identity::explicit(self.identity().as_ref(), key));
        }
        child
    }

    /// [`Scope::child`] para una lista. `name` identifica al `for` de `view!`
    /// dentro de su vista; una `KeyedList` a mano no lo tiene.
    pub(crate) fn child_list(&self, name: Option<&str>) -> Scope {
        let child = self.child();
        if self.tracks_identity() {
            let identity = Identity::list(self.identity().as_ref(), name);
            child.set_identity(Rc::clone(&identity));
            if identity.is_named() && !child.disposed() {
                child.claim_list(identity);
            }
        }
        child
    }

    /// Cuenta esta lista entre las montadas. Dos a la vez con la misma
    /// identidad son indistinguibles, aunque una esté vacía, y ninguna puede
    /// guardar ni recibir estado.
    fn claim_list(&self, identity: Rc<Identity>) {
        let path = identity.restorable_path();
        // En release las filas no tienen hash propio: reparte el texto.
        let hash = match &path {
            Some(path) => {
                let mut hasher = DefaultHasher::new();
                path.hash(&mut hasher);
                hasher.finish()
            }
            None if cfg!(debug_assertions) => crate::identity::hash(Some(&identity)),
            None => return,
        };
        let family = Rc::clone(&self.inner.borrow().family);
        let mounted = {
            let mut lists = family.lists.borrow_mut();
            let same = lists.entry(hash).or_default();
            let mounted = same
                .iter()
                .find(|other| Identity::same(Some(other), Some(&identity)))
                .and_then(|other| other.mounted().cloned())
                .unwrap_or_default();
            identity.count_mounted(Rc::clone(&mounted));
            same.push(Rc::clone(&identity));
            mounted
        };
        mounted.set(mounted.get() + 1);
        if mounted.get() > 1
            && let Some(path) = path
            && let Some(registry) = self.restoration()
        {
            registry.repeated_list(path, Rc::clone(&mounted));
        }
        #[cfg(debug_assertions)]
        if let Some(path) = identity.stable_path() {
            crate::hot_state::mount_list(path);
        }
        self.on_cleanup(move || {
            mounted.set(mounted.get() - 1);
            #[cfg(debug_assertions)]
            if let Some(path) = identity.stable_path() {
                crate::hot_state::unmount_list(path);
            }
            let mut lists = family.lists.borrow_mut();
            if let Some(same) = lists.get_mut(&hash) {
                same.retain(|other| !Rc::ptr_eq(other, &identity));
                if same.is_empty() {
                    lists.remove(&hash);
                }
            }
        });
    }

    /// [`Scope::child`] para una fila de lista con clave; `hashed` es cualquier
    /// valor derivado de ella que reparta las filas.
    pub(crate) fn child_row<K, H>(&self, key: &K, hashed: impl FnOnce() -> H) -> Scope
    where
        K: Eq + Clone + 'static,
        H: std::hash::Hash,
    {
        let child = self.child();
        if self.tracks_identity() {
            let parent = self.identity();
            // El hash solo acelera las búsquedas del hot reload; calcularlo
            // puede costar un `Debug` de la clave.
            #[cfg(debug_assertions)]
            child.set_identity(Identity::row(parent.as_ref(), key, hashed()));
            #[cfg(not(debug_assertions))]
            {
                let _ = hashed;
                child.set_identity(Identity::row(parent.as_ref(), key, ()));
            }
        }
        child
    }

    /// [`Scope::child`] para una instancia de página del `Navigator`.
    pub(crate) fn child_page(&self, instance: u64) -> Scope {
        let child = self.child();
        if self.tracks_identity() {
            child.set_identity(Identity::page(self.identity().as_ref(), instance));
        }
        child
    }

    fn set_identity(&self, identity: Rc<Identity>) {
        self.inner.borrow_mut().identity = Some(identity);
    }

    /// ¿Hace falta construir identidades? En debug siempre, por el hot reload;
    /// en release solo si la app activó la restauración.
    fn tracks_identity(&self) -> bool {
        cfg!(debug_assertions) || self.inner.borrow().family.restoration.get().is_some()
    }

    /// Asocia el registro a toda la familia. Solo vale el primero.
    pub(crate) fn attach_restoration(&self, registry: WeakRegistry) {
        let _ = self.inner.borrow().family.restoration.set(registry);
    }

    pub(crate) fn restoration(&self) -> Option<RestorationRegistry> {
        self.inner.borrow().family.restoration.get()?.upgrade()
    }

    pub(crate) fn downgrade(&self) -> WeakScope {
        WeakScope(Rc::downgrade(&self.inner))
    }

    /// Ruta de identidad de la instancia; `None` fuera de toda frontera.
    pub(crate) fn identity(&self) -> Option<Rc<Identity>> {
        self.inner.borrow().identity.clone()
    }

    /// Vincula esta familia de scopes al árbol `tree` (única primitiva de
    /// asociación, contrato 2D.0 §5.2).
    ///
    /// Orden contractual:
    /// 1. Scope desmontado → [`ScopeBindError::Disposed`], sin efectos.
    /// 2. Familia sin vínculo → queda vinculada a `tree.id()`; `Ok`.
    /// 3. Mismo árbol → `Ok` (idempotente).
    /// 4. Otro árbol → [`ScopeBindError::TreeMismatch`], sin efectos (solo
    ///    incrementa [`Scope::rejected_tree_operations`]).
    ///
    /// El vínculo es permanente. Vincular a un hijo vincula a toda la
    /// familia.
    pub fn bind(&self, tree: &WidgetTree) -> Result<(), ScopeBindError> {
        let family = Rc::clone(&self.inner.borrow().family);
        if self.inner.borrow().disposed {
            return Err(ScopeBindError::Disposed);
        }
        let found = tree.id();
        match family.tree.get() {
            None => {
                family.tree.set(Some(found));
                Ok(())
            }
            Some(expected) if expected == found => Ok(()),
            Some(expected) => {
                family.rejected.set(family.rejected.get().saturating_add(1));
                Err(ScopeBindError::TreeMismatch { expected, found })
            }
        }
    }

    /// `bind(tree)` y, solo si el vínculo es válido, registra ownership del
    /// nodo (equivale a [`Scope::own`]).
    ///
    /// Si `bind` falla (`Disposed` o `TreeMismatch`) NO registra nada y
    /// devuelve el error. Un scope desmontado conserva además su
    /// comportamiento de rechazo diagnóstico de 1F al llamar a `own`, pero
    /// `own_in` retorna antes y no incrementa `rejected_after_dispose`.
    pub fn own_in(&self, tree: &WidgetTree, widget: WidgetId) -> Result<WidgetId, ScopeBindError> {
        self.bind(tree)?;
        Ok(self.register_owned(widget))
    }

    /// `bind(tree)` y, solo si el vínculo es válido, registra ownership del
    /// listener (equivale a [`Scope::own_listener`]).
    ///
    /// Si `bind` falla NO registra nada y devuelve el error.
    pub fn own_listener_in(
        &self,
        tree: &WidgetTree,
        listener: ListenerId,
    ) -> Result<ListenerId, ScopeBindError> {
        self.bind(tree)?;
        Ok(self.own_listener(listener))
    }

    /// Árbol de procedencia de la familia, o `None` si nunca se vinculó.
    #[must_use]
    pub fn tree(&self) -> Option<TreeId> {
        self.inner.borrow().family.tree.get()
    }

    /// Rechazos por árbol de la FAMILIA acumulados hasta ahora (solo
    /// diagnóstico). Fuera de [`ScopeStats`]; no se resetea con `dismount`.
    #[must_use]
    pub fn rejected_tree_operations(&self) -> usize {
        self.inner.borrow().family.rejected.get()
    }

    /// Registra ownership del nodo `widget`: `dismount` lo removerá del
    /// árbol (con guard `contains`, en silencio si ya murió). OJO: el
    /// `remove` del motor destruye el SUBÁRBOL completo del nodo — los
    /// descendientes no registrados mueren con él.
    ///
    /// El registro es **idempotente por id** (registrar dos veces el mismo
    /// `WidgetId` no duplica la entrada).
    ///
    /// # Rechazo tras el desmonte
    ///
    /// Si el scope ya está `disposed`, el registro se RECHAZA: no se retiene
    /// nada, NO se destruye el nodo (puede pertenecer a otro owner) y se
    /// devuelve el mismo `widget`. **El llamador conserva la responsabilidad
    /// de remover el nodo** (con `WidgetTree::remove`). El rechazo se cuenta
    /// en [`ScopeStats::rejected_after_dispose`].
    #[deprecated(note = "2D.0: usá Scope::own_in(&tree, id); own no puede validar el árbol")]
    #[must_use]
    pub fn own(&self, widget: WidgetId) -> WidgetId {
        self.register_owned(widget)
    }

    /// Implementación compartida de [`Scope::own`] y [`Scope::own_in`] (sin
    /// pasar por la API deprecada).
    fn register_owned(&self, widget: WidgetId) -> WidgetId {
        let mut this = self.inner.borrow_mut();
        if this.disposed {
            this.rejected_after_dispose += 1;
            return widget;
        }
        if !this.widgets.contains(&widget) {
            this.widgets.push(widget);
        }
        widget
    }

    /// Registra ownership de un listener: `dismount` lo quitará del árbol con
    /// `WidgetTree::remove_listener`, **aunque su nodo esté fuera del
    /// subárbol** de este scope o ya haya muerto (en ese caso `false` es
    /// válido y no hay pánico). Solo se guarda el [`ListenerId`] (`Copy`); el
    /// callback vive en el árbol, sin ciclos `Rc`.
    ///
    /// El registro es idempotente por `ListenerId`.
    ///
    /// # Rechazo tras el desmonte
    ///
    /// Si el scope ya está `disposed`, el registro se RECHAZA: no se retiene
    /// (el `dismount` ya no volvería a pasarlo) y se devuelve el mismo id. Sin
    /// `&mut WidgetTree` este método NO puede remover el listener ya creado:
    /// **el llamador conserva la responsabilidad** de quitarlo con
    /// `tree.remove_listener`. El rechazo se cuenta en
    /// [`ScopeStats::rejected_after_dispose`].
    ///
    /// # Ejemplo
    ///
    /// ```no_run
    /// use engine::taffy::Style;
    /// use engine::tree::{Paint, WidgetTree};
    /// use ui::scope::Scope;
    ///
    /// let mut tree = WidgetTree::new();
    /// // Nodo EXTERNO al scope: no se registra con `own`.
    /// let external = tree.create_widget(None, Style::default(), Paint::None);
    /// let scope = <Scope>::new();
    /// let listener = scope.own_listener(
    ///     tree.add_click_listener(external, Box::new(|_tree, _id| {})),
    /// );
    ///
    /// let mut scope = scope;
    /// scope.dismount(&mut tree);
    /// assert!(!tree.has_listener(listener), "el listener se liberó");
    /// assert!(tree.contains(external), "el nodo externo sigue vivo");
    /// ```
    #[must_use]
    pub fn own_listener(&self, id: ListenerId) -> ListenerId {
        let mut this = self.inner.borrow_mut();
        if this.disposed {
            this.rejected_after_dispose += 1;
            return id;
        }
        if !this.listeners.contains(&id) {
            this.listeners.push(id);
        }
        id
    }

    /// Guarda una [`Subscription`]: su Drop
    /// (en `dismount`, o al liberarse el estado interno cuando muere el último
    /// `Rc`) cancela la suscripción.
    ///
    /// Si el scope ya está `disposed`, la suscripción se dropea EN EL ACTO
    /// (su RAII la cancela en la señal): limpieza inmediata, no retención.
    pub fn own_subscription(&self, subscription: Subscription) {
        // El préstamo se suelta ANTES de dropear (el Drop de la suscripción
        // cancela en la señal y es código externo: nunca bajo el RefCell).
        let disposed = { self.inner.borrow().disposed };
        if disposed {
            drop(subscription);
            return;
        }
        self.inner.borrow_mut().subscriptions.push(subscription);
    }

    /// Registra un [`TaskHandle`] de una tarea asíncrona bajo este scope: al
    /// desmontarlo, la tarea se marca con `ScopeDismounted` (su latch) y se
    /// cancela antes que el resto de recursos.
    ///
    /// Devuelve `true` si el scope sigue montado: la tarea queda a su cargo. Si
    /// ya estaba desmontado, devuelve `false` SIN retenerla: fuera del préstamo
    /// interno llama [`TaskHandle::cancel_scope_dismounted`] para marcar el latch
    /// y cancelar en el acto. Así una tarea no escapa ni por registrarse tarde
    /// ni por reentrar desde un cleanup durante el desmonte.
    ///
    /// # Cuánto se retiene
    ///
    /// El handle se conserva **hasta que la tarea tiene resultado**: terminó,
    /// falló, entró en pánico, se canceló o venció. En ese momento se suelta
    /// solo, desde el hilo que fijó el resultado; no hace falta registrar otra
    /// tarea, ni un frame, ni llamar a nada. Una pantalla que carga datos durante
    /// horas no los acumula. Una tarea que ya lo tenía al registrarla no se
    /// guarda, y registrar dos veces la misma no la duplica.
    ///
    /// Una tarea cancelada o vencida cuyo closure sigue corriendo ya no es del
    /// scope: no puede publicar, y desmontar no la interrumpe. Su worker queda
    /// ocupado hasta que retorne.
    ///
    /// # Ejemplo
    ///
    /// ```no_run
    /// use engine::state::{Admission, Resource, TaskOptions};
    /// use ui::scope::Scope;
    ///
    /// let scope = <Scope>::new();
    /// let resource = Resource::<&'static str, String>::new();
    /// let admission =
    ///     resource.load_cancellable(TaskOptions::default(), |_token| Ok("listo"));
    /// if let Admission::Accepted(handle) = admission {
    ///     assert!(scope.own_task(handle), "scope vivo: queda registrado");
    /// }
    /// ```
    pub fn own_task(&self, handle: TaskHandle) -> bool {
        {
            let mut this = self.inner.borrow_mut();
            if !this.disposed {
                this.tasks.get_or_insert_default().own(handle);
                return true;
            }
        }
        // Scope ya desmontado: el préstamo se soltó antes de tocar la tarea.
        // `cancel_scope_dismounted` no espera al `Resource` ni retiene el handle.
        let _ = handle.cancel_scope_dismounted();
        false
    }

    /// Guarda un [`PersistHandle`]. Su
    /// contrato NO es RAII: descartarlo no desconecta el auto-guardado (la
    /// suscripción vive retenida en el registro global del motor), así que
    /// el cleanup de este scope lo desconecta EXPLÍCITAMENTE (idempotente: un
    /// handle ya desconectado es no-op).
    ///
    /// Al desmontar se CONSERVA el último estado confirmado, aunque no haya
    /// vencido el debounce ni se hayan drenado las notificaciones, sin esperar
    /// al disco. Para descartarlo, usar [`Scope::own_persist_with`] o llamar
    /// antes a [`PersistHandle::detach`].
    ///
    /// Si el scope ya está `disposed`, se desconecta EN EL ACTO con la misma
    /// política (limpieza inmediata, sin retener el handle).
    pub fn own_persist(&self, handle: PersistHandle) {
        self.own_persist_with(handle, PersistOnDismount::default());
    }

    /// Como [`Scope::own_persist`], eligiendo qué hacer con lo no guardado.
    pub fn own_persist_with(&self, handle: PersistHandle, policy: PersistOnDismount) {
        // Desconectar toca el registro global del motor (código externo): se
        // ejecuta con el préstamo del scope ya liberado.
        let disposed = { self.inner.borrow().disposed };
        if disposed {
            policy.apply(handle, false);
            return;
        }
        self.inner
            .borrow_mut()
            .persist_handles
            .push((handle, policy));
    }

    /// Registra un callback de limpieza. Se ejecuta en LIFO (último
    /// registrado, primero ejecutado) DESPUÉS de desmontar subscopes y
    /// remover nodos, y SOLO una vez (la lista se vacía al ejecutarse).
    /// El callback corre con el `RefCell` interno ya liberado: puede reentrar
    /// en métodos del MISMO scope ya disposed sin pánico (ver la doc de hilos
    /// y reentrancia del módulo).
    ///
    /// Si el scope ya está `disposed`, el callback se ejecuta EN EL ACTO y no
    /// se retiene (limpieza inmediata, ver la doc del módulo).
    ///
    /// Si entra en pánico, el desmontaje termina igual y después lo propaga.
    pub fn on_cleanup(&self, cleanup: impl FnOnce() + 'static) {
        // El callback es código externo: se ejecuta con el préstamo liberado.
        let disposed = { self.inner.borrow().disposed };
        if disposed {
            cleanup();
            return;
        }
        self.push_cleanup(Cleanup::App(Box::new(cleanup)));
    }

    /// Como [`Self::on_cleanup`], para lo que `ui` guarda en registros globales.
    /// `release` no debe llamar a la app ni necesitar el árbol.
    pub(crate) fn on_release(&self, release: impl FnOnce() + 'static) {
        if self.disposed() {
            release();
            return;
        }
        self.push_cleanup(Cleanup::Release(Box::new(release)));
    }

    fn push_cleanup(&self, cleanup: Cleanup) {
        self.inner.borrow_mut().cleanups.push(cleanup);
    }

    /// Suelta todo sin árbol y sin llamar a la app ([`abandon_inner`]).
    pub(crate) fn abandon(&self) {
        let mut panics = FirstPanic::new();
        abandon_inner(&self.inner, &mut panics);
        panics.resume();
    }

    /// Desmonte completo (contrato en la doc del módulo). Es la ÚNICA
    /// operación de ciclo de vida completa; [`WidgetTree::remove`] no la
    /// sustituye:
    /// (1) marca disposed → (2) cancela las tareas sin resultado → (3) subscopes
    /// recursivo → (4) quita los listeners propios → (5) remueve los nodos owned
    /// vivos (guard `contains`) → (6) suelta suscripciones y desconecta la
    /// persistencia → (7) cleanups LIFO.
    ///
    /// # Panics
    ///
    /// Si un cleanup o un destructor de la app entra en pánico, el recorrido
    /// termina igual y **después** se propaga el primero (ver la doc del módulo).
    ///
    /// # Procedencia (2D.0 §5.3)
    ///
    /// La comprobación de desmontado va PRIMERO: un scope ya desmontado es
    /// no-op idempotente con cualquier árbol. Después, la familia debe estar
    /// vinculada a ESTE árbol:
    /// * sin vínculo → `debug_assert!` en debug; no-op TOTAL en release;
    /// * vinculada a otro árbol → `debug_assert!` en debug; no-op TOTAL en
    ///   release.
    ///
    /// «No-op total» significa no tocar nodos, listeners, cleanups,
    /// suscripciones, persistencia ni subscopes: el scope sigue montado. Solo
    /// se incrementa [`Scope::rejected_tree_operations`]. `dismount` NUNCA
    /// vincula.
    pub fn dismount(&mut self, tree: &mut WidgetTree) {
        let family = Rc::clone(&self.inner.borrow().family);
        if self.inner.borrow().disposed {
            return;
        }
        let found = tree.id();
        match family.tree.get() {
            None => {
                family.rejected.set(family.rejected.get().saturating_add(1));
                debug_assert!(
                    false,
                    "scope sin procedencia: nunca se vinculó a un árbol; \
                     llamá a Scope::bind antes de dismount"
                );
            }
            Some(expected) if expected == found => dismount_and_resume(&self.inner, tree),
            Some(expected) => {
                family.rejected.set(family.rejected.get().saturating_add(1));
                debug_assert!(
                    false,
                    "otro árbol: el scope pertenece a {expected:?} y se intentó \
                     desmontar con {found:?}"
                );
            }
        }
    }

    /// Variante con error explícito de [`Scope::dismount`] (2D.0 §5.3).
    ///
    /// Orden: ya desmontado → `Ok` (idempotente); sin vínculo →
    /// [`ScopeTreeError::Unbound`]; otro árbol → [`ScopeTreeError::TreeMismatch`];
    /// mismo árbol → desmonta y `Ok`. Nunca vincula ni dispara `debug_assert!`,
    /// y los caminos `Err` no tienen efectos. Propaga los mismos pánicos que
    /// `dismount`, también después de terminar.
    pub fn try_dismount(&mut self, tree: &mut WidgetTree) -> Result<(), ScopeTreeError> {
        let family = Rc::clone(&self.inner.borrow().family);
        if self.inner.borrow().disposed {
            return Ok(());
        }
        let found = tree.id();
        match family.tree.get() {
            None => Err(ScopeTreeError::Unbound),
            Some(expected) if expected == found => {
                dismount_and_resume(&self.inner, tree);
                Ok(())
            }
            Some(expected) => Err(ScopeTreeError::TreeMismatch { expected, found }),
        }
    }

    /// `true` mientras el scope no haya sido desmontado.
    #[must_use]
    pub fn is_mounted(&self) -> bool {
        !self.inner.borrow().disposed
    }

    /// `true` si el scope ya fue desmontado. Los resultados asíncronos
    /// tardíos lo consultan ANTES de aplicar su efecto: "cancelación del
    /// interés, no del trabajo".
    #[must_use]
    pub fn disposed(&self) -> bool {
        self.inner.borrow().disposed
    }

    /// Retira del registro del padre los subscopes DIRECTOS ya desmontados y
    /// devuelve cuántos registros se retiraron.
    ///
    /// Es una poda de REGISTROS, no un desmonte: los hijos retirados ya
    /// estaban `disposed` (su `dismount` corrió antes), así que este método no
    /// los desmonta, no ejecuta cleanups ni callbacks y no toca widgets,
    /// suscripciones, persistencia ni los recursos del propio padre. Los
    /// hijos vivos se conservan tal cual. Tampoco recurre: un nieto
    /// desmontado bajo un hijo vivo sigue registrado en ese hijo hasta que
    /// ESE hijo lo pode.
    ///
    /// Los `Rc<RefCell<ScopeInner>>` externos a un hijo retirado siguen
    /// siendo válidos: la poda solo suelta la referencia fuerte que guardaba
    /// el padre. Un clon externo conserva la identidad, `disposed()` sigue
    /// devolviendo `true` y un `dismount` posterior es no-op idempotente.
    ///
    /// # Coste, hilo y préstamos
    ///
    /// O(children): recorre una vez los hijos directos para leer el flag
    /// `disposed` de cada uno. Como el estado vive en `Rc<RefCell<...>>`, es
    /// una operación de hilo UI (el scope no es `Send`) y toma `borrow_mut`
    /// del scope más un `borrow` del estado de cada hijo. Si el llamador ya
    /// mantiene un préstamo activo (mutable o no) sobre este scope —o sobre
    /// el estado interno de un hijo— en el momento de la llamada, el
    /// `RefCell` entrará en pánico, igual que en cualquier acceso compartido.
    ///
    /// No hay poda automática: `child`, `stats`, `dismount` (ni la liberación
    /// del último `Rc`) llaman a este método; el llamador decide cuándo
    /// compactar el historial.
    pub fn prune_disposed_children(&self) -> usize {
        // Extraer los hijos retirados bajo el préstamo y DROPEARLOS después:
        // soltar el último `Rc` de un hijo puede correr el Drop de sus
        // suscripciones (código externo), que nunca debe ocurrir mientras el
        // `RefCell` del padre está prestado.
        let removed = {
            let mut this = self.inner.borrow_mut();
            let mut kept = Vec::with_capacity(this.children.len());
            let mut removed = Vec::new();
            for child in this.children.drain(..) {
                if child.borrow().disposed {
                    removed.push(child);
                } else {
                    kept.push(child);
                }
            }
            this.children = kept;
            removed
        };
        let count = removed.len();
        drop(removed);
        count
    }

    /// Instantánea de diagnóstico de los recursos DIRECTOS de este scope (ver
    /// [`ScopeStats`]).
    ///
    /// No es recursivo: no suma los recursos de los subscopes. `live_children`
    /// requiere recorrer y prestar el estado interno de cada hijo directo,
    /// así que su coste es O(children) por llamada; el resto de campos es
    /// O(1). Es una lectura: no muta el scope, no ejecuta cleanups y NO poda
    /// hijos desmontados (para eso está [`Scope::prune_disposed_children`]).
    #[must_use]
    pub fn stats(&self) -> ScopeStats {
        let this = self.inner.borrow();
        let live_children = this
            .children
            .iter()
            .filter(|child| !child.borrow().disposed)
            .count();
        ScopeStats {
            disposed: this.disposed,
            children: this.children.len(),
            live_children,
            widgets: this.widgets.len(),
            tasks: this.tasks.as_ref().map_or(0, OwnedTasks::len),
            subscriptions: this.subscriptions.len(),
            persist_handles: this.persist_handles.len(),
            cleanups: this.cleanups.len(),
            rejected_after_dispose: this.rejected_after_dispose,
        }
    }

    /// Cantidad de [`ListenerId`] registrados en este scope.
    ///
    /// Contador barato de diagnóstico (O(1)): cuenta los registros retenidos
    /// por [`Scope::own_listener`]/[`Scope::own_listener_in`], NO verifica
    /// que sus callbacks sigan vivos en el árbol. Un listener removido a mano
    /// sigue contando hasta el desmonte. Tras [`Scope::dismount`] vale `0`.
    #[must_use]
    pub fn listener_count(&self) -> usize {
        self.inner.borrow().listeners.len()
    }
}

/// Valida la procedencia de `scope` para operar con `tree` (2D.0 §5.2-5.5).
///
/// Devuelve `true` si la operación puede continuar: la familia se vincula si
/// aún no tenía procedencia. Un scope desmontado conserva su comportamiento
/// vigente cuando el árbol coincide (o cuando nunca tuvo vínculo); si tenía
/// vínculo a otro árbol, o la familia viva pertenece a otro árbol, devuelve
/// `false` sin efectos y con diagnóstico en debug.
pub(crate) fn ensure_tree(scope: &Scope, tree: &WidgetTree, operation: &str) -> bool {
    match scope.bind(tree) {
        Ok(()) => true,
        Err(ScopeBindError::Disposed) => match scope.tree() {
            Some(expected) => {
                let found = tree.id();
                debug_assert!(
                    expected == found,
                    "{operation}: otro árbol ({expected:?} ≠ {found:?})"
                );
                expected == found
            }
            None => true,
        },
        Err(ScopeBindError::TreeMismatch { expected, found }) => {
            debug_assert!(false, "{operation}: otro árbol ({expected:?} ≠ {found:?})");
            false
        }
    }
}

impl Default for Scope {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Scope {
    /// El estado interno lleva closures no imprimibles (`Box<dyn FnOnce>`)
    /// y handles opacos: se reporta solo el flag y los conteos.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let this = self.inner.borrow();
        f.debug_struct("Scope")
            .field("disposed", &this.disposed)
            .field("children", &this.children.len())
            .field("widgets", &this.widgets.len())
            .field("listeners", &this.listeners.len())
            .field("subscriptions", &this.subscriptions.len())
            .field("persist_handles", &this.persist_handles.len())
            .field("cleanups", &this.cleanups.len())
            .field("rejected_after_dispose", &this.rejected_after_dispose)
            .finish()
    }
}

#[cfg(test)]
mod teardown_tests;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use engine::state::{PersistCodec, Signal, StateRuntime, Store, persist};
    use engine::taffy::Style;
    use engine::tree::Paint;

    use super::*;

    /// Scope vinculado al árbol de prueba (la migración I3a exige procedencia
    /// antes de `dismount`).
    fn bound_scope(tree: &WidgetTree) -> Scope {
        let scope = <Scope>::new();
        scope.bind(tree).expect("bind de test");
        scope
    }

    /// Widget contenedor de prueba (Paint::None: no toca texto ni GPU).
    fn node(tree: &mut WidgetTree, parent: Option<WidgetId>) -> WidgetId {
        tree.create_widget(parent, Style::default(), Paint::None)
    }

    /// 1. Tres widgets owned → dismount → `contains == false` para todos;
    ///    `is_mounted == false`. El primero tiene un hijo NO registrado como
    ///    owned: el `remove` del motor destruye el subárbol completo, así
    ///    que también muere (comportamiento documentado del contrato).
    #[test]
    fn dismount_removes_owned_widgets() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let mut scope = bound_scope(&tree);
        let a = node(&mut tree, Some(root));
        let a = scope.own_in(&tree, a).expect("scope de test vinculado");
        let b = node(&mut tree, Some(root));
        let b = scope.own_in(&tree, b).expect("scope de test vinculado");
        let c = node(&mut tree, Some(root));
        let c = scope.own_in(&tree, c).expect("scope de test vinculado");
        // Hijo de `a` que el scope NO registra como owned.
        let child_of_a = node(&mut tree, Some(a));

        assert!(tree.contains(a) && tree.contains(b) && tree.contains(c));
        assert!(scope.is_mounted());

        scope.dismount(&mut tree);

        assert!(!tree.contains(a));
        assert!(!tree.contains(b));
        assert!(!tree.contains(c));
        assert!(
            !tree.contains(child_of_a),
            "el remove destruye el SUBÁRBOL completo: el hijo no-owned muere con su padre"
        );
        assert!(!scope.is_mounted());
    }

    /// 2. Doble `dismount` no panica y los cleanups corren UNA sola vez
    ///    (la lista se vacía al ejecutarse).
    #[test]
    fn dismount_is_idempotent() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let owned_widget = node(&mut tree, Some(root));
        let _w = scope
            .own_in(&tree, owned_widget)
            .expect("scope de test vinculado");

        let runs = Rc::new(RefCell::new(0_usize));
        let counter = Rc::clone(&runs);
        scope.on_cleanup(move || {
            *counter.borrow_mut() += 1;
        });

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        owned.dismount(&mut tree); // segunda llamada: no-op, sin pánico

        assert_eq!(*runs.borrow(), 1, "los cleanups corren UNA vez");
        assert!(scope.disposed());
    }

    /// 3. Post-orden: los cleanups del HIJO corren antes que los del PADRE,
    ///    y dentro de cada scope los cleanups salen en LIFO.
    #[test]
    fn dismount_runs_children_first_and_cleanups_lifo() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent = bound_scope(&tree);
        let child = parent.child();

        let pw = node(&mut tree, Some(root));
        let _pw = parent.own_in(&tree, pw).expect("scope de test vinculado");
        let cw = node(&mut tree, Some(root));
        let _cw = child.own_in(&tree, cw).expect("scope de test vinculado");

        let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        // Registro en orden c1, c2 (hijo) y p1, p2 (padre).
        for (scope, name) in [
            (&child, "child-1"),
            (&child, "child-2"),
            (&parent, "parent-1"),
            (&parent, "parent-2"),
        ] {
            let log = Rc::clone(&log);
            scope.on_cleanup(move || log.borrow_mut().push(name));
        }

        let mut owned = parent.clone();
        owned.dismount(&mut tree);

        assert_eq!(
            *log.borrow(),
            ["child-2", "child-1", "parent-2", "parent-1"],
            "hijo antes que padre (post-orden) y LIFO dentro de cada scope"
        );
    }

    /// 4. Un nodo owned removido MANUALMENTE antes del dismount no panica:
    ///    el guard `tree.contains` lo ignora en silencio.
    #[test]
    fn dismount_ignores_already_removed_widgets() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let doomed = node(&mut tree, Some(root));
        let doomed = scope
            .own_in(&tree, doomed)
            .expect("scope de test vinculado");
        let survivor = node(&mut tree, Some(root));
        let survivor = scope
            .own_in(&tree, survivor)
            .expect("scope de test vinculado");

        tree.remove(doomed); // remoción manual: id obsoleto para el scope

        let mut owned = scope.clone();
        owned.dismount(&mut tree); // sin pánico

        assert!(!tree.contains(doomed));
        assert!(!tree.contains(survivor), "el survivor sí se remueve");
    }

    /// 5. El dismount del PADRE desmonta a los hijos: sus widgets se remueven
    ///    y sus cleanups se ejecutan.
    #[test]
    fn parent_dismount_dismounts_children() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent = bound_scope(&tree);
        let first = parent.child();
        let second = parent.child();

        let w1 = node(&mut tree, Some(root));
        let w1 = first.own_in(&tree, w1).expect("scope de test vinculado");
        let w2 = node(&mut tree, Some(root));
        let w2 = second.own_in(&tree, w2).expect("scope de test vinculado");

        let runs = Rc::new(RefCell::new(Vec::new()));
        for (scope, name) in [(&first, "child-1"), (&second, "child-2")] {
            let runs = Rc::clone(&runs);
            scope.on_cleanup(move || runs.borrow_mut().push(name));
        }

        let mut owned = parent.clone();
        owned.dismount(&mut tree);

        assert!(
            !tree.contains(w1) && !tree.contains(w2),
            "widgets de los hijos removidos"
        );
        assert_eq!(
            *runs.borrow(),
            ["child-1", "child-2"],
            "cleanups de los hijos ejecutados"
        );
        assert!(first.disposed() && second.disposed());
        assert!(parent.disposed());
    }

    /// 6. La suscripción guardada se CANCELA en el dismount: un `set`
    ///    posterior (con drenaje) no dispara el callback. El `Subscription`
    ///    es RAII: dropearlo dentro del paso 4 cancela en la señal.
    #[test]
    fn subscription_cancelled_on_dismount() {
        // Hub por defecto compartido entre los tests del binario: este test
        // drena, así que se serializa con los demás que usan señales (de lo
        // contrario podría consumir sus notificaciones y hacerlos fallar).
        let _guard = crate::test_support::lock_hub();
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);

        let signal = Signal::new(0_i32);
        let hits = std::sync::Arc::new(std::sync::Mutex::new(0_usize));
        let counter = std::sync::Arc::clone(&hits);
        let subscription = signal.subscribe(move |_value: &i32| {
            *counter.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        });
        scope.own_subscription(subscription);
        assert_eq!(signal.subscriber_count(), 1);

        let owned_widget = node(&mut tree, Some(root));
        let _w = scope
            .own_in(&tree, owned_widget)
            .expect("scope de test vinculado");
        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert_eq!(
            signal.subscriber_count(),
            0,
            "el dismount canceló la suscripción"
        );
        // Trabajo tardío: la señal recibe un set desde "otro hilo" y el
        // runtime drena — pero el receptor ya no existe.
        signal.set(1);
        let runtime = StateRuntime::new();
        let _ = runtime.drain();
        assert_eq!(
            *hits.lock().unwrap_or_else(|e| e.into_inner()),
            0,
            "el callback cancelado no corre"
        );
    }

    /// 7. Clonar un scope comparte identidad (`Rc`): dismount en un clon
    ///    desmonta para el original (mismo flag, mismos recursos).
    #[test]
    fn scope_clone_shares_identity() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let clone = scope.clone();
        let w = node(&mut tree, Some(root));
        let w = scope.own_in(&tree, w).expect("scope de test vinculado");

        let mut dismounting = clone.clone();
        dismounting.dismount(&mut tree);

        assert!(!tree.contains(w));
        assert!(!scope.is_mounted(), "el original ve el dismount del clon");
        assert!(scope.disposed() && clone.disposed());
    }

    /// 8. El hijo SIN enlace al padre SOBREVIVE al Drop del padre
    ///    SIN dismount (no hay ciclo fuerte ni destrucción en cascada): el
    ///    hijo sigue montado y puede desmontarse solo después. El Drop del
    ///    padre —red de seguridad reactivo— cancela sus suscripciones pero
    ///    NO toca los nodos del árbol ni desmonta al hijo.
    #[test]
    fn detached_scope_child_survives_parent_drop() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        // El hijo sale del bloque retenido por un clon: sobrevive al Drop
        // del padre (nadie más sostiene fuerte al padre) y sigue montado.
        let (w, orphan) = {
            let parent = bound_scope(&tree);
            let child = parent.child();
            let w = node(&mut tree, Some(root));
            let w = child.own_in(&tree, w).expect("scope de test vinculado");
            let orphan = child.clone();
            drop(parent);
            (w, orphan)
        };

        assert!(tree.contains(w), "el Drop sin dismount NO remueve nodos");
        assert!(
            orphan.is_mounted(),
            "el hijo sobrevive al Drop del padre: sin ciclo fuerte que lo mate ni destrucción en cascada"
        );

        // El huérfano se desmonta por su cuenta, tardíamente.
        let mut orphan = orphan;
        orphan.dismount(&mut tree);
        assert!(
            !tree.contains(w),
            "el desmonte tardío del huérfano funciona"
        );
        assert!(orphan.disposed());
    }

    /// 9. `stats` cuenta SOLO los recursos directos y el desmonte los vacía:
    ///    tras `dismount` todos los conteos vuelven a cero y `disposed` pasa a
    ///    `true`.
    #[test]
    fn stats_counts_direct_resources_and_dismount_zeroes_them() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        assert_eq!(
            scope.stats(),
            ScopeStats::default(),
            "scope fresco sin recursos"
        );

        let owned_widget = node(&mut tree, Some(root));
        let _w = scope
            .own_in(&tree, owned_widget)
            .expect("scope de test vinculado");
        let child = scope.child();
        let _grandchild = child.child();
        let signal = Signal::new(0_i32);
        scope.own_subscription(signal.subscribe(|_value: &i32| {}));
        let store = Store::new(0_i32);
        let handle = persist(
            &store,
            PersistCodec {
                load: Box::new(|| None::<i32>),
                save: Box::new(|_state: &i32| {}),
            },
        );
        scope.own_persist(handle);
        scope.on_cleanup(|| {});

        let stats = scope.stats();
        assert_eq!(
            stats,
            ScopeStats {
                disposed: false,
                children: 1,
                live_children: 1,
                widgets: 1,
                tasks: 0,
                subscriptions: 1,
                persist_handles: 1,
                cleanups: 1,
                rejected_after_dispose: 0,
            },
            "solo cuenta los recursos DIRECTOS del scope"
        );

        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert_eq!(
            scope.stats(),
            ScopeStats {
                disposed: true,
                ..ScopeStats::default()
            },
            "el desmonte vacía TODOS los recursos"
        );
        assert!(child.disposed());
    }

    /// 10. El padre retiene al hijo desmontado en su lista de subscopes:
    ///     `children` sigue contándolo y `live_children` refleja el flag
    ///     `disposed` del hijo directo.
    #[test]
    fn stats_parent_keeps_disposed_child_registered() {
        let mut tree = WidgetTree::new();
        let parent = bound_scope(&tree);
        let child = parent.child();

        let before = parent.stats();
        assert_eq!((before.children, before.live_children), (1, 1));

        let mut owned = child.clone();
        owned.dismount(&mut tree);

        let after = parent.stats();
        assert_eq!(
            (after.children, after.live_children),
            (1, 0),
            "el hijo desmontado queda RETENIDO en el padre, pero ya no está vivo"
        );
        assert!(!after.disposed, "el padre sigue montado");
        assert!(child.disposed());
    }

    /// 11. Los clones comparten la identidad: `stats` ve el mismo estado desde
    ///     cualquiera de ellos y NO ejecuta cleanups (es solo lectura).
    #[test]
    fn stats_clone_shares_state_and_does_not_run_cleanups() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let clone = scope.clone();
        let runs = Rc::new(RefCell::new(0_usize));
        let counter = Rc::clone(&runs);
        scope.on_cleanup(move || *counter.borrow_mut() += 1);
        let cloned_widget = node(&mut tree, Some(root));
        let _w = clone
            .own_in(&tree, cloned_widget)
            .expect("scope de test vinculado");

        let from_original = scope.stats();
        let from_clone = clone.stats();
        assert_eq!(
            from_original, from_clone,
            "los clones comparten la misma identidad/estado"
        );
        assert_eq!((from_original.widgets, from_original.cleanups), (1, 1));
        assert_eq!(
            *runs.borrow(),
            0,
            "stats es solo lectura: no ejecuta cleanups"
        );
    }

    /// 12. `prune_disposed_children` retira SOLO los hijos directos
    ///     desmontados: conserva los vivos (y el nieto desmontado de un hijo
    ///     vivo, por no ser directo), no corre cleanups extra, no rompe los
    ///     clones externos del hijo retirado y es idempotente en el conteo
    ///     devuelto.
    #[test]
    fn prune_disposed_children_removes_only_disposed_direct_children() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent = bound_scope(&tree);
        // Recurso PROPIO del padre: la poda no debe tocar los widgets owned
        // del scope que la ejecuta.
        let parent_widget = node(&mut tree, Some(root));
        let parent_widget = parent
            .own_in(&tree, parent_widget)
            .expect("scope de test vinculado");
        let alive = parent.child();
        let disposed = parent.child();

        // Un cleanup por hijo: la poda no debe ejecutar NINGUNO.
        let disposed_runs = Rc::new(RefCell::new(0_usize));
        let alive_runs = Rc::new(RefCell::new(0_usize));
        let counter = Rc::clone(&disposed_runs);
        disposed.on_cleanup(move || *counter.borrow_mut() += 1);
        let counter = Rc::clone(&alive_runs);
        alive.on_cleanup(move || *counter.borrow_mut() += 1);

        // Nieto desmontado bajo el hijo VIVO: la poda del padre no recurre.
        let mut grandchild = alive.child();
        grandchild.dismount(&mut tree);

        // Clon externo ANTES de que el padre pode el registro.
        let external = disposed.clone();
        let mut disposed_owned = disposed.clone();
        disposed_owned.dismount(&mut tree);

        assert_eq!(*disposed_runs.borrow(), 1, "el dismount corrió su cleanup");
        assert_eq!(*alive_runs.borrow(), 0);
        assert!(external.disposed());
        assert_eq!(
            (parent.stats().children, parent.stats().live_children),
            (2, 1),
            "antes de podar: el hijo desmontado sigue registrado"
        );

        let removed = parent.prune_disposed_children();
        assert_eq!(removed, 1, "solo se retira el hijo directo desmontado");
        assert_eq!(
            (parent.stats().children, parent.stats().live_children),
            (1, 1),
            "el hijo vivo se conserva; el registro del desmontado desaparece"
        );
        assert_eq!(
            *disposed_runs.borrow(),
            1,
            "la poda no re-ejecuta cleanups de hijos ya desmontados"
        );
        assert_eq!(
            *alive_runs.borrow(),
            0,
            "la poda no ejecuta cleanups de vivos"
        );
        assert_eq!(
            parent.stats().widgets,
            1,
            "la poda no toca los widgets del padre"
        );
        assert!(
            tree.contains(parent_widget),
            "la poda no remueve nodos owned del scope que la ejecuta"
        );

        // El Rc externo sobrevive a la poda: identidad intacta e idempotencia.
        assert!(external.disposed() && !external.is_mounted());
        let mut external_owned = external;
        external_owned.dismount(&mut tree); // no-op: ya estaba desmontado
        assert_eq!(
            *disposed_runs.borrow(),
            1,
            "segundo dismount no repite cleanup"
        );

        // Sin recursión: el nieto desmontado sigue bajo el hijo vivo.
        assert_eq!(
            (alive.stats().children, alive.stats().live_children),
            (1, 0),
            "la poda es solo de hijos directos, no de nietos"
        );

        // Idempotente: otra pasada no retira nada.
        assert_eq!(
            parent.prune_disposed_children(),
            0,
            "segunda poda sin desmontados: 0 registros retirados"
        );

        // El hijo vivo conserva su cleanup pendiente hasta su desmonte.
        assert_eq!(*alive_runs.borrow(), 0);
        let mut parent_owned = parent.clone();
        parent_owned.dismount(&mut tree);
        assert_eq!(
            *alive_runs.borrow(),
            1,
            "el cleanup del vivo corre en su dismount"
        );
    }

    /// 13. Listener registrado sobre un nodo EXTERNO al subárbol del scope:
    ///     al desmontar se libera (no corre) y el nodo externo sigue vivo.
    #[test]
    fn scope_listener_external_node_released_on_dismount() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        let scope = bound_scope(&tree);

        let runs = Rc::new(RefCell::new(0_usize));
        let counter = Rc::clone(&runs);
        let listener = tree.add_click_listener(
            external,
            Box::new(move |_tree, _id| *counter.borrow_mut() += 1),
        );
        let listener = scope.own_listener(listener);
        assert!(tree.has_listener(listener));

        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert!(
            !tree.has_listener(listener),
            "el listener externo se libera al desmontar el scope"
        );
        assert!(
            tree.contains(external),
            "el scope NO es dueño del nodo externo: sigue vivo"
        );
        assert!(
            !tree.try_invoke_on_click(external),
            "sin listener ya no hay handler que invocar"
        );
        assert_eq!(*runs.borrow(), 0, "el listener liberado no corre");
    }

    /// 14. Listener sobre un nodo PROPIO: el desmonte lo libera y remueve el
    ///     nodo.
    #[test]
    fn scope_listener_own_node_released_on_dismount() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let widget = node(&mut tree, Some(root));
        let widget = scope
            .own_in(&tree, widget)
            .expect("scope de test vinculado");
        let listener =
            scope.own_listener(tree.add_click_listener(widget, Box::new(|_tree, _id| {})));

        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert!(!tree.has_listener(listener), "listener propio liberado");
        assert!(!tree.contains(widget), "widget propio removido");
    }

    /// 15. Un listener ya removido a mano antes del desmonte no panica: la
    ///     segunda remoción (la del scope) devuelve `false` en silencio.
    #[test]
    fn scope_listener_already_removed_before_dismount_no_panic() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        let scope = bound_scope(&tree);
        let listener =
            scope.own_listener(tree.add_click_listener(external, Box::new(|_tree, _id| {})));

        assert!(tree.remove_listener(listener), "remoción manual previa");

        let mut owned = scope.clone();
        owned.dismount(&mut tree); // sin pánico aunque el id ya no exista
        assert!(!tree.has_listener(listener));
        assert!(tree.contains(external));
    }

    /// 16. El desmonte del PADRE alcanza los listeners registrados por el
    ///     hijo (post-orden) sin tocar el nodo externo del hijo.
    #[test]
    fn scope_listener_child_dismount_by_parent_releases_listeners() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        let parent = bound_scope(&tree);
        let child = parent.child();
        let listener =
            child.own_listener(tree.add_click_listener(external, Box::new(|_tree, _id| {})));
        assert!(tree.has_listener(listener));

        let mut owned = parent.clone();
        owned.dismount(&mut tree);

        assert!(child.disposed());
        assert!(
            !tree.has_listener(listener),
            "el listener del hijo se libera con el desmonte del padre"
        );
        assert!(tree.contains(external), "el nodo externo sigue vivo");
    }

    /// 17. Un listener que desmonta su propio scope durante el despacho no
    ///     panica ni rompe préstamos (`RefCell`), y no vuelve a correr.
    #[test]
    fn scope_listener_dismount_during_dispatch_no_panic_or_borrow_error() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        let scope = bound_scope(&tree);
        let shared = Rc::new(RefCell::new(Some(scope.clone())));
        let runs = Rc::new(RefCell::new(0_usize));

        let scope_in_handler = Rc::clone(&shared);
        let counter = Rc::clone(&runs);
        let listener = scope.own_listener(tree.add_click_listener(
            external,
            Box::new(move |tree, _id| {
                *counter.borrow_mut() += 1;
                if let Some(mut scope) = scope_in_handler.borrow_mut().take() {
                    scope.dismount(tree);
                }
            }),
        ));

        tree.invoke_on_click(external); // desmonta el scope en pleno despacho

        assert_eq!(*runs.borrow(), 1, "corrió una sola vez");
        assert!(!tree.has_listener(listener), "el listener quedó liberado");
        assert!(scope.disposed());
        assert!(tree.contains(external), "el nodo externo no se removió");

        // Segundo click: ya no hay listener, no vuelve a correr.
        assert!(!tree.try_invoke_on_click(external));
        assert_eq!(*runs.borrow(), 1, "no vuelve a correr tras el desmonte");
    }

    /// 18. H1: `on_cleanup` sobre un scope YA desmontado corre en el acto y
    ///     no se retiene; un `dismount` posterior no lo repite.
    #[test]
    fn lifecycle_1f_on_cleanup_runs_immediately_on_disposed_scope() {
        let mut tree = WidgetTree::new();
        let mut scope = bound_scope(&tree);
        scope.dismount(&mut tree);

        let runs = Rc::new(RefCell::new(0_usize));
        let counter = Rc::clone(&runs);
        scope.on_cleanup(move || *counter.borrow_mut() += 1);

        assert_eq!(*runs.borrow(), 1, "el cleanup tardío corre al instante");
        assert_eq!(scope.stats().cleanups, 0, "no queda retenido");

        // La idempotencia del desmonte no vuelve a ejecutarlo.
        let mut again = scope.clone();
        again.dismount(&mut tree);
        assert_eq!(
            *runs.borrow(),
            1,
            "dismount repetido: sigue corriendo una vez"
        );
    }

    /// 19. H1: una `Subscription` registrada sobre un scope desmontado se
    ///     cancela al instante (Drop RAII) y no se retiene.
    #[test]
    fn lifecycle_1f_subscription_on_disposed_scope_cancelled_immediately() {
        // Hub default compartido: serializa con los tests que drenan señales.
        let _guard = crate::test_support::lock_hub();
        let mut tree = WidgetTree::new();
        let mut scope = bound_scope(&tree);
        scope.dismount(&mut tree);

        let signal = Signal::new(0_i32);
        scope.own_subscription(signal.subscribe(|_value: &i32| {}));

        assert_eq!(
            signal.subscriber_count(),
            0,
            "la suscripción tardía se canceló en el acto"
        );
        assert_eq!(scope.stats().subscriptions, 0, "no queda retenida");
    }

    /// 20. H1: un `PersistHandle` registrado sobre un scope desmontado se
    ///     `detach()`ea al instante y no se retiene.
    #[test]
    fn lifecycle_1f_persist_on_disposed_scope_detaches_immediately() {
        let mut tree = WidgetTree::new();
        let mut scope = bound_scope(&tree);
        scope.dismount(&mut tree);

        let store = Store::new(0_i32);
        let handle = persist(
            &store,
            PersistCodec {
                load: Box::new(|| None::<i32>),
                save: Box::new(|_state: &i32| {}),
            },
        );
        scope.own_persist(handle);

        assert_eq!(scope.stats().persist_handles, 0, "no queda retenido");
    }

    /// 21. H1/H5: `own` no retiene sobre un scope desmontado y es idempotente
    ///     por id sobre uno vivo (sin duplicar entradas).
    #[allow(deprecated)] // Verifica específicamente la API deprecada `own`.
    #[test]
    fn lifecycle_1f_own_disposed_does_not_retain_and_is_idempotent() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let mut disposed = bound_scope(&tree);
        disposed.dismount(&mut tree);
        let late = node(&mut tree, Some(root));

        assert_eq!(disposed.own(late), late, "devuelve el id sin retenerlo");
        assert_eq!(disposed.stats().widgets, 0, "desmontado: no registra");
        assert_eq!(
            disposed.stats().rejected_after_dispose,
            1,
            "el rechazo se contabiliza en el diagnóstico"
        );
        assert!(
            tree.contains(late),
            "own NO destruye el nodo: puede pertenecer a otro owner"
        );

        // Sobre un scope vivo, el mismo id solo cuenta una vez.
        let live = bound_scope(&tree);
        let w = node(&mut tree, Some(root));
        let _ = live.own(w);
        let _ = live.own(w);
        assert_eq!(live.stats().widgets, 1, "registro idempotente por WidgetId");
    }

    /// 22. H1: `own_listener` no retiene el id sobre un scope desmontado
    ///     (sin árbol no puede quitarlo: el llamador conserva esa remoción).
    #[test]
    fn lifecycle_1f_listener_on_disposed_scope_is_not_retained() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        let mut scope = bound_scope(&tree);
        scope.dismount(&mut tree);

        let listener = tree.add_click_listener(external, Box::new(|_tree, _id| {}));
        assert_eq!(scope.own_listener(listener), listener);
        assert!(
            format!("{scope:?}").contains("listeners: 0"),
            "el id tardío no se retiene en el scope desmontado"
        );
        assert_eq!(
            scope.stats().rejected_after_dispose,
            1,
            "el rechazo del listener se contabiliza"
        );

        // Remoción explícita del llamador: sin `&mut WidgetTree` el scope no
        // puede hacerla por sí solo.
        assert!(tree.remove_listener(listener));
    }

    /// 23. H6: `child()` de un scope desmontado devuelve un subscope YA
    ///     desmontado y no lo registra en el padre (sin huérfano operativo).
    #[test]
    fn lifecycle_1f_child_of_disposed_scope_is_disposed() {
        let mut tree = WidgetTree::new();
        let mut parent = bound_scope(&tree);
        parent.dismount(&mut tree);

        let child = parent.child();

        assert!(child.disposed(), "el hijo nace desmontado");
        assert_eq!(
            parent.stats().children,
            0,
            "no se registra un hijo en un padre muerto"
        );
        assert_eq!(
            child.stats(),
            ScopeStats {
                disposed: true,
                ..ScopeStats::default()
            },
            "sin recursos y sin hijos"
        );

        // Idempotente y sin pánico aunque se desmonte otra vez.
        let mut again = child.clone();
        again.dismount(&mut tree);
        assert!(again.disposed());
    }

    /// 24. H6 (reentrancia): un cleanup que reentra en el MISMO scope ya
    ///     desmontado (`on_cleanup`, `own`, `child`, `dismount`) no panica de
    ///     `RefCell`: el préstamo se suelta antes de ejecutar código externo.
    #[allow(deprecated)] // Verifica específicamente la reentrancia de `own`.
    #[test]
    fn lifecycle_1f_reentrant_scope_calls_from_cleanup_do_not_panic() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let widget = scope.own(node(&mut tree, Some(root)));

        // Árbol aparte para el `dismount` reentrante: al estar el scope ya
        // disposed, el árbol ni se toca (idempotencia).
        let other_tree = Rc::new(RefCell::new(WidgetTree::new()));
        let nested = Rc::new(RefCell::new(0_usize));
        let nested_counter = Rc::clone(&nested);

        let reentrant = scope.clone();
        scope.on_cleanup(move || {
            let mut same = reentrant.clone();

            // on_cleanup sobre disposed: corre al instante, sin borrow activo.
            let counter = Rc::clone(&nested_counter);
            same.on_cleanup(move || *counter.borrow_mut() += 1);

            // own sobre disposed: rechazo diagnóstico, no toca el nodo.
            assert_eq!(same.own(widget), widget);
            assert_eq!(same.stats().rejected_after_dispose, 1);

            // child sobre disposed: subscope ya desmontado.
            let child = same.child();
            assert!(child.disposed());

            // dismount sobre disposed: no-op idempotente, sin pánico.
            same.dismount(&mut other_tree.borrow_mut());
        });

        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert_eq!(*nested.borrow(), 1, "el cleanup anidado corrió una vez");
        assert!(scope.disposed());
        assert_eq!(
            scope.stats().rejected_after_dispose,
            1,
            "el own reentrante se contabilizó sin retener"
        );
    }

    /// 25. Callback tardío: una suscripción cancelada por `dismount` no corre
    ///     aunque la señal reciba un `set` posterior y el runtime drene.
    #[test]
    fn lifecycle_1f_late_subscription_after_dismount_does_not_run() {
        let _guard = crate::test_support::lock_hub();
        let mut tree = WidgetTree::new();
        let scope = bound_scope(&tree);
        let signal = Signal::new(0_i32);
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = std::sync::Arc::clone(&hits);
        scope.own_subscription(signal.subscribe(move |_value: &i32| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert_eq!(signal.subscriber_count(), 0);

        signal.set(1);
        let runtime = StateRuntime::new();
        let _ = runtime.drain();

        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "el callback tardío no escribe"
        );
        assert_eq!(signal.subscriber_count(), 0);
    }

    /// 26. `listener_count` arranca en 0 y llega a 2 tras registrar dos
    ///     listeners con `own_listener_in`.
    #[test]
    fn listener_count_starts_zero_and_counts_registered() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let a = node(&mut tree, Some(root));
        let b = node(&mut tree, Some(root));
        let scope = bound_scope(&tree);
        assert_eq!(scope.listener_count(), 0);

        let la = tree.add_click_listener(a, Box::new(|_tree, _id| {}));
        let _la = scope
            .own_listener_in(&tree, la)
            .expect("scope de test vinculado");
        let lb = tree.add_click_listener(b, Box::new(|_tree, _id| {}));
        let _lb = scope
            .own_listener_in(&tree, lb)
            .expect("scope de test vinculado");

        assert_eq!(scope.listener_count(), 2);
    }

    /// 27. `dismount` vacía el registro: `listener_count` vuelve a 0.
    #[test]
    fn listener_count_zero_after_dismount() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let la = tree.add_click_listener(root, Box::new(|_tree, _id| {}));
        let _la = scope
            .own_listener_in(&tree, la)
            .expect("scope de test vinculado");
        let lb = tree.add_click_listener(root, Box::new(|_tree, _id| {}));
        let _lb = scope
            .own_listener_in(&tree, lb)
            .expect("scope de test vinculado");
        assert_eq!(scope.listener_count(), 2);

        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert_eq!(scope.listener_count(), 0);
    }

    /// 28. Un scope desmontado que intenta registrar sigue en 0: el rechazo
    ///     de `own_listener_in` no retiene el id.
    #[test]
    fn listener_count_stays_zero_when_disposed_scope_registers() {
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert_eq!(scope.listener_count(), 0);

        let late = tree.add_click_listener(root, Box::new(|_tree, _id| {}));
        let result = scope.own_listener_in(&tree, late);

        assert_eq!(result, Err(ScopeBindError::Disposed));
        assert_eq!(scope.listener_count(), 0);
        let _ = tree.remove_listener(late);
    }

    /// 29. U5: el último `Rc` destruido SIN desmontar y CON registros emite
    ///     exactamente UN diagnóstico (en debug; en release nada).
    #[test]
    fn lifecycle_2d_drop_emits_one_diagnostic_with_registrations() {
        reset_abandoned_diagnostics();
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let external = node(&mut tree, Some(root));
        let scope = bound_scope(&tree);
        let owned = node(&mut tree, Some(root));
        let _w = scope.own_in(&tree, owned).expect("scope de test vinculado");
        let _listener =
            scope.own_listener(tree.add_click_listener(external, Box::new(|_tree, _id| {})));
        scope.on_cleanup(|| {});

        drop(scope);

        assert_eq!(
            abandoned_diagnostics(),
            cfg!(debug_assertions) as usize,
            "un diagnóstico por destrucción efectiva con registros (0 en release)"
        );
    }

    /// 30. U5: soltar un clon con otro vivo no destruye el estado: sin
    ///     diagnóstico (el último `Rc` sigue en el otro clon).
    #[test]
    fn lifecycle_2d_drop_clone_with_live_clone_emits_none() {
        reset_abandoned_diagnostics();
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let owned = node(&mut tree, Some(root));
        let _w = scope.own_in(&tree, owned).expect("scope de test vinculado");
        scope.on_cleanup(|| {});

        let clone = scope.clone();
        drop(clone);
        assert_eq!(abandoned_diagnostics(), 0, "otro clon conserva el estado");

        // Cierre limpio: el caso no deja un diagnóstico pendiente.
        let mut remaining = scope;
        remaining.dismount(&mut tree);
        drop(remaining);
        assert_eq!(abandoned_diagnostics(), 0, "desmontado: no diagnostica");
    }

    /// 31. U5: un scope desmontado y luego destruido no diagnostica.
    #[test]
    fn lifecycle_2d_drop_after_dismount_emits_none() {
        reset_abandoned_diagnostics();
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let scope = bound_scope(&tree);
        let owned = node(&mut tree, Some(root));
        let _w = scope.own_in(&tree, owned).expect("scope de test vinculado");

        let mut mounted = scope.clone();
        mounted.dismount(&mut tree);

        drop(scope);
        drop(mounted);
        assert_eq!(abandoned_diagnostics(), 0);
    }

    /// 32. U5: el padre retiene al hijo. Soltar el handle del hijo con el
    ///     padre vivo no diagnostica; al soltar el padre sin desmontar, cada
    ///     uno con registros emite su propio diagnóstico (padre + hijo).
    #[test]
    fn lifecycle_2d_drop_parent_retains_child_until_parent_drops() {
        reset_abandoned_diagnostics();
        let mut tree = WidgetTree::new();
        let root = node(&mut tree, None);
        let parent = bound_scope(&tree);
        let pw = node(&mut tree, Some(root));
        let _pw = parent.own_in(&tree, pw).expect("scope de test vinculado");
        let child = parent.child();
        let cw = node(&mut tree, Some(root));
        let _cw = child.own_in(&tree, cw).expect("scope de test vinculado");

        drop(child);
        assert_eq!(abandoned_diagnostics(), 0, "el padre retiene al hijo");

        drop(parent);
        assert_eq!(
            abandoned_diagnostics(),
            2 * cfg!(debug_assertions) as usize,
            "dos destrucciones efectivas con registros: el padre y el hijo"
        );
    }

    /// 33. U5: un scope sin registros no diagnostica aunque nunca se desmonte.
    #[test]
    fn lifecycle_2d_drop_empty_scope_emits_none() {
        reset_abandoned_diagnostics();
        {
            let _scope = <Scope>::new();
        }
        assert_eq!(abandoned_diagnostics(), 0);
    }

    /// 34. U5: durante el unwinding el `Drop` no diagnostica ni aborta.
    #[test]
    fn lifecycle_2d_drop_during_unwinding_emits_none() {
        reset_abandoned_diagnostics();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut tree = WidgetTree::new();
            let root = node(&mut tree, None);
            let scope = bound_scope(&tree);
            let owned = node(&mut tree, Some(root));
            let _w = scope.own_in(&tree, owned).expect("scope de test vinculado");
            scope.on_cleanup(|| {});
            panic!("unwinding de prueba");
        }));

        assert!(outcome.is_err(), "el panic se propaga al catch_unwind");
        assert_eq!(
            abandoned_diagnostics(),
            0,
            "durante el unwinding no hay diagnóstico"
        );
    }
}
