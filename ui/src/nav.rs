//! Navegación retenida: cada ruta conserva su `Scope` y sus widgets mientras
//! queda debajo de la ruta activa. En debug, `nui dev` guarda la pila para
//! reconstruirla después de un rebuild, con las reglas de restauración.
//!
//! # Foco
//!
//! Una página cubierta no conserva foco, teclado ni sesión de edición: al
//! taparla, su editor enfocado recibe un `blur` antes de montar la siguiente.
//! El texto se conserva. Volver con [`Navigator::pop`] NO devuelve el foco ni
//! abre el teclado. Un editor ajeno a la página tapada conserva el suyo.
//!
//! # Navegar desde callbacks
//!
//! `push`, `replace` y `pop` solo encolan, así que pueden llamarse desde una
//! ruta, un `blur` o un `on_cleanup`, también mientras se aplica otra
//! navegación. Lo pedido se aplica después de lo que ya estaba en cola, en la
//! misma pasada; si una pasada genera demasiado trabajo, el resto queda en cola
//! para el frame siguiente, en orden. Durante un `on_cleanup`,
//! [`Navigator::current`] devuelve la página que queda debajo y la señal
//! [`Navigator::stack`] todavía tiene el valor anterior: se publica al terminar
//! la pasada.
//!
//! # Cerrar sesión
//!
//! [`Navigator::replace`] cambia solo la página visible: las de debajo siguen
//! abiertas y BACK vuelve a ellas. Para que no quede ninguna está
//! [`Navigator::reset_to`], y para pasar de una cuenta a otra sin que la nueva
//! vea nada de la anterior, [`Navigator::switch_session`].
//!
//! # Restauración
//!
//! Con [`App::restoration`](crate::app::App::restoration), la pila vuelve sola
//! en la generación siguiente: ver [`crate::restore`]. Solo se monta la página
//! visible; las de debajo esperan en la pila, sin scope, widgets ni efectos,
//! hasta que se vuelve a ellas. [`Navigator::stack`] y [`Navigator::pop`] ya
//! las cuentan.
//!
//! Una ruta abierta sin parámetros participa sola. Para guardar los de una
//! ruta hay que autorizarlos con [`Navigator::restore_with`], y
//! [`Navigator::no_restore`] la excluye.
//!
//! Las mismas reglas valen para la pila de `nui dev`, con o sin registro: lo
//! que no se restauraría tampoco llega al archivo de desarrollo, y al cargarlo
//! se vuelven a aplicar las reglas del código nuevo antes de ejecutar ninguna
//! ruta. Los valores de una página que no vuelve tampoco se escriben.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use engine::keyboard::{EngineKey, KeyInfo};
use engine::state::{Barrier, Settling, Signal, Stale, StateRuntime, settle_ui};
use engine::tree::{Paint, WidgetId, WidgetTree};
use engine::unwind::FirstPanic;

use crate::app::page_host_style;
use crate::back::on_back;
use crate::restore::{MAX_INSTANCE, Refusal, RestorationRegistry, SavedPage, WeakRegistry};
use crate::{ContextStore, Scope, UiContext};

type Route = Rc<dyn for<'a> Fn(&mut UiContext<'a>, String)>;
type Allow = Rc<dyn Fn(&str) -> Option<String>>;

/// Cambios pedidos por callbacks que se aplican en la misma pasada, además de
/// los que ya estaban en cola al empezarla. Evita que una ruta que siempre
/// vuelve a navegar bloquee el hilo de UI.
const MAX_REENTRANT_CHANGES: usize = 32;

/// Cuánto puede demorar un cambio de raíz una evaluación que otro hilo empezó antes.
/// No es una espera: si termina antes se sigue en el acto. Es el límite a partir del
/// cual se la da por colgada, para que la app no quede sin ninguna página.
const EVALUATION_LIMIT: Duration = Duration::from_secs(5);

enum Change {
    Push(String, String),
    Pop,
    Replace(String, String),
    /// Pila entera, montada de una vez: `nui dev` y pruebas.
    Restore(Vec<(String, String)>, Vec<u64>),
    /// Pila del registro de restauración, ya validada: solo se monta la visible.
    Resume(Vec<Page>),
    /// Pila de `nui dev`, ya validada: se monta entera, como antes. Solo en
    /// debug.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    Rebuild(Vec<Page>),
}

/// Parte de un [`Navigator::switch_session`] que escribe la app.
type Action = Box<dyn FnOnce()>;

/// Por qué un [`Navigator::switch_session`] no abrió su destino.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SwitchFailure {
    /// `clear` o `enter` entró en pánico.
    Panicked,
    /// Un `Computed` se detuvo por un pánico y conserva para siempre su último
    /// valor, que puede ser de la cuenta anterior.
    StoppedComputed,
    /// La propagación superó el límite de saltos: hay un ciclo o una cadena más
    /// larga de lo admitido, y algún derivado conserva su valor anterior.
    NotConverged,
    /// Otro hilo no terminó de evaluar un `Computed` que empezó antes del cambio.
    EvaluationStuck,
}

/// Cambio de raíz sin terminar ([`Navigator::reset_to`] y
/// [`Navigator::switch_session`]).
#[derive(Default)]
struct Reset {
    route: String,
    /// Lo pidió `switch_session`: el destino solo se abre con todo propagado.
    strict: bool,
    /// Lo que falta limpiar, en el orden en que se pidió. No se pierde aunque un
    /// cambio posterior reemplace al que lo trajo.
    clear: VecDeque<Action>,
    /// Entrada a la cuenta nueva. Solo vale la del último cambio.
    enter: Option<Action>,
    /// Corre `clear` o `enter`. Sigue en `true` si entró en pánico.
    running: bool,
    /// Lo escrito hasta el último paso. El siguiente espera a que se propague.
    barrier: Option<Barrier>,
    /// La última barrera ya se cumplió y no se pidió nada más.
    settled: bool,
    /// Espera a otro hilo: hasta cuándo, y el widget dueño del despertar.
    evaluating: Option<(Instant, WidgetId)>,
    /// La última pasada no dejó nada por hacer hasta que ese hilo termine.
    asleep: bool,
}

/// Qué sigue después de un paso de [`Navigator::apply_reset`].
enum ResetStep {
    /// Hay más por hacer en esta pasada, o ya terminó.
    Next,
    /// Falta propagar: la pantalla queda sin páginas hasta otro frame.
    Wait,
}

/// Qué hacer con una ruta al guardar y restaurar.
#[derive(Clone)]
enum Policy {
    Never,
    Allow(Allow),
}

/// Lo que existe de una página montada.
struct Mounted {
    scope: Scope,
    host: WidgetId,
}

struct Page {
    name: String,
    params: String,
    /// Identidad de esta apertura de la ruta. Ni el nombre ni los parámetros la
    /// distinguen de otra apertura igual.
    instance: u64,
    /// Lo que se guarda de sus parámetros; `None` si la página no se guarda.
    saved: Option<Box<str>>,
    /// Dueño del registro de restauración cuando se abrió.
    epoch: u64,
    /// `None` mientras espera, restaurada, a que se vuelva a ella.
    mounted: Option<Mounted>,
    /// Ya no vuelve con `nui dev`: sus valores dejaron de escribirse.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    dev_hidden: bool,
}

/// Página de la última pila aplicada, tal como se guardaría.
struct Confirmed {
    route: Box<str>,
    saved: Option<Box<str>>,
    instance: u64,
    epoch: u64,
    mounted: bool,
}

/// Mayor número de instancia usado en este proceso.
static LAST_INSTANCE: AtomicU64 = AtomicU64::new(0);

/// Número de instancia que no se repite entre procesos sucesivos de la app:
/// parte del reloj y solo crece. Un valor pendiente de una página cerrada nunca
/// coincide con una página nueva.
fn next_instance() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_micros() as u64);
    let next = |last: u64| now.max(last.saturating_add(1));
    LAST_INSTANCE
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
            Some(next(last))
        })
        .map_or(now, next)
}

/// Ninguna página nueva repetirá `instance`. Un número fuera de lo que se
/// guarda no arrastra al contador.
fn reserve_instance(instance: u64) {
    LAST_INSTANCE.fetch_max(instance.min(MAX_INSTANCE), Ordering::Relaxed);
}

/// La pila de `nui dev` es una lista de textos: pares ruta/parámetros, luego
/// las instancias y al final la configuración a la que pertenece. Solo lleva
/// lo que el registro guardaría: el tramo autorizado, con los parámetros que
/// devolvió [`Navigator::restore_with`].
const INSTANCES_PREFIX: &str = "\u{1}instancias:";

/// Marca del último elemento de la pila de `nui dev`.
const OWNER_PREFIX: &str = "\u{1}dueño:";

#[cfg(debug_assertions)]
const HOT_STACK: &str = "ui.navigator.stack";

/// Configuración de una app sin registro de restauración.
#[cfg(debug_assertions)]
const NO_REGISTRY: &str = "-";

#[cfg_attr(not(debug_assertions), allow(dead_code))]
fn serialize_dev_stack(pages: &[SavedPage], tag: &str) -> Vec<String> {
    let mut values: Vec<String> = (pages.iter())
        .flat_map(|page| [page.route.to_string(), page.params.to_string()])
        .collect();
    let instances: Vec<String> = (pages.iter())
        .map(|page| page.instance.to_string())
        .collect();
    values.push(format!("{INSTANCES_PREFIX}{}", instances.join(",")));
    values.push(format!("{OWNER_PREFIX}{tag}"));
    values
}

/// Lee la pila de `nui dev`. Solo comprueba la forma y a quién pertenece: las
/// rutas y sus parámetros se validan después, con las reglas vigentes.
#[cfg_attr(not(debug_assertions), allow(dead_code))]
fn parse_dev_stack(values: &[String], tag: &str) -> Result<Vec<SavedPage>, &'static str> {
    let Some((owner, rest)) = values.split_last() else {
        return Ok(Vec::new());
    };
    let Some(owner) = owner.strip_prefix(OWNER_PREFIX) else {
        return Err("es de una versión anterior y no dice a quién pertenece");
    };
    if owner != tag {
        return Err("es de otra configuración o de otro dueño");
    }
    let malformed = "no tiene la forma esperada";
    let Some((instances, entries)) = rest.split_last() else {
        return Err(malformed);
    };
    let list = instances.strip_prefix(INSTANCES_PREFIX).ok_or(malformed)?;
    let instances: Vec<u64> = if list.is_empty() {
        Vec::new()
    } else {
        (list.split(','))
            .map(|n| n.parse().ok().filter(|n| (1..=MAX_INSTANCE).contains(n)))
            .collect::<Option<_>>()
            .ok_or(malformed)?
    };
    let unique: std::collections::HashSet<u64> = instances.iter().copied().collect();
    if entries.len() != instances.len() * 2 || unique.len() != instances.len() {
        return Err(malformed);
    }
    Ok((entries.as_chunks::<2>().0.iter())
        .zip(instances)
        .map(|(pair, instance)| SavedPage {
            route: pair[0].as_str().into(),
            params: pair[1].as_str().into(),
            instance,
        })
        .collect())
}

struct State {
    routes: HashMap<String, Route>,
    policies: HashMap<String, Policy>,
    stack: Vec<Page>,
    pending: VecDeque<Change>,
    names: Signal<Vec<String>>,
    hot_stack: Signal<Vec<String>>,
    store: Option<ContextStore>,
    app_scope: Option<Scope>,
    app_root: Option<WidgetId>,
    transition_ms: Option<f32>,
    /// Ruta de [`Navigator::start`]: destino si la pila restaurada se vacía.
    start: Option<String>,
    /// Registro de restauración de la app, si lo activó.
    registry: Option<WeakRegistry>,
    /// Dueño del registro que vio la última pasada.
    epoch: u64,
    /// Última pila aplicada, para las capturas. Solo con registro.
    confirmed: Vec<Confirmed>,
    /// Una prueba reconstruye la pila a mano ([`Navigator::restore_pages`]): el
    /// registro no la guarda ni la restaura.
    manual: bool,
    /// Cambios en cola al montar: la pila inicial, que una restauración
    /// reemplaza.
    initial: usize,
    /// Dueño bajo el que la app navegó por última vez después de la pila
    /// inicial.
    navigated: Option<u64>,
    /// Ya pertenece a una app ([`Navigator::claim`]).
    claimed: bool,
    /// Su app terminó ([`Navigator::close`]): no acepta rutas ni cambios.
    closed: bool,
    /// Hay una pasada de [`Navigator::process`] en curso: una llamada anidada
    /// (p. ej. Escape desde un `blur`) deja su trabajo en cola.
    processing: bool,
    /// `replace` en curso: la página saliente ya no está en `stack` y la
    /// entrante todavía tampoco, pero `pop` debe contarla.
    replacing: bool,
    /// Cambio de raíz sin terminar. Mientras exista, las páginas abiertas ya se
    /// van: no entra ningún otro cambio, no se monta ninguna de las que esperaban y
    /// las capturas no llevan ninguna.
    reset: Option<Reset>,
    /// Por qué no abrió el último, si no abrió.
    switch_failure: Option<SwitchFailure>,
    evaluation_limit: Duration,
    /// Corre una regla de [`Navigator::restore_with`].
    authorizing: bool,
    /// Cuenta los cambios de reglas: una regla que cambia mientras se decide
    /// con ella deja la página sin guardar.
    policies_changed: u64,
}

impl State {
    fn registry(&self) -> Option<RestorationRegistry> {
        self.registry.as_ref().and_then(WeakRegistry::upgrade)
    }

    fn top_waiting(&self) -> bool {
        self.reset.is_none() && self.stack.last().is_some_and(|page| page.mounted.is_none())
    }
}

/// Termina una regla de autorización aunque entre en pánico.
struct AuthorizingGuard<'a>(&'a Navigator, bool);

impl Drop for AuthorizingGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.0.try_borrow_mut() {
            state.authorizing = self.1;
        }
    }
}

/// Cierra la pasada aunque una ruta o un callback entre en pánico.
struct ProcessingGuard<'a>(&'a Navigator);

impl Drop for ProcessingGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.0.0.borrow_mut();
        state.processing = false;
        state.replacing = false;
    }
}

/// Handle clonable de navegación. `push` y `replace` reciben nombre y
/// parámetros serializados como `String`; las rutas se ejecutan en el hilo UI.
///
/// Pertenece a la app que lo recibe y termina con ella. Un clon guardado fuera
/// no retiene sus páginas: desde entonces registrar rutas y navegar no hacen
/// nada, [`Self::current`] es `None` y [`Self::pop`] devuelve `false`. Otra app
/// necesita un navegador nuevo.
#[derive(Clone)]
pub struct Navigator(Rc<RefCell<State>>);

/// Referencia que no mantiene vivo al navegador.
#[derive(Clone)]
pub(crate) struct WeakNavigator(Weak<RefCell<State>>);

impl WeakNavigator {
    pub(crate) fn upgrade(&self) -> Option<Navigator> {
        self.0.upgrade().map(Navigator)
    }
}

impl Default for Navigator {
    fn default() -> Self {
        Self::new()
    }
}

impl Navigator {
    /// Crea un navegador vacío. Configurá una ruta inicial con [`Self::start`].
    #[must_use]
    pub fn new() -> Self {
        Self(Rc::new(RefCell::new(State {
            routes: HashMap::new(),
            policies: HashMap::new(),
            stack: Vec::new(),
            pending: VecDeque::new(),
            names: Signal::new(Vec::new()),
            hot_stack: Signal::new(Vec::new()),
            store: None,
            app_scope: None,
            app_root: None,
            transition_ms: None,
            start: None,
            registry: None,
            epoch: 0,
            confirmed: Vec::new(),
            manual: false,
            initial: 0,
            navigated: None,
            claimed: false,
            closed: false,
            processing: false,
            replacing: false,
            reset: None,
            switch_failure: None,
            evaluation_limit: EVALUATION_LIMIT,
            authorizing: false,
            policies_changed: 0,
        })))
    }

    pub(crate) fn downgrade(&self) -> WeakNavigator {
        WeakNavigator(Rc::downgrade(&self.0))
    }

    /// Registra una ruta; su closure se invoca una vez al crear la página.
    pub fn route(
        &self,
        name: impl Into<String>,
        render: impl for<'a> Fn(&mut UiContext<'a>, String) + 'static,
    ) -> &Self {
        let (name, render): (String, Route) = (name.into(), Rc::new(render));
        // La ruta reemplazada (o la nueva, si la app ya se cerró) se suelta con
        // el préstamo ya cerrado: sus capturas son de la app.
        let dropped = {
            let mut state = self.0.borrow_mut();
            if state.closed {
                Some(render)
            } else {
                state.routes.insert(name, render)
            }
        };
        drop(dropped);
        self
    }

    /// Autoriza a guardar los parámetros de `route` para restaurar sus páginas.
    ///
    /// `allow` recibe los parámetros y devuelve lo que se guarda, o `None` si
    /// esa página no debe volver. Corre al abrir cada página, nunca al capturar,
    /// y otra vez al restaurar, ahora sobre lo leído de los bytes: lo que
    /// devuelva es lo que recibe la ruta. Debe aceptar su propio resultado.
    ///
    /// Los bytes no son de fiar: `allow` es el sitio para validar, y para
    /// rechazar la página si la sesión ya no la permite. No se puede deducir que
    /// un dato es público porque sea un número. Una página rechazada corta la
    /// pila: no vuelve ella ni ninguna de las de encima.
    ///
    /// Vale también para las páginas ya abiertas de `route`, y en debug para la
    /// pila de `nui dev`. Si `allow` cambia alguna regla mientras corre, la
    /// página no se guarda.
    ///
    /// ```
    /// let nav = ui::nav::Navigator::new();
    /// nav.route("pedido", |_ui, _id| {})
    ///     .restore_with("pedido", |id| id.parse::<u64>().ok().map(|id| id.to_string()));
    /// ```
    pub fn restore_with(
        &self,
        route: impl Into<String>,
        allow: impl Fn(&str) -> Option<String> + 'static,
    ) -> &Self {
        self.set_policy(route.into(), Policy::Allow(Rc::new(allow)))
    }

    /// Las páginas de `route` nunca se guardan ni vuelven, ni las que se abran
    /// encima de ellas: inicio de sesión, recuperación de contraseña, OAuth,
    /// confirmación de un pago. Tampoco con `nui dev`, ni las ya abiertas.
    pub fn no_restore(&self, route: impl Into<String>) -> &Self {
        self.set_policy(route.into(), Policy::Never)
    }

    /// Una regla nueva vale también para las páginas ya abiertas de `route`:
    /// lo que se guarda de ellas se vuelve a decidir, sin cambiar sus
    /// parámetros ni la página.
    fn set_policy(&self, route: String, policy: Policy) -> &Self {
        let (dropped, open, changed) = {
            let mut state = self.0.borrow_mut();
            if state.closed {
                (Some(policy), Vec::new(), false)
            } else {
                state.policies_changed += 1;
                let authorizing = state.authorizing;
                let mut open = Vec::new();
                let mut changed = false;
                for page in state.stack.iter_mut().filter(|page| page.name == route) {
                    changed = true;
                    if authorizing {
                        // Desde otra regla: sin volver a ejecutar reglas.
                        page.saved = None;
                    } else {
                        open.push((page.instance, page.params.clone()));
                    }
                }
                (state.policies.insert(route.clone(), policy), open, changed)
            }
        };
        drop(dropped);
        for (instance, params) in open {
            let saved = self.authorize(&route, &params).ok().map(Into::into);
            let mut state = self.0.borrow_mut();
            if let Some(page) = state.stack.iter_mut().find(|p| p.instance == instance) {
                page.saved = saved;
            }
        }
        let idle = {
            let state = self.0.borrow();
            !state.processing && !state.closed && state.app_scope.is_some()
        };
        if changed && idle {
            self.publish();
        }
        self
    }

    /// Selecciona la ruta inicial (parámetros vacíos).
    ///
    /// Con restauración, una pila guardada la reemplaza. Si no se puede
    /// restaurar nada, la app empieza aquí.
    pub fn start(&self, route: impl Into<String>) -> &Self {
        let route = route.into();
        {
            let mut state = self.0.borrow_mut();
            if !state.closed {
                state.start = Some(route.clone());
            }
        }
        self.push(route);
        self
    }

    /// Encola una página nueva. Si la ruta no existe no pasa nada.
    pub fn push(&self, route: impl Into<String>) {
        self.enqueue(Change::Push(route.into(), String::new()));
    }

    /// Encola una página nueva con parámetros.
    pub fn push_with(&self, route: impl Into<String>, params: impl Into<String>) {
        self.enqueue(Change::Push(route.into(), params.into()));
    }

    /// Con la app cerrada no queda dónde navegar: el cambio se descarta. Con un
    /// [`Self::reset_to`] en curso también: puede venir de una página que se va.
    fn enqueue(&self, change: Change) {
        let mut state = self.0.borrow_mut();
        if state.closed {
            return;
        }
        if state.reset.is_some() {
            #[cfg(debug_assertions)]
            if let Change::Push(name, _) | Change::Replace(name, _) = &change {
                eprintln!("[nui] se descarta ir a {name:?}: hay un cambio de raíz en curso");
            }
            return;
        }
        state.pending.push_back(change);
    }

    /// Encola el cierre de la página actual. Devuelve `false` en la raíz, y
    /// mientras un [`Self::reset_to`] espera: esa página ya se cierra.
    ///
    /// Si debajo hay una página restaurada que nunca se montó, se monta al
    /// aplicar el cambio.
    pub fn pop(&self) -> bool {
        self.purge_stale();
        let mut state = self.0.borrow_mut();
        if state.reset.is_some() {
            return false;
        }
        let pending_pops = state
            .pending
            .iter()
            .filter(|c| matches!(c, Change::Pop))
            .count();
        let depth = state.stack.len() + usize::from(state.replacing);
        if depth.saturating_sub(pending_pops) <= 1 {
            return false;
        }
        state.pending.push_back(Change::Pop);
        true
    }

    /// Reemplaza la página actual sin conservarla en la pila. Si la ruta no
    /// existe no pasa nada: la página actual sigue montada e intacta.
    ///
    /// Las páginas de debajo siguen abiertas y BACK vuelve a ellas: no sirve
    /// para cerrar sesión. Para eso está [`Self::reset_to`].
    pub fn replace(&self, route: impl Into<String>) {
        self.enqueue(Change::Replace(route.into(), String::new()));
    }

    /// Cierra todas las páginas y deja `route` como única raíz: al cerrar sesión
    /// o al cambiar de cuenta.
    ///
    /// Devuelve `false`, sin tocar nada, si la ruta no está registrada o la app
    /// ya terminó.
    ///
    /// Como el resto de la navegación, se aplica en el frame siguiente y puede
    /// pedirse desde cualquier callback. Hasta que la raíz nueva se abre:
    ///
    /// * Lo que estuviera en cola se descarta, incluida una pila restaurada.
    /// * También lo que se pida después: puede venir de una página que se está
    ///   cerrando, y no se distingue de la app. Solo cuenta el último `reset_to`.
    ///   Para abrir más páginas, hacelo desde la ruta de destino.
    /// * Las páginas que esperaban sin montarse se quitan sin ejecutarse.
    /// * Una captura no lleva ninguna página, y una del mismo dueño que se cargue
    ///   tarde no recupera su pila.
    ///
    /// Las páginas se cierran desde la visible hasta la raíz, con sus tareas,
    /// suscripciones, persistencias y limpiezas, y **solo entonces** corre la
    /// ruta de destino. Por eso el estado global de la cuenta se limpia en esa
    /// ruta: antes, una limpieza podría volver a escribirlo, o una persistencia
    /// guardar el vacío en el archivo de quien sale. No hay transición: lo
    /// anterior deja de verse en el mismo frame.
    ///
    /// Antes de abrir el destino, los `Computed` globales alcanzan a todo lo que se
    /// escribió hasta entonces: la ruta no los lee atrasados ni hace falta llamar a
    /// `refresh()`. Si eso no entra en el presupuesto de un frame, sigue en los
    /// siguientes, sin ninguna página a la vista. Lo que la propia ruta escriba
    /// se propaga después, como siempre. Si algo no puede propagarse, el destino se
    /// abre igual, con un aviso en la salida de errores.
    ///
    /// Para pasar de una cuenta a otra, [`Self::switch_session`] hace todo el
    /// recorrido y no abre la cuenta nueva si no puede asegurarlo.
    ///
    /// No cierra la sesión de tareas, no cambia el dueño de la restauración ni
    /// limpia lo que vive fuera de las páginas:
    ///
    /// ```
    /// # use std::{cell::Cell, rc::Rc, time::Duration};
    /// # use engine::state::{Resource, SessionHandle};
    /// # use ui::{nav::Navigator, restore::RestorationRegistry};
    /// # fn app(nav: &Navigator, clientes: Resource<String, String>) {
    /// nav.route("login", move |ui, _| {
    ///     clientes.reset(); // ya no queda ninguna página que lo use
    ///     let _ = ui.text("Entrar").mount();
    /// });
    /// # }
    /// fn cerrar_sesion(nav: &Navigator, tareas: &SessionHandle, registro: &RestorationRegistry) {
    ///     let _ = tareas.close(Duration::ZERO); // no entra trabajo nuevo
    ///     registro.change_owner("");            // lo guardado no pasa a otro
    ///     nav.reset_to("login");
    /// }
    /// ```
    pub fn reset_to(&self, route: impl Into<String>) -> bool {
        self.request_reset(route.into(), None)
    }

    /// Cambia de cuenta: cierra todas las páginas, ejecuta `clear`, ejecuta `enter`
    /// y deja `route` como única raíz. La cuenta nueva no ve ningún frame, valor
    /// derivado ni efecto con datos de la anterior, siempre que `clear` los limpie.
    ///
    /// * `clear` quita lo de la cuenta que sale: `Resource::reset()`, señales y la
    ///   propia identidad. Corre con todas las páginas cerradas.
    /// * `enter` pone la identidad de la que entra y abre su sesión de tareas. Corre
    ///   cuando los `Computed` y los efectos ya reaccionaron a `clear`: ninguno puede
    ///   juntar la cuenta nueva con un derivado de la anterior.
    /// * `route` se abre cuando ya reaccionaron también a `enter`.
    ///
    /// Para salir sin entrar a otra cuenta, `route` es la pantalla de ingreso y
    /// `enter` no hace nada. No hace falta `refresh()`.
    ///
    /// Se aplica en el frame siguiente, como [`Self::reset_to`], y tampoco admite otra
    /// navegación hasta terminar. Lo que no entre en el presupuesto de un frame sigue
    /// en los siguientes, sin ninguna página a la vista; la app sigue atendiendo la
    /// entrada. Si se pide otro cambio antes de terminar, se ejecutan los `clear` de
    /// los dos, en orden, y solo el último `enter` que no haya corrido.
    ///
    /// Si no puede asegurarse que todo se propagó, `route` no se abre: vuelve a la
    /// ruta de [`Self::start`] y [`Self::switch_failure`] dice por qué. Esa ruta no
    /// debe mostrar datos de ninguna cuenta. `enter` pudo haber corrido.
    ///
    /// Devuelve `false`, sin ejecutar nada, si la ruta no está registrada o la app ya
    /// terminó. Si la app termina antes del frame siguiente, `clear` tampoco corre: lo
    /// que deba sobrevivirla, como borrar una credencial guardada, va antes de llamar.
    ///
    /// ```
    /// # use std::{cell::RefCell, rc::Rc, time::Duration};
    /// # use engine::state::{Resource, SessionHandle, Signal, default_executor};
    /// # use ui::nav::Navigator;
    /// #[derive(Clone)]
    /// struct Modelo {
    ///     cuenta: Signal<Option<u32>>,
    ///     pedidos: Resource<Vec<String>, String>,
    ///     tareas: Rc<RefCell<Option<SessionHandle>>>,
    /// }
    ///
    /// impl Modelo {
    ///     fn cambiar(&self, nav: &Navigator, destino: &str, entra: Option<u32>) -> bool {
    ///         let (sale, llega) = (self.clone(), self.clone());
    ///         let limpiar = move || {
    ///             if let Some(tareas) = sale.tareas.take() {
    ///                 let _ = tareas.close(Duration::ZERO);
    ///             }
    ///             sale.cuenta.set(None);
    ///             sale.pedidos.reset();
    ///         };
    ///         let entrar = move || {
    ///             if entra.is_some() {
    ///                 let sesion = default_executor().map(|e| e.open_session());
    ///                 *llega.tareas.borrow_mut() = sesion.ok();
    ///             }
    ///             llega.cuenta.set(entra);
    ///         };
    ///         nav.switch_session(destino, limpiar, entrar)
    ///     }
    /// }
    /// # let modelo = Modelo {
    /// #     cuenta: Signal::new(None), pedidos: Resource::new(), tareas: Rc::default(),
    /// # };
    /// # let nav = Navigator::new();
    /// # nav.route("inicio", |_, _| {}).route("login", |_, _| {});
    /// assert!(modelo.cambiar(&nav, "inicio", Some(2))); // a otra cuenta
    /// assert!(modelo.cambiar(&nav, "login", None)); // cerrar sesión
    /// ```
    #[must_use = "`false` significa que no se cambió de cuenta ni se limpió nada"]
    pub fn switch_session(
        &self,
        route: impl Into<String>,
        clear: impl FnOnce() + 'static,
        enter: impl FnOnce() + 'static,
    ) -> bool {
        self.request_reset(route.into(), Some((Box::new(clear), Box::new(enter))))
    }

    /// Por qué el último [`Self::switch_session`] terminó en la ruta inicial. `None`
    /// si abrió su destino, si está en curso o si nunca se pidió uno.
    #[must_use]
    pub fn switch_failure(&self) -> Option<SwitchFailure> {
        self.0.borrow().switch_failure
    }

    /// Límite para una evaluación de otro hilo. Solo para pruebas.
    #[doc(hidden)]
    pub fn set_evaluation_limit(&self, limit: Duration) {
        self.0.borrow_mut().evaluation_limit = limit;
    }

    fn request_reset(&self, route: String, session: Option<(Action, Action)>) -> bool {
        let (changes, enter) = {
            let mut state = self.0.borrow_mut();
            // Con `session` sin usar: sus capturas se sueltan con el préstamo cerrado.
            if state.closed {
                return false;
            }
            if !state.routes.contains_key(&route) {
                #[cfg(debug_assertions)]
                eprintln!("[nui] la ruta {route:?} no existe: no se cierra ninguna página");
                return false;
            }
            if session.is_some() {
                state.switch_failure = None;
            }
            let reset = state.reset.get_or_insert_default();
            reset.route = route;
            // Falta también lo que escribió quien pide esto.
            reset.settled = false;
            reset.barrier = None;
            // La entrada que no llegó a correr ya no vale: era de otro destino.
            let mut enter = reset.enter.take();
            if let Some((clear, next)) = session {
                reset.strict = true;
                reset.clear.push_back(clear);
                enter = reset.enter.replace(next).or(enter);
            }
            state.initial = 0;
            // Lo que pide la app manda sobre una captura que llegue tarde.
            let epoch = state.registry().map_or(state.epoch, |r| r.epoch());
            state.navigated = Some(epoch);
            confirm(&mut state);
            (std::mem::take(&mut state.pending), enter)
        };
        drop(enter);
        for change in changes {
            if let Change::Resume(pages) | Change::Rebuild(pages) = change {
                pages.iter().for_each(|p| self.forget_waiting(p.instance));
            }
        }
        #[cfg(debug_assertions)]
        self.publish_dev();
        true
    }

    /// ¿Falta aplicar un cambio de raíz?
    fn resetting(&self) -> bool {
        self.0.borrow().reset.is_some()
    }

    /// Instancias de las páginas de la pila, de la raíz a la visible, montadas
    /// o no. Solo para pruebas.
    #[doc(hidden)]
    #[must_use]
    pub fn page_instances(&self) -> Vec<u64> {
        let state = self.0.borrow();
        state.stack.iter().map(|page| page.instance).collect()
    }

    /// Instancias de las páginas montadas. Solo para pruebas.
    #[doc(hidden)]
    #[must_use]
    pub fn mounted_instances(&self) -> Vec<u64> {
        let state = self.0.borrow();
        let mounted = state.stack.iter().filter(|page| page.mounted.is_some());
        mounted.map(|page| page.instance).collect()
    }

    /// Reconstruye una pila `(ruta, parámetros, instancia)` en el próximo
    /// frame, montando todas sus páginas. Solo para pruebas.
    ///
    /// Desde entonces la pila es de la prueba: el registro de restauración no la
    /// guarda ni la reemplaza.
    #[doc(hidden)]
    pub fn restore_pages(&self, pages: Vec<(String, String, u64)>) {
        let (entries, instances) = pages
            .into_iter()
            .map(|(name, params, instance)| ((name, params), instance))
            .unzip();
        let mut state = self.0.borrow_mut();
        let dropped = if state.closed {
            None
        } else {
            state.manual = true;
            state.pending.clear();
            state.pending.push_back(Change::Restore(entries, instances));
            state.reset.take()
        };
        drop(state);
        drop(dropped);
    }

    /// Nombre de la página visible (o `None` antes del montaje y después de
    /// cerrarse la app).
    #[must_use]
    pub fn current(&self) -> Option<String> {
        self.0.borrow().stack.last().map(|page| page.name.clone())
    }

    /// Señal de solo nombres de rutas, útil para mostrar breadcrumbs. Incluye
    /// las páginas restauradas que todavía no se montaron.
    ///
    /// Al cerrarse la app conserva el último valor y no avisa: quien guarde la
    /// pila no la pierde por el propio cierre.
    #[must_use]
    pub fn stack(&self) -> Signal<Vec<String>> {
        self.0.borrow().names.clone()
    }

    /// Activa un crossfade de duración `milliseconds` al cambiar de ruta.
    /// Las transiciones están desactivadas por defecto.
    pub fn transition(&self, milliseconds: f32) -> &Self {
        self.0.borrow_mut().transition_ms = Some(if milliseconds.is_finite() {
            milliseconds.max(0.0)
        } else {
            0.0
        });
        self
    }

    /// Desactiva el crossfade entre rutas.
    pub fn without_transition(&self) -> &Self {
        self.0.borrow_mut().transition_ms = None;
        self
    }

    /// Reserva el navegador para una app. `false` si ya tuvo otra: lo que la
    /// primera cierre no puede depender de la segunda.
    pub(crate) fn claim(&self) -> bool {
        !std::mem::replace(&mut self.0.borrow_mut().claimed, true)
    }

    /// ¿Son handles del mismo navegador?
    pub(crate) fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    /// Termina el navegador junto con su app. Idempotente.
    ///
    /// Suelta el contexto, las rutas, las páginas y los cambios en cola. Eso
    /// deshace los ciclos `Navigator` → contexto → `Navigator` y ruta →
    /// `Navigator`. Las páginas siguen en el scope de la app, que es quien las
    /// desmonta; las que nunca se montaron no ejecutan nada.
    pub(crate) fn close(&self) {
        // Puede correr al soltar la app: nunca debe provocar un pánico.
        let Ok(mut state) = self.0.try_borrow_mut() else {
            return;
        };
        let reopened = !state.closed && state.app_scope.is_some();
        state.closed = true;
        state.app_root = None;
        state.registry = None;
        let released = (
            state.reset.take(),
            state.store.take(),
            state.app_scope.take(),
            std::mem::take(&mut state.routes),
            std::mem::take(&mut state.policies),
            std::mem::take(&mut state.stack),
            std::mem::take(&mut state.pending),
            std::mem::take(&mut state.confirmed),
        );
        let hot_stack = state.hot_stack.clone();
        // Son capturas de la app: se destruyen con el préstamo ya cerrado.
        drop(state);
        drop(released);
        // P070: una app nueva en este mismo proceso, como al recrear la
        // Activity, retoma la pila que deja esta. También vacía: si no, tomaría
        // la copia del último guardado, con páginas que ya se cerraron.
        #[cfg(debug_assertions)]
        if reopened {
            crate::hot_state::hand_over(HOT_STACK, &hot_stack);
        }
        let _ = (reopened, hot_stack);
    }

    /// ¿Guarda el registro esta pila? No si una prueba la lleva a mano.
    pub(crate) fn is_managed(&self) -> bool {
        let state = self.0.borrow();
        !state.manual && !state.closed
    }

    /// ¿Navegó la app, bajo el dueño `epoch`, más allá de su pila inicial?
    pub(crate) fn has_navigated(&self, epoch: u64) -> bool {
        self.0.borrow().navigated == Some(epoch)
    }

    /// Páginas que se guardan, desde la raíz, con si están montadas; y cuántas
    /// tiene la pila. Se detiene en la primera que no se guarda o que se abrió
    /// con otro dueño.
    pub(crate) fn saved_pages(&self, epoch: u64) -> (Vec<(SavedPage, bool)>, usize) {
        let state = self.0.borrow();
        let pages = (state.confirmed.iter())
            .map_while(|page| {
                let params = page.saved.as_ref().filter(|_| page.epoch == epoch)?;
                let saved = SavedPage {
                    route: page.route.clone(),
                    params: params.clone(),
                    instance: page.instance,
                };
                Some((saved, page.mounted))
            })
            .collect();
        (pages, state.confirmed.len())
    }

    /// ¿Qué se guarda de una página de `name` abierta con `params`? Ejecuta
    /// código de la app: sin préstamos abiertos.
    ///
    /// La regla puede navegar, cambiar reglas o terminar la app: si cambia
    /// alguna regla mientras corre, la página no se guarda.
    fn authorize(&self, name: &str, params: &str) -> Result<String, Refusal> {
        let (policy, changed, was) = {
            let mut state = self.0.borrow_mut();
            let was = std::mem::replace(&mut state.authorizing, true);
            (
                state.policies.get(name).cloned(),
                state.policies_changed,
                was,
            )
        };
        let guard = AuthorizingGuard(self, was);
        let result = match policy {
            None if params.is_empty() => Ok(String::new()),
            None | Some(Policy::Never) => Err(Refusal::Excluded),
            Some(Policy::Allow(allow)) => allow(params).ok_or(Refusal::Denied),
        };
        drop(guard);
        let state = self.0.borrow();
        if state.policies_changed != changed || state.closed {
            return Err(Refusal::Denied);
        }
        result
    }

    /// Valida una pila leída de una captura, desde la raíz. Se queda con el
    /// tramo que puede volver entero; no monta nada.
    fn accept(&self, saved: Vec<SavedPage>, epoch: u64) -> (Vec<Page>, Option<(Refusal, usize)>) {
        let total = saved.len();
        saved
            .iter()
            .for_each(|page| reserve_instance(page.instance));
        let mut pages = Vec::with_capacity(total);
        for page in saved {
            let known = self.0.borrow().routes.contains_key(&*page.route);
            let params = if known {
                self.authorize(&page.route, &page.params)
            } else {
                Err(Refusal::Unknown)
            };
            match params {
                Ok(params) => pages.push(Page {
                    name: page.route.into(),
                    saved: Some(params.as_str().into()),
                    params,
                    instance: page.instance,
                    epoch,
                    mounted: None,
                    dev_hidden: false,
                }),
                Err(refusal) => {
                    let refused = total - pages.len();
                    #[cfg(debug_assertions)]
                    eprintln!(
                        "[nui] la pila restaurada se corta en la ruta {:?} ({refusal:?}): \
                         vuelven {} de {total} páginas",
                        page.route,
                        pages.len()
                    );
                    return (pages, Some((refusal, refused)));
                }
            }
        }
        (pages, None)
    }

    /// Recibe la pila de `registry` y la pone en lugar de la inicial. `true` si
    /// hay algo que montar.
    fn take_restored(&self, registry: &RestorationRegistry) -> bool {
        let Some(saved) = registry.take_stack() else {
            return false;
        };
        let epoch = registry.epoch();
        let (manual, navigated) = {
            let state = self.0.borrow();
            (state.manual, state.navigated == Some(epoch))
        };
        if manual {
            return false;
        }
        let (mut pages, refused) = if navigated {
            // Lo que hizo el usuario manda sobre lo que llegó tarde.
            (Vec::new(), None)
        } else {
            self.accept(saved, epoch)
        };
        // Una regla de la app pudo cambiar el dueño mientras tanto, o pedir un
        // `reset_to` porque la sesión ya no vale.
        if registry.epoch() != epoch || self.has_navigated(epoch) {
            pages.clear();
        }
        registry.stack_settled(&saved_of(&pages), refused);
        if pages.is_empty() {
            return false;
        }
        let mut state = self.0.borrow_mut();
        if state.closed {
            return false;
        }
        state.pending.clear();
        state.initial = 0;
        state.pending.push_back(Change::Resume(pages));
        true
    }

    /// Recoge una pila cargada después del montaje. Se aplica en esta pasada.
    pub(crate) fn resume_late(&self, registry: &RestorationRegistry) {
        let _ = self.take_restored(registry);
    }

    pub(crate) fn mount(
        &self,
        ui: &mut UiContext<'_>,
        app_scope: &Scope,
        registry: Option<&RestorationRegistry>,
    ) {
        let store = ui.context_store().cloned().unwrap_or_default();
        let hot_stack = {
            let mut state = self.0.borrow_mut();
            state.store = Some(store);
            state.app_scope = Some(app_scope.clone());
            state.app_root = Some(ui.parent());
            state.registry = registry.map(RestorationRegistry::downgrade);
            state.epoch = registry.map_or(0, RestorationRegistry::epoch);
            state.initial = state.pending.len();
            if state.reset.is_some() {
                // Pedido antes de montar: tampoco vuelve la pila guardada.
                state.navigated = Some(state.epoch);
            }
            state.hot_stack.clone()
        };
        // Primero la pila del registro: si vuelve, manda sobre la de `nui dev`.
        let resumed = registry.is_some_and(|registry| self.take_restored(registry));

        // En desarrollo, sin pila del registro, vuelve la de `nui dev`.
        #[cfg(debug_assertions)]
        {
            // Siempre, para que se guarde y pase a la app siguiente. `keep` es
            // no-op sin una sesión de `nui dev`.
            crate::hot::keep(HOT_STACK, &hot_stack);
            let restored = if resumed {
                (self.0.borrow().pending.front())
                    .and_then(|change| match change {
                        Change::Resume(pages) => Some(pages.iter().map(|p| p.instance).collect()),
                        _ => None,
                    })
                    .unwrap_or_default()
            } else {
                self.take_dev_stack(&hot_stack, registry)
            };
            crate::hot_state::retain_pages(&restored);
        }
        let _ = &hot_stack;

        let nav_back = self.clone();
        let _ = on_back(app_scope, ui.tree_mut(), move |tree| {
            // Con un `reset_to` en curso, BACK era para la página que se va.
            let consumed = nav_back.pop() || nav_back.resetting();
            if consumed {
                let _ = nav_back.process(tree);
            }
            consumed
        });

        let nav_key = self.clone();
        let parent = ui.parent();
        let listener = ui.tree_mut().add_key_handler(
            parent,
            Box::new(move |tree, info: &KeyInfo| {
                if info.key == EngineKey::Escape {
                    let consumed = nav_key.pop() || nav_key.resetting();
                    if consumed {
                        let _ = nav_key.process(tree);
                    }
                    consumed
                } else {
                    false
                }
            }),
        );
        let _ = app_scope.own_listener_in(ui.tree(), listener);

        // Las operaciones iniciales se aplican en el siguiente frame. Si no
        // se declaró ruta inicial, la vista raíz tradicional sigue vigente.
        //
        // Una pila restaurada, en cambio, se monta ya: `on_frame` corre después
        // de pintar, y la primera pantalla debe ser la restaurada.
        if resumed {
            let _ = self.process(ui.tree_mut());
        }
    }

    /// Recoge la pila de `nui dev` y la valida como una del registro: con las
    /// reglas vigentes, desde la raíz, sin ejecutar ninguna ruta. Devuelve las
    /// instancias que vuelven.
    ///
    /// No vuelve si es de otra configuración o de otro dueño, ni si el registro
    /// rechazó una captura: un mecanismo no recupera lo que el otro descartó.
    #[cfg(debug_assertions)]
    fn take_dev_stack(
        &self,
        hot_stack: &Signal<Vec<String>>,
        registry: Option<&RestorationRegistry>,
    ) -> Vec<u64> {
        let values = hot_stack.get();
        if values.is_empty() {
            return Vec::new();
        }
        let tag = registry.map_or_else(|| NO_REGISTRY.to_owned(), RestorationRegistry::dev_tag);
        let parsed = if registry.is_some_and(RestorationRegistry::refused_capture) {
            Err("el registro rechazó la captura de esta generación")
        } else {
            parse_dev_stack(&values, &tag)
        };
        let saved = match parsed {
            Ok(saved) => saved,
            Err(reason) => {
                eprintln!("[nui-hot] pila de navegación descartada: {reason}");
                hot_stack.set(Vec::new());
                return Vec::new();
            }
        };
        let epoch = registry.map_or(0, RestorationRegistry::epoch);
        let (pages, refused) = self.accept(saved, epoch);
        // Como antes en `nui dev`: si el código quitó una ruta, no vuelve nada.
        // Una página privada o rechazada, en cambio, corta la pila como en el
        // registro.
        let removed = matches!(refused, Some((Refusal::Unknown, _)));
        // Una regla pudo cambiar el dueño o cerrar la app mientras tanto.
        let current = registry.map_or(0, RestorationRegistry::epoch);
        let mut state = self.0.borrow_mut();
        let refused = state.closed || state.reset.is_some();
        if pages.is_empty() || removed || current != epoch || refused {
            drop(state);
            hot_stack.set(Vec::new());
            return Vec::new();
        }
        // Lo que no vuelve tampoco se vuelve a escribir.
        hot_stack.set(serialize_dev_stack(&saved_of(&pages), &tag));
        let instances = pages.iter().map(|page| page.instance).collect();
        state.pending.clear();
        state.initial = 0;
        state.pending.push_back(Change::Rebuild(pages));
        instances
    }

    /// ¿Quedó navegación en cola para el frame siguiente?
    ///
    /// Un cambio de raíz que espera a otro hilo no pide frames: lo despierta su
    /// barrera, o su plazo.
    pub(crate) fn has_pending(&self) -> bool {
        let state = self.0.borrow();
        match &state.reset {
            Some(reset) => !reset.asleep,
            None => !state.pending.is_empty(),
        }
    }

    /// Quita las páginas restauradas, todavía sin montar, de un dueño anterior:
    /// nunca llegan a ejecutarse. Las montadas siguen; ya no se guardan.
    pub(crate) fn purge_stale(&self) {
        let removed = {
            let Ok(mut state) = self.0.try_borrow_mut() else {
                return;
            };
            let Some(registry) = state.registry() else {
                return;
            };
            let epoch = registry.epoch();
            if epoch == state.epoch {
                return;
            }
            state.epoch = epoch;
            let removed: Vec<Page> = (state.stack)
                .extract_if(.., |page| page.mounted.is_none() && page.epoch != epoch)
                .collect();
            if state.stack.is_empty()
                && !removed.is_empty()
                && state.reset.is_none()
                && let Some(start) = state.start.clone()
            {
                state.pending.push_back(Change::Push(start, String::new()));
            }
            removed
        };
        for page in &removed {
            self.forget_waiting(page.instance);
        }
        // Aunque no quite nada: lo abierto con el dueño anterior ya no se guarda.
        self.publish();
    }

    /// Aplica la cola de cambios; lo llama el frame hook instalado por app.
    ///
    /// Ningún préstamo del estado sigue abierto mientras corre código de la app
    /// (rutas, `blur`, limpiezas): cada paso copia lo que necesita, lo suelta y
    /// revalida después.
    pub(crate) fn process(&self, tree: &mut WidgetTree) -> bool {
        self.purge_stale();
        let (mut budget, root, transition_ms) = {
            let mut state = self.0.borrow_mut();
            let idle = state.pending.is_empty() && state.reset.is_none() && !state.top_waiting();
            if state.processing || idle {
                return false;
            }
            state.processing = true;
            (
                state.pending.len() + MAX_REENTRANT_CHANGES,
                state.app_root,
                state.transition_ms,
            )
        };
        let guard = ProcessingGuard(self);
        let mut applied = false;
        while budget > 0 {
            budget -= 1;
            if self.resetting() {
                applied = true;
                match self.apply_reset(tree) {
                    ResetStep::Next => continue,
                    ResetStep::Wait => break,
                }
            }
            let Some(change) = self.next_change() else {
                // Sin nada más en cola, la visible es una página que esperaba.
                if self.0.borrow().top_waiting() && self.mount_top(tree) {
                    applied = true;
                    continue;
                }
                break;
            };
            // Antes de la transición: un cambio imposible no anima ni publica.
            if !self.can_apply(tree, &change) {
                continue;
            }
            applied = true;
            let restoring = matches!(
                &change,
                Change::Restore(..) | Change::Resume(..) | Change::Rebuild(..)
            );
            let apply = |tree: &mut WidgetTree| self.apply(tree, change);
            if !restoring
                && let (Some(root), Some(milliseconds)) = (root, transition_ms)
                && tree.contains(root)
            {
                let _ = tree.start_view_transition(
                    root,
                    apply,
                    engine::ViewTransitionOptions::default().duration(milliseconds),
                );
            } else {
                apply(tree);
            }
        }
        // Agotó el presupuesto: lo que queda espera, pero no una pantalla vacía.
        if self.0.borrow().top_waiting() && self.mount_top(tree) {
            applied = true;
        }
        drop(guard);
        // Si un cambio cerró la app, la pila vacía no es una navegación.
        if !applied || self.0.borrow().closed {
            return true;
        }
        self.publish();
        // Una página que se montó al volver recibe ya sus valores: el retroceso
        // no espera al frame siguiente para aplicar el cambio.
        let registry = self.0.borrow().registry();
        if let Some(registry) = registry {
            registry.settle(tree);
        }
        true
    }

    /// Publica la pila aplicada: nombres, `nui dev` y capturas.
    fn publish(&self) {
        let (names, names_signal) = {
            let mut state = self.0.borrow_mut();
            let names = state.stack.iter().map(|page| page.name.clone()).collect();
            confirm(&mut state);
            (names, state.names.clone())
        };
        names_signal.set(names);
        #[cfg(debug_assertions)]
        self.publish_dev();
    }

    /// Pila de `nui dev`: lo mismo que guardaría el registro. El tramo desde
    /// la raíz con páginas autorizadas y abiertas con el dueño vigente; desde
    /// la primera que no, nada. Esas páginas tampoco escriben sus valores.
    #[cfg(debug_assertions)]
    fn publish_dev(&self) {
        let (serialized, hot_stack, hidden) = {
            let mut state = self.0.borrow_mut();
            let registry = state.registry();
            let epoch = registry.as_ref().map_or(0, RestorationRegistry::epoch);
            let mut saved = Vec::new();
            let mut hidden = Vec::new();
            let mut cut = state.reset.is_some();
            for page in &mut state.stack {
                let params = page.saved.as_ref().filter(|_| page.epoch == epoch);
                match params {
                    Some(params) if !cut => saved.push(SavedPage {
                        route: page.name.as_str().into(),
                        params: params.clone(),
                        instance: page.instance,
                    }),
                    _ => cut = true,
                }
                if cut && !page.dev_hidden {
                    page.dev_hidden = true;
                    hidden.push(page.instance);
                }
            }
            let serialized = if saved.is_empty() {
                Vec::new()
            } else {
                let tag = (registry.as_ref())
                    .map_or_else(|| NO_REGISTRY.to_owned(), RestorationRegistry::dev_tag);
                serialize_dev_stack(&saved, &tag)
            };
            (serialized, state.hot_stack.clone(), hidden)
        };
        for instance in hidden {
            crate::hot_state::hide_page(instance);
        }
        hot_stack.set(serialized);
    }

    /// Saca el siguiente cambio con el préstamo ya cerrado al volver. Los
    /// primeros forman la pila inicial; los demás son navegación de la app.
    fn next_change(&self) -> Option<Change> {
        let mut state = self.0.borrow_mut();
        let change = state.pending.pop_front()?;
        if state.initial > 0 {
            state.initial -= 1;
        } else if !matches!(change, Change::Resume(..)) {
            state.navigated = Some(state.epoch);
        }
        Some(change)
    }

    /// ¿Tiene `change` un destino al que llegar? Se comprueba antes de tocar
    /// nada: una ruta que no existe conserva la página, su scope y su foco, y no
    /// ejecuta código de la app.
    ///
    /// No es una transacción. Con el destino válido, `replace` cierra la página
    /// actual y después construye la nueva; si esa ruta entra en pánico, la
    /// anterior ya se cerró.
    fn can_apply(&self, tree: &WidgetTree, change: &Change) -> bool {
        let state = self.0.borrow();
        let known = |name: &str| {
            let known = state.routes.contains_key(name);
            #[cfg(debug_assertions)]
            if !known {
                eprintln!("[nui] la ruta {name:?} no existe: se conserva la página actual");
            }
            known
        };
        // El `blur` o la limpieza de un cambio anterior pudo desmontar la app.
        let app_alive = || {
            state.store.is_some()
                && state
                    .app_scope
                    .as_ref()
                    .is_some_and(|scope| !scope.disposed())
                && state.app_root.is_none_or(|root| tree.contains(root))
        };
        match change {
            Change::Push(name, _) | Change::Replace(name, _) => known(name) && app_alive(),
            Change::Pop => state.stack.len() > 1,
            Change::Restore(entries, _) => {
                entries.iter().all(|(name, _)| known(name)) && app_alive()
            }
            Change::Resume(pages) | Change::Rebuild(pages) => {
                pages.iter().all(|page| known(&page.name)) && app_alive()
            }
        }
    }

    fn apply(&self, tree: &mut WidgetTree, change: Change) {
        match change {
            Change::Push(name, params) => self.open(tree, name, params, None, None),
            Change::Pop => {
                self.pop_page(tree, false);
                self.reveal_if_idle(tree);
            }
            Change::Replace(name, params) => {
                let mut panics = FirstPanic::new();
                self.0.borrow_mut().replacing = true;
                panics.run(|| self.pop_page(tree, true));
                self.0.borrow_mut().replacing = false;
                if panics.happened() {
                    return self.finish_later(Change::Push(name, params), panics);
                }
                self.open(tree, name, params, None, None);
            }
            Change::Restore(entries, instances) => {
                let panics = self.pop_all(tree);
                if panics.happened() {
                    return self.finish_later(Change::Restore(entries, instances), panics);
                }
                for (index, (name, params)) in entries.into_iter().enumerate() {
                    self.open(tree, name, params, instances.get(index).copied(), None);
                }
            }
            Change::Rebuild(pages) => {
                let panics = self.pop_all(tree);
                if panics.happened() {
                    return self.finish_later(Change::Rebuild(pages), panics);
                }
                for page in pages {
                    let saved = page.saved.unwrap_or_default();
                    self.open(
                        tree,
                        page.name,
                        page.params,
                        Some(page.instance),
                        Some(saved),
                    );
                }
            }
            Change::Resume(pages) => {
                let panics = self.pop_all(tree);
                if panics.happened() {
                    return self.finish_later(Change::Resume(pages), panics);
                }
                {
                    let mut state = self.0.borrow_mut();
                    // Una limpieza pudo cambiar el dueño: lo de antes no vuelve.
                    let epoch = state.registry().map_or(state.epoch, |r| r.epoch());
                    let (pages, stale): (Vec<Page>, Vec<Page>) =
                        pages.into_iter().partition(|page| page.epoch == epoch);
                    drop(stale);
                    if pages.is_empty()
                        && state.reset.is_none()
                        && let Some(start) = state.start.clone()
                    {
                        state.pending.push_back(Change::Push(start, String::new()));
                    }
                    state.stack.extend(pages);
                    // Ya cuenta para una captura hecha durante el montaje.
                    confirm(&mut state);
                }
                self.reveal_if_idle(tree);
            }
        }
    }

    /// Cierra toda la pila, aunque falle la limpieza de alguna página.
    fn pop_all(&self, tree: &mut WidgetTree) -> FirstPanic {
        let mut panics = FirstPanic::new();
        while self.current().is_some() {
            panics.run(|| self.pop_page(tree, true));
        }
        panics
    }

    /// Al cerrar páginas falló código de la app: propaga ese pánico sin ejecutar más. Si la
    /// app sigue, la pasada siguiente completa el cambio con `rest`; si no, quedaría sin
    /// ninguna página.
    fn finish_later(&self, rest: Change, panics: FirstPanic) {
        let discarded = {
            let mut state = self.0.borrow_mut();
            // Un `reset_to` pedido desde la limpieza, o el cierre de la app, mandan.
            if state.reset.is_some() || state.closed {
                Some(rest)
            } else {
                state.pending.push_front(rest);
                None
            }
        };
        if let Some(Change::Resume(pages) | Change::Rebuild(pages)) = &discarded {
            pages.iter().for_each(|p| self.forget_waiting(p.instance));
        }
        panics.resume();
    }

    /// Un paso de un cambio de raíz: cierra todas las páginas y después ejecuta la
    /// siguiente acción, espera a que se propague lo escrito o abre el destino.
    ///
    /// `reset` sigue puesto hasta el final: así se descarta lo que pidan las limpiezas
    /// y los `blur`. Si una limpieza entra en pánico se cierran igual las demás páginas,
    /// y recién entonces se propaga: nada de la cuenta que entra corre en esa pasada. Si
    /// la app sigue, la siguiente continúa el cambio. Otro pedido cambia el destino.
    fn apply_reset(&self, tree: &mut WidgetTree) -> ResetStep {
        // Una transición en curso todavía pinta la página anterior.
        if let Some(transition) = tree.active_view_transition() {
            tree.skip_view_transition(transition);
        }
        let mut panics = FirstPanic::new();
        loop {
            let page = self.0.borrow_mut().stack.pop();
            let Some(page) = page else { break };
            panics.run(|| self.close_page(tree, page));
        }
        let app_scope = self.0.borrow().app_scope.clone();
        if let Some(app_scope) = app_scope {
            app_scope.prune_disposed_children();
        }
        panics.resume();
        let (barrier, action, settled) = {
            let mut state = self.0.borrow_mut();
            // Una limpieza pudo cerrar la app.
            let Some(reset) = state.reset.as_mut() else {
                return ResetStep::Next;
            };
            if reset.running {
                drop(state);
                self.fail_switch(tree, SwitchFailure::Panicked);
                return ResetStep::Next;
            }
            let barrier = reset.barrier.clone();
            let action = match &barrier {
                Some(_) => None,
                None => reset.clear.pop_front().or_else(|| reset.enter.take()),
            };
            reset.running = action.is_some();
            reset.asleep = false;
            (barrier, action, reset.settled)
        };
        if let Some(barrier) = barrier {
            return self.settle_reset(tree, &barrier);
        }
        if action.is_none() && settled {
            self.finish_reset(tree);
            return ResetStep::Next;
        }
        if let Some(action) = action {
            action();
        }
        // Después de la acción, o de lo que escribieron las limpiezas y quien pidió el
        // cambio.
        let barrier = StateRuntime::new().barrier();
        if let Some(reset) = self.0.borrow_mut().reset.as_mut() {
            reset.running = false;
            reset.barrier = Some(barrier);
        }
        ResetStep::Next
    }

    /// Propaga lo anterior a `barrier`, hasta donde alcance este frame.
    fn settle_reset(&self, tree: &mut WidgetTree, barrier: &Barrier) -> ResetStep {
        let runtime = StateRuntime::new();
        let unsettled = match settle_ui(&runtime, tree, barrier) {
            Settling::Settled => None,
            Settling::OutOfBudget => return ResetStep::Wait,
            Settling::Evaluating => {
                if self.await_evaluation(tree, barrier) {
                    return ResetStep::Wait;
                }
                Some(SwitchFailure::EvaluationStuck)
            }
            _ => Some(SwitchFailure::NotConverged),
        };
        self.stop_waiting(tree);
        let failure = {
            let mut state = self.0.borrow_mut();
            // Un suscriptor pudo cerrar la app.
            let Some(reset) = state.reset.as_mut() else {
                return ResetStep::Next;
            };
            // Si un suscriptor pidió otro cambio, la quitó: no cubre lo que escribió.
            reset.settled = reset.barrier.take().is_some();
            if reset.strict {
                unsettled.or_else(|| match runtime.stale()? {
                    Stale::Stopped => Some(SwitchFailure::StoppedComputed),
                    _ => Some(SwitchFailure::NotConverged),
                })
            } else {
                // El destino de `reset_to` se abre igual.
                if let Some(unsettled) = unsettled {
                    eprintln!(
                        "[nui] reset_to abre su destino con estado sin propagar ({unsettled:?})"
                    );
                }
                None
            }
        };
        if let Some(failure) = failure {
            self.fail_switch(tree, failure);
        }
        ResetStep::Next
    }

    /// Deja sin efecto la entrada a la cuenta nueva y va a la ruta inicial. Lo que
    /// falte limpiar se limpia igual.
    fn fail_switch(&self, tree: &mut WidgetTree, failure: SwitchFailure) {
        self.stop_waiting(tree);
        let enter = {
            let mut state = self.0.borrow_mut();
            state.switch_failure = Some(failure);
            let start = state.start.clone().unwrap_or_default();
            let Some(reset) = state.reset.as_mut() else {
                return;
            };
            eprintln!(
                "[nui] no se abre {:?}: el cambio de cuenta no se completó ({failure:?})",
                reset.route
            );
            reset.route = start;
            reset.strict = false;
            reset.running = false;
            reset.barrier = None;
            // Lo que alcanzó a escribir quien entró en pánico también se propaga.
            reset.settled = failure != SwitchFailure::Panicked;
            reset.enter.take()
        };
        drop(enter);
    }

    /// Espera a que otro hilo termine de evaluar. `false` si se cumplió el plazo.
    fn await_evaluation(&self, tree: &mut WidgetTree, barrier: &Barrier) -> bool {
        let (evaluating, limit, root) = {
            let state = self.0.borrow();
            let reset = state.reset.as_ref();
            (
                reset.and_then(|reset| reset.evaluating),
                state.evaluation_limit,
                state.app_root.or_else(|| tree.root()),
            )
        };
        if let Some((deadline, _)) = evaluating {
            let waiting = Instant::now() < deadline;
            self.set_asleep(waiting);
            return waiting;
        }
        let Some(root) = root.filter(|root| tree.contains(*root)) else {
            return false;
        };
        // Un widget vacío, dueño del despertar: el de la app sigue siendo suyo.
        let deadline = Instant::now() + limit;
        let host = tree.create_widget(Some(root), page_host_style(false), Paint::None);
        let wake = barrier.clone();
        tree.set_on_wake(host, Some(Box::new(move |_, _, _| wake.wake())));
        if tree.schedule_wake(host, deadline).is_err() {
            tree.remove(host);
            return false;
        }
        if let Some(reset) = self.0.borrow_mut().reset.as_mut() {
            reset.evaluating = Some((deadline, host));
        }
        self.set_asleep(true);
        true
    }

    fn set_asleep(&self, asleep: bool) {
        if let Some(reset) = self.0.borrow_mut().reset.as_mut() {
            reset.asleep = asleep;
        }
    }

    fn stop_waiting(&self, tree: &mut WidgetTree) {
        let waiting = (self.0.borrow_mut().reset.as_mut()).and_then(|r| r.evaluating.take());
        if let Some((_, host)) = waiting
            && tree.contains(host)
        {
            tree.remove(host);
        }
    }

    /// Abre el destino: no queda nada por limpiar ni por propagar.
    fn finish_reset(&self, tree: &mut WidgetTree) {
        let reset = self.0.borrow_mut().reset.take();
        if let Some(reset) = reset {
            self.open(tree, reset.route, String::new(), None, None);
        }
    }

    /// Monta la visible si esperaba y no hay más cambios en cola: si los hay,
    /// pueden taparla o quitarla sin que llegue a ejecutarse.
    fn reveal_if_idle(&self, tree: &mut WidgetTree) {
        let ready = {
            let state = self.0.borrow();
            state.pending.is_empty() && state.top_waiting()
        };
        if ready {
            self.purge_stale();
            let _ = self.mount_top(tree);
        }
    }

    /// Abre una página. `instance` es la identidad guardada de una página
    /// restaurada; `None` para una apertura nueva. `authorized` es lo que se
    /// guarda de una página ya validada; `None` para decidirlo aquí.
    fn open(
        &self,
        tree: &mut WidgetTree,
        name: String,
        params: String,
        instance: Option<u64>,
        authorized: Option<Box<str>>,
    ) {
        let (covered, parent, parent_scope, registry) = {
            let state = self.0.borrow();
            if !state.routes.contains_key(&name) {
                return;
            }
            let (Some(app_scope), Some(_)) = (&state.app_scope, &state.store) else {
                return;
            };
            let parent = state
                .app_root
                .unwrap_or_else(|| tree.root().expect("la raíz del árbol de app existe"));
            let covered = state.stack.last().and_then(|page| page.mounted.as_ref());
            let covered = covered.map(|mounted| mounted.host);
            (covered, parent, app_scope.clone(), state.registry())
        };
        if let Some(host) = covered {
            cover(tree, host);
        }
        // El `blur` es código de la app: pudo desmontarla.
        if !tree.contains(parent) || parent_scope.disposed() {
            return;
        }
        // En desarrollo también sin registro: la pila de `nui dev` sigue las
        // mismas reglas.
        let before = registry.as_ref().map_or(0, RestorationRegistry::epoch);
        let saved = match authorized {
            Some(saved) => Some(saved),
            None if registry.is_some() || cfg!(debug_assertions) => {
                self.authorize(&name, &params).ok().map(Into::into)
            }
            None => None,
        };
        // El `blur`, la limpieza o la regla pidieron un `reset_to`: esta página se
        // había pedido antes. No llega a ejecutarse.
        if self.resetting() {
            return;
        }
        // La regla pudo cambiar el dueño: decidió para el anterior.
        let epoch = registry.as_ref().map_or(0, RestorationRegistry::epoch);
        let saved = saved.filter(|_| epoch == before);
        let instance = match instance {
            // Una página nueva nunca repite el número de una restaurada,
            // aunque el reloj haya retrocedido.
            Some(instance) => {
                reserve_instance(instance);
                instance
            }
            None => next_instance(),
        };
        self.0.borrow_mut().stack.push(Page {
            name,
            params,
            instance,
            saved,
            epoch,
            mounted: None,
            dev_hidden: false,
        });
        if !self.mount_top(tree) {
            let _ = self.0.borrow_mut().stack.pop();
        }
    }

    /// Crea la página superior, que todavía no tiene scope ni widgets.
    fn mount_top(&self, tree: &mut WidgetTree) -> bool {
        let (route, parent, parent_scope, store, params, instance) = {
            let state = self.0.borrow();
            let Some(page) = state.stack.last().filter(|page| page.mounted.is_none()) else {
                return false;
            };
            let Some(route) = state.routes.get(&page.name).cloned() else {
                return false;
            };
            let (Some(app_scope), Some(store)) = (&state.app_scope, &state.store) else {
                return false;
            };
            let parent = state
                .app_root
                .unwrap_or_else(|| tree.root().expect("la raíz del árbol de app existe"));
            (
                route,
                parent,
                app_scope.clone(),
                store.clone(),
                page.params.clone(),
                page.instance,
            )
        };
        if !tree.contains(parent) || parent_scope.disposed() {
            return false;
        }
        let scope = parent_scope.child_page(instance);
        // Registradas antes que nada de la página: corren al final.
        #[cfg(debug_assertions)]
        scope.on_release(move || crate::hot_state::release_page(instance));
        crate::restore::forget_on_close(&scope);
        let host = tree.create_widget(Some(parent), page_host_style(false), Paint::None);
        if scope.own_in(tree, host).is_err() {
            tree.remove(host);
            return false;
        }
        // Nada de la app corrió desde el préstamo anterior: es la misma página.
        if let Some(page) = self.0.borrow_mut().stack.last_mut() {
            page.mounted = Some(Mounted {
                scope: scope.clone(),
                host,
            });
        }
        if let Ok(mut ui) = UiContext::new(tree, &scope, host) {
            ui.set_context_store(&store);
            route(&mut ui, params);
        }
        true
    }

    fn pop_page(&self, tree: &mut WidgetTree, allow_root: bool) {
        let page = {
            let mut state = self.0.borrow_mut();
            if state.stack.is_empty() || (!allow_root && state.stack.len() <= 1) {
                return;
            }
            state.stack.pop().expect("hay página superior")
        };
        let mut panics = FirstPanic::new();
        panics.run(|| self.close_page(tree, page));
        // Las limpiezas solo encolan navegación: la pila no cambió. El árbol sí
        // pudo cambiar.
        let (previous, app_scope) = {
            let state = self.0.borrow();
            let previous = state.stack.last().and_then(|page| page.mounted.as_ref());
            (
                previous.map(|mounted| mounted.host),
                state.app_scope.clone(),
            )
        };
        if let Some(host) = previous
            && tree.contains(host)
        {
            let mut style = tree.style(host).clone();
            style.display = engine::taffy::Display::Flex;
            tree.set_style(host, style);
        }
        if let Some(app_scope) = app_scope {
            app_scope.prune_disposed_children();
        }
        // La página se cerró: la pila publicada no puede seguir mostrándola.
        if panics.happened() && !self.0.borrow().closed {
            self.publish();
        }
        panics.resume();
    }

    /// Desmonta una página que ya salió de la pila.
    fn close_page(&self, tree: &mut WidgetTree, page: Page) {
        match page.mounted {
            Some(Mounted { mut scope, .. }) => scope.dismount(tree),
            // Nunca se montó: no hay limpiezas que correr.
            None => self.forget_waiting(page.instance),
        }
    }

    /// Una página que nunca se montó salió de la pila: lo que esperaba se
    /// descarta, como al cerrar una montada.
    fn forget_waiting(&self, instance: u64) {
        #[cfg(debug_assertions)]
        crate::hot_state::release_page(instance);
        let registry = self.0.borrow().registry();
        if let Some(registry) = registry {
            registry.forget_page(instance);
        }
    }
}

/// Copia la pila para las capturas. Sin registro no hace falta.
fn confirm(state: &mut State) {
    if state.reset.is_some() {
        // Las páginas que se van ya no se guardan.
        state.confirmed.clear();
        return;
    }
    if state.registry.is_none() {
        return;
    }
    state.confirmed = (state.stack.iter())
        .map(|page| Confirmed {
            route: page.name.as_str().into(),
            saved: page.saved.clone(),
            instance: page.instance,
            epoch: page.epoch,
            mounted: page.mounted.is_some(),
        })
        .collect();
}

fn saved_of(pages: &[Page]) -> Vec<SavedPage> {
    (pages.iter())
        .map(|page| SavedPage {
            route: page.name.as_str().into(),
            params: page.params.as_str().into(),
            instance: page.instance,
        })
        .collect()
}

/// Oculta la página `host` y le quita el foco si lo tenía.
///
/// Primero se oculta y después se suelta: así el `blur` no puede volver a
/// enfocar otro editor de la página que se está tapando. El foco de un editor
/// ajeno a la página no se toca.
fn cover(tree: &mut WidgetTree, host: WidgetId) {
    if !tree.contains(host) {
        return;
    }
    let had_focus = tree.has_focus_within(host);
    let mut style = tree.style(host).clone();
    style.display = engine::taffy::Display::None;
    tree.set_style(host, style);
    if had_focus {
        tree.set_focus(None);
    }
}

#[cfg(test)]
mod tests {
    use super::{SavedPage, parse_dev_stack, serialize_dev_stack};

    fn no_op_route<'a>(_: &mut crate::UiContext<'a>, _: String) {}

    /// Un clon externo puede seguir pidiendo cambios: no se acumulan.
    #[test]
    fn closing_drops_the_queue_and_later_changes_are_not_stored() {
        let nav = super::Navigator::new();
        nav.route("a", no_op_route);
        nav.start("a");
        assert!(nav.has_pending());
        nav.close();
        assert!(!nav.has_pending());
        nav.push("a");
        nav.push_with("a", "x");
        nav.replace("a");
        nav.restore_pages(vec![("a".into(), String::new(), 1)]);
        assert!(!nav.has_pending());
    }

    fn page(route: &str, params: &str, instance: u64) -> SavedPage {
        SavedPage {
            route: route.into(),
            params: params.into(),
            instance,
        }
    }

    fn same(left: &[SavedPage], right: &[SavedPage]) -> bool {
        left.len() == right.len()
            && left.iter().zip(right).all(|(a, b)| {
                a.route == b.route && a.params == b.params && a.instance == b.instance
            })
    }

    #[test]
    fn navigation_snapshot_round_trips_routes_and_parameters() {
        let pages = vec![
            page("inicio", "", 3),
            page("ajustes", "nota con\n saltos y ñ", 9),
            page("detalle", "nota/42?x=1", 12),
        ];
        let serialized = serialize_dev_stack(&pages, "abc");
        assert!(same(&parse_dev_stack(&serialized, "abc").unwrap(), &pages));
        assert!(parse_dev_stack(&[], "abc").unwrap().is_empty());
    }

    /// Una pila mal formada, de la versión anterior o de otro dueño no vuelve.
    /// Las rutas que ya no existen se descartan al validarla con las reglas.
    #[test]
    fn navigation_snapshot_rejects_malformed_or_removed_routes() {
        let ok = serialize_dev_stack(&[page("inicio", "", 1), page("detalle", "x", 2)], "t");
        assert!(parse_dev_stack(&ok, "otro").is_err(), "otro dueño");
        assert!(
            parse_dev_stack(&ok[..ok.len() - 1], "t").is_err(),
            "sin dueño"
        );
        let old = ["inicio".to_string(), String::new()];
        assert!(parse_dev_stack(&old, "t").is_err(), "formato anterior");
        let mut odd = ok.clone();
        odd.remove(1);
        assert!(parse_dev_stack(&odd, "t").is_err(), "faltan parámetros");
        let repeated = serialize_dev_stack(&[page("inicio", "", 1), page("detalle", "", 1)], "t");
        assert!(
            parse_dev_stack(&repeated, "t").is_err(),
            "instancia repetida"
        );
        let zero = serialize_dev_stack(&[page("inicio", "", 0)], "t");
        assert!(parse_dev_stack(&zero, "t").is_err(), "instancia reservada");

        let nav = super::Navigator::new();
        nav.route("inicio", no_op_route);
        let saved = parse_dev_stack(&ok, "t").unwrap();
        let (accepted, refused) = nav.accept(saved, 0);
        assert_eq!(accepted.len(), 1);
        assert!(matches!(refused, Some((super::Refusal::Unknown, 1))));
    }
}
