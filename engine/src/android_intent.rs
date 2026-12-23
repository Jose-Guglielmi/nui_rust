//! Recepción de intents Android desde Rust (TAREA 012-B).
//!
//! La app recibe en Rust el intent con el que se abrió la Activity del motor y
//! los que llegan después (`onNewIntent`), sin escribir Java ni JNI propios.
//! En escritorio la API existe y compila igual, pero nunca entrega eventos.
//!
//! # Uso
//!
//! El handler se registra desde el hilo de UI del motor, normalmente dentro de
//! `build_ui`, donde ya existen el `Store` y el `Navigator` de la app:
//!
//! ```no_run
//! use engine::android_intent::{AndroidIntentOrigin, set_android_intent_handler};
//!
//! let config = engine::EngineConfig {
//!     build_ui: Some(Box::new(|_tree| {
//!         // ... montar la UI y crear el estado de la app ...
//!         set_android_intent_handler(|_tree, event| {
//!             if event.origin() == AndroidIntentOrigin::Restored {
//!                 return; // Ya pudo procesarse antes de que muriera el proceso.
//!             }
//!             let intent = event.intent();
//!             if intent.action() == Some("android.intent.action.VIEW") {
//!                 if let Some(uri) = intent.data() {
//!                     // Validar esquema, host y parámetros antes de usarlos.
//!                     let _ = uri;
//!                 }
//!             }
//!         })
//!         .expect("build_ui corre en el hilo de UI del motor");
//!     })),
//!     ..engine::EngineConfig::default()
//! };
//! # let _ = config;
//! ```
//!
//! Con el crate `ui`, `ui::app::App::on_android_intent` hace el registro.
//!
//! # Contrato de entrega
//!
//! * Un único handler recibe todos los eventos, con su origen
//!   ([`AndroidIntentOrigin`]): el intent del arranque (`Initial`), los
//!   posteriores (`New`) y el que Android vuelve a entregar al restaurar la
//!   Activity tras la muerte del proceso (`Restored`).
//! * El handler corre en el hilo de UI del motor, con el `WidgetTree` de la
//!   generación actual, nunca antes de terminar `build_ui` y nunca sobre una
//!   generación cerrada o en cuarentena. Tras cada entrega el motor pide un
//!   frame.
//! * Cada evento aceptado se entrega como máximo una vez, en orden de llegada
//!   a la generación. Dos intents idénticos son dos eventos con
//!   identificadores distintos. Un identificador no indica el orden.
//! * Si Android crea otra instancia de la misma Activity con el motor en uso
//!   (compartir desde otra app, retorno de autenticación sin `NEW_TASK`), esa
//!   instancia no arranca el motor: su intent llega como `New` a la que lo
//!   tiene, que Android trae al frente. Si la que tiene el motor está en la
//!   task de otra app, no se puede traer: se cierra, como con Back, y la nueva
//!   arranca con su intent como `Initial`.
//! * Una recreación de la Activity en el mismo proceso (rotación sin
//!   `configChanges`, cambio de idioma, `recreate()`) no vuelve a entregar el
//!   intent ya entregado.
//! * Si al terminar el montaje no hay handler, los eventos pendientes se
//!   descartan con el motivo `no_handler`. No se guardan para más tarde.
//! * Los eventos aún en cola cuando la generación se cierra (Back, `finish`,
//!   recreación, panic) se descartan con el motivo `closed`. Los de una
//!   generación anterior que lleguen tarde se descartan (`stale_generation`).
//! * Sin persistencia propia no hay garantía tras una muerte abrupta del
//!   proceso: un evento aceptado y no entregado se pierde.
//!
//! # Datos no confiables
//!
//! La Activity launcher está exportada: cualquier app puede enviarle un
//! intent. El motor no ejecuta, abre, navega ni lee nada por su cuenta. Solo
//! copia campos simples con límites ([`MAX_URI_UNITS`] y el resto de
//! constantes). La app decide qué acciones, esquemas, hosts y parámetros
//! acepta. El `Debug` de estas estructuras no muestra valores, solo tipos,
//! tamaños y cantidades, y los logs del motor tampoco.
//!
//! # Extras admitidos
//!
//! `String`, `boolean`, `int`, `long`, `float`, `double` y `null`. Cualquier
//! otro tipo aparece como [`AndroidIntentExtra::Unsupported`], sin valor. No
//! se admiten `Parcelable`, `Serializable`, arrays, `Bundle` ni intents
//! anidados. Java lee los extras con el cargador de clases de arranque: un
//! `Parcelable` o `Serializable` propio de la app no se instancia.

// La recepción la llama solo el callback JNI de Android; en escritorio el
// módulo aporta la API pública y el despachador, que nunca recibe eventos.
#![cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::tree::WidgetTree;

/// Eventos aceptados que pueden esperar en cola a la UI.
///
/// Con la cola llena se descarta el evento nuevo (motivo `queue_full`) y se
/// conservan los ya aceptados, en orden.
pub const MAX_PENDING_EVENTS: usize = 64;
/// Eventos que Java guarda antes de que Rust habilite el puente. Por encima de
/// este número se descarta el más nuevo (motivo `java_buffer`).
pub const MAX_JAVA_PENDING_EVENTS: usize = 16;
/// Tamaño máximo del evento serializado, en unidades UTF-16.
pub const MAX_PAYLOAD_UNITS: usize = 64 * 1024;
/// Longitud máxima de la URI (`data`), en unidades UTF-16.
pub const MAX_URI_UNITS: usize = 8 * 1024;
/// Longitud máxima de la acción, el tipo MIME, cada categoría y cada clave
/// de extra, en unidades UTF-16.
pub const MAX_SHORT_TEXT_UNITS: usize = 256;
/// Categorías copiadas por intent; las demás se cuentan en
/// [`AndroidIntent::omitted_categories`].
pub const MAX_CATEGORIES: usize = 16;
/// Extras copiados por intent; los demás se cuentan en
/// [`AndroidIntent::omitted_extras`].
pub const MAX_EXTRAS: usize = 32;
/// Longitud máxima de un extra de texto, en unidades UTF-16. Uno más largo
/// aparece como [`AndroidIntentExtra::TooLarge`].
pub const MAX_EXTRA_TEXT_UNITS: usize = 4 * 1024;
/// Eventos entregados por vuelta del event loop. Si quedan más, el motor se
/// despierta otra vez en lugar de bloquear el frame.
pub const MAX_EVENTS_PER_DRAIN: usize = 16;

/// Versión del formato que Java envía a Rust.
pub(crate) const WIRE_VERSION: u16 = 1;

// ---------------------------------------------------------------------------
// API pública
// ---------------------------------------------------------------------------

/// De dónde viene un intent.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AndroidIntentOrigin {
    /// El intent con el que se creó la Activity: launcher, deep link en frío
    /// o una nueva apertura tras cerrar con Back.
    Initial,
    /// Un intent posterior entregado a la Activity ya abierta (`onNewIntent`).
    New,
    /// Android recreó la Activity tras la muerte del proceso y volvió a
    /// entregar el intent que conservaba (en general, el de arranque). Pudo
    /// procesarse en el proceso anterior: la app decide si lo repite.
    Restored,
}

impl AndroidIntentOrigin {
    pub(crate) fn from_wire(code: i32) -> Option<Self> {
        match code {
            1 => Some(Self::Initial),
            2 => Some(Self::New),
            3 => Some(Self::Restored),
            _ => None,
        }
    }
}

/// Valor de un extra del intent.
///
/// Las variantes sin valor indican que la clave existe pero el motor no copió
/// su contenido.
#[non_exhaustive]
#[derive(Clone, PartialEq)]
pub enum AndroidIntentExtra {
    /// `String`.
    Text(String),
    /// `boolean`.
    Bool(bool),
    /// `int`.
    Int(i32),
    /// `long`.
    Long(i64),
    /// `float`.
    Float(f32),
    /// `double`.
    Double(f64),
    /// La clave existe con valor `null`.
    Null,
    /// Tipo no admitido (`Parcelable`, `Serializable`, arrays, `Bundle`...).
    Unsupported,
    /// Texto que supera [`MAX_EXTRA_TEXT_UNITS`].
    TooLarge,
    /// Texto con UTF-16 inválido (sustitutos sueltos).
    InvalidText,
}

impl AndroidIntentExtra {
    fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "Text",
            Self::Bool(_) => "Bool",
            Self::Int(_) => "Int",
            Self::Long(_) => "Long",
            Self::Float(_) => "Float",
            Self::Double(_) => "Double",
            Self::Null => "Null",
            Self::Unsupported => "Unsupported",
            Self::TooLarge => "TooLarge",
            Self::InvalidText => "InvalidText",
        }
    }
}

/// No muestra valores: un extra puede llevar un token o un código.
impl fmt::Debug for AndroidIntentExtra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "Text(len={})", text.len()),
            other => f.write_str(other.kind()),
        }
    }
}

/// Copia de los campos simples de un `android.content.Intent`.
///
/// `None` significa ausente; `Some("")` es un valor presente y vacío. Los
/// textos son UTF-8 válido convertido sin pérdidas desde UTF-16.
#[derive(Clone, PartialEq, Default)]
pub struct AndroidIntent {
    action: Option<String>,
    data: Option<String>,
    mime_type: Option<String>,
    categories: Vec<String>,
    flags: i32,
    extras: Vec<(String, AndroidIntentExtra)>,
    extras_unreadable: bool,
    omitted_categories: u32,
    omitted_extras: u32,
}

impl AndroidIntent {
    /// Intent vacío. Junto con los métodos `with_*` sirve para probar el
    /// handler de la app en escritorio.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Acción (`Intent.getAction()`).
    #[must_use]
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }

    /// URI original tal como la entregó Android (`Intent.getData().toString()`),
    /// sin normalizar ni decodificar.
    #[must_use]
    pub fn data(&self) -> Option<&str> {
        self.data.as_deref()
    }

    /// Tipo MIME (`Intent.getType()`).
    #[must_use]
    pub fn mime_type(&self) -> Option<&str> {
        self.mime_type.as_deref()
    }

    /// Categorías, ordenadas alfabéticamente.
    #[must_use]
    pub fn categories(&self) -> &[String] {
        &self.categories
    }

    /// ¿Tiene la categoría `name`?
    #[must_use]
    pub fn has_category(&self, name: &str) -> bool {
        self.categories.iter().any(|category| category == name)
    }

    /// Flags (`Intent.getFlags()`).
    #[must_use]
    pub fn flags(&self) -> i32 {
        self.flags
    }

    /// Extras copiados, ordenados por clave.
    pub fn extras(&self) -> impl Iterator<Item = (&str, &AndroidIntentExtra)> {
        self.extras.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// Extra `key`, o `None` si no existe.
    #[must_use]
    pub fn extra(&self, key: &str) -> Option<&AndroidIntentExtra> {
        self.extras
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value)
    }

    /// Extra de texto. `None` si no existe o tiene otro tipo.
    #[must_use]
    pub fn extra_text(&self, key: &str) -> Option<&str> {
        match self.extra(key) {
            Some(AndroidIntentExtra::Text(text)) => Some(text),
            _ => None,
        }
    }

    /// Extra `boolean`. `None` si no existe o tiene otro tipo.
    #[must_use]
    pub fn extra_bool(&self, key: &str) -> Option<bool> {
        match self.extra(key) {
            Some(AndroidIntentExtra::Bool(value)) => Some(*value),
            _ => None,
        }
    }

    /// Extra `int`. `None` si no existe o tiene otro tipo.
    #[must_use]
    pub fn extra_i32(&self, key: &str) -> Option<i32> {
        match self.extra(key) {
            Some(AndroidIntentExtra::Int(value)) => Some(*value),
            _ => None,
        }
    }

    /// Extra `long`. `None` si no existe o tiene otro tipo.
    #[must_use]
    pub fn extra_i64(&self, key: &str) -> Option<i64> {
        match self.extra(key) {
            Some(AndroidIntentExtra::Long(value)) => Some(*value),
            _ => None,
        }
    }

    /// Extra `float`. `None` si no existe o tiene otro tipo.
    #[must_use]
    pub fn extra_f32(&self, key: &str) -> Option<f32> {
        match self.extra(key) {
            Some(AndroidIntentExtra::Float(value)) => Some(*value),
            _ => None,
        }
    }

    /// Extra `double`. `None` si no existe o tiene otro tipo.
    #[must_use]
    pub fn extra_f64(&self, key: &str) -> Option<f64> {
        match self.extra(key) {
            Some(AndroidIntentExtra::Double(value)) => Some(*value),
            _ => None,
        }
    }

    /// `true` si Android no pudo leer el `Bundle` de extras (por ejemplo, un
    /// `Parcelable` desconocido). Los extras copiados pueden estar incompletos.
    #[must_use]
    pub fn extras_unreadable(&self) -> bool {
        self.extras_unreadable
    }

    /// Categorías no copiadas por superar [`MAX_CATEGORIES`] o
    /// [`MAX_SHORT_TEXT_UNITS`].
    #[must_use]
    pub fn omitted_categories(&self) -> u32 {
        self.omitted_categories
    }

    /// Extras no copiados por superar [`MAX_EXTRAS`] o por una clave de más de
    /// [`MAX_SHORT_TEXT_UNITS`].
    #[must_use]
    pub fn omitted_extras(&self) -> u32 {
        self.omitted_extras
    }

    /// Builder: fija la acción.
    #[must_use]
    pub fn with_action(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }

    /// Builder: fija la URI.
    #[must_use]
    pub fn with_data(mut self, data: impl Into<String>) -> Self {
        self.data = Some(data.into());
        self
    }

    /// Builder: fija el tipo MIME.
    #[must_use]
    pub fn with_mime_type(mut self, mime_type: impl Into<String>) -> Self {
        self.mime_type = Some(mime_type.into());
        self
    }

    /// Builder: agrega una categoría (se mantienen ordenadas y sin repetir).
    #[must_use]
    pub fn with_category(mut self, category: impl Into<String>) -> Self {
        let category = category.into();
        if let Err(at) = self.categories.binary_search(&category) {
            self.categories.insert(at, category);
        }
        self
    }

    /// Builder: fija los flags.
    #[must_use]
    pub fn with_flags(mut self, flags: i32) -> Self {
        self.flags = flags;
        self
    }

    /// Builder: agrega o reemplaza un extra (se mantienen ordenados por clave).
    #[must_use]
    pub fn with_extra(mut self, key: impl Into<String>, value: AndroidIntentExtra) -> Self {
        let key = key.into();
        match self
            .extras
            .binary_search_by(|(candidate, _)| candidate.as_str().cmp(&key))
        {
            Ok(at) => self.extras[at].1 = value,
            Err(at) => self.extras.insert(at, (key, value)),
        }
        self
    }
}

/// Texto corto que se puede mostrar en `Debug` sin filtrar datos: solo
/// identificadores ASCII del estilo `android.intent.action.VIEW`.
fn is_plain_identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

struct RedactedText<'a>(&'a str);

impl fmt::Debug for RedactedText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if is_plain_identifier(self.0) {
            write!(f, "{:?}", self.0)
        } else {
            write!(f, "<len={}>", self.0.len())
        }
    }
}

/// URI resumida: esquema (si es un identificador simple) y longitud.
struct RedactedUri<'a>(&'a str);

impl fmt::Debug for RedactedUri<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = self
            .0
            .split_once(':')
            .map(|(scheme, _)| scheme)
            .filter(|scheme| is_plain_identifier(scheme) && !scheme.contains('.'));
        match scheme {
            Some(scheme) => write!(f, "<uri scheme={scheme} len={}>", self.0.len()),
            None => write!(f, "<uri len={}>", self.0.len()),
        }
    }
}

/// No muestra la URI completa ni los valores de los extras.
impl fmt::Debug for AndroidIntent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AndroidIntent")
            .field("action", &self.action.as_deref().map(RedactedText))
            .field("data", &self.data.as_deref().map(RedactedUri))
            .field("mime_type", &self.mime_type.as_deref().map(RedactedText))
            .field("categories", &self.categories.len())
            .field("flags", &format_args!("{:#x}", self.flags))
            .field("extras", &self.extras.len())
            .field("extras_unreadable", &self.extras_unreadable)
            .field("omitted_categories", &self.omitted_categories)
            .field("omitted_extras", &self.omitted_extras)
            .finish()
    }
}

/// Un intent recibido, con su identidad.
#[derive(Clone, Debug, PartialEq)]
pub struct AndroidIntentEvent {
    id: u64,
    generation: u64,
    origin: AndroidIntentOrigin,
    intent: AndroidIntent,
}

impl AndroidIntentEvent {
    /// Evento armado a mano, para probar el handler en escritorio.
    #[must_use]
    pub fn new(id: u64, origin: AndroidIntentOrigin, intent: AndroidIntent) -> Self {
        Self {
            id,
            generation: 0,
            origin,
            intent,
        }
    }

    /// Identificador único dentro del proceso, creciente en orden de llegada.
    /// Dos intents idénticos tienen identificadores distintos. Vuelve a
    /// empezar si el proceso muere.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Generación del motor (Activity) que recibió el evento.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Origen del evento.
    #[must_use]
    pub fn origin(&self) -> AndroidIntentOrigin {
        self.origin
    }

    /// Datos del intent.
    #[must_use]
    pub fn intent(&self) -> &AndroidIntent {
        &self.intent
    }
}

/// Handler de intents. Corre en el hilo de UI del motor.
pub type AndroidIntentHandler = Box<dyn FnMut(&mut WidgetTree, &AndroidIntentEvent)>;

/// Error al registrar el handler.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AndroidIntentHandlerError {
    /// El hilo actual no es el hilo de UI de un motor en marcha.
    NoEngineThread,
}

impl fmt::Display for AndroidIntentHandlerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoEngineThread => f.write_str(
                "el handler de intents solo se registra desde el hilo de UI del motor (p. ej. en build_ui)",
            ),
        }
    }
}

impl std::error::Error for AndroidIntentHandlerError {}

/// Registra (o reemplaza) el handler de intents de la generación actual.
///
/// Debe llamarse en el hilo de UI del motor; lo habitual es hacerlo dentro de
/// `build_ui`. Desde el propio handler también se puede reemplazar. Se suelta
/// al cerrar la generación: una Activity nueva vuelve a ejecutar `build_ui` y
/// lo registra de nuevo.
///
/// # Errors
///
/// [`AndroidIntentHandlerError::NoEngineThread`] si no hay un motor en este
/// hilo.
pub fn set_android_intent_handler(
    handler: impl FnMut(&mut WidgetTree, &AndroidIntentEvent) + 'static,
) -> Result<(), AndroidIntentHandlerError> {
    with_active_slot(|slot| {
        slot.handler = Some(Box::new(handler));
        slot.version = slot.version.wrapping_add(1);
    })
}

/// Quita el handler de intents. Los eventos que lleguen después se descartan
/// con el motivo `no_handler`.
///
/// # Errors
///
/// [`AndroidIntentHandlerError::NoEngineThread`] si no hay un motor en este
/// hilo.
pub fn clear_android_intent_handler() -> Result<(), AndroidIntentHandlerError> {
    with_active_slot(|slot| {
        slot.handler = None;
        slot.version = slot.version.wrapping_add(1);
    })
}

/// Contadores del puente, acumulados desde que arrancó el proceso.
///
/// `received` cuenta las llamadas de Java a Rust. Cada una termina como
/// aceptada o descartada; cada aceptada, como entregada al handler o
/// descartada después (`no_handler` o `closed`). `dropped_java_buffer` cuenta
/// intents que Android entregó a Java y que no llegaron a Rust.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AndroidIntentDiagnostics {
    /// Llamadas de Java a Rust.
    pub received: u64,
    /// Eventos puestos en cola.
    pub accepted: u64,
    /// Eventos entregados al handler.
    pub delivered: u64,
    /// De una generación que ya no es la actual.
    pub dropped_stale_generation: u64,
    /// Identificador ya visto (entrega repetida del transporte).
    pub dropped_duplicate: u64,
    /// Cola llena ([`MAX_PENDING_EVENTS`]).
    pub dropped_queue_full: u64,
    /// Algún campo supera los límites.
    pub dropped_too_large: u64,
    /// Formato inválido.
    pub dropped_malformed: u64,
    /// Acción, URI, tipo, categoría o clave con UTF-16 inválido.
    pub dropped_invalid_text: u64,
    /// Sin handler al terminar el montaje o al llegar.
    pub dropped_no_handler: u64,
    /// La generación se cerró con el evento en cola o antes de aceptarlo.
    pub dropped_closed: u64,
    /// Descartados en Java antes de habilitar el puente.
    pub dropped_java_buffer: u64,
    /// Intents que llegaron a una Activity secundaria: Android la creó con el
    /// motor en uso por otra. Cada uno termina en `secondary_forwarded`,
    /// `secondary_direct`, `dropped_secondary_incompatible`,
    /// `dropped_secondary_failed` o, si esa Activity tomó el motor
    /// (`secondary_takeovers`), llega por su propia generación.
    pub secondary_received: u64,
    /// De los anteriores, los que Android entregó a la Activity del motor, ya
    /// en primer plano. Es una transferencia, no una entrega al handler: ese
    /// mismo evento cuenta después en `received`.
    pub secondary_forwarded: u64,
    /// Transferidos dentro del proceso porque Android no completó el reenvío.
    /// El handler los recibe, pero la app puede no estar a la vista.
    pub secondary_direct: u64,
    /// Veces que una Activity secundaria cerró a la anterior y tomó el motor.
    pub secondary_takeovers: u64,
    /// El motor lo usaba otra clase de Activity: no se transfiere.
    pub dropped_secondary_incompatible: u64,
    /// Sin una Activity que pudiera recibirlos.
    pub dropped_secondary_failed: u64,
    /// Sin enviar a Rust cuando su Activity se destruyó definitivamente.
    pub dropped_java_destroyed: u64,
}

/// Contadores actuales del puente. En escritorio siempre son cero.
#[must_use]
pub fn android_intent_diagnostics() -> AndroidIntentDiagnostics {
    STATS.snapshot()
}

// ---------------------------------------------------------------------------
// Contadores
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Stats {
    received: AtomicU64,
    accepted: AtomicU64,
    delivered: AtomicU64,
    stale_generation: AtomicU64,
    duplicate: AtomicU64,
    queue_full: AtomicU64,
    too_large: AtomicU64,
    malformed: AtomicU64,
    invalid_text: AtomicU64,
    no_handler: AtomicU64,
    closed: AtomicU64,
    java_buffer: AtomicU64,
    /// Indexados por [`Handover`].
    handover: [AtomicU64; Handover::COUNT],
}

/// Contadores que informa Java con `nativeHandoverCount`. Los valores deben
/// coincidir con las constantes `COUNT_*` de `EngineIntentBridge.java`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handover {
    Received = 0,
    Forwarded = 1,
    Direct = 2,
    TakeOver = 3,
    Incompatible = 4,
    Failed = 5,
    Destroyed = 6,
}

impl Handover {
    const COUNT: usize = 7;
}

/// Suma lo que informó Java. Ignora un contador desconocido o una cantidad
/// negativa.
pub(crate) fn add_handover_count(counter: i32, amount: i32) {
    if let Some(total) = usize::try_from(counter)
        .ok()
        .and_then(|index| STATS.handover.get(index))
        && let Ok(amount) = u64::try_from(amount)
    {
        Stats::add(total, amount);
    }
}

static STATS: Stats = Stats {
    received: AtomicU64::new(0),
    accepted: AtomicU64::new(0),
    delivered: AtomicU64::new(0),
    stale_generation: AtomicU64::new(0),
    duplicate: AtomicU64::new(0),
    queue_full: AtomicU64::new(0),
    too_large: AtomicU64::new(0),
    malformed: AtomicU64::new(0),
    invalid_text: AtomicU64::new(0),
    no_handler: AtomicU64::new(0),
    closed: AtomicU64::new(0),
    java_buffer: AtomicU64::new(0),
    handover: [const { AtomicU64::new(0) }; Handover::COUNT],
};

impl Stats {
    fn add(counter: &AtomicU64, amount: u64) {
        counter.fetch_add(amount, Ordering::Relaxed);
    }

    fn snapshot(&self) -> AndroidIntentDiagnostics {
        let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        let handover = |counter: Handover| read(&self.handover[counter as usize]);
        AndroidIntentDiagnostics {
            received: read(&self.received),
            accepted: read(&self.accepted),
            delivered: read(&self.delivered),
            dropped_stale_generation: read(&self.stale_generation),
            dropped_duplicate: read(&self.duplicate),
            dropped_queue_full: read(&self.queue_full),
            dropped_too_large: read(&self.too_large),
            dropped_malformed: read(&self.malformed),
            dropped_invalid_text: read(&self.invalid_text),
            dropped_no_handler: read(&self.no_handler),
            dropped_closed: read(&self.closed),
            dropped_java_buffer: read(&self.java_buffer),
            secondary_received: handover(Handover::Received),
            secondary_forwarded: handover(Handover::Forwarded),
            secondary_direct: handover(Handover::Direct),
            secondary_takeovers: handover(Handover::TakeOver),
            dropped_secondary_incompatible: handover(Handover::Incompatible),
            dropped_secondary_failed: handover(Handover::Failed),
            dropped_java_destroyed: handover(Handover::Destroyed),
        }
    }

    fn reject(&self, reason: Discard) {
        let counter = match reason {
            Discard::StaleGeneration => &self.stale_generation,
            Discard::Duplicate => &self.duplicate,
            Discard::QueueFull => &self.queue_full,
            Discard::TooLarge => &self.too_large,
            Discard::Malformed => &self.malformed,
            Discard::InvalidText => &self.invalid_text,
            Discard::Closed => &self.closed,
        };
        Self::add(counter, 1);
    }
}

/// Motivo de descarte en la recepción.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Discard {
    StaleGeneration,
    Duplicate,
    QueueFull,
    TooLarge,
    Malformed,
    InvalidText,
    Closed,
}

impl Discard {
    fn label(self) -> &'static str {
        match self {
            Self::StaleGeneration => "stale_generation",
            Self::Duplicate => "duplicate",
            Self::QueueFull => "queue_full",
            Self::TooLarge => "too_large",
            Self::Malformed => "malformed",
            Self::InvalidText => "invalid_text",
            Self::Closed => "closed",
        }
    }
}

/// Log mínimo: identificador, generación, tamaño y motivo. Nunca contenido.
fn log_drop(generation: u64, seq: i64, units: usize, reason: Discard) {
    eprintln!("{}", drop_log_line(generation, seq, units, reason));
}

fn drop_log_line(generation: u64, seq: i64, units: usize, reason: Discard) -> String {
    format!(
        "[android-intent] gen={generation} id={seq} units={units} dropped={}",
        reason.label()
    )
}

// ---------------------------------------------------------------------------
// Formato Java → Rust
// ---------------------------------------------------------------------------

/// Decodifica el evento que serializa `EngineIntentBridge.encode` (Java).
///
/// Unidades UTF-16. Tras la versión vienen registros `etiqueta + datos`. Un
/// texto es su longitud (dos unidades, la alta primero) seguida de sus
/// unidades; un `u32` son dos unidades y un `u64`, cuatro.
///
/// | Etiqueta | Datos |
/// |---|---|
/// | `A` | acción |
/// | `D` | URI |
/// | `T` | tipo MIME |
/// | `C` | categoría (se repite) |
/// | `F` | flags (`u32`) |
/// | `E` | clave, tipo y valor de un extra (se repite) |
/// | `X` | el `Bundle` de extras no se pudo leer |
/// | `G` | categorías omitidas (`u32`) |
/// | `K` | extras omitidos (`u32`) |
/// | `R` | Java rechazó el intent (`u32`: 1 tamaño, 2 ilegible) |
///
/// Tipos de extra: `S` texto, `Z` booleano (una unidad, 0 o 1), `I` `int`,
/// `J` `long`, `F` `float` (bits), `D` `double` (bits), `N` null, `U` no
/// admitido y `L` texto demasiado largo.
///
/// Nunca entra en pánico: cualquier entrada inválida es un `Err`.
pub(crate) fn decode(units: &[u16]) -> Result<AndroidIntent, Discard> {
    if units.len() > MAX_PAYLOAD_UNITS {
        return Err(Discard::TooLarge);
    }
    let mut reader = Reader { units, at: 0 };
    if reader.unit()? != WIRE_VERSION {
        return Err(Discard::Malformed);
    }
    let mut intent = AndroidIntent::default();
    let mut seen_flags = false;
    let mut first = true;
    while !reader.done() {
        let tag = reader.unit()?;
        match u8::try_from(tag).map_err(|_| Discard::Malformed)? {
            b'R' => {
                if !first {
                    return Err(Discard::Malformed);
                }
                let reason = reader.u32()?;
                if !reader.done() {
                    return Err(Discard::Malformed);
                }
                return Err(match reason {
                    1 => Discard::TooLarge,
                    _ => Discard::Malformed,
                });
            }
            b'A' => set_once(&mut intent.action, reader.text(MAX_SHORT_TEXT_UNITS)?)?,
            b'D' => set_once(&mut intent.data, reader.text(MAX_URI_UNITS)?)?,
            b'T' => set_once(&mut intent.mime_type, reader.text(MAX_SHORT_TEXT_UNITS)?)?,
            b'C' => {
                let category = reader.text(MAX_SHORT_TEXT_UNITS)?;
                if intent.categories.len() >= MAX_CATEGORIES {
                    return Err(Discard::TooLarge);
                }
                // Java las envía ordenadas y sin repetir.
                if intent
                    .categories
                    .last()
                    .is_some_and(|previous| *previous >= category)
                {
                    return Err(Discard::Malformed);
                }
                intent.categories.push(category);
            }
            b'F' => {
                if std::mem::replace(&mut seen_flags, true) {
                    return Err(Discard::Malformed);
                }
                intent.flags = reader.u32()? as i32;
            }
            b'E' => {
                let key = reader.text(MAX_SHORT_TEXT_UNITS)?;
                if intent.extras.len() >= MAX_EXTRAS {
                    return Err(Discard::TooLarge);
                }
                if intent
                    .extras
                    .last()
                    .is_some_and(|(previous, _)| *previous >= key)
                {
                    return Err(Discard::Malformed);
                }
                let value = reader.extra()?;
                intent.extras.push((key, value));
            }
            b'X' => intent.extras_unreadable = true,
            b'G' => intent.omitted_categories = reader.u32()?,
            b'K' => intent.omitted_extras = reader.u32()?,
            _ => return Err(Discard::Malformed),
        }
        first = false;
    }
    Ok(intent)
}

fn set_once(slot: &mut Option<String>, value: String) -> Result<(), Discard> {
    if slot.is_some() {
        return Err(Discard::Malformed);
    }
    *slot = Some(value);
    Ok(())
}

struct Reader<'a> {
    units: &'a [u16],
    at: usize,
}

impl Reader<'_> {
    fn done(&self) -> bool {
        self.at >= self.units.len()
    }

    fn unit(&mut self) -> Result<u16, Discard> {
        let unit = *self.units.get(self.at).ok_or(Discard::Malformed)?;
        self.at += 1;
        Ok(unit)
    }

    fn u32(&mut self) -> Result<u32, Discard> {
        let high = u32::from(self.unit()?);
        let low = u32::from(self.unit()?);
        Ok((high << 16) | low)
    }

    fn u64(&mut self) -> Result<u64, Discard> {
        let high = u64::from(self.u32()?);
        let low = u64::from(self.u32()?);
        Ok((high << 32) | low)
    }

    /// Unidades de un texto, con el límite comprobado antes de leerlas.
    fn raw_text(&mut self, max: usize) -> Result<Result<&[u16], usize>, Discard> {
        let len = usize::try_from(self.u32()?).map_err(|_| Discard::Malformed)?;
        let end = self.at.checked_add(len).ok_or(Discard::Malformed)?;
        if end > self.units.len() {
            return Err(Discard::Malformed);
        }
        let units = &self.units[self.at..end];
        self.at = end;
        Ok(if len > max { Err(len) } else { Ok(units) })
    }

    fn text(&mut self, max: usize) -> Result<String, Discard> {
        let units = self.raw_text(max)?.map_err(|_| Discard::TooLarge)?;
        String::from_utf16(units).map_err(|_| Discard::InvalidText)
    }

    fn extra(&mut self) -> Result<AndroidIntentExtra, Discard> {
        let kind = u8::try_from(self.unit()?).map_err(|_| Discard::Malformed)?;
        Ok(match kind {
            b'S' => match self.raw_text(MAX_EXTRA_TEXT_UNITS)? {
                Ok(units) => String::from_utf16(units)
                    .map_or(AndroidIntentExtra::InvalidText, AndroidIntentExtra::Text),
                Err(_) => AndroidIntentExtra::TooLarge,
            },
            b'Z' => match self.unit()? {
                0 => AndroidIntentExtra::Bool(false),
                1 => AndroidIntentExtra::Bool(true),
                _ => return Err(Discard::Malformed),
            },
            b'I' => AndroidIntentExtra::Int(self.u32()? as i32),
            b'J' => AndroidIntentExtra::Long(self.u64()? as i64),
            b'F' => AndroidIntentExtra::Float(f32::from_bits(self.u32()?)),
            b'D' => AndroidIntentExtra::Double(f64::from_bits(self.u64()?)),
            b'N' => AndroidIntentExtra::Null,
            b'U' => AndroidIntentExtra::Unsupported,
            b'L' => AndroidIntentExtra::TooLarge,
            _ => return Err(Discard::Malformed),
        })
    }
}

// ---------------------------------------------------------------------------
// Recepción (hilo Java) y cola por generación
// ---------------------------------------------------------------------------

/// Estado compartido entre el callback nativo y el hilo de UI.
struct Shared {
    generation: u64,
    inner: Mutex<Inner>,
    wake: Arc<dyn Fn() + Send + Sync>,
    wake_armed: AtomicBool,
}

struct Inner {
    open: bool,
    queue: VecDeque<AndroidIntentEvent>,
}

/// Identificadores vistos hace poco en el proceso, también por otras
/// generaciones. Un id es único, pero no llega siempre en orden: el que quedó
/// pendiente en una Activity puede entregarse después de otro más nuevo que
/// recibió otra. Por eso se comparan ids exactos y no un máximo.
///
/// La memoria es fija. Un duplicado del transporte es inmediato; si llegara
/// tras [`SeenIds::CAPACITY`] ids nuevos no se detectaría.
struct SeenIds {
    recent: [i64; Self::CAPACITY],
    next: usize,
}

impl SeenIds {
    const CAPACITY: usize = 256;

    const fn new() -> Self {
        Self {
            recent: [0; Self::CAPACITY],
            next: 0,
        }
    }

    /// Anota `id`. `false` si ya estaba.
    fn insert(&mut self, id: i64) -> bool {
        if self.recent.contains(&id) {
            return false;
        }
        self.recent[self.next] = id;
        self.next = (self.next + 1) % Self::CAPACITY;
        true
    }
}

/// Se toma siempre con el lock de la cola de la generación vigente tomado.
static SEEN_IDS: Mutex<SeenIds> = Mutex::new(SeenIds::new());

impl Shared {
    /// Despierta el event loop si no había un aviso pendiente. Sin locks.
    fn request_wake(&self) {
        if !self.wake_armed.swap(true, Ordering::AcqRel) {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.wake)()));
            if outcome.is_err() {
                self.wake_armed.store(false, Ordering::Release);
                eprintln!("[android-intent] gen={} wake panicked", self.generation);
            }
        }
    }

    /// Cierra la cola y descarta lo pendiente. Devuelve cuántos descartó.
    fn close(&self) -> usize {
        let discarded = match self.inner.lock() {
            Ok(mut inner) => {
                inner.open = false;
                std::mem::take(&mut inner.queue).len()
            }
            Err(poisoned) => {
                let mut inner = poisoned.into_inner();
                inner.open = false;
                std::mem::take(&mut inner.queue).len()
            }
        };
        Stats::add(&STATS.closed, discarded as u64);
        discarded
    }
}

/// Puente vigente del proceso: como máximo una generación.
static ROUTER: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

fn current_router() -> Option<Arc<Shared>> {
    match ROUTER.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

/// Resultado de una llamada de Java (para pruebas y diagnóstico).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Receipt {
    Accepted,
    Dropped(Discard),
}

/// Recibe un evento de Java. Corre en el hilo principal Java: solo valida,
/// copia, encola y despierta. Nunca toca el árbol ni llama a la app.
///
/// `payload` ya viene copiado del `char[]`, o `Err` si no se pudo copiar.
pub(crate) fn receive_from_java(
    generation: u64,
    seq: i64,
    origin: i32,
    payload: Result<&[u16], Discard>,
    java_dropped: i32,
) -> Receipt {
    Stats::add(&STATS.received, 1);
    if let Ok(dropped) = u64::try_from(java_dropped)
        && dropped > 0
    {
        Stats::add(&STATS.java_buffer, dropped);
        eprintln!("[android-intent] gen={generation} java_buffer_dropped={dropped}");
    }
    let units = payload.map_or(0, <[u16]>::len);
    let receipt = accept(generation, seq, origin, payload);
    if let Receipt::Dropped(reason) = receipt {
        STATS.reject(reason);
        log_drop(generation, seq, units, reason);
    }
    receipt
}

fn accept(generation: u64, seq: i64, origin: i32, payload: Result<&[u16], Discard>) -> Receipt {
    let Some(shared) = current_router() else {
        return Receipt::Dropped(Discard::Closed);
    };
    if shared.generation != generation {
        return Receipt::Dropped(Discard::StaleGeneration);
    }
    let Some(origin) = AndroidIntentOrigin::from_wire(origin) else {
        return Receipt::Dropped(Discard::Malformed);
    };
    if seq <= 0 {
        return Receipt::Dropped(Discard::Malformed);
    }
    let decoded = payload.and_then(decode);
    {
        let mut inner = match shared.inner.lock() {
            Ok(inner) => inner,
            Err(_) => return Receipt::Dropped(Discard::Closed),
        };
        if !inner.open {
            return Receipt::Dropped(Discard::Closed);
        }
        // El identificador queda visto aunque el evento se descarte: una
        // segunda entrega del mismo id nunca se acepta.
        let mut seen = SEEN_IDS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !seen.insert(seq) {
            return Receipt::Dropped(Discard::Duplicate);
        }
        drop(seen);
        let intent = match decoded {
            Ok(intent) => intent,
            Err(reason) => return Receipt::Dropped(reason),
        };
        if inner.queue.len() >= MAX_PENDING_EVENTS {
            return Receipt::Dropped(Discard::QueueFull);
        }
        inner.queue.push_back(AndroidIntentEvent {
            id: seq as u64,
            generation,
            origin,
            intent,
        });
    }
    Stats::add(&STATS.accepted, 1);
    shared.request_wake();
    Receipt::Accepted
}

/// Puente de una generación, propiedad de la `App`.
pub(crate) struct BridgeHandle {
    shared: Arc<Shared>,
    /// Desactiva el lado Java al cerrar (Android); se ejecuta una sola vez.
    on_close: Option<Box<dyn FnOnce() + Send>>,
    closed: bool,
}

impl BridgeHandle {
    /// Publica la generación en el router. Si quedaba otra (no debería: cada
    /// generación cierra la suya), se cierra y se descarta su cola.
    pub(crate) fn install(generation: u64, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let shared = Arc::new(Shared {
            generation,
            inner: Mutex::new(Inner {
                open: true,
                queue: VecDeque::new(),
            }),
            wake,
            wake_armed: AtomicBool::new(false),
        });
        let previous = match ROUTER.lock() {
            Ok(mut guard) => guard.replace(Arc::clone(&shared)),
            Err(poisoned) => poisoned.into_inner().replace(Arc::clone(&shared)),
        };
        if let Some(previous) = previous {
            let discarded = previous.close();
            eprintln!(
                "[android-intent] gen={} replaced by gen={generation} discarded={discarded}",
                previous.generation
            );
        }
        Self {
            shared,
            on_close: None,
            closed: false,
        }
    }

    /// Acción que desactiva Java al cerrar.
    pub(crate) fn set_on_close(&mut self, on_close: Box<dyn FnOnce() + Send>) {
        self.on_close = Some(on_close);
    }

    /// Quita el aviso pendiente: el que drena ya está despierto.
    fn disarm_wake(&self) {
        self.shared.wake_armed.store(false, Ordering::Release);
    }

    fn request_wake(&self) {
        self.shared.request_wake();
    }

    /// Saca el siguiente evento, o `None` si la cola está vacía o cerrada.
    fn pop(&self) -> Option<AndroidIntentEvent> {
        let mut inner = self.shared.inner.lock().ok()?;
        if !inner.open {
            return None;
        }
        inner.queue.pop_front()
    }

    fn has_pending(&self) -> bool {
        self.shared
            .inner
            .lock()
            .map(|inner| inner.open && !inner.queue.is_empty())
            .unwrap_or(false)
    }

    /// Cierra la generación: Java deja de enviar, el router se vacía si sigue
    /// siendo esta generación y la cola se descarta. Idempotente.
    pub(crate) fn close(&mut self) -> usize {
        if std::mem::replace(&mut self.closed, true) {
            return 0;
        }
        if let Ok(mut guard) = ROUTER.lock()
            && guard
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.shared))
        {
            *guard = None;
        }
        let discarded = self.shared.close();
        if let Some(on_close) = self.on_close.take() {
            on_close();
        }
        eprintln!(
            "[android-intent] gen={} closed discarded={discarded}",
            self.shared.generation
        );
        discarded
    }
}

impl std::ops::Drop for BridgeHandle {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------------------
// Entrega en el hilo de UI
// ---------------------------------------------------------------------------

#[derive(Default)]
struct HandlerSlot {
    handler: Option<AndroidIntentHandler>,
    /// Cambia en cada `set`/`clear`; permite que el handler se reemplace a sí
    /// mismo mientras corre.
    version: u64,
}

thread_local! {
    /// Handler de la generación que corre en este hilo.
    static ACTIVE_SLOT: RefCell<Weak<RefCell<HandlerSlot>>> =
        const { RefCell::new(Weak::new()) };
}

fn with_active_slot(
    update: impl FnOnce(&mut HandlerSlot),
) -> Result<(), AndroidIntentHandlerError> {
    let slot = ACTIVE_SLOT
        .with(|active| active.borrow().upgrade())
        .ok_or(AndroidIntentHandlerError::NoEngineThread)?;
    let mut slot = slot
        .try_borrow_mut()
        .map_err(|_| AndroidIntentHandlerError::NoEngineThread)?;
    update(&mut slot);
    Ok(())
}

/// Resultado de un drenaje.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DrainReport {
    /// Eventos entregados al handler.
    pub(crate) delivered: usize,
    /// Eventos descartados por no haber handler.
    pub(crate) no_handler: usize,
}

/// Lado UI del puente: handler, montaje y entrega. Lo posee la `App`.
pub(crate) struct IntentDispatcher {
    slot: Rc<RefCell<HandlerSlot>>,
    bridge: Option<BridgeHandle>,
    mounted: bool,
}

impl IntentDispatcher {
    /// Crea el despachador y lo publica como el activo de este hilo.
    pub(crate) fn new() -> Self {
        let slot = Rc::new(RefCell::new(HandlerSlot::default()));
        ACTIVE_SLOT.with(|active| *active.borrow_mut() = Rc::downgrade(&slot));
        Self {
            slot,
            bridge: None,
            mounted: false,
        }
    }

    /// Conecta el puente de la generación.
    pub(crate) fn attach(&mut self, bridge: BridgeHandle) {
        if let Some(mut previous) = self.bridge.replace(bridge) {
            previous.close();
        }
    }

    /// La UI ya está montada: a partir de aquí se entrega.
    pub(crate) fn mark_mounted(&mut self) {
        if std::mem::replace(&mut self.mounted, true) {
            return;
        }
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.request_wake();
        }
    }

    /// Entrega hasta [`MAX_EVENTS_PER_DRAIN`] eventos. Si quedan más, vuelve a
    /// despertar el loop. Un panic del handler sale de aquí: el evento en
    /// curso cuenta como entregado y el resto queda en la cola, que se
    /// descarta al cerrar la generación.
    pub(crate) fn drain(&mut self, tree: &mut WidgetTree) -> DrainReport {
        let mut report = DrainReport::default();
        let Some(bridge) = self.bridge.as_ref() else {
            return report;
        };
        bridge.disarm_wake();
        if !self.mounted {
            return report;
        }
        for _ in 0..MAX_EVENTS_PER_DRAIN {
            let Some(event) = bridge.pop() else {
                return report;
            };
            let taken = {
                let mut slot = self.slot.borrow_mut();
                let version = slot.version;
                slot.handler.take().map(|handler| (handler, version))
            };
            let Some((mut handler, version)) = taken else {
                Stats::add(&STATS.no_handler, 1);
                report.no_handler += 1;
                eprintln!(
                    "[android-intent] gen={} id={} dropped=no_handler",
                    event.generation, event.id
                );
                continue;
            };
            Stats::add(&STATS.delivered, 1);
            report.delivered += 1;
            handler(tree, &event);
            let mut slot = self.slot.borrow_mut();
            if slot.version == version && slot.handler.is_none() {
                slot.handler = Some(handler);
            }
        }
        if bridge.has_pending() {
            bridge.request_wake();
        }
        report
    }

    /// Cierra el puente de la generación y suelta el handler. Idempotente.
    pub(crate) fn shutdown(&mut self) -> usize {
        let discarded = self.bridge.take().map_or(0, |mut bridge| bridge.close());
        // El handler puede capturar estado de la app: se suelta aquí, no en
        // la generación siguiente.
        let handler = self
            .slot
            .try_borrow_mut()
            .ok()
            .and_then(|mut slot| slot.handler.take());
        drop(handler);
        discarded
    }
}

impl std::ops::Drop for IntentDispatcher {
    fn drop(&mut self) {
        self.shutdown();
        ACTIVE_SLOT.with(|active| {
            let mut active = active.borrow_mut();
            if Weak::ptr_eq(&active, &Rc::downgrade(&self.slot)) {
                *active = Weak::new();
            }
        });
    }
}

// ---------------------------------------------------------------------------
// JNI (solo Android)
// ---------------------------------------------------------------------------

#[cfg(target_os = "android")]
pub(crate) mod jni_bridge {
    //! Registro del nativo y habilitación del lado Java.
    //!
    //! El nativo `nativeIntentEvent(JJI[CI)V` es `private static` y lo declara
    //! `com.thinkly.engine.android.EngineIntentBridge`. Rust obtiene esa clase
    //! con `ImeNativeActivity.intentBridgeClass()` y registra el método
    //! EXACTAMENTE sobre ella: no recorre la jerarquía ni prueba en clases que
    //! no lo declaran (eso es lo que provoca la advertencia de CheckJNI del
    //! puente IME). Registro y `enableIntentBridge` corren en el hilo
    //! principal Java, como un job de `run_on_java_main_thread`.

    use super::{BridgeHandle, Discard, MAX_PAYLOAD_UNITS, receive_from_java};
    use jni::errors::{Error, ErrorPolicy};
    use jni::objects::{JCharArray, JClass, JObject};
    use jni::sys::{jchar, jint, jlong, jobject};
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{Env, EnvUnowned, JValue, NativeMethod, jni_sig, jni_sig_jstr, jni_str};
    use std::any::Any;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use winit::platform::android::activity::AndroidApp;

    static WARNED_NO_BRIDGE: AtomicBool = AtomicBool::new(false);

    /// Instala el puente de `generation`: publica el router y pide a Java que
    /// registre el nativo y entregue lo que tenga guardado.
    pub(crate) fn install(
        app: AndroidApp,
        generation: u64,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> BridgeHandle {
        let mut handle = BridgeHandle::install(generation, wake);
        let close_app = app.clone();
        handle.set_on_close(Box::new(move || {
            post_job(close_app, "disable", move |env, activity| {
                disable(env, activity, generation)
            });
        }));
        post_job(app, "enable", move |env, activity| {
            enable(env, activity, generation)
        });
        handle
    }

    fn post_job(
        app: AndroidApp,
        name: &'static str,
        job: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> Result<(), Error> + Send + 'static,
    ) {
        let callback_app = app.clone();
        app.run_on_java_main_thread(Box::new(move || {
            let vm_ptr = callback_app.vm_as_ptr();
            let activity_ptr = callback_app.activity_as_ptr();
            if vm_ptr.is_null() || activity_ptr.is_null() {
                eprintln!("[android-intent] {name}: punteros JNI nulos");
                return;
            }
            // SAFETY: `vm_ptr` es el `JavaVM*` del proceso; el hilo principal
            // Java ya está adjunto y `attach_current_thread` solo lo detecta.
            let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                vm.attach_current_thread(|env| -> Result<(), Error> {
                    // SAFETY: referencia global PRESTADA por `AndroidApp`; el
                    // clon capturado la mantiene viva y `JObject` no la borra.
                    let activity = unsafe { JObject::from_raw(env, activity_ptr as jobject) };
                    let result = job(env, &activity);
                    if result.is_err() && env.exception_check() {
                        env.exception_describe();
                        env.exception_clear();
                    }
                    result
                })
            }));
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    clear_pending_java_exception(&vm);
                    eprintln!("[android-intent] {name}: error JNI: {err}");
                }
                Err(_) => {
                    clear_pending_java_exception(&vm);
                    eprintln!("[android-intent] {name}: panic contenido");
                }
            }
        }));
    }

    fn clear_pending_java_exception(vm: &JavaVM) {
        let _ = vm.attach_current_thread_with_config(
            || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
            None,
            |env| -> Result<(), Error> {
                if env.exception_check() {
                    env.exception_clear();
                }
                Ok(())
            },
        );
    }

    /// ¿La Activity trae el puente Java? Una Activity sin él (p. ej. una
    /// `NativeActivity` simple) no es un error: se informa una vez y no se
    /// reciben intents.
    fn has_bridge(env: &mut Env<'_>, activity: &JObject<'_>) -> Result<bool, Error> {
        let class = env.get_object_class(activity)?;
        match env.get_method_id(&class, jni_str!("enableIntentBridge"), jni_sig!("(J)V")) {
            Ok(_) => Ok(true),
            Err(Error::MethodNotFound { .. }) => {
                if env.exception_check() {
                    env.exception_clear();
                }
                if !WARNED_NO_BRIDGE.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "[android-intent] la Activity no expone enableIntentBridge: no se reciben intents"
                    );
                }
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    fn enable(env: &mut Env<'_>, activity: &JObject<'_>, generation: u64) -> Result<(), Error> {
        if !has_bridge(env, activity)? {
            return Ok(());
        }
        let class = env
            .call_method(
                activity,
                jni_str!("intentBridgeClass"),
                jni_sig!("()Ljava/lang/Class;"),
                &[],
            )?
            .l()?;
        let class = env.cast_local::<JClass>(class)?;
        // SAFETY: el puntero es `native_intent_event`, cuya firma coincide con
        // el descriptor `(JJI[CI)V` (static: segundo parámetro `JClass`).
        let native = unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("nativeIntentEvent"),
                jni_sig_jstr!("(JJI[CI)V"),
                native_intent_event as *mut c_void,
            )
        };
        // SAFETY: ídem con `native_handover_count` y `(II)V`.
        let count = unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("nativeHandoverCount"),
                jni_sig_jstr!("(II)V"),
                native_handover_count as *mut c_void,
            )
        };
        // SAFETY: `class` es la clase que declara los nativos y los
        // descriptores están verificados contra `EngineIntentBridge.java`.
        unsafe { env.register_native_methods(&class, &[native, count]) }?;
        env.call_method(
            activity,
            jni_str!("enableIntentBridge"),
            jni_sig!("(J)V"),
            &[JValue::Long(generation as i64)],
        )?;
        eprintln!("[android-intent] gen={generation} enabled");
        Ok(())
    }

    fn disable(env: &mut Env<'_>, activity: &JObject<'_>, generation: u64) -> Result<(), Error> {
        if !has_bridge(env, activity)? {
            return Ok(());
        }
        env.call_method(
            activity,
            jni_str!("disableIntentBridge"),
            jni_sig!("(J)V"),
            &[JValue::Long(generation as i64)],
        )?;
        Ok(())
    }

    /// Copia el `char[]` comprobando el tamaño ANTES de reservar memoria.
    fn read_payload(env: &Env<'_>, payload: &JCharArray<'_>) -> Result<Vec<u16>, Discard> {
        if payload.as_raw().is_null() {
            return Err(Discard::Malformed);
        }
        let len = payload.len(env).map_err(|_| Discard::Malformed)?;
        if len > MAX_PAYLOAD_UNITS {
            return Err(Discard::TooLarge);
        }
        let mut units: Vec<jchar> = vec![0; len];
        payload
            .get_region(env, 0, &mut units)
            .map_err(|_| Discard::Malformed)?;
        Ok(units)
    }

    /// Política del callback: un error o panic no cruza a Java y no deja una
    /// excepción pendiente; se registra.
    struct QuietPolicy;

    impl<T: Default, E: std::error::Error> ErrorPolicy<T, E> for QuietPolicy {
        type Captures<'unowned_env_local: 'native_method, 'native_method> = ();

        fn on_error<'unowned_env_local: 'native_method, 'native_method>(
            env: &mut Env<'unowned_env_local>,
            _captures: &mut Self::Captures<'unowned_env_local, 'native_method>,
            err: E,
        ) -> jni::errors::Result<T> {
            if env.exception_check() {
                env.exception_clear();
            }
            eprintln!("[android-intent] error JNI en el callback: {err}");
            Ok(T::default())
        }

        fn on_panic<'unowned_env_local: 'native_method, 'native_method>(
            env: &mut Env<'unowned_env_local>,
            _captures: &mut Self::Captures<'unowned_env_local, 'native_method>,
            payload: Box<dyn Any + Send + 'static>,
        ) -> jni::errors::Result<T> {
            if env.exception_check() {
                env.exception_clear();
            }
            eprintln!("[android-intent] panic contenido en el callback");
            drop(payload);
            Ok(T::default())
        }
    }

    /// Callback nativo: `nativeHandoverCount(counter, amount)`.
    extern "system" fn native_handover_count<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        counter: jint,
        amount: jint,
    ) {
        super::add_handover_count(counter, amount);
    }

    /// Callback nativo: `nativeIntentEvent(generation, seq, origin, payload,
    /// javaDropped)`. Solo copia, valida y encola (ver
    /// [`receive_from_java`]); no toca el árbol, no llama a Java ni a la app.
    extern "system" fn native_intent_event<'local>(
        mut unowned_env: EnvUnowned<'local>,
        _class: JClass<'local>,
        generation: jlong,
        seq: jlong,
        origin: jint,
        payload: JCharArray<'local>,
        java_dropped: jint,
    ) {
        let outcome = unowned_env.with_env(|env| -> Result<(), Error> {
            let units = read_payload(env, &payload);
            let generation = u64::try_from(generation).unwrap_or(0);
            let _ = receive_from_java(
                generation,
                seq,
                origin,
                units.as_deref().map_err(|e| *e),
                java_dropped,
            );
            Ok(())
        });
        outcome.resolve_with::<QuietPolicy, _>(|| ());
    }
}

#[cfg(test)]
pub(crate) mod tests;
