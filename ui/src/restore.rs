//! Restauración de estado temporal de la interfaz. **API experimental**.
//!
//! Un [`RestorationRegistry`] pertenece a una app y a una generación: nace
//! antes del montaje y termina con ella. La app declara qué valores participan
//! con [`value`]; nada se registra por su cuenta. Si la app tiene
//! [`Navigator`](crate::nav::Navigator), también vuelve su pila de páginas.
//!
//! ```no_run
//! use engine::state::Signal;
//! use ui::restore::{self, Config, RestorationRegistry};
//!
//! let registry = RestorationRegistry::new(Config::new("pedidos").owner("cuenta-17"));
//! let app = ui::app::App::new("Pedidos")
//!     .restoration(registry.clone())
//!     .root(|ui| {
//!         let tab = Signal::new(0_usize);
//!         restore::value(ui, "pestaña", &tab);
//!         // Montar aquí la vista que usa `tab`.
//!     });
//! # let _ = app;
//! // Más tarde, en la misma generación:
//! let snapshot = registry.capture();
//! // En la siguiente, antes o después de montar:
//! let next = RestorationRegistry::new(Config::new("pedidos").owner("cuenta-17"));
//! if let Some(snapshot) = snapshot {
//!     next.load(snapshot).expect("misma app y mismo dueño");
//! }
//! ```
//!
//! # Identidad
//!
//! Un valor se identifica por la ruta de su [`Scope`] (página, componente,
//! fila, [`with_key`](crate::UiContext::with_key)) y el nombre que escribe la
//! app. Las filas participan si su clave es un entero o una [`StableKey`].
//!
//! Cada `for` de `view!` es un nivel propio: dos listas hermanas pueden usar las
//! mismas claves de fila sin escribir nada más. Una
//! [`KeyedList`](crate::list::KeyedList) a mano, o una función que monta la
//! misma lista dos veces en un scope, necesita un `with_key` por lista.
//!
//! # Reglas
//!
//! * Los valores se aplican al asentar el montaje, no al registrarse: primero
//!   se ven todos los registros y después se decide.
//! * Dos señales distintas con la misma identidad no reciben nada, y el valor
//!   pendiente se descarta para siempre.
//! * Una señal modificada después de registrarla conserva su valor.
//! * Una señal sensible ([`Signal::mark_sensitive`]) ni se captura ni recibe
//!   valores.
//! * Un valor pendiente sin destino pasa a la captura siguiente, hasta
//!   [`MAX_CARRIES`] veces. Cerrar la página o llamar a [`forget`] lo elimina.
//!
//! # Navegación
//!
//! La pila se guarda y se reabre sola: rutas, orden, identidad de cada página y
//! los valores de cada una. Solo se monta la página visible; las demás se montan
//! al volver a ellas.
//!
//! * Una ruta abierta sin parámetros participa sin escribir nada más.
//! * Los parámetros de una ruta **no se guardan** hasta que la app los autoriza
//!   con [`Navigator::restore_with`](crate::nav::Navigator::restore_with).
//! * [`Navigator::no_restore`](crate::nav::Navigator::no_restore) excluye una
//!   ruta: inicio de sesión, recuperación de contraseña, pagos.
//! * Una página que no puede volver corta la pila: vuelven las que tenía debajo
//!   y ninguna de las de encima. Si no queda ninguna, la app empieza en su ruta
//!   inicial.
//!
//! ```no_run
//! use ui::nav::Navigator;
//! use ui::restore::{Config, RestorationRegistry};
//!
//! let nav = Navigator::new();
//! nav.route("inicio", |ui, _| { /* … */ let _ = ui; })
//!     .route("detalle", |ui, id| { /* … */ let _ = (ui, id); })
//!     .route("login", |ui, _| { /* … */ let _ = ui; })
//!     // Solo un número de pedido; cualquier otra cosa no se guarda ni vuelve.
//!     .restore_with("detalle", |id| id.parse::<u32>().ok().map(|id| id.to_string()))
//!     .no_restore("login")
//!     .start("inicio");
//! let registry = RestorationRegistry::new(Config::new("pedidos").owner("cuenta-17"));
//! // `registry.load_bytes(&bytes)` aquí, si hay una captura anterior.
//! let app = ui::app::App::new("Pedidos").navigator(nav).restoration(registry);
//! # let _ = app;
//! ```
//!
//! Es estado de interfaz, no persistencia de negocio: para esta última sigue
//! existiendo [`engine::state::persist`].
//!
//! # Entre procesos
//!
//! [`RestorationRegistry::save_bytes`] convierte el estado en bytes y
//! [`RestorationRegistry::load_bytes`] los lee en otro proceso:
//!
//! ```
//! use ui::restore::{Config, RestorationRegistry};
//!
//! fn registry(account: &str) -> RestorationRegistry {
//!     let config = Config::new("pedidos").version(env!("CARGO_PKG_VERSION"));
//!     RestorationRegistry::new(config.owner(account))
//! }
//! let bytes = registry("cuenta-17").save_bytes().unwrap();
//! assert!(registry("cuenta-17").load_bytes(&bytes).is_ok());
//! // Otra cuenta no recibe nada.
//! assert!(registry("cuenta-18").load_bytes(&bytes).is_err());
//! ```
//!
//! Los bytes no van cifrados ni firmados, y no son un sitio para credenciales.
//! [`Limits`] acota su tamaño.
//!
//! # Android
//!
//! Con [`App::restoration`](crate::app::App::restoration) no hay que escribir
//! nada más: cuando Android guarda el estado de la Activity, el motor le entrega
//! [`RestorationRegistry::save_bytes`], y cuando la recrea, en el mismo proceso
//! o en otro, los bytes se cargan antes de montar la primera página. Ni Java ni
//! JNI. Un cierre deliberado (BACK desde la raíz, `finish`, quitar la tarea)
//! empieza de cero, porque Android no conserva el estado de esa Activity.
//!
//! Si una captura no llegó a pintarse en el arranque anterior (por ejemplo,
//! porque su página falló al construirse), el arranque siguiente la descarta y
//! empieza limpio, en vez de repetir el fallo. Para eso se anota el intento en
//! un archivo mínimo de la app, sin contenido de la captura.
//!
//! Si la cuenta se verifica después de arrancar, [`Config::await_owner`] retiene
//! la captura sin mostrar nada de ella hasta
//! [`RestorationRegistry::confirm_owner`]:
//!
//! ```no_run
//! use ui::restore::{Config, RestorationRegistry};
//!
//! let registry = RestorationRegistry::new(Config::new("pedidos").await_owner());
//! let app = ui::app::App::new("Pedidos").restoration(registry.clone());
//! // Cuando la app confirme la sesión, de forma asíncrona:
//! registry.confirm_owner("cuenta-17"); // o `discard_saved()` si no es válida
//! # let _ = app;
//! ```

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};

use engine::state::Signal;
use engine::tree::WidgetTree;

use crate::scope::WeakScope;
use crate::{Scope, UiContext};

mod codec;
pub(crate) mod editor;
mod focus;
pub(crate) mod platform;
pub(crate) mod scroll;
mod slot;
mod stack;
#[cfg(test)]
mod tests;

pub use codec::{DecodeError, Encoded, Limits, SaveError};
use editor::EditorSlot;
pub(crate) use editor::{EditorAccess, Track};
pub use focus::{FocusPhase, FocusRestore};
pub use scroll::{MAX_ANCHORS, ScrollPhase, ScrollRestore};
pub use slot::RestoreValue;
use slot::{Applied, Kind, Read, SignalSlot, Slot, Value};
pub(crate) use stack::{MAX_INSTANCE, Refusal, SavedPage};

use crate::nav::{Navigator, WeakNavigator};

/// Capturas seguidas que atraviesa un valor cuyo destino nunca se montó.
pub const MAX_CARRIES: u8 = 8;

/// Bytes máximos de la ruta de un scope y de un nombre. Lo que los supera no
/// participa en la restauración.
const MAX_PATH: usize = 4096;
const MAX_ID: usize = 256;

/// Destino de los datos. Un canal no acepta capturas del otro.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Channel {
    /// Estado de la app instalada.
    #[default]
    Production,
    /// Estado de una sesión de desarrollo.
    Development,
}

/// A quién pertenece el estado.
///
/// App, versión, esquema, dueño y canal viajan con la captura y deben coincidir
/// al cargarla.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    app: Box<str>,
    version: Box<str>,
    owner: Box<str>,
    channel: Channel,
    schema: u32,
    limits: Limits,
    /// La captura de la plataforma espera a que se confirme el dueño.
    await_owner: bool,
    /// Los editores con identidad participan solos.
    editors: bool,
    /// Qué vuelve del foco de los editores.
    focus: FocusRestore,
}

impl Config {
    /// `app` identifica la aplicación y no debe cambiar entre ejecuciones.
    #[must_use]
    pub fn new(app: impl Into<String>) -> Self {
        Self {
            app: app.into().into(),
            version: "".into(),
            owner: "".into(),
            channel: Channel::default(),
            schema: 0,
            limits: Limits::default(),
            await_owner: false,
            editors: true,
            focus: FocusRestore::FocusAndKeyboard,
        }
    }

    /// Versión de la aplicación, normalmente `env!("CARGO_PKG_VERSION")`: una
    /// actualización empieza sin estado anterior. Es la protección por omisión
    /// frente a campos que cambiaron de significado o pasaron a ser sensibles.
    #[must_use]
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into().into();
        self
    }

    /// Versión del estado que registra la app. Aumentarla descarta lo guardado
    /// cuando un nombre cambia de significado o un campo pasa a ser sensible.
    ///
    /// Con [`Self::version`] no hace falta. Sirve a quien prefiere conservar el
    /// estado entre actualizaciones y asume avisar de cada cambio.
    #[must_use]
    pub fn schema(mut self, schema: u32) -> Self {
        self.schema = schema;
        self
    }

    /// Tamaños máximos de [`save_bytes`](RestorationRegistry::save_bytes) y
    /// [`load_bytes`](RestorationRegistry::load_bytes).
    #[must_use]
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Dueño del estado, por ejemplo un identificador opaco de la cuenta. Se
    /// guarda con la captura: no usar un correo, un nombre ni un token.
    #[must_use]
    pub fn owner(mut self, owner: impl Into<String>) -> Self {
        self.owner = owner.into().into();
        self
    }

    /// Canal; por omisión, [`Channel::Production`].
    #[must_use]
    pub fn channel(mut self, channel: Channel) -> Self {
        self.channel = channel;
        self
    }

    /// El dueño no se conoce al arrancar: por ejemplo, la app verifica la
    /// sesión de forma asíncrona.
    ///
    /// La captura que entregue la plataforma no se aplica, ni siquiera su pila:
    /// la app arranca en su ruta inicial. Se conserva, también si Android
    /// vuelve a guardar entretanto, hasta que la app llame a
    /// [`RestorationRegistry::confirm_owner`] o a
    /// [`RestorationRegistry::discard_saved`]. Confirmar otro dueño la
    /// rechaza. El dueño no es una prueba de autenticación: la app decide.
    #[must_use]
    pub fn await_owner(mut self) -> Self {
        self.await_owner = true;
        self
    }

    /// Estado de los editores: `true` por omisión.
    ///
    /// Con restauración activa, cada `TextField` y `TextArea` de `view!` con
    /// `key`, y cada editor declarado con [`editor`], guarda su borrador, su
    /// cursor y su selección, salvo los `secure`, los `sensitive`, los
    /// enlazados a una señal sensible y los marcados con `restore: false`.
    /// `false` los deja a todos fuera: solo participan los valores de
    /// [`value`].
    #[must_use]
    pub fn editors(mut self, editors: bool) -> Self {
        self.editors = editors;
        self
    }

    /// Foco de los editores: [`FocusRestore::FocusAndKeyboard`] por omisión.
    ///
    /// Vuelve a enfocarse el editor registrado que tenía el foco, si sigue
    /// participando y nadie enfocó otra cosa ni el usuario actuó mientras se
    /// esperaba. El teclado solo se reabre si estaba visible y la Activity se
    /// recreó sin morir el proceso. Un editor con `restore_focus: false` no lo
    /// recupera nunca. Sin editores ([`Self::editors`]) tampoco hay foco.
    #[must_use]
    pub fn focus(mut self, focus: FocusRestore) -> Self {
        self.focus = focus;
        self
    }
}

impl fmt::Debug for Config {
    /// No muestra el dueño.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("app", &self.app)
            .field("version", &self.version)
            .field("schema", &self.schema)
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}

/// Clave textual de una fila que la app declara estable **y no privada**.
///
/// Una fila con clave `String` conserva su identidad dentro del proceso, pero
/// su texto podría ser un dato de una persona y nunca sale de él. Envolverla
/// autoriza a escribirla en las capturas:
///
/// ```
/// use ui::restore::StableKey;
/// let key = StableKey::new("8c1f0f7e-5d1c-4f0e-9a57-0d5f6f0f2b11");
/// assert_eq!(format!("{key:?}"), "StableKey(..)");
/// ```
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StableKey(Rc<str>);

impl StableKey {
    /// Declara que `key` no cambia entre ejecuciones y puede guardarse.
    #[must_use]
    pub fn new(key: impl Into<Rc<str>>) -> Self {
        Self(key.into())
    }

    /// Texto de la clave.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for StableKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StableKey(..)")
    }
}

/// Estado capturado de una generación.
///
/// Solo contiene textos y valores propios: no retiene la app, sus scopes ni
/// sus señales, y se puede enviar a otro hilo. No se puede copiar, de modo que
/// cada captura se carga una sola vez.
pub struct Snapshot {
    config: Config,
    /// Páginas, de la raíz a la visible.
    stack: Vec<SavedPage>,
    entries: Vec<SavedEntry>,
}

struct SavedEntry {
    path: Box<str>,
    id: Box<str>,
    kind: Kind,
    value: Value,
    /// Capturas que lleva sin encontrar destino.
    carries: u8,
}

impl Snapshot {
    /// Cantidad de valores capturados.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Cantidad de páginas de la pila de navegación.
    #[must_use]
    pub fn pages(&self) -> usize {
        self.stack.len()
    }

    /// Indica si no hay ningún valor ni ninguna página.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.stack.is_empty()
    }
}

impl fmt::Debug for Snapshot {
    /// Solo cantidades: las rutas y los valores son datos de la app.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshot")
            .field("pages", &self.stack.len())
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

/// Motivo por el que no se aceptó una captura. Nada queda cargado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoadError {
    /// La captura es de otra aplicación.
    OtherApp,
    /// La captura es de otro canal.
    OtherChannel,
    /// La captura es de otra versión de la aplicación.
    OtherVersion,
    /// La captura es de otro esquema ([`Config::schema`]).
    OtherSchema,
    /// La captura es de otro dueño.
    OtherOwner,
    /// Los bytes no son una captura válida.
    Invalid(DecodeError),
    /// La generación ya cargó una captura.
    AlreadyLoaded,
    /// La generación terminó.
    Closed,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid(error) => return error.fmt(f),
            Self::OtherVersion => "la captura es de otra versión de la aplicación",
            Self::OtherSchema => "la captura es de otro esquema",
            Self::OtherApp => "la captura es de otra aplicación",
            Self::OtherChannel => "la captura es de otro canal",
            Self::OtherOwner => "la captura es de otro dueño",
            Self::AlreadyLoaded => "esta generación ya cargó una captura",
            Self::Closed => "la generación ya terminó",
        })
    }
}

impl std::error::Error for LoadError {}

/// Resultado de [`value`]. Ignorarlo es válido: la señal funciona igual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Registration {
    /// Participa en la captura y en la restauración.
    Registered,
    /// La app no activó la restauración o su generación terminó.
    Disabled,
    /// Otra señal u otra lista viva usa la misma identidad: ninguna participa.
    Ambiguous,
    /// Está dentro de una fila cuya clave no es un entero ni [`StableKey`], o de
    /// una lista sin identidad propia.
    Unstable,
    /// La señal es sensible: queda excluida.
    Sensitive,
    /// El scope ya se desmontó, o la ruta o el nombre son demasiado largos.
    Rejected,
}

/// Contadores de una generación. No contienen claves ni valores.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stats {
    /// Registros aceptados desde el inicio.
    pub registered: usize,
    /// Registros vigentes.
    pub active: usize,
    /// Valores cargados que esperan destino.
    pub pending: usize,
    /// Registros retirados al desmontar su scope.
    pub retired: usize,
    /// Registros dentro de una fila sin clave estable.
    pub unstable: usize,
    /// Registros rechazados (scope desmontado, ruta o nombre demasiado largos).
    pub rejected: usize,
    /// Veces que una identidad pasó a tener más de una señal.
    pub ambiguous: usize,
    /// Valores incluidos en capturas, con los que siguen sin destino.
    pub captured: usize,
    /// Valores aplicados a una señal.
    pub restored: usize,
    /// Valores descartados porque la señal cambió después de registrarse.
    pub superseded: usize,
    /// Valores descartados porque cambió el tipo.
    pub incompatible: usize,
    /// Exclusiones por sensibilidad, al registrar, capturar o restaurar.
    pub sensitive: usize,
    /// Valores pendientes eliminados por cualquier otro motivo: ambigüedad,
    /// cierre de página, invalidación, cambio de dueño o antigüedad.
    pub discarded: usize,
    /// Registros vigentes que una invalidación dejó fuera.
    pub invalidated: usize,
    /// Valores que una captura acotada omitió por tener un texto mayor que
    /// [`Limits::text`].
    pub oversized: usize,
    /// Valores que una captura acotada omitió por falta de espacio.
    pub omitted: usize,
    /// Valores que las capturas no incluyeron por ser de una página que no se
    /// guarda.
    pub unreachable: usize,
    /// Tamaño de la última captura serializada.
    pub saved_bytes: usize,
    /// Páginas de la última captura.
    pub pages_saved: usize,
    /// Páginas abiertas que la última captura dejó fuera por su ruta, sus
    /// parámetros, el dueño o los límites, o por estar encima de una así.
    pub pages_omitted: usize,
    /// Páginas que volvieron, montadas o a la espera de que se vuelva a ellas.
    pub pages_restored: usize,
    /// Páginas que no volvieron porque una ruta ya no existe.
    pub pages_unknown: usize,
    /// Páginas que no volvieron porque una ruta no se restaura o trae parámetros
    /// sin autorizar.
    pub pages_excluded: usize,
    /// Páginas que no volvieron porque la app rechazó una.
    pub pages_denied: usize,
    /// Capturas recibidas de la plataforma (Android).
    pub platform_received: usize,
    /// Capturas de la plataforma descartadas porque no llegaron a pintarse en
    /// el arranque anterior, o porque no se pudo anotar el intento.
    pub platform_unconfirmed: usize,
    /// Borradores de editores que no se aplicaron porque el modelo cambió.
    pub conflicts: usize,
    /// Cursores y selecciones descartados porque el texto ya era otro.
    pub stale: usize,
    /// Veces que un editor esperó a un [`Hold`].
    pub held: usize,
    /// Scrolls cuya posición guardada quedó aplicada.
    pub scrolls_applied: usize,
    /// De ellos, los que no encontraron ninguna de sus anclas y usaron la
    /// posición guardada.
    pub scrolls_fallback: usize,
    /// Restauraciones de scroll canceladas porque alguien movió el scroll.
    pub scrolls_cancelled: usize,
    /// Restauraciones de scroll descartadas sin aplicar.
    pub scrolls_discarded: usize,
    /// Editores que recuperaron el foco.
    pub focus_restored: usize,
    /// De ellos, los que además reabrieron el teclado.
    pub focus_keyboard: usize,
    /// Focos que no se aplicaron porque el usuario actuó o se enfocó otra
    /// cosa mientras esperaban.
    pub focus_cancelled: usize,
    /// Focos descartados sin aplicar por cualquier otro motivo.
    pub focus_discarded: usize,
}

/// Identidad de un valor. La igualdad compara los textos completos; el hash
/// solo reparte.
#[derive(Clone, PartialEq, Eq)]
struct EntryKey {
    path: Rc<str>,
    id: Rc<str>,
}

impl Hash for EntryKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        #[cfg(test)]
        if tests::COLLIDE.with(Cell::get) {
            return;
        }
        self.path.hash(state);
        self.id.hash(state);
    }
}

impl EntryKey {
    /// ¿Está en el scope `path` o debajo de él?
    fn is_under(&self, path: &str) -> bool {
        is_under(&self.path, path)
    }
}

fn is_under(path: &str, ancestor: &str) -> bool {
    ancestor.is_empty()
        || path
            .strip_prefix(ancestor)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

struct Entry {
    token: u64,
    owner: WeakScope,
    slot: Rc<dyn Slot>,
}

struct Pending {
    kind: Kind,
    value: Value,
    carries: u8,
}

struct Inner {
    config: Config,
    attached: bool,
    loaded: bool,
    closed: bool,
    /// Pila cargada que el navegador todavía no recogió.
    stack: Vec<SavedPage>,
    /// Navegador de la app. Débil: él tampoco retiene el registro.
    navigator: Option<WeakNavigator>,
    /// Hay una captura cargada que aún no llegó a la pantalla.
    restoring: bool,
    /// Se rechazó una captura por inválida o por no ser de esta configuración:
    /// la pila de `nui dev` no la sustituye.
    refused: bool,
    /// Captura de la plataforma que espera a [`RestorationRegistry::confirm_owner`].
    held: Option<Vec<u8>>,
    /// Captura de la plataforma lista para intentar cargarse en el siguiente frame.
    inbox: Option<Vec<u8>>,
    /// Cambia con el dueño o al cerrar: distingue a quién pertenecía un valor
    /// sacado del registro.
    epoch: u64,
    live: HashMap<EntryKey, Vec<Entry>>,
    pending: HashMap<EntryKey, Pending>,
    /// Identidades con valor pendiente y destino registrado. Vacía en reposo.
    queue: VecDeque<EntryKey>,
    next_token: u64,
    /// Listas que coincidieron al montarse, con cuántas hay ahora. Se deciden al
    /// asentar: una reconstrucción monta la nueva antes de soltar la anterior.
    coinciding: Vec<(Rc<str>, Rc<Cell<usize>>)>,
    /// Rutas de listas que estuvieron repetidas. Nada bajo ellas participa.
    repeated: HashSet<Rc<str>>,
    /// Scopes cuyos editores esperan al modelo ([`hold`]), con su número.
    holds: Vec<(u64, Rc<str>)>,
    next_hold: u64,
    /// Editores con valor pendiente que esperan a que se suelte su [`Hold`].
    deferred: Vec<EntryKey>,
    /// Scrolls con una restauración en curso; no los mantiene vivos.
    scrolls: Vec<Weak<scroll::ScrollCell>>,
    /// Un `Hold` terminó: los scrolls que retenía se revisan en el frame.
    scrolls_released: bool,
    /// Scrolls soltados en el frame anterior que aún deben decidir.
    scrolls_deciding: bool,
    /// Editor enfocado y foco que espera aplicarse.
    focus: focus::FocusState,
    stats: Stats,
}

struct Shared {
    inner: RefCell<Inner>,
    settling: Cell<bool>,
}

/// Registro de restauración de una app y una generación. Clonar el handle
/// comparte el registro. Ver la [documentación del módulo](self).
#[derive(Clone)]
pub struct RestorationRegistry(Rc<Shared>);

#[derive(Clone, Default)]
pub(crate) struct WeakRegistry(Weak<Shared>);

impl WeakRegistry {
    pub(crate) fn upgrade(&self) -> Option<RestorationRegistry> {
        self.0.upgrade().map(RestorationRegistry)
    }
}

impl From<Config> for RestorationRegistry {
    fn from(config: Config) -> Self {
        Self::new(config)
    }
}

impl fmt::Debug for RestorationRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("RestorationRegistry")
            .field(&self.stats())
            .finish()
    }
}

/// Textos que una captura acotada copia sin esperar a saber si caben.
const INLINE_TEXT: usize = 64;

/// Valor encontrado al capturar, copiado o solo medido.
struct Found {
    key: EntryKey,
    kind: Kind,
    source: Source,
    carries: u8,
}

enum Source {
    Ready(Value),
    /// Texto de una señal, con su tamaño.
    Live(usize, Rc<dyn Slot>),
    /// Texto que espera destino y, si ya existe, la señal que lo recibirá.
    Pending(usize, Option<Rc<dyn Slot>>),
}

impl Source {
    fn text_len(&self) -> usize {
        match self {
            Self::Ready(value) => value.text_len(),
            Self::Live(len, _) | Self::Pending(len, _) => *len,
        }
    }
}

impl Found {
    fn item(&self) -> codec::Item<'_> {
        codec::Item {
            path: &self.key.path,
            id: &self.key.id,
            value: match &self.source {
                Source::Ready(value) => codec::value_size(self.kind, value),
                Source::Live(len, _) | Source::Pending(len, _) => codec::text_size(self.kind, *len),
            },
            text: self.source.text_len(),
            carried: self.carries > 0,
        }
    }
}

/// Lo que hay detrás de una identidad en un momento dado.
enum Target {
    /// Ningún registro con el scope y la señal vivos.
    None,
    One(Rc<dyn Slot>),
    Ambiguous,
}

/// Pila elegida para una captura.
struct SavedStack {
    pages: Vec<SavedPage>,
    kept: HashSet<String>,
    /// Páginas que esperan a que se vuelva a ellas.
    waiting: HashSet<String>,
    /// Páginas abiertas que quedan fuera.
    omitted: usize,
}

impl SavedStack {
    /// ¿Podrá volver un valor de `path`? Los que no son de una página, sí.
    fn reaches(&self, path: &str) -> bool {
        stack::page_of(path).is_none_or(|page| self.kept.contains(page))
    }
}

/// Reduce registros a su señal. Debe llamarse sin el registro prestado: mirar
/// una señal puede soltar su última referencia y ejecutar código de la app.
fn target(slots: Vec<Rc<dyn Slot>>) -> Target {
    let mut found: Option<Rc<dyn Slot>> = None;
    for slot in slots {
        if !slot.is_alive() {
            continue;
        }
        match &found {
            Some(first) if first.address() != slot.address() => return Target::Ambiguous,
            Some(_) => {}
            None => found = Some(slot),
        }
    }
    found.map_or(Target::None, Target::One)
}

fn mounted_slots(entries: &[Entry]) -> Vec<Rc<dyn Slot>> {
    entries
        .iter()
        .filter(|entry| entry.owner.is_mounted())
        .map(|entry| Rc::clone(&entry.slot))
        .collect()
}

impl Inner {
    fn slots(&self, key: &EntryKey) -> Vec<Rc<dyn Slot>> {
        self.live
            .get(key)
            .map(|entries| mounted_slots(entries))
            .unwrap_or_default()
    }

    fn accepts_load(&self) -> Result<(), LoadError> {
        if self.closed {
            return Err(LoadError::Closed);
        }
        if self.loaded {
            return Err(LoadError::AlreadyLoaded);
        }
        Ok(())
    }

    /// Falla si el registro se cerró o cambió de dueño desde `epoch`.
    fn same_epoch(&self, epoch: u64) -> Result<(), SaveError> {
        match () {
            () if self.closed => Err(SaveError::Closed),
            () if self.epoch != epoch => Err(SaveError::OwnerChanged),
            () => Ok(()),
        }
    }

    /// Elimina los pendientes que cumplan `matches`.
    fn discard_pending(&mut self, matches: impl Fn(&EntryKey) -> bool) {
        let before = self.pending.len();
        self.pending.retain(|key, _| !matches(key));
        // `queue` puede conservar la identidad: asentarla sin valor no hace nada.
        self.stats.discarded += before - self.pending.len();
    }

    /// Deja fuera los registros vigentes que cumplan `matches`. Sus señales no
    /// cambian; para volver a participar hay que registrarlas otra vez.
    fn invalidate_live(&mut self, matches: impl Fn(&EntryKey) -> bool) {
        self.focus.invalidate();
        let mut removed = 0;
        self.live.retain(|key, entries| {
            let keep = !matches(key);
            if !keep {
                removed += entries.len();
            }
            keep
        });
        self.stats.invalidated += removed;
    }

    /// Descarta el estado de las listas que siguen repetidas.
    fn settle_lists(&mut self) {
        for (path, mounted) in std::mem::take(&mut self.coinciding) {
            if mounted.get() < 2 || !self.repeated.insert(Rc::clone(&path)) {
                continue;
            }
            let invalidated = self.stats.invalidated;
            self.discard_pending(|key| key.is_under(&path));
            self.invalidate_live(|key| key.is_under(&path));
            self.stats.ambiguous += self.stats.invalidated - invalidated;
            self.stats.invalidated = invalidated;
        }
    }

    /// Descarta los pendientes de páginas que no están en `pages`.
    fn retain_pages(&mut self, pages: &[SavedPage]) {
        let kept = stack::segments(pages);
        self.discard_pending(|key| {
            stack::page_of(&key.path).is_some_and(|page| !kept.contains(page))
        });
    }

    fn is_held(&self, path: &str) -> bool {
        self.holds.iter().any(|(_, held)| is_under(path, held))
    }

    fn in_repeated_list(&self, path: &str) -> bool {
        !self.repeated.is_empty()
            && path
                .match_indices('/')
                .map(|(end, _)| &path[..end])
                .chain([path])
                .any(|list| self.repeated.contains(list))
    }
}

impl RestorationRegistry {
    /// Registro vacío para una generación. Se entrega a
    /// [`App::restoration`](crate::app::App::restoration).
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self(Rc::new(Shared {
            inner: RefCell::new(Inner {
                config,
                attached: false,
                loaded: false,
                closed: false,
                stack: Vec::new(),
                navigator: None,
                restoring: false,
                refused: false,
                held: None,
                inbox: None,
                epoch: 0,
                live: HashMap::new(),
                pending: HashMap::new(),
                queue: VecDeque::new(),
                next_token: 0,
                coinciding: Vec::new(),
                repeated: HashSet::new(),
                holds: Vec::new(),
                next_hold: 0,
                deferred: Vec::new(),
                scrolls: Vec::new(),
                scrolls_released: false,
                scrolls_deciding: false,
                focus: focus::FocusState::default(),
                stats: Stats::default(),
            }),
            settling: Cell::new(false),
        }))
    }

    /// Contadores de esta generación.
    #[must_use]
    pub fn stats(&self) -> Stats {
        let inner = self.0.inner.borrow();
        Stats {
            active: inner.live.values().map(Vec::len).sum(),
            pending: inner.pending.len(),
            ..inner.stats
        }
    }

    /// Copia el estado vigente. `None` si la generación terminó.
    ///
    /// Incluye los valores cargados que todavía no encontraron destino, para no
    /// perder pantallas que nadie volvió a abrir. No modifica la app y se puede
    /// repetir.
    ///
    /// La pila es la última que terminó de aplicarse: no incluye cambios en cola
    /// ni los aplica. Capturar no ejecuta las funciones de
    /// [`Navigator::restore_with`]; ya corrieron al abrir cada página.
    ///
    /// Copia los textos enteros, sin límite de tamaño. Para serializar, usar
    /// [`Self::save_bytes`] o [`Self::capture_within`].
    #[must_use]
    pub fn capture(&self) -> Option<Snapshot> {
        self.collect(None).ok()
    }

    /// Como [`Self::capture`], sin copiar lo que no cabe en `limits`: un texto
    /// demasiado grande solo se mide. Lo omitido se cuenta en [`Stats`].
    ///
    /// Permite serializar en otro hilo, con [`Snapshot::encode`] y los mismos
    /// límites.
    ///
    /// # Errors
    /// Los de [`SaveError`].
    pub fn capture_within(&self, limits: &Limits) -> Result<Snapshot, SaveError> {
        self.collect(Some(limits))
    }

    /// Captura y serializa el estado vigente, con los límites de
    /// [`Config::limits`].
    ///
    /// Los bytes sirven en otro proceso. **No están cifrados ni autenticados**:
    /// quien los guarda debe protegerlos como cualquier dato de la app.
    ///
    /// # Errors
    /// Si la generación terminó, el dueño cambió mientras tanto o la
    /// configuración no es válida.
    pub fn save_bytes(&self) -> Result<Vec<u8>, SaveError> {
        let limits = self.0.inner.borrow().config.limits;
        let encoded = self.capture_within(&limits)?.encode(&limits)?;
        let mut inner = self.0.inner.borrow_mut();
        inner.stats.oversized += encoded.oversized;
        inner.stats.omitted += encoded.omitted;
        inner.stats.saved_bytes = encoded.bytes.len();
        Ok(encoded.bytes)
    }

    /// Lee los bytes de [`Self::save_bytes`] y deja sus valores a la espera de
    /// sus destinos, como [`Self::load`].
    ///
    /// Un error no impide usar la app: arranca con su estado inicial, y todavía
    /// puede cargar otra captura.
    ///
    /// # Errors
    /// Si los bytes no son válidos o la captura no corresponde a esta app,
    /// versión, esquema, canal y dueño.
    pub fn load_bytes(&self, bytes: &[u8]) -> Result<(), LoadError> {
        let limits = {
            let inner = self.0.inner.borrow();
            inner.accepts_load()?;
            inner.config.limits
        };
        let snapshot = Snapshot::decode(bytes, &limits).map_err(|error| {
            self.0.inner.borrow_mut().refused = true;
            LoadError::Invalid(error)
        })?;
        self.load(snapshot)
    }

    /// Reúne el estado vigente y el que espera destino.
    ///
    /// Con límites hay dos pasadas. La primera copia lo pequeño y solo mide los
    /// textos que pasan de [`INLINE_TEXT`]; con todos los tamaños se decide qué
    /// cabe, y la segunda copia esos textos. Nunca se copia más que el total.
    fn collect(&self, limits: Option<&Limits>) -> Result<Snapshot, SaveError> {
        let inline = limits.map_or(usize::MAX, |_| INLINE_TEXT);
        let (config, epoch, navigator, mut groups) = {
            let mut inner = self.0.inner.borrow_mut();
            if inner.closed {
                return Err(SaveError::Closed);
            }
            inner.settle_lists();
            let groups: Vec<_> = inner
                .live
                .iter()
                .map(|(key, entries)| (key.clone(), mounted_slots(entries)))
                .collect();
            let navigator = inner.navigator.as_ref().and_then(WeakNavigator::upgrade);
            (inner.config.clone(), inner.epoch, navigator, groups)
        };
        let saved = self.saved_stack(navigator.as_ref(), &config, limits, epoch);
        let mut unreachable = 0;
        if let Some(saved) = &saved {
            groups.retain(|(key, _)| {
                let keep = saved.reaches(&key.path);
                unreachable += usize::from(!keep);
                keep
            });
        }
        // Orden de identidad: el primer editor de cada señal lleva el texto.
        groups.sort_unstable_by(|a, b| (&a.0.path, &a.0.id).cmp(&(&b.0.path, &b.0.id)));
        // Señales que ya viajan como valores propios: sus editores solo guardan
        // cursor y selección.
        let mut carriers: HashSet<usize> = (groups.iter())
            .filter_map(|(_, slots)| match target(slots.clone()) {
                Target::One(slot) if slot.linked().is_none() && !slot.is_sensitive() => {
                    Some(slot.address())
                }
                _ => None,
            })
            .collect();
        let mut found = Vec::with_capacity(groups.len());
        let pending_source = |value: &Value, slot| match value.text_len() {
            len if len > inline => Source::Pending(len, slot),
            _ => Source::Ready(value.clone()),
        };
        let (mut sensitive, mut expired) = (0, 0);
        let mut unmounted = HashSet::new();
        for (key, slots) in &groups {
            let slot = match target(slots.clone()) {
                Target::One(slot) => slot,
                Target::Ambiguous => continue,
                Target::None => {
                    unmounted.insert(key);
                    continue;
                }
            };
            let kind = slot.kind();
            let linked = slot.linked();
            let elsewhere = linked.is_some_and(|address| carriers.contains(&address));
            let read = slot.read_with(inline, elsewhere);
            // Solo reserva la señal el editor que de verdad lleva su texto.
            if let Some(address) = linked
                && (matches!(&read, Read::Large { .. }) || read.carries_text())
            {
                carriers.insert(address);
            }
            let (source, untouched) = match read {
                Read::Sensitive => {
                    sensitive += 1;
                    continue;
                }
                Read::Dead => continue,
                Read::Value { value, untouched } => (Source::Ready(value), untouched),
                Read::Large { len, untouched } => (Source::Live(len, Rc::clone(&slot)), untouched),
            };
            // Aún sin asentar: el valor que importa es el pendiente.
            let inner = self.0.inner.borrow();
            let source = match inner.pending.get(key) {
                Some(pending) if untouched && pending.kind == kind => {
                    pending_source(&pending.value, Some(slot))
                }
                _ => source,
            };
            found.push(Found {
                key: key.clone(),
                kind,
                source,
                carries: 0,
            });
        }
        {
            let mut inner = self.0.inner.borrow_mut();
            inner.same_epoch(epoch)?;
            for (key, pending) in &inner.pending {
                if let Some(saved) = &saved {
                    if !saved.reaches(&key.path) {
                        unreachable += usize::from(!inner.live.contains_key(key));
                        continue;
                    }
                    // Su página está en la pila y todavía no se montó: no es un
                    // valor perdido, así que no envejece.
                    if stack::is_in(&saved.waiting, &key.path) {
                        found.push(Found {
                            key: key.clone(),
                            kind: pending.kind,
                            source: pending_source(&pending.value, None),
                            carries: pending.carries,
                        });
                        continue;
                    }
                }
                if inner.live.contains_key(key) && !unmounted.contains(&key) {
                    continue;
                }
                if pending.carries < MAX_CARRIES {
                    found.push(Found {
                        key: key.clone(),
                        kind: pending.kind,
                        source: pending_source(&pending.value, None),
                        carries: pending.carries + 1,
                    });
                } else {
                    expired += 1;
                }
            }
            inner.stats.discarded += expired;
            // Un solo foco: el del editor enfocado ahora gana al que esperaba.
            if let Some((key, value)) = inner.focus_entry()
                && saved.as_ref().is_none_or(|saved| saved.reaches(&key.path))
            {
                found.retain(|found| !found.kind.is_focus());
                found.push(Found {
                    key,
                    kind: focus::KIND,
                    source: Source::Ready(value),
                    carries: 0,
                });
            }
        }
        // Orden estable: dos capturas del mismo estado son iguales.
        found.sort_unstable_by(|a, b| (&a.key.path, &a.key.id).cmp(&(&b.key.path, &b.key.id)));
        let (stack, pages_omitted) = match saved {
            Some(saved) => (saved.pages, saved.omitted),
            None => (Vec::new(), 0),
        };
        let (mut oversized, mut omitted) = (0, 0);
        let mut room = usize::MAX;
        if let Some(limits) = limits {
            found.retain(|found| {
                let fits = codec::admissible(limits, found.kind, found.source.text_len());
                oversized += usize::from(!fits);
                fits
            });
            let items: Vec<_> = found.iter().map(Found::item).collect();
            let keep = codec::select(&config, limits, &stack, &items)?;
            let before = found.len();
            let mut keep = keep.into_iter();
            found.retain(|_| keep.next() == Some(true));
            omitted = before - found.len();
            room = limits.total;
        }
        let mut entries = Vec::with_capacity(found.len());
        for Found {
            key,
            kind,
            source,
            carries,
        } in found
        {
            // Entre las dos pasadas, otro hilo pudo cambiar o marcar la señal.
            let max = limits.map_or(room, |limits| limits.text.min(room));
            let value = match source {
                Source::Ready(value) => value,
                Source::Live(_, slot) => match slot.read(max) {
                    Read::Value { value, .. } => value,
                    Read::Large { .. } => {
                        omitted += 1;
                        continue;
                    }
                    Read::Sensitive => {
                        sensitive += 1;
                        continue;
                    }
                    Read::Dead => continue,
                },
                Source::Pending(_, slot) => {
                    if slot.is_some_and(|slot| slot.is_sensitive()) {
                        sensitive += 1;
                        continue;
                    }
                    match self.0.inner.borrow().pending.get(&key) {
                        Some(pending) => pending.value.clone(),
                        None => continue,
                    }
                }
            };
            room = room.saturating_sub(value.text_len());
            entries.push(SavedEntry {
                path: (&*key.path).into(),
                id: (&*key.id).into(),
                kind,
                value,
                carries,
            });
        }
        let mut inner = self.0.inner.borrow_mut();
        // Una lectura pudo ejecutar código de la app que cerró el registro o
        // cambió el dueño: esa captura ya no le corresponde a nadie.
        inner.same_epoch(epoch)?;
        inner.stats.sensitive += sensitive;
        inner.stats.oversized += oversized;
        inner.stats.omitted += omitted;
        inner.stats.captured += entries.len();
        inner.stats.unreachable += unreachable;
        inner.stats.pages_saved = stack.len();
        inner.stats.pages_omitted = pages_omitted;
        Ok(Snapshot {
            config,
            stack,
            entries,
        })
    }

    /// La pila que va en una captura. `None` si no la gestiona el registro: la
    /// app no tiene navegador, o una prueba la reconstruye a mano.
    fn saved_stack(
        &self,
        navigator: Option<&Navigator>,
        config: &Config,
        limits: Option<&Limits>,
        epoch: u64,
    ) -> Option<SavedStack> {
        let live = match navigator {
            Some(navigator) if !navigator.is_managed() => return None,
            Some(navigator) => Some(navigator.saved_pages(epoch)),
            None => None,
        };
        // Lo cargado que aún no llegó al navegador vale más que su pila inicial.
        let loaded = {
            let inner = self.0.inner.borrow();
            let replaces = navigator.is_none_or(|navigator| !navigator.has_navigated(epoch));
            (replaces && !inner.stack.is_empty()).then(|| inner.stack.clone())
        };
        let (mut pages, waiting, total) = match (loaded, live) {
            (Some(pages), _) => {
                let (waiting, total) = (stack::segments(&pages), pages.len());
                (pages, waiting, total)
            }
            (None, Some((pages, total))) => {
                let waiting = pages.iter().filter(|(_, mounted)| !mounted);
                let waiting = stack::segments(waiting.map(|(page, _)| page));
                let pages = pages.into_iter().map(|(page, _)| page).collect();
                (pages, waiting, total)
            }
            (None, None) => return None,
        };
        if let Some(limits) = limits {
            pages.truncate(codec::fit_stack(config, limits, &pages));
        }
        Some(SavedStack {
            kept: stack::segments(&pages),
            omitted: total - pages.len(),
            pages,
            waiting,
        })
    }

    /// Deja los valores de `snapshot` a la espera de sus destinos. Se aplican
    /// al terminar el montaje o en el siguiente frame.
    ///
    /// Si se carga antes de montar, la pila reemplaza a la inicial y la primera
    /// pantalla ya es la restaurada. Después de montar (por ejemplo, porque la
    /// cuenta se conoció tarde), la reemplaza en el siguiente frame junto con lo
    /// que estuviera en cola, salvo que la app ya haya navegado: entonces manda
    /// lo que hizo y la pila guardada se descarta.
    ///
    /// # Errors
    /// Si la captura no es de esta app, versión, esquema, canal y dueño, si ya se
    /// cargó otra o si la generación terminó.
    pub fn load(&self, snapshot: Snapshot) -> Result<(), LoadError> {
        let mut inner = self.0.inner.borrow_mut();
        let inner = &mut *inner;
        inner.accepts_load()?;
        let (own, other) = (&inner.config, &snapshot.config);
        let mismatch = match () {
            () if own.app != other.app => Some(LoadError::OtherApp),
            () if own.channel != other.channel => Some(LoadError::OtherChannel),
            () if own.version != other.version => Some(LoadError::OtherVersion),
            () if own.schema != other.schema => Some(LoadError::OtherSchema),
            () if own.owner != other.owner => Some(LoadError::OtherOwner),
            () => None,
        };
        if let Some(error) = mismatch {
            inner.refused = true;
            return Err(error);
        }
        inner.loaded = true;
        inner.restoring = true;
        inner.stack = snapshot.stack;
        inner.pending.reserve(snapshot.entries.len());
        // Las entradas vienen ordenadas por ruta: las seguidas comparten texto.
        let mut last_path: Option<Rc<str>> = None;
        for saved in snapshot.entries {
            let path = match &last_path {
                Some(path) if **path == *saved.path => Rc::clone(path),
                _ => saved.path.into(),
            };
            last_path = Some(Rc::clone(&path));
            let key = EntryKey {
                path,
                id: saved.id.into(),
            };
            if inner.in_repeated_list(&key.path) {
                inner.stats.discarded += 1;
                continue;
            }
            if saved.kind.is_focus() {
                if inner.config.focus == FocusRestore::Off || !inner.config.editors {
                    inner.stats.focus_discarded += 1;
                    continue;
                }
                inner.focus.loaded(key.clone());
            }
            if inner.live.contains_key(&key) {
                inner.queue.push_back(key.clone());
            }
            inner.pending.insert(
                key,
                Pending {
                    kind: saved.kind,
                    value: saved.value,
                    carries: saved.carries,
                },
            );
        }
        Ok(())
    }

    /// Elimina todos los valores que esperan destino. El estado vivo sigue
    /// participando en las capturas, y la pila de páginas no cambia.
    pub fn discard_pending(&self) {
        self.0.inner.borrow_mut().discard_pending(|_| true);
    }

    /// Cambia el dueño del estado, por ejemplo al cerrar sesión.
    ///
    /// Elimina los valores pendientes y deja fuera todos los registros
    /// vigentes: sus señales aún pueden mostrar datos del dueño anterior. La
    /// app debe reconstruir esa interfaz, y lo que registre desde entonces
    /// pertenece al nuevo.
    ///
    /// Lo mismo vale para la navegación: las páginas restauradas que aún no se
    /// habían montado desaparecen sin ejecutarse, y las ya montadas siguen a la
    /// vista pero no se guardan. La app debe llevar al usuario a una pantalla
    /// propia del nuevo dueño.
    ///
    /// Una captura ya entregada no se puede revocar, pero
    /// solo la acepta un registro con el dueño anterior.
    pub fn change_owner(&self, owner: impl Into<String>) {
        let mut inner = self.0.inner.borrow_mut();
        inner.discard_pending(|_| true);
        inner.invalidate_live(|_| true);
        inner.config.owner = owner.into().into();
        inner.loaded = false;
        inner.restoring = false;
        inner.stack = Vec::new();
        inner.epoch += 1;
        drop(inner);
        // Lo de la cuenta anterior no se aplica ni a un scroll que espera.
        self.discard_scrolls("");
    }

    /// Confirma el dueño cuando se conoce después de arrancar
    /// ([`Config::await_owner`]).
    ///
    /// Equivale a [`Self::change_owner`] y, además, aplica la captura retenida
    /// en el frame siguiente si es de este dueño: su pila sustituye a la actual,
    /// incluida la que la app abriera mientras verificaba la sesión. Si es de
    /// otro, se descarta sin ejecutar nada de ella. Lo que la app registrara
    /// antes deja de participar.
    pub fn confirm_owner(&self, owner: impl Into<String>) {
        self.change_owner(owner);
        let mut inner = self.0.inner.borrow_mut();
        inner.config.await_owner = false;
        inner.inbox = inner.held.take();
    }

    /// Descarta la captura retenida por [`Config::await_owner`], por ejemplo
    /// porque la sesión no es válida. Lo que la app registre desde ahora sigue
    /// participando.
    pub fn discard_saved(&self) {
        let mut inner = self.0.inner.borrow_mut();
        inner.config.await_owner = false;
        if inner.held.take().is_some() {
            inner.refused = true;
        }
        drop(inner);
        self.discard_scrolls("");
    }

    /// ¿Espera una captura de la plataforma a que se confirme el dueño?
    #[must_use]
    pub fn awaits_owner(&self) -> bool {
        let inner = self.0.inner.borrow();
        inner.config.await_owner && !inner.closed
    }

    /// Bytes de la plataforma: se cargan, o se retienen si falta el dueño.
    pub(crate) fn receive_platform(&self, bytes: Vec<u8>) {
        let mut inner = self.0.inner.borrow_mut();
        if inner.closed {
            return;
        }
        inner.stats.platform_received += 1;
        if inner.config.await_owner {
            inner.held = Some(bytes);
        } else {
            inner.inbox = Some(bytes);
        }
    }

    /// Captura de la plataforma lista para cargarse.
    pub(crate) fn take_inbox(&self) -> Option<Vec<u8>> {
        let mut inner = self.0.inner.borrow_mut();
        if inner.closed {
            None
        } else {
            inner.inbox.take()
        }
    }

    /// La captura de la plataforma no se carga: tampoco la de `nui dev`.
    pub(crate) fn refuse_platform(&self) {
        let mut inner = self.0.inner.borrow_mut();
        inner.refused = true;
        inner.stats.platform_unconfirmed += 1;
    }

    /// Bytes para entregar a la plataforma cuando guarda. Vacío si no hay nada
    /// que guardar o la generación terminó. Una captura retenida se entrega
    /// tal cual: todavía no se sabe de quién es.
    pub(crate) fn platform_bytes(&self) -> Vec<u8> {
        if let Some(held) = (self.0.inner.borrow().held.as_ref()).filter(|_| self.awaits_owner()) {
            return held.clone();
        }
        self.save_bytes().unwrap_or_default()
    }

    /// Termina la generación: libera todo y deja de aceptar registros y
    /// capturas. La app lo hace al destruirse.
    pub fn close(&self) {
        // Puede correr durante un panic: nunca debe provocar otro.
        let Ok(mut inner) = self.0.inner.try_borrow_mut() else {
            return;
        };
        if inner.closed {
            return;
        }
        inner.discard_pending(|_| true);
        inner.invalidate_live(|_| true);
        inner.closed = true;
        inner.stack = Vec::new();
        inner.held = None;
        inner.inbox = None;
        inner.navigator = None;
        inner.epoch += 1;
        inner.live = HashMap::new();
        inner.pending = HashMap::new();
        inner.queue = VecDeque::new();
        inner.holds = Vec::new();
        inner.deferred = Vec::new();
    }

    /// Vincula el registro a la raíz de una app. `false` si ya tiene otra.
    pub(crate) fn attach(&self, scope: &Scope) -> bool {
        {
            let mut inner = self.0.inner.borrow_mut();
            if inner.attached || inner.closed {
                eprintln!(
                    "[ui] el registro de restauración ya se usó en otra app; \
                     esta arranca sin restauración"
                );
                return false;
            }
            inner.attached = true;
        }
        scope.attach_restoration(self.downgrade());
        true
    }

    /// ¿Sigue en curso la restauración de una captura cargada?
    ///
    /// Es `true` desde que se carga hasta que la primera pantalla se montó, se
    /// pintó y recibió sus valores. Si la app falla entre medias, nunca llega a
    /// ser `false`: quien guarde los bytes puede anotar el intento antes de
    /// arrancar, borrarlo cuando esto termine y empezar de cero si al arrancar
    /// encuentra la nota. Sigue en `true` si la generación terminó antes, por
    /// ejemplo por un panic. El motor no recuerda nada entre procesos por sí
    /// solo.
    #[must_use]
    pub fn is_restoring(&self) -> bool {
        self.0.inner.borrow().restoring
    }

    /// Identificador de la app ([`Config::new`]).
    pub(crate) fn app_id(&self) -> String {
        self.0.inner.borrow().config.app.to_string()
    }

    /// ¿Queda una pila cargada que el navegador no recogió?
    pub(crate) fn has_stack(&self) -> bool {
        !self.0.inner.borrow().stack.is_empty()
    }

    /// ¿Hay una captura de la plataforma por cargar?
    pub(crate) fn has_inbox(&self) -> bool {
        self.0.inner.borrow().inbox.is_some()
    }

    /// La pantalla se pintó y se asentó sin fallar.
    pub(crate) fn confirm(&self) {
        let mut inner = self.0.inner.borrow_mut();
        if inner.restoring && inner.stack.is_empty() {
            inner.restoring = false;
        }
    }

    /// Distingue a qué dueño pertenece una página abierta.
    pub(crate) fn epoch(&self) -> u64 {
        self.0.inner.borrow().epoch
    }

    /// ¿Rechazó esta generación una captura? Ni la pila de `nui dev` ocupa su
    /// lugar.
    #[cfg(debug_assertions)]
    pub(crate) fn refused_capture(&self) -> bool {
        let inner = self.0.inner.borrow();
        // Una captura retenida o por cargar tampoco cede su lugar.
        inner.refused || inner.held.is_some() || inner.inbox.is_some()
    }

    /// Huella de app, canal, versión, esquema y dueño vigentes. La pila de
    /// `nui dev` la lleva para volver solo a la misma configuración. No es
    /// cifrado: evita escribir el dueño tal cual en el archivo de desarrollo.
    #[cfg(debug_assertions)]
    pub(crate) fn dev_tag(&self) -> String {
        let inner = self.0.inner.borrow();
        let config = &inner.config;
        let channel = match config.channel {
            Channel::Production => "p",
            Channel::Development => "d",
        };
        let schema = config.schema.to_string();
        let parts = [
            &*config.app,
            &*config.version,
            &*config.owner,
            channel,
            &schema,
        ];
        // FNV-1a de 64 bits: estable entre compilaciones y procesos.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for part in parts {
            for byte in part.bytes().chain([0]) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        format!("{hash:016x}")
    }

    /// Las capturas incluyen desde ahora la pila de `navigator`.
    pub(crate) fn attach_navigator(&self, navigator: &Navigator) {
        self.0.inner.borrow_mut().navigator = Some(navigator.downgrade());
    }

    /// Entrega la pila cargada, una sola vez.
    pub(crate) fn take_stack(&self) -> Option<Vec<SavedPage>> {
        let mut inner = self.0.inner.borrow_mut();
        (!inner.stack.is_empty()).then(|| std::mem::take(&mut inner.stack))
    }

    /// Cierra el reparto de una pila cargada: vuelven `accepted` y lo que
    /// esperaban las demás páginas se descarta.
    pub(crate) fn stack_settled(&self, accepted: &[SavedPage], refused: Option<(Refusal, usize)>) {
        let mut inner = self.0.inner.borrow_mut();
        inner.retain_pages(accepted);
        let stats = &mut inner.stats;
        stats.pages_restored += accepted.len();
        if let Some((refusal, pages)) = refused {
            *match refusal {
                Refusal::Unknown => &mut stats.pages_unknown,
                Refusal::Excluded => &mut stats.pages_excluded,
                Refusal::Denied => &mut stats.pages_denied,
            } += pages;
        }
    }

    /// Una página que nunca se montó salió de la pila.
    pub(crate) fn forget_page(&self, instance: u64) {
        let page = crate::identity::page_segment(instance);
        (self.0.inner.borrow_mut()).discard_pending(|key| key.is_under(&page));
    }

    pub(crate) fn downgrade(&self) -> WeakRegistry {
        WeakRegistry(Rc::downgrade(&self.0))
    }

    fn register<T: RestoreValue>(
        &self,
        scope: &Scope,
        id: &str,
        signal: &Signal<T>,
    ) -> Registration {
        // Esos prefijos son de los editores, los scrolls y el foco.
        if id.starts_with(editor::PREFIX)
            || id.starts_with(scroll::PREFIX)
            || id.starts_with(focus::PREFIX)
        {
            self.0.inner.borrow_mut().stats.rejected += 1;
            return Registration::Rejected;
        }
        self.register_slot(scope, id, || Rc::new(SignalSlot::new(signal)))
    }

    /// Registra un editor con el nombre `key` dentro del scope.
    fn register_editor(
        &self,
        scope: &Scope,
        key: &str,
        editor: Rc<dyn EditorAccess>,
        area: bool,
        model: Option<&Signal<String>>,
    ) -> Registration {
        if !self.0.inner.borrow().config.editors {
            return Registration::Disabled;
        }
        let id = format!("{}{key}", editor::PREFIX);
        self.register_slot(scope, &id, || Rc::new(EditorSlot::new(editor, area, model)))
    }

    fn register_slot(
        &self,
        scope: &Scope,
        id: &str,
        slot: impl FnOnce() -> Rc<dyn Slot>,
    ) -> Registration {
        let path = restorable_path(scope);
        let mut inner = self.0.inner.borrow_mut();
        if inner.closed {
            return Registration::Disabled;
        }
        let Some(path) = path else {
            inner.stats.unstable += 1;
            return Registration::Unstable;
        };
        if scope.disposed() || path.len() > MAX_PATH || id.len() > MAX_ID {
            inner.stats.rejected += 1;
            return Registration::Rejected;
        }
        if inner.in_repeated_list(&path) {
            inner.stats.ambiguous += 1;
            return Registration::Ambiguous;
        }
        let key = EntryKey {
            path,
            id: id.into(),
        };
        // Solo hay otros registros si la identidad está repetida.
        let others = inner.slots(&key);
        drop(inner);
        let slot = slot();
        let address = slot.address();
        let before = target(others);
        let sensitive = slot.is_sensitive();

        let mut inner = self.0.inner.borrow_mut();
        if inner.closed {
            return Registration::Disabled;
        }
        let token = inner.next_token;
        inner.next_token += 1;
        inner.stats.registered += 1;
        let entry = Entry {
            token,
            owner: scope.downgrade(),
            slot,
        };
        let ambiguous = match before {
            // Lo que hubiera ya no tiene señal o scope vivos: se reemplaza.
            Target::None => {
                let dead = inner.live.remove(&key).map_or(0, |entries| entries.len());
                inner.stats.retired += dead;
                false
            }
            Target::One(other) => {
                let distinct = other.address() != address;
                inner.stats.ambiguous += usize::from(distinct);
                distinct
            }
            Target::Ambiguous => true,
        };
        match inner.live.get_mut(&key) {
            Some(entries) => entries.push(entry),
            None => {
                inner.live.insert(key.clone(), vec![entry]);
            }
        }
        inner.focus.revision = inner.focus.revision.wrapping_add(1);
        if sensitive {
            inner.stats.sensitive += 1;
            // El valor guardado es de un campo que hoy está protegido.
            let removed = inner.pending.remove(&key).is_some();
            inner.stats.discarded += usize::from(removed);
            inner.discard_focus_of(&key);
        } else if inner.pending.contains_key(&key) {
            inner.queue.push_back(key.clone());
        }
        drop(inner);

        let registry = self.downgrade();
        scope.on_cleanup(move || {
            if let Some(registry) = registry.upgrade() {
                registry.retire(&key, token);
            }
        });
        if ambiguous {
            Registration::Ambiguous
        } else if sensitive {
            Registration::Sensitive
        } else {
            Registration::Registered
        }
    }

    /// Se montó otra lista con la identidad `path`; `mounted` dice cuántas hay.
    pub(crate) fn repeated_list(&self, path: Rc<str>, mounted: Rc<Cell<usize>>) {
        let mut inner = self.0.inner.borrow_mut();
        if !inner.closed {
            inner.coinciding.push((path, mounted));
        }
    }

    fn retire(&self, key: &EntryKey, token: u64) {
        let mut inner = self.0.inner.borrow_mut();
        let Some(entries) = inner.live.get_mut(key) else {
            return;
        };
        let Some(index) = entries.iter().position(|entry| entry.token == token) else {
            return;
        };
        entries.swap_remove(index);
        if entries.is_empty() {
            inner.live.remove(key);
        }
        inner.stats.retired += 1;
        inner.focus.invalidate();
    }

    /// Aplica los valores pendientes cuyo destino ya se registró. Devuelve si
    /// quedó trabajo para otro frame.
    ///
    /// Una pasada atiende solo lo que había al empezar: lo que registre un
    /// callback espera a la siguiente.
    pub(crate) fn settle(&self, tree: &mut WidgetTree) -> bool {
        self.track_focus(tree);
        let deciding = self.release_scrolls(tree);
        let budget = {
            let mut inner = self.0.inner.borrow_mut();
            if !inner.coinciding.is_empty() {
                inner.settle_lists();
            }
            // Primero los valores propios, después los editores que traen su
            // texto y al final los que solo traen cursor: estos se comparan
            // con el texto que ya dejaron los anteriores.
            if inner.queue.len() > 1 {
                let inner = &mut *inner;
                let order =
                    |key: &EntryKey| match inner.pending.get(key) {
                        Some(pending) if pending.kind.is_editor() => {
                            if pending.value.text_len() > 0 { 1 } else { 2 }
                        }
                        _ => 0,
                    };
                inner.queue.make_contiguous().sort_by_key(order);
            }
            inner.queue.len()
        };
        if self.0.settling.get() {
            return deciding;
        }
        if budget == 0 {
            self.settle_focus(tree);
            return deciding;
        }
        self.0.settling.set(true);
        struct Settling<'a>(&'a Cell<bool>);
        impl Drop for Settling<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let guard = Settling(&self.0.settling);
        for _ in 0..budget {
            if !self.settle_next(tree) {
                break;
            }
        }
        // Después de los valores y los borradores: un editor enfocado ya no
        // acepta el suyo.
        self.settle_focus(tree);
        drop(guard);
        deciding || !self.0.inner.borrow().queue.is_empty()
    }

    /// Atiende una identidad. `false` si ya no quedan.
    fn settle_next(&self, tree: &mut WidgetTree) -> bool {
        let (key, slots) = {
            let mut inner = self.0.inner.borrow_mut();
            // El callback anterior pudo montar otra lista igual.
            inner.settle_lists();
            let Some(key) = inner.queue.pop_front() else {
                return false;
            };
            // Un editor cuyo modelo todavía no se conoce espera a su `Hold`.
            let editor = inner.pending.get(&key).is_some_and(|p| p.kind.is_editor());
            if editor && inner.is_held(&key.path) {
                if !inner.deferred.contains(&key) {
                    inner.deferred.push(key);
                    inner.stats.held += 1;
                }
                return true;
            }
            let slots = inner.slots(&key);
            (key, slots)
        };
        // Sin el registro prestado desde aquí: aplicar ejecuta código de la app.
        let slot = match target(slots) {
            // El destino se desmontó: el valor espera a que vuelva.
            Target::None => return true,
            Target::One(slot) => slot,
            Target::Ambiguous => {
                let mut inner = self.0.inner.borrow_mut();
                let removed = inner.pending.remove(&key).is_some();
                inner.stats.discarded += usize::from(removed);
                return true;
            }
        };
        let (pending, epoch) = {
            let mut inner = self.0.inner.borrow_mut();
            let Some(pending) = inner.pending.remove(&key) else {
                return true;
            };
            (pending, inner.epoch)
        };
        let applied = if pending.kind == slot.kind() {
            slot.apply(&pending.value, tree)
        } else {
            Applied::Incompatible
        };
        // Una señal restaurada que muestran editores: la ven sin pasar por su
        // `on_change`, que la trataría como una edición.
        if applied == Applied::Restored && !pending.kind.is_editor() {
            let address = slot.address();
            let followers: Vec<Rc<dyn Slot>> = (self.0.inner.borrow().live.values())
                .flat_map(|entries| mounted_slots(entries))
                .filter(|follower| follower.linked() == Some(address))
                .collect();
            for follower in followers {
                follower.follow_model(tree);
            }
        }
        let mut inner = self.0.inner.borrow_mut();
        match applied {
            Applied::Restored => inner.stats.restored += 1,
            Applied::Superseded => inner.stats.superseded += 1,
            Applied::Sensitive => inner.stats.sensitive += 1,
            Applied::Incompatible => inner.stats.incompatible += 1,
            Applied::Conflict => inner.stats.conflicts += 1,
            Applied::Stale => inner.stats.stale += 1,
            // La señal murió entre medias: el valor espera otro registro.
            Applied::Dead => {
                if inner.epoch == epoch {
                    inner.pending.insert(key, pending);
                }
            }
        }
        true
    }
}

/// Registra una señal para capturar y restaurar su valor con el nombre `id`,
/// único dentro del scope de `ui`.
///
/// Sin restauración activa no hace nada. El registro se retira al desmontar el
/// scope y no mantiene viva la señal. Conviene llamarla al crear la señal, con
/// su valor inicial: un cambio posterior se considera más reciente que el valor
/// guardado.
pub fn value<T: RestoreValue>(ui: &UiContext<'_>, id: &str, signal: &Signal<T>) -> Registration {
    match ui.scope().restoration() {
        Some(registry) => registry.register(ui.scope(), id, signal),
        None => Registration::Disabled,
    }
}

/// Declara un [`TextField`](crate::controls::text_field::TextFieldHandle)
/// montado a mano para que guarde su borrador, cursor y selección con el
/// nombre `id`, único dentro del scope de `ui`.
///
/// `model` es la señal que la app mantiene igual al texto del editor, si la
/// hay: es el modelo con el que se compara el borrador al volver, y recibe el
/// borrador si se aplica. Sin ella, el modelo es el texto con que se montó el
/// editor. Los editores de `view!` con `key` no lo necesitan.
///
/// ```
/// use engine::state::Signal;
/// use ui::restore;
///
/// fn formulario(ui: &mut ui::UiContext<'_>, nombre: &Signal<String>) {
///     if let Some(campo) = ui.text_field().value(nombre.get()).mount() {
///         restore::text_field(ui, "nombre", &campo, Some(nombre));
///         // La app conserva `campo` mientras lo use; el motor no lo necesita.
///     }
/// }
/// ```
pub fn text_field(
    ui: &UiContext<'_>,
    id: &str,
    editor: &crate::controls::text_field::TextFieldHandle,
    model: Option<&Signal<String>>,
) -> Registration {
    match (ui.scope().restoration(), editor.restore_access()) {
        (Some(registry), Some(access)) => {
            registry.register_editor(ui.scope(), id, access, false, model)
        }
        (Some(_), None) => Registration::Rejected,
        (None, _) => Registration::Disabled,
    }
}

/// Como [`text_field`], para un
/// [`TextArea`](crate::controls::text_area::TextAreaHandle).
pub fn text_area(
    ui: &UiContext<'_>,
    id: &str,
    editor: &crate::controls::text_area::TextAreaHandle,
    model: Option<&Signal<String>>,
) -> Registration {
    match (ui.scope().restoration(), editor.restore_access()) {
        (Some(registry), Some(access)) => {
            registry.register_editor(ui.scope(), id, access, true, model)
        }
        (Some(_), None) => Registration::Rejected,
        (None, _) => Registration::Disabled,
    }
}

/// Editor de `view!` con `key`. Interno de la macro.
#[doc(hidden)]
pub fn __view_editor(
    ui: &UiContext<'_>,
    key: &str,
    editor: &crate::hot::EditorHandle,
    model: Option<&Signal<String>>,
) -> Registration {
    match editor {
        crate::hot::EditorHandle::TextField(handle) => text_field(ui, key, &handle.borrow(), model),
        crate::hot::EditorHandle::TextArea(handle) => text_area(ui, key, &handle.borrow(), model),
    }
}

/// Registra un contenedor con scroll que vuelve a su **posición**: formularios,
/// documentos y contenido estático.
///
/// Guarda el desplazamiento de los dos ejes, el viewport y el máximo. Al volver
/// aplica la misma posición, acotada al contenido; si el viewport cambió
/// (rotación, ventana, densidad), la misma proporción del recorrido, salvo que
/// solo cambiara el largo visible y el contenido mida lo mismo. Si el
/// viewport guardado vuelve antes de que el usuario actúe o de que algo mueva el
/// scroll, corrige a la posición exacta: al recrear, Android puede informar los
/// márgenes del sistema en dos tandas. Si el contenido todavía es más corto, se
/// acerca y espera, sin pedir frames.
///
/// `widget` es el contenedor con scroll. En `view!`, un `Scroll` participa solo
/// (ver [`scroll_anchor`]); esta función es para contenedores montados a mano.
/// Cualquier movimiento del usuario o de la app cancela una restauración
/// pendiente. Sin restauración activa no hace nada.
///
/// ```no_run
/// use ui::restore;
///
/// fn formulario(ui: &mut ui::UiContext<'_>) {
///     let scroll = ui.column().scroll_y(engine::tree::ScrollMode::Auto).mount().id();
///     restore::scroll(ui, "formulario", scroll);
/// }
/// ```
pub fn scroll(ui: &mut UiContext<'_>, id: &str, widget: engine::tree::WidgetId) -> ScrollRestore {
    scroll::register(ui, id, widget, scroll::Mode::Position)
}

/// Registra un contenedor con scroll que vuelve al **elemento de referencia**
/// que se veía: listas de productos, clientes, mensajes o pedidos.
///
/// Además de la posición guarda hasta [`MAX_ANCHORS`] anclas: las filas desde la
/// primera visible, por la huella de su identidad (clave entera o
/// [`StableKey`]) y su distancia al borde del viewport. Al volver busca la
/// primera que siga existiendo y la deja a la misma distancia, aunque haya
/// filas nuevas, borradas, reordenadas o de otro alto. Si ninguna existe, usa la
/// posición guardada y sigue esperando a que aparezca. Si la lista está vacía,
/// espera. Con [`hold`] la espera termina al soltarlo: entonces una lista vacía
/// descarta la restauración y un ancla ausente deja la posición guardada.
///
/// Cuentan las filas de las listas montadas dentro del scope de `ui`, sin entrar
/// en filas de otras listas: un carrusel dentro de una fila tiene sus propias
/// anclas. Un `Scroll` de `view!` se registra así con su `key`, salvo
/// `restore: false`.
///
/// ```no_run
/// use ui::restore;
///
/// fn productos(ui: &mut ui::UiContext<'_>) {
///     let espera = restore::hold(ui);
///     let scroll = ui.column().scroll_y(engine::tree::ScrollMode::Auto).mount().id();
///     let lista = restore::scroll_anchor(ui, "productos", scroll);
///     // Montar aquí la lista. Cuando llegue la respuesta: escribir los datos
///     // y soltar `espera`. `lista.wants_more()` indica si falta el ancla.
///     drop(espera);
///     let _ = lista;
/// }
/// ```
pub fn scroll_anchor(
    ui: &mut UiContext<'_>,
    id: &str,
    widget: engine::tree::WidgetId,
) -> ScrollRestore {
    scroll::register(ui, id, widget, scroll::Mode::Anchor)
}

/// `Scroll` de `view!`.
#[doc(hidden)]
pub fn __view_scroll(ui: &mut UiContext<'_>, key: &str, widget: engine::tree::WidgetId) {
    let registered = scroll::register(ui, key, widget, scroll::Mode::Anchor);
    #[cfg(debug_assertions)]
    crate::hot::register_live_scroll(
        ui.tree().id(),
        ui.scope(),
        key,
        widget,
        scroll::LiveScroll::new(ui.scope(), widget, registered),
    );
    #[cfg(not(debug_assertions))]
    let _ = registered;
}

/// Retiene los editores del scope de `ui` y de sus descendientes hasta que la
/// app conozca su modelo, por ejemplo mientras llegan los datos de un
/// servicio. Mientras dure, sus borradores no se aplican ni se pierden: siguen
/// en las capturas.
///
/// Al soltarlo (o con [`Hold::release`]) cada borrador se compara con el modelo
/// que haya entonces, en el frame siguiente. Si el usuario escribió entretanto,
/// manda lo que escribió. [`Hold::discard`] los descarta, por ejemplo si la
/// carga devolvió otro registro. Ante un error de carga, conservar el `Hold`
/// hasta el reintento.
///
/// Sin restauración activa no hace nada.
///
/// ```
/// use engine::state::Signal;
/// use ui::restore;
///
/// fn pantalla(ui: &mut ui::UiContext<'_>, nombre: &Signal<String>) {
///     let espera = restore::hold(ui);
///     let _ = ui::view!(ui => TextField { key: "nombre", text: bind(nombre) });
///     // Cuando llegue la respuesta: `nombre.set(dato)` y después `drop(espera)`.
///     drop(espera);
/// }
/// ```
pub fn hold(ui: &UiContext<'_>) -> Hold {
    let (Some(registry), Some(path)) = (ui.scope().restoration(), restorable_path(ui.scope()))
    else {
        return Hold { inner: None };
    };
    let mut inner = registry.0.inner.borrow_mut();
    if inner.closed {
        return Hold { inner: None };
    }
    let token = inner.next_hold;
    inner.next_hold += 1;
    inner.holds.push((token, path));
    drop(inner);
    Hold {
        inner: Some((registry.downgrade(), token)),
    }
}

/// Espera de [`hold`]. Soltarla equivale a [`Self::release`].
#[must_use = "soltar el Hold aplica enseguida los borradores"]
pub struct Hold {
    inner: Option<(WeakRegistry, u64)>,
}

impl Hold {
    /// El modelo ya está: los borradores se comparan con él en el frame
    /// siguiente.
    pub fn release(self) {}

    /// Descarta los borradores retenidos: el modelo que llegó es de otro
    /// registro, o la app decide no recuperarlos.
    pub fn discard(mut self) {
        if let Some((registry, token)) = self.inner.take()
            && let Some(registry) = registry.upgrade()
        {
            let mut inner = registry.0.inner.borrow_mut();
            if let Some(path) = (inner.holds.iter())
                .find(|(own, _)| *own == token)
                .map(|(_, path)| Rc::clone(path))
            {
                inner.discard_pending(|key| {
                    key.is_under(&path)
                        && (key.id.starts_with(editor::PREFIX)
                            || key.id.starts_with(scroll::PREFIX)
                            || key.id.starts_with(focus::PREFIX))
                });
                drop(inner);
                registry.discard_scrolls(&path);
            } else {
                drop(inner);
            }
            registry.end_hold(token);
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some((registry, token)) = self.inner.take()
            && let Some(registry) = registry.upgrade()
        {
            registry.end_hold(token);
        }
    }
}

impl fmt::Debug for Hold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hold")
            .field("active", &self.inner.is_some())
            .finish()
    }
}

impl RestorationRegistry {
    /// Termina una espera: lo que ya no esté retenido vuelve a la cola.
    fn end_hold(&self, token: u64) {
        let Ok(mut inner) = self.0.inner.try_borrow_mut() else {
            return;
        };
        inner.holds.retain(|(own, _)| *own != token);
        inner.scrolls_released |= !inner.scrolls.is_empty();
        let deferred = std::mem::take(&mut inner.deferred);
        for key in deferred {
            if inner.is_held(&key.path) {
                inner.deferred.push(key);
            } else {
                inner.queue.push_back(key);
            }
        }
    }
}

/// Registro de la app a la que pertenece `ui`, si activó la restauración.
#[must_use]
pub fn registry(ui: &UiContext<'_>) -> Option<RestorationRegistry> {
    ui.scope().restoration()
}

/// Olvida el estado de `scope` y sus descendientes: descarta los valores
/// pendientes y deja fuera de las capturas lo ya registrado. Las señales no
/// cambian. Lo que se registre después vuelve a participar.
pub fn forget(scope: &Scope) {
    // Bajo una fila sin clave estable nunca hay nada registrado.
    if let (Some(registry), Some(path)) = (scope.restoration(), restorable_path(scope)) {
        let mut inner = registry.0.inner.borrow_mut();
        inner.discard_pending(|key| key.is_under(&path));
        inner.invalidate_live(|key| key.is_under(&path));
    }
}

/// Ruta de un scope, o `None` si no es restaurable. La raíz no tiene texto.
fn restorable_path(scope: &Scope) -> Option<Rc<str>> {
    match scope.identity() {
        None => Some(Rc::from("")),
        Some(identity) => identity.restorable_path(),
    }
}

/// Al cerrar una página, sus valores pendientes no reaparecen. Los registros
/// vigentes ya los retira cada scope.
pub(crate) fn forget_on_close(scope: &Scope) {
    if let (Some(registry), Some(path)) = (scope.restoration(), restorable_path(scope)) {
        let registry = registry.downgrade();
        scope.on_cleanup(move || {
            if let Some(registry) = registry.upgrade() {
                let mut inner = registry.0.inner.borrow_mut();
                inner.discard_pending(|key| key.is_under(&path));
                // El número de página no se repite: sus listas tampoco.
                (inner.repeated).retain(|list| !is_under(list, &path));
            }
        });
    }
}

/// Montaje de un componente de `view!` en release: le da un scope propio, igual
/// que en debug, solo si la app activó la restauración.
#[doc(hidden)]
pub fn component<R>(
    ui: &mut UiContext<'_>,
    key: &str,
    build: impl for<'a> FnOnce(&mut UiContext<'a>) -> R,
) -> R {
    if ui.scope().restoration().is_none() {
        return build(ui);
    }
    let scope = ui.scope().child_component(key);
    ui.with_scope(&scope, build)
        .expect("view!: scope de componente inválido durante el montaje")
}
