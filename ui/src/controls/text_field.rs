//! F-06 — `TextField`: campo de texto single-line sobre la edición v1 del
//! engine.
//!
//! Este control es una **envoltura delgada y honesta** sobre la edición de
//! texto v1 del motor ([`engine::text_field::TextField`] +
//! [`engine::text_edit::TextEditState`]). No reimplementa el editor: el
//! subárbol (contenedor, label, placeholder, caret y selección), el shaping
//! de las métricas del caret y las decisiones de edición
//! (`TextEditState::apply_key`: insertar, borrar, mover cursor, seleccionar)
//! siguen siendo los de la v1. Lo que añade esta capa es la **separación de
//! responsabilidades** que pide F-06:
//!
//! * **Valor**: [`TextFieldHandle::value`] lee el texto real del editor.
//! * **Edición**: [`TextFieldHandle::set_value`] escribe en el mismo estado
//!   del editor y recorre exactamente la misma ruta de notificación que el
//!   tecleo.
//! * **Validación**: el `validator` se evalúa en cada cambio de texto y solo
//!   fija [`TextFieldHandle::is_valid`] + el tinte de error (paint-only).
//!   **Nunca bloquea la edición**: un valor inválido se sigue pudiendo
//!   teclear y corregir.
//! * **Eventos**: [`TextFieldEvents`] es un struct aparte con `on_change`
//!   (por cambio de texto) y `on_submit` (por `Enter`). Se conectan con
//!   [`TextFieldHandle::set_events`].
//!
//! # API
//!
//! ```text
//! mount_text_field(tree, scope, ctx, parent, props) -> TextFieldHandle
//!     .id()                 WidgetId del contenedor (el que recibe foco)
//!     .value(tree)          texto actual del editor v1
//!     .set_value(tree, s)   escritura programática + on_change
//!     .focus(tree)          foco (el árbol activa el IME automáticamente)
//!     .handle_ime_event(t,e) enruta IME: Commit → texto + on_change
//!     .is_valid()           último resultado del validator
//!     .set_disabled(tree,b) bloquea el tecleo + paint deshabilitado
//!     .set_events(events)   conecta on_change / on_submit
//!     .set_enter_action(a)  Submit (defecto) o Next como acción de Enter
//!     .set_enter_action_with_tree(tree,a) actualiza la tecla IME activa
//!     .scroll_metrics(t)    Option<ScrollMetrics> del contenedor
//!     .scroll_to_start/end(t, Axis)
//! ```
//!
//! # Teclado y `on_change` único
//!
//! El `TextField` del engine expone [`TextField::set_on_change`]; su política
//! esencial de teclado (edición + notificación + `Enter`) corre en un listener
//! **Internal** que el engine instala en [`TextField::new`]. Esta capa **no
//! duplica el editor**: instala UN callback `on_change` que valida y reemite al
//! evento público, y un observador de teclado que solo reaplica el tinte de
//! estado cuando la tecla fue consumida. No hay comparaciones de texto
//! before/after ni emisiones dobles: tecla física, [`TextFieldHandle::set_value`],
//! `ImeEvent::Commit` legacy y las operaciones Android notifican exactamente
//! una vez desde el engine. `disabled` se sincroniza con
//! [`TextField::set_enabled`]: con `enabled=false` el listener Internal no
//! pide IME ni edita/consume teclas.
//!
//! `Enter` (que el engine consume siempre) se enruta por
//! `TextField::set_on_enter` a `on_submit` o al ruteo de `Tab` según
//! [`EnterAction`]. Foco y blur también corren en listeners **Internal** del
//! engine (IME, caret, placeholder y política completa de blur); esta capa
//! añade listeners **Component** que solo reaplican su tinte de estado después
//! de esa sincronización. Los slots `set_on_focus`/`set_on_blur`/`set_on_key`
//! quedan **libres para el usuario**. El click NO se reemplaza: el engine
//! instala un handler CON POSICIÓN (`set_on_click_at`) que mueve el cursor IME
//! dentro del preedit o la selección confirmada fuera de él, y esta capa lo
//! conserva. El portapapeles
//! no se expone como API del control: se hereda el default del engine
//! (`Clipboard::platform_default` en Android; handle perezoso del sistema en
//! desktop de producción, `None` bajo `cfg(test)`), de modo que pegar funciona
//! sin helper en Android una vez que el runtime ejecutó
//! `run_android_with_options`/instaló el backend, y en desktop el backend
//! `arboard` se abre en el primer copy/cut/paste. Si falla, la operación falla
//! cerrada. Este wrapper no recibe `TextFieldOpts`; los consumidores directos
//! del engine pueden opt-out con `clipboard: None` o configurar su propio
//! `Rc<RefCell<Clipboard>>`.
//!
//! Los hijos directos del campo (selección, label, placeholder, caret y los
//! subrayados de composición que el engine crea bajo demanda) son decorativos
//! y nacen con `FocusPolicy::NONE`: el click-to-focus del input enfoca el
//! ancestro enfocable más cercano (el contenedor) y `Tab` no se detiene en
//! ellos. Mismo patrón que button/checkbox/dialog.
//!
//! # `Enter` en single-line
//!
//! El motor normaliza a [`EngineKey::Enter`] toda pulsación de Return,
//! incluida la que algunos backends entregan como `Key::Character('\n')` /
//! `'\r'` (Android/winit 0.30 `NativeActivity`, donde el `KeyCharacterMap`
//! resuelve antes que la tecla nombrada). Este control single-line intercepta
//! esa semántica para `on_submit` (o para navegar con [`EnterAction::Next`]) y
//! NUNCA inserta el salto. Un futuro `TextArea` decidirá insertar `'\n'` al
//! recibir la misma semántica `Enter`. En un commit IME, un salto terminal
//! (LF, CRLF o CR) se trata como Enter después de confirmar el prefijo:
//! `on_enter` lo intercepta y, si devuelve `false` o no existe, se continúa a
//! `on_submit`/`Next`. Los saltos interiores siguen siendo texto single-line
//! saneado por la v1 (pasan a espacio) y no disparan `on_submit`. El pegado usa el
//! portapapeles heredado del engine: platform default en Android y handle
//! perezoso del sistema en desktop de producción (`None` bajo `cfg(test)`). El
//! saneado single-line pertenece a la ruta de pegado del ENGINE.
//!
//! # `Enter`: `Submit` o `Next`
//!
//! [`EnterAction`] decide qué hace `Enter` con el campo enfocado:
//!
//! * [`EnterAction::Submit`] (valor por defecto): emite
//!   [`TextFieldEvents::on_submit`] con el valor vigente. No toca el texto ni
//!   emite `on_change`.
//! * [`EnterAction::Next`]: NO emite eventos ni cambia el valor; reutiliza el
//!   ruteo de `Tab` del engine ([`route_key`] con `KeyInfo { key: Tab, text:
//!   None, modifiers: default }`) para mover el foco al siguiente enfocable.
//!   Reutilizar ese ruteo preserva el *bubbling* de `Tab` y con él el trap
//!   modal de [`crate::controls::dialog`]: el panel consume `Tab` y navega con
//!   `focus_next(_, Some(panel))`. Una llamada directa a `focus_next(_, None)`
//!   habría escapado del scope del panel. El recorrido es el LÓGICO del engine
//!   (DFS pre-orden, no z-index) y envuelve en los extremos; un destino que no
//!   sea otro `TextField` no pide IME y el blur de este campo lo retira.
//!
//! El modo se elige en runtime con [`TextFieldHandle::set_enter_action`] sin
//! remontar (los handlers leen el [`Cell`] compartido) y `Enter` se consume
//! siempre en ambos modos (contrato de la v1). Este control sigue siendo
//! single-line: aquí NO se implementa `TextArea`; un futuro `TextArea` (fuera
//! de este archivo) será quien decida insertar `'\n'`. Un campo deshabilitado
//! sigue siendo candidato de `Tab`/`Next`: es el contrato global de navegación
//! del engine y esta capa no lo altera.
//!
//! En Android, Submit anuncia `TextInputAction::Done` y Next anuncia
//! `TextInputAction::Next`. Si se cambia la política con el IME ya activo,
//! [`TextFieldHandle::set_enter_action_with_tree`] publica el snapshot nuevo
//! para refrescar la tecla de acción. `performEditorAction` y un Enter de la
//! conexión IME confirman primero cualquier preedit Android y luego terminan
//! en la misma política Submit/Next. Si Enter físico llega directo por
//! NativeActivity/winit, el respaldo Android confirma el preedit del modelo y
//! publica el snapshot final antes de enviar; si Java lo intercepta, consume
//! la pareja down/up y su eco de acción. Enter físico de escritorio conserva
//! la composición y no envía mientras el IME todavía tiene preedit.
//!
//! # Dependencia de reentrada de `Next`
//!
//! `Next` llama a [`route_key`] DENTRO del handler de teclado del campo, al que
//! el engine invocó con [`WidgetTree::invoke_on_key`] (take/restore): durante
//! esa llamada el handler de ESTE widget está temporalmente fuera del árbol.
//! Por eso el primer destinatario de `Tab` (el propio campo enfocado) no tiene
//! handler y devuelve `false` sin reentrar, y la tecla asciende a los ancestros
//! (trap del diálogo) antes del fallback global. Es una dependencia del
//! contrato de `invoke_on_key`, no un estado propio, y está cubierta por tests.
//! Además el handler no retiene ningún `RefCell` prestado mientras rutea:
//! `on_submit` y las lecturas del estado sueltan su borrow antes, de modo que
//! el blur/foco que dispara la navegación puede reentrar en los handlers del
//! control sin `BorrowMutError`.
//!
//! # IME (B5.4)
//!
//! El motor sincroniza la intención de IME con el foco: al enfocar el campo
//! (con capacidad de entrada y `text_input_enabled`) el árbol marca
//! `ime_active` automáticamente y lo limpia al salir; deshabilitar o pasar a
//! ReadOnly también lo apaga. El control ya no llama a `set_ime_active` en
//! `focus` ni en `set_disabled`. `App::sync_ime_state` cruza esa señal con el
//! foco real. El listener Internal de blur delega en `TextField::handle_blur`:
//! confirma la composición, desactiva menú/tiradores táctiles y deselecciona;
//! si el texto confirmado cambia, emite `on_change` antes de la acción del
//! nuevo foco. Si el foco se fue al menú del gesto, esa misma API preserva la
//! selección y el preedit. Esta capa no duplica ninguna de esas reglas: solo
//! reaplica el tinte de estado desde sus listeners Component.
//!
//! El engine instala un [`WidgetTree::set_ime_receiver`] en el contenedor, así
//! que `App` entrega los `ImeEvent` con `tree.dispatch_ime` **sin** handler
//! manual y el árbol los enruta al campo enfocado. La ruta manual sigue
//! disponible: si la app configura `EngineConfig::with_ime_handler`, ese
//! handler tiene prioridad y puede llamar a
//! [`TextFieldHandle::handle_ime_event`]. En builds Android, el `TextField` del
//! engine instala automáticamente su `TextInputRegistration`: su snapshot es
//! `SingleLine`/`cursor_rect: None` y anuncia `TextInputAction::Done` por
//! defecto o `Next` si se configura [`EnterAction::Next`]. `performEditorAction`
//! sigue el mismo handler de `Enter` físico; `sendKeyEvent(KEYCODE_ENTER)` se
//! intercepta con el snapshot Rust si conserva preedit, o se enruta como tecla
//! normal para que actúe el respaldo Android. La AUTORIDAD la decide el
//! `App`, no este control ni el registro: con `AndroidImeBridge::install`
//! correcto no se entrega la ruta legacy; si el bridge falla o no existe, los
//! `ImeEvent` legacy llegan al handle y se aplican normalmente.
//!
//! Como [`TextFieldHandle::handle_ime_event`] y
//! [`TextFieldHandle::describe_semantics`] toman `&self`, el handle puede
//! compartirse como `Rc<TextFieldHandle>` (sin `RefCell`) entre un handler IME
//! manual y `on_change`; las operaciones que sí mutan el control
//! (`set_value`, `set_disabled`, `focus`, `set_events`, `set_enter_action`)
//! siguen pidiendo `&mut` (el dueño del handle decide cómo prestarlo mientras
//! edita):
//!
//! ```text
//! let field = Rc::new(mount_text_field(tree, &scope, &ctx, parent, props));
//!
//! let ime_field = Rc::clone(&field);           // solo si se usa ruta manual
//! let cfg = EngineConfig::default().with_ime_handler(Box::new(
//!     move |tree, event| { let _ = ime_field.handle_ime_event(tree, event); }));
//!
//! // on_change puede refrescar la semántica con el MISMO Rc:
//! //   field.describe_semantics(&mut store);
//! ```
//!
//! Flujo automático (sin handler): focus → árbol marca `ime_active` →
//! `App::sync_ime_state` → `set_ime_allowed` → `ImeEvent` →
//! `tree.dispatch_ime` → receptor del campo → `handle_ime_event` → texto +
//! `on_change`. Con handler manual, `App` lo invoca en lugar de
//! `dispatch_ime`. `Preedit` se registra y se PINTA (texto de presentación +
//! subrayado) sin tocar el confirmado; `Disabled` la descarta. Solo `Commit`
//! cambia el texto y, por tanto, emite `on_change` una vez.
//!
//! # Placeholder
//!
//! Se usa el placeholder **nativo** de la v1: el nodo de placeholder muestra
//! el texto cuando el valor está vacío y el campo no tiene foco. No se añade
//! un overlay ni un `Show`: el motor ya posee ese nodo en el subárbol y su
//! sincronización es la única fuente de verdad.
//!
//! # Estados visuales (M-04, paint-only)
//!
//! `focus`, `invalid` y `disabled` solo cambian el color de un
//! [`Paint::Solid`] del contenedor (y la visibilidad del caret, que la v1
//! resuelve con `None`/`Solid`, también paint-only). Ningún estado crea,
//! destruye o reordena nodos, ni sube `layout_dirty`. El tinte se reaplica con
//! `TextField::set_visual_sync_handler` al final de CADA sync del engine
//! (click, tecla, IME legacy, commit de protocolo, blur, `set_value`), sin
//! capturar el árbol en `on_change`.
//!
//! # Exclusiones heredadas de la edición v1
//!
//! Lista verificada del README (sección de edición), con la precisión de que
//! este control intercepta `Enter` para `on_submit` o para [`EnterAction::Next`]:
//!
//! | Exclusión | Comportamiento real de la v1 |
//! |---|---|
//! | Multi-line | NO: `insert_str` convierte `\n`/`\r` en espacio; `Tab`/flechas verticales no se consumen y `Enter` se reserva para `on_submit`/`Next` (nunca inserta un salto: un backend que lo entregue como `Character('\n')` lo ve normalizado a `Enter` por el motor) |
//! | IME | SÍ en foco/blur (pide el teclado), `Preedit` (texto de presentación + subrayado) y `Commit`; Android usa `TextInputRegistration` automático |
//! | Blink de caret | NO implementado: el caret queda visible mientras hay foco |
//! | Clipboard Android | Platform default aceptado (JNI cableado); en desktop el default es `None` (arboard opt-in del llamador) |
//! | Índices por char | Cursor y selección en índices de **char** (no bytes): es una garantía para ñ/acentos/emoji, pero el mapeo byte↔char es O(n) y no hay índices de byte públicos |
//!
//! Limitaciones adicionales de la v1 que afectan a este control:
//!
//! * El caret solo se posiciona en el click si el layout ya está computado:
//!   el handler CON POSICIÓN del engine degrada al final del texto cuando
//!   falta (contrato documentado del motor). Este control no reimplementa
//!   ese mapeo ni mueve el caret por su cuenta.
//! * La navegación por `Tab` es la global del engine (`focus_next`): el
//!   campo participa como UN único candidato (sus hijos decorativos no son
//!   enfocables) y el foco no hace bubbling dentro del subárbol.
//!   [`EnterAction::Next`] reutiliza ESE mismo ruteo (incluido su bubbling a
//!   ancestros), así que no añade una segunda política de navegación.
//! * `on_submit` es posible **porque** la v1 consume `Enter` y este wrapper
//!   intercepta esa tecla; no existe un evento de "confirmación" en el motor.
//!
//! # Accesibilidad (semántica declarativa, v1)
//!
//! [`TextFieldHandle::describe_semantics`] instala en el [`SemanticStore`] del
//! LLAMADOR una [`SemanticInfo`] con:
//!
//! * rol [`SemanticRole::TextField`];
//! * nombre accesible = placeholder (v1: el control no tiene otra etiqueta; el
//!   placeholder es el texto que el usuario ve cuando el campo está vacío);
//! * [`SemanticInfo::with_value`] con el texto vigente del editor;
//! * [`SemanticInfo::with_disabled`] con el flag actual.
//!
//! Con un [`SemanticsHandle`] en el contexto, las ediciones actualizan el
//! valor automáticamente. Un store manual requiere volver a describir el
//! control; los cambios de estado también requieren actualización explícita.
//! Un campo marcado `secure` en el store nunca conserva ni publica su valor.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use engine::config::ImeEvent;
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers, route_key};
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore, SemanticsHandle};
use engine::taffy::Style;
use engine::text::TextLayoutOptions;
use engine::text_edit::TextEditState;
use engine::text_field::{BackspaceAtStartHandler, EnterInterceptor, TextField, TextFieldOpts};
use engine::text_input::TextInputAction;
use engine::{ChangeListener, ListenerId, ListenerPhase};

pub use engine::text_input::{InputFilter, KeyboardType};

use crate::controls::editor_style::EditorTextStyle;
use engine::tree::{Axis, Border, FocusPolicy, Paint, ScrollMetrics, TreeId, WidgetId, WidgetTree};

use crate::compose::TreeHandle;
use crate::context::ContextStore;
use crate::scope::Scope;
use crate::theme::{ControlState, StyleResolver, Theme, Variant, focus_background};
use crate::tree_identity::same_tree;

/// Alto del campo en px lógicos (el motor usa 36 por defecto).
const FIELD_HEIGHT: f32 = 40.0;
/// Radio de esquina del campo en px lógicos.
const CORNER_RADIUS: f32 = 10.0;

/// Fondo del campo sin foco: token `surface` del tema.
#[must_use]
fn field_background(theme: &Theme) -> [f32; 4] {
    theme.surface.to_array()
}

/// Tinte de error: token `error` del tema.
#[must_use]
fn invalid_background(theme: &Theme) -> [f32; 4] {
    theme.error.to_array()
}

/// Fondo deshabilitado: `surface` con el `disabled_overlay` del tema
/// (`Variant::Neutral` en `ControlState::Disabled`).
#[must_use]
fn disabled_background(theme: &Theme) -> [f32; 4] {
    StyleResolver::new(theme, Variant::Neutral, ControlState::Disabled)
        .resolve_background()
        .to_array()
}

/// Validación de solo lectura que corre en cada cambio de texto.
///
/// Recibe el valor vigente y devuelve si es válido. Alias del shape que
/// expone [`TextFieldProps::validator`].
pub type Validator = Box<dyn Fn(&str) -> bool + 'static>;

/// Callback mutable invocado con el texto vigente.
///
/// Alias del shape que exponen [`TextFieldEvents::on_change`] y
/// [`TextFieldEvents::on_submit`] (ambos `FnMut(&str)`).
pub type ChangeCallback = Box<dyn FnMut(&str)>;

/// Callback de edición con acceso temporal al árbol.
///
/// Corre DENTRO del listener Component que ya reemite `Change`: recibe el
/// `&mut WidgetTree` y un snapshot `String` estable del valor del evento. El
/// árbol no escapa del callback (`'static`, sin lifetime) y no se retiene
/// ningún préstamo del editor durante la llamada. Se conecta con
/// [`TextFieldHandle::set_on_change_with_tree`] /
/// [`TextFieldHandle::set_on_submit_with_tree`] o desde los builders
/// `on_change_with_tree` / `on_submit_with_tree`.
pub type TreeChangeCallback = Box<dyn FnMut(&mut WidgetTree, &str)>;

/// Acción que dispara `Enter` en un [`TextFieldHandle`].
///
/// Se elige en runtime con [`TextFieldHandle::set_enter_action`]; el valor por
/// defecto es [`EnterAction::Submit`] (contrato previo del control). No es
/// parte de [`TextFieldProps`] ni de [`TextFieldEvents`]: ambos structs
/// conservan sus campos para no romper literales existentes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EnterAction {
    /// Emite [`TextFieldEvents::on_submit`] con el valor vigente. No cambia el
    /// texto ni emite `on_change`.
    #[default]
    Submit,
    /// No emite eventos ni cambia el valor: reutiliza el ruteo de `Tab` del
    /// engine para mover el foco al siguiente enfocable (ver "Enter: Submit o
    /// Next" en la doc del módulo).
    Next,
}

fn text_input_action_for_enter(action: EnterAction) -> TextInputAction {
    match action {
        EnterAction::Submit => TextInputAction::Done,
        EnterAction::Next => TextInputAction::Next,
    }
}

/// Props de montaje de un [`TextFieldHandle`].
///
/// `variant` viaja con el control por paridad con el resto de controles F-06;
/// los colores base y los estados M-04 salen del [`Theme`] resuelto por
/// contexto en [`mount_text_field`] (fallback `Theme::light`).
pub struct TextFieldProps {
    /// Texto mostrado por el editor cuando el valor está vacío y no hay
    /// preedit visible, con o sin foco.
    pub placeholder: String,
    /// Color del placeholder. `None` conserva el default del engine (también
    /// es el default de apariencia de esta capa).
    pub placeholder_color: Option<[f32; 4]>,
    /// Valor inicial del editor (sí dispara validación, NO dispara
    /// `on_change`: no es una edición del usuario).
    pub initial_value: String,
    /// Variante semántica del control (paridad F-06).
    pub variant: Variant,
    /// Si `false`, permite seleccionar/copiar pero no editar (ReadOnly).
    pub editable: bool,
    /// Si `false`, el campo queda Disabled (sin foco, IME ni interacción).
    pub enabled: bool,
    /// Borde exterior del contenedor. `None` = sin borde (default actual).
    pub border: Option<Border>,
    /// Radio de las esquinas del fondo en px lógicos (default 10.0).
    pub corner_radius: f32,
    /// Padding horizontal interior en px lógicos (default 10.0, el del engine).
    pub horizontal_padding: f32,
    /// Validación que corre en cada cambio de texto. `None` = siempre válido.
    /// Solo fija `is_valid` + estado visual; **nunca** bloquea la edición.
    pub validator: Option<Validator>,
    /// Tipo de teclado solicitado al IME. Default [`KeyboardType::Text`]; el
    /// engine lo deriva del filtro cuando el teclado queda en `Text`.
    pub keyboard: KeyboardType,
    /// Filtro aplicado a cada inserción de texto. Default
    /// [`InputFilter::None`].
    pub filter: InputFilter,
}

impl Default for TextFieldProps {
    fn default() -> Self {
        Self {
            placeholder: String::new(),
            placeholder_color: None,
            initial_value: String::new(),
            variant: Variant::default(),
            editable: true,
            enabled: true,
            border: None,
            corner_radius: CORNER_RADIUS,
            horizontal_padding: 10.0,
            validator: None,
            keyboard: KeyboardType::Text,
            filter: InputFilter::None,
        }
    }
}

/// Eventos separados del valor y de la validación (spec F-06).
///
/// Se conectan DESPUÉS del montaje con
/// [`TextFieldHandle::set_events`], de modo que el mismo control puede
/// montarse antes de que el llamador tenga listos sus callbacks.
pub struct TextFieldEvents {
    /// Se invoca por cada cambio **de texto** (tecleo, borrado, cortar, commit
    /// IME o [`TextFieldHandle::set_value`]). No se invoca por mover el cursor
    /// ni por cambiar la selección. El store del contexto se actualiza
    /// automáticamente; los stores manuales deben refrescarse explícitamente.
    pub on_change: Option<ChangeCallback>,
    /// Se invoca cuando el usuario pulsa `Enter` con el campo habilitado y la
    /// acción vigente es [`EnterAction::Submit`], con el valor vigente. La
    /// tecla se consume (contrato de la v1).
    pub on_submit: Option<ChangeCallback>,
}

/// Callbacks con acceso al árbol; privado para no ampliar la API pública de
/// [`TextFieldEvents`].
///
/// Cada slot guarda una LISTA en orden de registro: los builders acumulan
/// varios handlers y el emisor los recorre con las comprobaciones de
/// liveness/generación entre ellos.
struct TreeEvents {
    on_change: Vec<TreeChangeCallback>,
    on_submit: Vec<TreeChangeCallback>,
}

/// Estado compartido entre el handle y los handlers del árbol.
struct Shared {
    /// Liveness del handle: el cleanup del scope la apaga al desmontar. Es el
    /// equivalente a `tree.contains` para los métodos que no reciben árbol
    /// (`set_events`, `set_enter_action`, `describe_semantics`).
    alive: Cell<bool>,
    /// Último resultado del validator (`true` si no hay validator).
    valid: Cell<bool>,
    /// Acción de `Enter` vigente ([`EnterAction::Submit`] por defecto): los
    /// handlers vivos la leen en cada pulsación, así que se cambia en runtime.
    enter_action: Cell<EnterAction>,
    /// Acción IME explícita. `None` sigue la acción derivada de `EnterAction`.
    ime_action_override: Cell<Option<TextInputAction>>,
    /// Fondo explícito gana sobre los colores de estado del tema.
    explicit_background: Cell<Option<[f32; 4]>>,
    /// Callbacks mutables conectados por [`TextFieldHandle::set_events`].
    events: RefCell<TextFieldEvents>,
    /// Epoch de `set_events`: un reemplazo/limpieza hecho desde el propio
    /// callback es explícito y no se restaura el callback viejo.
    events_epoch: Cell<u64>,
    /// Callback con árbol, separado de [`TextFieldEvents`] para conservar los
    /// literales públicos existentes.
    tree_events: RefCell<TreeEvents>,
    /// Generación del slot `on_change` con árbol. Cada slot tiene la suya: un
    /// reemplazo de Submit desde Change no invalida la restauración de Change.
    tree_change_epoch: Cell<u64>,
    /// Generación del slot `on_submit` con árbol.
    tree_submit_epoch: Cell<u64>,
    /// Validación de solo lectura; corre fuera de los handlers de pintura.
    validator: Option<Validator>,
    /// Tema capturado del contexto al montar (fallback `Theme::light`).
    theme: Theme,
    /// Protección de datos sensibles (ver `crate::sensitivity`).
    protection: crate::sensitivity::Protection,
    /// Base del borrador para la restauración; inactiva si no participa.
    restore: Rc<crate::restore::Track>,
    /// La restauración de estado puede devolverle el foco
    /// ([`crate::restore::FocusRestore`]).
    restore_focus: Cell<bool>,
    /// El editor mientras participa en la restauración, aunque la app suelte
    /// su handle. Se suelta al desmontar el scope.
    restored: RefCell<Option<Rc<TextField>>>,
}

/// Handle de un campo de texto montado.
///
/// ⚠️ No es RAII del nodo: el dueño es el [`Scope`]. Tras
/// `scope.dismount(&mut tree)` el handle queda huérfano y sus métodos
/// mutadores son no-op silenciosos (guard `tree.contains`). [`Self::value`] y
/// [`Self::is_valid`] siguen siendo legibles porque el estado de edición vive
/// en un `Rc` independiente del árbol, pero ya no se pintan.
pub struct TextFieldHandle {
    /// Contenedor del campo: el widget que recibe foco y teclas.
    id: WidgetId,
    /// Árbol donde se montó el campo (contrato 2D.0 §5.5).
    tree: TreeId,
    /// Nombre accesible del campo (v1: el placeholder, ver "Accesibilidad").
    label: RefCell<String>,
    /// Variante semántica recibida en las props (ver [`TextFieldProps`]).
    variant: Variant,
    /// Componente del motor, dueño privado del subárbol y de los visuales.
    /// El `Rc` permite observarlo desde el hook visual sin crear un ciclo.
    /// `None` en un handle muerto: un montaje rechazado por `TreeMismatch` no
    /// crea árbol, nodos, listeners ni campo.
    field: Option<Rc<TextField>>,
    /// Estado de edición v1 compartido (texto, cursor, selección en chars).
    state: Rc<RefCell<TextEditState>>,
    /// Estado de validación, liveness y eventos.
    shared: Rc<Shared>,
}

impl TreeHandle for TextFieldHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl TextFieldHandle {
    /// Handle muerto para un montaje rechazado por `TreeMismatch` o por un
    /// scope ya desmontado (2D.0 §5.4/§5.7).
    ///
    /// No crea `WidgetTree`, nodos, listeners ni campo del engine: el id es
    /// [`WidgetId::dangling`] y el estado compartido nace con `alive = false`,
    /// así que todos los métodos son no-op sin paniqueo. Conserva el `TreeId`
    /// recibido para que los guards de identidad y `contains` lo traten como
    /// muerto con cualquier árbol.
    fn dead(tree: TreeId) -> Self {
        Self {
            id: WidgetId::dangling(),
            tree,
            label: RefCell::new(String::new()),
            variant: Variant::Neutral,
            field: None,
            state: Rc::new(RefCell::new(TextEditState::default())),
            shared: Rc::new(Shared {
                protection: Default::default(),
                restore: Rc::default(),
                restore_focus: Cell::new(true),
                restored: RefCell::new(None),
                alive: Cell::new(false),
                valid: Cell::new(true),
                enter_action: Cell::new(EnterAction::default()),
                ime_action_override: Cell::new(None),
                explicit_background: Cell::new(None),
                events: RefCell::new(TextFieldEvents {
                    on_change: None,
                    on_submit: None,
                }),
                events_epoch: Cell::new(0),
                tree_events: RefCell::new(TreeEvents {
                    on_change: Vec::new(),
                    on_submit: Vec::new(),
                }),
                tree_change_epoch: Cell::new(0),
                tree_submit_epoch: Cell::new(0),
                validator: None,
                theme: Theme::light(),
            }),
        }
    }

    /// Campo del engine, si este handle nació de un montaje real.
    fn field(&self) -> Option<&TextField> {
        self.field.as_deref()
    }

    /// `Rc` del campo para registrar listeners, si existe.
    fn field_rc(&self) -> Option<&Rc<TextField>> {
        self.field.as_ref()
    }

    /// Identidad de árbol que además trata un handle muerto como no-op sin
    /// diagnóstico: un handle muerto debe aceptar cualquier árbol en silencio.
    fn tree_matches(&self, tree: &WidgetTree) -> bool {
        if self.field.is_none() || !self.shared.alive.get() {
            return false;
        }
        same_tree(self.tree, tree)
    }

    /// Id del contenedor del campo (el widget que recibe foco y teclas).
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// Variante semántica con la que se montó (paridad F-06).
    #[must_use]
    pub fn variant(&self) -> &Variant {
        &self.variant
    }

    /// Valor actual: lectura del estado real del editor v1 (índices de char
    /// internos, texto UTF-8 expuesto como `String`). Tras el dismount devuelve
    /// el último estado conocido; no muta nada.
    #[must_use]
    pub fn value(&self, _tree: &WidgetTree) -> String {
        self.state.borrow().text().to_owned()
    }

    /// Edición programática: escribe en el editor v1 por la MISMA ruta que el
    /// tecleo (reemplaza todo el texto, cursor al final) y dispara
    /// `on_change` exactamente una vez si el valor cambió. No-op tras el
    /// dismount.
    pub fn set_value(&mut self, tree: &mut WidgetTree, value: &str) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        // El engine centraliza la mutación y la notificación `on_change`
        // (nuestro callback valida y emite); aquí solo se reaplica el tinte de
        // estado, que es pintura propia de esta capa.
        let Some(field) = self.field() else {
            return;
        };
        field.set_value(tree, value);
        apply_state_paint(tree, self.id, field, &self.shared);
    }

    /// Reemplaza el texto y fija el caret en chars; `on_change` se emite como
    /// máximo una vez por el cambio de texto.
    pub fn set_text_and_caret(&mut self, tree: &mut WidgetTree, value: &str, caret: usize) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_text_and_caret(tree, value, caret);
        apply_state_paint(tree, self.id, field, &self.shared);
    }

    /// Reemplaza el texto y fija una selección dirigida `(anchor, cursor)`.
    pub fn set_text_and_selection(
        &mut self,
        tree: &mut WidgetTree,
        value: &str,
        anchor: usize,
        cursor: usize,
    ) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_text_and_selection(tree, value, anchor, cursor);
        apply_state_paint(tree, self.id, field, &self.shared);
    }

    /// Lleva el foco al campo. El árbol activa el IME automáticamente al
    /// enfocar (y lo limpia al salir). Un campo Disabled no se enfoca (su
    /// política es `NONE`). Paint-only: ni layout ni escena cambian por sí
    /// mismos. No-op tras el dismount.
    pub fn focus(&mut self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.focus(tree);
        refresh(tree, self.id, field, &self.shared);
    }

    /// Último resultado del validator (`true` si no se configuró ninguno).
    /// Tras el dismount devuelve el último estado conocido; no muta nada.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.shared.valid.get()
    }

    /// Habilita o deshabilita el campo delegando en el engine.
    ///
    /// Si `false`: guarda la `FocusPolicy` vigente, la pone en `NONE`, libera
    /// el foco y cancela composición/sesión; el tecleo y el IME quedan
    /// bloqueados. Al rehabilitar se restaura la política, sin recuperar el
    /// foco ni tocar `editable`.
    ///
    /// No-op tras el dismount.
    pub fn set_enabled(&self, tree: &mut WidgetTree, enabled: bool) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_enabled(tree, enabled);
        refresh(tree, self.id, field, &self.shared);
    }

    /// ¿El campo está habilitado para interacción? Tras el dismount devuelve
    /// el último estado conocido; no muta nada.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.field
            .as_deref()
            .is_some_and(|field| field.is_enabled())
    }

    /// Conmutador `ReadOnly` del editor: `false` permite seleccionar/copiar
    /// pero no editar, pegar ni cortar. Delegado al engine. No-op tras el
    /// dismount.
    pub fn set_editable(&self, tree: &mut WidgetTree, editable: bool) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_editable(tree, editable);
        apply_state_paint(tree, self.id, field, &self.shared);
    }

    /// ¿El campo admite edición interactiva? Tras el dismount devuelve el
    /// último estado conocido; no muta nada.
    #[must_use]
    pub fn is_editable(&self) -> bool {
        self.field
            .as_deref()
            .is_some_and(|field| field.is_editable())
    }

    /// Habilita o deshabilita el campo. **Diferencia histórica**: antes
    /// `set_disabled(true)` también ponía `editable=false`; ahora solo delega
    /// en [`Self::set_enabled`] y no toca `editable`. No-op tras el dismount.
    pub fn set_disabled(&mut self, tree: &mut WidgetTree, disabled: bool) {
        self.set_enabled(tree, !disabled);
    }

    /// Placeholder vigente (vacío = sin placeholder). Tras el dismount devuelve
    /// el último estado conocido; no muta nada.
    #[must_use]
    pub fn placeholder(&self) -> String {
        self.field
            .as_deref()
            .map_or_else(String::new, TextField::placeholder)
    }

    /// Sustituye el placeholder y refresca las visuales. No emite
    /// `on_change`. Actualiza también el nombre accesible. No-op tras el
    /// dismount.
    pub fn set_placeholder(&self, tree: &mut WidgetTree, placeholder: &str) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        *self.label.borrow_mut() = placeholder.to_owned();
        field.set_placeholder(tree, placeholder);
        apply_state_paint(tree, self.id, field, &self.shared);
    }

    /// Sustituye el color del placeholder y refresca las visuales. No-op tras
    /// el dismount.
    pub fn set_placeholder_color(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_placeholder_color(tree, color);
        apply_state_paint(tree, self.id, field, &self.shared);
    }

    /// Actualiza peso, interlineado y alineación sin remontar.
    pub fn set_text_style(
        &self,
        tree: &mut WidgetTree,
        weight: Option<f32>,
        options: TextLayoutOptions,
    ) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.set_text_style(tree, weight, options);
        }
    }

    /// Actualiza el color del texto sin perderlo en la siguiente sincronización.
    pub fn set_text_color(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.set_text_color(tree, color);
        }
    }

    /// Restaura el color de texto definido por las opciones/tema de montaje.
    pub fn reset_text_color(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.reset_text_color(tree);
        }
    }

    /// Actualiza el tamaño tipográfico del texto y del caret.
    pub fn set_font_size(&self, tree: &mut WidgetTree, font_size: f32) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.set_font_size(tree, font_size);
        }
    }

    /// Restaura el tamaño de fuente definido por las opciones de montaje.
    pub fn reset_font_size(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.reset_font_size(tree);
        }
    }

    /// Cambia el padding interior horizontal sin remontar el editor.
    pub fn set_padding(&self, tree: &mut WidgetTree, horizontal: f32) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.set_padding(tree, horizontal);
        }
    }

    /// Restaura el padding interior configurado al montar el editor.
    pub fn reset_padding(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.reset_padding(tree);
        }
    }

    /// Actualiza ambos fondos (con y sin foco) sin remontar.
    pub fn set_background(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        self.shared.explicit_background.set(Some(color));
        if let Some(field) = self.field() {
            field.set_background(tree, color);
        }
    }

    /// Restaura los fondos definidos por el tema de montaje.
    pub fn reset_background(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        self.shared.explicit_background.set(None);
        if let Some(field) = self.field() {
            field.reset_background(tree);
        }
    }

    /// Instala el interceptor de Enter; la presencia puede activar la tecla
    /// `Done` del IME Android.
    pub fn set_on_enter_intercept(&self, handler: Option<EnterInterceptor>) {
        if let Some(field) = self.field() {
            field.set_on_enter_intercept(handler);
            if let Some(action) = self.shared.ime_action_override.get() {
                field.set_text_input_action(action);
            }
        }
    }

    /// Cambia la acción nativa anunciada al IME, sin alterar el tratamiento
    /// de `Enter` que definen `on_enter`/`on_submit`.
    ///
    /// `None`, `Done` y `Next` se publican como acción IME; en Android,
    /// `None` deja la tecla como Enter. El override se conserva frente a
    /// cambios posteriores de [`EnterAction`] y se puede quitar con
    /// [`Self::reset_ime_action_with_tree`].
    pub fn set_ime_action_with_tree(&self, tree: &mut WidgetTree, action: TextInputAction) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        self.shared.ime_action_override.set(Some(action));
        if let Some(field) = self.field() {
            field.set_text_input_action_with_tree(tree, action);
        }
    }

    /// Acción IME vigente. Devuelve el override explícito o la acción derivada
    /// de [`EnterAction`] cuando no hay override.
    #[must_use]
    pub fn ime_action(&self) -> TextInputAction {
        self.shared
            .ime_action_override
            .get()
            .unwrap_or_else(|| text_input_action_for_enter(self.shared.enter_action.get()))
    }

    /// Quita el override de acción IME y vuelve a seguir `EnterAction`
    /// (`Submit` → `Done`, `Next` → `Next`).
    pub fn reset_ime_action_with_tree(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        self.shared.ime_action_override.set(None);
        if let Some(field) = self.field() {
            field.set_text_input_action_with_tree(
                tree,
                text_input_action_for_enter(self.shared.enter_action.get()),
            );
        }
    }

    /// Instala el callback para Backspace al inicio del texto.
    pub fn set_on_backspace_at_start(&self, handler: Option<BackspaceAtStartHandler>) {
        if let Some(field) = self.field() {
            field.set_on_backspace_at_start(handler);
        }
    }

    /// Cambia la política de foco del editor. Mientras está Disabled, la
    /// política se guarda y se aplica al rehabilitar. No-op tras el dismount.
    pub fn set_focus_policy(&self, tree: &mut WidgetTree, policy: FocusPolicy) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_focus_policy(tree, policy);
    }

    /// Selección vigente como `(anchor, cursor)` en chars, si existe. Tras el
    /// dismount devuelve el último estado conocido; no muta nada.
    #[must_use]
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.field.as_deref().and_then(TextField::selection)
    }

    /// Selección vigente como rango normalizado en chars.
    #[must_use]
    pub fn selection_range(&self) -> Option<std::ops::Range<usize>> {
        self.field.as_deref().and_then(TextField::selection_range)
    }

    /// Posición del caret en chars. Tras el dismount devuelve el último estado
    /// conocido; no muta nada.
    #[must_use]
    pub fn caret(&self) -> usize {
        self.field.as_deref().map_or(0, TextField::caret)
    }

    /// Fija la selección programática (anchor/cursor en chars). Permitida en
    /// ReadOnly y Disabled. No-op tras el dismount.
    pub fn set_selection(&self, tree: &mut WidgetTree, anchor: usize, cursor: usize) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_selection(tree, anchor, cursor);
    }

    /// Fija el caret programático en chars. Permitida en ReadOnly y Disabled.
    /// No-op tras el dismount.
    pub fn set_caret(&self, tree: &mut WidgetTree, pos: usize) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_caret(tree, pos);
    }

    /// Selecciona todo el texto. No-op tras el dismount.
    pub fn select_all(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.select_all(tree);
    }

    /// Limpia la selección. No-op tras el dismount.
    pub fn clear_selection(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.clear_selection(tree);
    }

    /// Inserta texto en el caret reemplazando la selección (single-line:
    /// `\n`/`\r` se sanean a espacio). Permitida en ReadOnly y Disabled.
    /// No-op tras el dismount.
    pub fn insert_text(&self, tree: &mut WidgetTree, text: &str) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.insert_text(tree, text);
        apply_state_paint(tree, self.id, field, &self.shared);
    }

    /// Copia la selección al portapapeles del engine. Devuelve si la acción se
    /// aceptó. No-op (false) tras el dismount.
    #[must_use]
    pub fn copy(&self, tree: &mut WidgetTree) -> bool {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return false;
        }
        let Some(field) = self.field() else {
            return false;
        };
        field.copy(tree)
    }

    /// Corta la selección. Respeta ReadOnly/Disabled. No-op (false) tras el
    /// dismount.
    #[must_use]
    pub fn cut(&self, tree: &mut WidgetTree) -> bool {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return false;
        }
        let Some(field) = self.field() else {
            return false;
        };
        field.cut(tree)
    }

    /// Pega desde el portapapeles del engine. Respeta ReadOnly/Disabled.
    /// No-op (false) tras el dismount.
    #[must_use]
    pub fn paste(&self, tree: &mut WidgetTree) -> bool {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return false;
        }
        let Some(field) = self.field() else {
            return false;
        };
        field.paste(tree)
    }

    /// Aplica un borde al contenedor vía árbol. `None` lo retira (grosor 0).
    /// No-op tras el dismount.
    pub fn set_border(&self, tree: &mut WidgetTree, border: Option<Border>) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        tree.set_border(
            self.id,
            border.unwrap_or(Border {
                width: 0.0,
                color: [0.0; 4],
            }),
        );
    }

    /// Fija el radio de esquinas vía árbol. No-op tras el dismount.
    pub fn set_corner_radius(&self, tree: &mut WidgetTree, radius: f32) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        tree.set_corner_radius(self.id, radius);
    }

    /// Métricas de scroll del contenedor según el último layout calculado.
    ///
    /// Paridad con [`crate::controls::text_area::TextAreaHandle`]: delega en
    /// [`WidgetTree::scroll_metrics`] sobre el id del contenedor, sin medir
    /// texto ni copiar offsets. `None` si el handle quedó obsoleto (dismount) o
    /// si el nodo nunca tuvo layout.
    #[must_use]
    pub fn scroll_metrics(&self, tree: &WidgetTree) -> Option<ScrollMetrics> {
        if tree.id() != self.tree || !self.shared.alive.get() || !tree.contains(self.id) {
            return None;
        }
        tree.scroll_metrics(self.id)
    }

    /// Lleva el eje `axis` al inicio (offset 0), preservando el otro eje.
    ///
    /// Paridad con el área de texto; delegado en
    /// [`WidgetTree::scroll_to_start`]. No-op tras el dismount.
    pub fn scroll_to_start(&self, tree: &mut WidgetTree, axis: Axis) {
        if !self.tree_matches(tree) || !self.shared.alive.get() || !tree.contains(self.id) {
            return;
        }
        tree.scroll_to_start(self.id, axis);
    }

    /// Lleva el eje `axis` a su máximo vigente, preservando el otro eje.
    ///
    /// Paridad con el área de texto; delegado en
    /// [`WidgetTree::scroll_to_end`]. No-op tras el dismount.
    pub fn scroll_to_end(&self, tree: &mut WidgetTree, axis: Axis) {
        if !self.tree_matches(tree) || !self.shared.alive.get() || !tree.contains(self.id) {
            return;
        }
        tree.scroll_to_end(self.id, axis);
    }

    /// Registra un observador `Observer` de cambio de texto y lo deja poseído
    /// por `scope`. Devuelve `None` si el handle ya está obsoleto o si
    /// `scope` ya fue desmontado.
    ///
    /// El guard `scope.is_mounted()` evita dejar un listener huérfano: un
    /// scope `disposed` no vuelve a limpiar su lista de ownership en
    /// [`Scope::own_listener`], así que registrar en él retendría el callback
    /// en el árbol hasta que muera el nodo. Con el scope desmontado no se
    /// registra nada y se devuelve `None`.
    #[must_use]
    pub fn add_change_listener(
        &self,
        tree: &mut WidgetTree,
        scope: &Scope,
        handler: ChangeListener,
    ) -> Option<ListenerId> {
        if !self.tree_matches(tree)
            || !tree.contains(self.id)
            || !self.shared.alive.get()
            || !scope.is_mounted()
        {
            return None;
        }
        let field = self.field_rc()?;
        let listener = field.add_change_listener(tree, ListenerPhase::Observer, handler);
        Some(scope.own_listener(listener))
    }

    /// Conecta (o reemplaza) los eventos del control. Los handlers vivos leen
    /// el struct compartido, así que no hace falta remontar el campo. Llamarlo
    /// DESDE `on_change`/`on_submit` es explícito y se respeta: la epoch impide
    /// que el emisor restaure el callback anterior. Sin efecto tras el
    /// dismount.
    pub fn set_events(&mut self, events: TextFieldEvents) {
        if !self.shared.alive.get() {
            return;
        }
        self.shared
            .events_epoch
            .set(self.shared.events_epoch.get().wrapping_add(1));
        let old = {
            let mut slot = self.shared.events.borrow_mut();
            std::mem::replace(&mut *slot, events)
        };
        drop(old);
    }

    /// Conecta, reemplaza o quita (`None`) el callback de cambio con acceso al
    /// árbol. Se guarda FUERA de [`TextFieldEvents`], así que los literales
    /// públicos existentes no cambian. Sin efecto tras el dismount.
    ///
    /// Un `Some` reemplaza la lista del slot por un único callback; `None` la
    /// deja vacía. Corre después de `on_change` clásico y antes del slot
    /// `SLOT_CHANGE` y de los Observers. Llamarlo desde el propio callback es
    /// explícito: la epoch propia impide que el emisor restaure la lista
    /// sustituida. Si se hace durante el despacho, cancela los handlers
    /// restantes del conjunto viejo en ese evento; el nuevo corre a partir del
    /// siguiente evento.
    pub fn set_on_change_with_tree(&self, callback: Option<TreeChangeCallback>) {
        if !self.shared.alive.get() {
            return;
        }
        self.shared
            .tree_change_epoch
            .set(self.shared.tree_change_epoch.get().wrapping_add(1));
        let mut next = Vec::new();
        if let Some(callback) = callback {
            next.push(callback);
        }
        let old = {
            let mut slot = self.shared.tree_events.borrow_mut();
            std::mem::replace(&mut slot.on_change, next)
        };
        drop(old);
    }

    /// Agrega un handler con árbol al final del slot de cambio (uso interno de
    /// los builders, que acumulan varios en orden de registro). No reemplaza la
    /// lista: hace `push`. Incrementa la generación del slot para que un `push`
    /// durante el despacho cancele los handlers restantes del conjunto viejo,
    /// igual que un reemplazo.
    pub(crate) fn push_on_change_with_tree(&self, callback: TreeChangeCallback) {
        if !self.shared.alive.get() {
            return;
        }
        self.shared
            .tree_change_epoch
            .set(self.shared.tree_change_epoch.get().wrapping_add(1));
        self.shared
            .tree_events
            .borrow_mut()
            .on_change
            .push(callback);
    }

    /// Conecta, reemplaza o quita (`None`) el callback de Submit con acceso al
    /// árbol. Mismo contrato y epoch que
    /// [`Self::set_on_change_with_tree`]. Sin efecto tras el dismount.
    pub fn set_on_submit_with_tree(&self, callback: Option<TreeChangeCallback>) {
        if !self.shared.alive.get() {
            return;
        }
        self.shared
            .tree_submit_epoch
            .set(self.shared.tree_submit_epoch.get().wrapping_add(1));
        let mut next = Vec::new();
        if let Some(callback) = callback {
            next.push(callback);
        }
        let old = {
            let mut slot = self.shared.tree_events.borrow_mut();
            std::mem::replace(&mut slot.on_submit, next)
        };
        drop(old);
    }

    /// Agrega un handler con árbol al final del slot de Submit (uso interno de
    /// los builders). Ver [`Self::push_on_change_with_tree`].
    pub(crate) fn push_on_submit_with_tree(&self, callback: TreeChangeCallback) {
        if !self.shared.alive.get() {
            return;
        }
        self.shared
            .tree_submit_epoch
            .set(self.shared.tree_submit_epoch.get().wrapping_add(1));
        self.shared
            .tree_events
            .borrow_mut()
            .on_submit
            .push(callback);
    }

    /// Elige la acción de `Enter` en runtime ([`EnterAction::Submit`] por
    /// defecto o [`EnterAction::Next`]).
    ///
    /// Aditivo: [`TextFieldProps`] y [`TextFieldEvents`] no cambian, así que
    /// los literales existentes siguen compilando. No remonta ni toca el
    /// árbol: los handlers vivos leen el [`Cell`] compartido y el cambio
    /// aplica a la siguiente pulsación. El próximo snapshot anuncia `Done` o
    /// `Next`; si el IME ya está activo, usa
    /// [`Self::set_enter_action_with_tree`] para publicar el cambio y refrescar
    /// `EditorInfo`. Sin efecto visible tras el dismount (no hay nodo que
    /// pintar; el estado del handle queda huérfano).
    pub fn set_enter_action(&mut self, action: EnterAction) {
        if !self.shared.alive.get() {
            return;
        }
        self.shared.enter_action.set(action);
        if let Some(field) = self.field()
            && let Some(ime_action) = self.shared.ime_action_override.get()
        {
            field.set_text_input_action(ime_action);
        } else if let Some(field) = self.field() {
            field.set_text_input_action(text_input_action_for_enter(action));
        }
    }

    /// Elige Submit/Next y publica el nuevo botón de acción en una sesión IME
    /// que ya está activa.
    ///
    /// Conserva el mismo comportamiento de [`Self::set_enter_action`] y, si
    /// cambió la acción, encola un snapshot para que Android actualice
    /// `EditorInfo` (`Done` o `Next`) sin remontar el editor.
    pub fn set_enter_action_with_tree(&mut self, tree: &mut WidgetTree, action: EnterAction) {
        if !self.tree_matches(tree) {
            return;
        }
        self.shared.enter_action.set(action);
        if let Some(field) = self.field() {
            let ime_action = self
                .shared
                .ime_action_override
                .get()
                .unwrap_or_else(|| text_input_action_for_enter(action));
            field.set_text_input_action_with_tree(tree, ime_action);
        }
    }

    /// Aplica un evento IME al campo y notifica `on_change` en los commits.
    ///
    /// El engine instala un receptor en el árbol, así que `App` enruta los
    /// `ImeEvent` automáticamente con `tree.dispatch_ime` (sin handler manual).
    /// Este método sigue siendo el pegamento para la ruta MANUAL: si la app
    /// configura `EngineConfig::with_ime_handler`, ese handler tiene prioridad
    /// y puede delegarle el evento. Toma `&self` porque no muta el handle (solo
    /// el árbol y el `on_change`), de modo que puede compartirse por `Rc` sin
    /// `RefCell`.
    ///
    /// # Contrato
    ///
    /// * Delega la edición en [`TextField::handle_ime_event`]: `Preedit`/
    ///   `Commit`/`Enabled` solo actúan con foco; `Disabled` también se procesa
    ///   sin foco para limpiar un preedit tardío.
    /// * `Preedit` registra y PINTA la composición (texto de presentación,
    ///   subrayado y caret de composición) **sin** tocar el texto confirmado,
    ///   así que no emite `on_change`.
    /// * `Commit` inserta el texto confirmado por la MISMA ruta que el tecleo:
    ///   el callback `on_change` del engine revalida y emite una vez; después
    ///   esta capa reaplica el tinte de estado (un commit vacío no cambia el
    ///   texto y no notifica).
    /// * `Enabled` se procesa sin cambios de texto ni notificación; `Disabled`
    ///   descarta la composición (sin cambio de texto, sin evento).
    /// * Aplica el evento aunque haya una sesión de `TextInputRegistration`
    ///   activa: la autoridad la decide el `App`. Con bridge Android presente
    ///   el `App` no entrega esta ruta; si el bridge falta o falla, la entrega
    ///   y este método la aplica.
    /// * Campo deshabilitado: `Preedit`/`Commit`/`Enabled` devuelven `false`
    ///   sin efectos; `Disabled` se procesa para limpiar composición. Id
    ///   desmontado: `false`.
    ///
    /// # Ejemplo de enrutado
    ///
    /// ```text
    /// // El handle vive tras un Rc (barato): los handlers de UI y el
    /// // ImeHandler comparten la MISMA instancia sin RefCell.
    /// let field = Rc::new(mount_text_field(tree, &scope, &ctx, parent, props));
    ///
    /// let ime_field = Rc::clone(&field);
    /// let cfg = EngineConfig::default().with_ime_handler(Box::new(
    ///     move |tree, event| { let _ = ime_field.handle_ime_event(tree, event); }));
    /// ```
    pub fn handle_ime_event(&self, tree: &mut WidgetTree, event: &ImeEvent) -> bool {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return false;
        }
        // El engine es la única autoridad de edición/notificación y también
        // conoce Enabled/ReadOnly: aquí no se compara el texto ni se emite
        // `on_change` por segunda vez.
        let Some(field) = self.field() else {
            return false;
        };
        let handled = field.handle_ime_event(tree, event);
        if handled {
            apply_state_paint(tree, self.id, field, &self.shared);
        }
        handled
    }

    /// Marca el campo como sensible: su contenido y sus señales enlazadas
    /// quedan fuera de los mecanismos automáticos de conservación de estado
    /// (hot reload, rebuild de `nui dev` y futura restauración).
    ///
    /// No oculta el texto, no cambia el valor y es irreversible mientras viva
    /// el campo. Ver [`engine::state::Signal::mark_sensitive`].
    pub fn mark_sensitive(&self) {
        self.shared.protection.mark_sensitive();
    }

    /// `false`: la restauración de estado no le devuelve el foco a este
    /// editor, aunque lo tuviera al guardar. El borrador, el cursor y la
    /// selección siguen su propia regla. Por defecto, `true`.
    pub fn set_restore_focus(&self, restore: bool) {
        self.shared.restore_focus.set(restore);
    }

    /// ¿Puede la restauración de estado devolverle el foco?
    #[must_use]
    pub fn restores_focus(&self) -> bool {
        self.shared.restore_focus.get()
    }

    /// Como [`Self::mark_sensitive`] y, además, publica el campo como
    /// contraseña para accesibilidad (`SemanticInfo::secure`).
    ///
    /// No dibuja puntos ni cambia el teclado. No llamar dentro de
    /// `SemanticsHandle::with_store`/`with_store_mut`.
    pub fn mark_secure(&self) {
        self.shared.protection.mark_secure();
    }

    /// Indica si el contenido está protegido (`sensitive` o `secure`).
    #[must_use]
    pub fn is_sensitive(&self) -> bool {
        self.shared.protection.adopt_semantic_secure();
        self.shared.protection.is_sensitive()
    }

    /// Como [`Self::is_sensitive`], y además si su señal enlazada lo es.
    #[cfg(debug_assertions)]
    pub(crate) fn holds_sensitive(&self) -> bool {
        self.is_sensitive() || self.shared.protection.holds_sensitive()
    }

    /// El hot reload lo sustituyó por otro: deja de participar en la
    /// restauración aunque su scope siga montado.
    #[cfg(debug_assertions)]
    pub(crate) fn retire(&self) {
        self.shared.alive.set(false);
        drop(self.shared.restored.take());
    }

    /// Acceso del registro de restauración. `None` en un handle muerto.
    pub(crate) fn restore_access(&self) -> Option<Rc<dyn crate::restore::EditorAccess>> {
        let field = self.field.as_ref()?;
        if self.shared.alive.get() {
            *self.shared.restored.borrow_mut() = Some(Rc::clone(field));
        }
        Some(Rc::new(FieldAccess {
            field: Rc::downgrade(field),
            shared: Rc::downgrade(&self.shared),
            id: self.id,
            tree: self.tree,
        }))
    }

    /// El modelo enlazado escribió el texto actual: es la nueva base del
    /// borrador. Solo trabaja si el editor participa en la restauración.
    pub(crate) fn model_synced(&self) {
        let state = self.state.borrow();
        self.shared.restore.synced(state.text(), state.revision());
    }

    /// Declara que `signal` recibe el texto de este campo: si el campo es o
    /// pasa a ser sensible, la señal también. `view!` lo hace solo con
    /// `text: bind(...)`. Solo conserva una referencia débil.
    pub fn link_signal<T>(&self, signal: &engine::state::Signal<T>)
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        self.shared.protection.link(signal);
    }

    /// Instala/actualiza la descripción accesible del campo en `store`.
    ///
    /// Rol [`SemanticRole::TextField`], nombre accesible = placeholder,
    /// [`SemanticInfo::with_value`] con el texto vigente del editor y
    /// [`SemanticInfo::with_disabled`] con el flag actual.
    ///
    /// Toma `&self` (solo lee el control y muta el store), así que puede
    /// llamarse desde `on_change` con un `Rc<TextFieldHandle>` compartido, sin
    /// `RefCell` ni riesgo de `BorrowMutError`.
    ///
    /// El valor del store del contexto se sincroniza automáticamente. Para
    /// stores manuales o cambios de estado, volver a llamar a este método.
    /// Se conserva la marca `secure` si ya estaba presente.
    ///
    /// La liveness (`alive`) depende del cleanup del scope: si el nodo se
    /// destruye FUERA de ese cleanup, `alive` puede seguir en `true`. La
    /// escritura es igualmente inocua: la proyección semántica recorre solo
    /// nodos vivos del árbol e ignora los ids muertos; la entrada obsoleta
    /// queda en el store hasta que su dueño llame a
    /// [`SemanticStore::retain_live`].
    pub fn describe_semantics(&self, store: &mut SemanticStore) {
        if !self.shared.alive.get() {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        let value = self.state.borrow().text().to_owned();
        let label = self.label.borrow();
        let secure = self.shared.protection.is_secure()
            || store.semantic(self.id).is_some_and(|info| info.secure);
        if secure {
            self.shared.protection.mark_sensitive();
        }
        let info = SemanticInfo::new(SemanticRole::TextField, label.as_str())
            .with_secure(secure)
            .with_value(value)
            .with_placeholder(label.as_str())
            .with_disabled(!field.is_enabled());
        store.set_semantic(self.id, info);
    }
}

/// Monta un campo de texto single-line bajo `parent` (o como raíz si
/// `parent == None`), lo registra en `scope` y devuelve su handle.
///
/// `ctx` provee el [`Theme`] del control (fallback `Theme::light`, ver la doc
/// del módulo).
///
/// Con `parent == None` se crea un contenedor raíz transparente (no enfocable)
/// que aloja el campo: el contrato del motor es que `create_widget(None, …)`
/// reemplaza la raíz anterior, y el scope posee ese contenedor para que el
/// dismount lo destruya completo.
#[must_use]
pub fn mount_text_field(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    props: TextFieldProps,
) -> TextFieldHandle {
    mount_text_field_styled(tree, scope, ctx, parent, props, &EditorTextStyle::default())
}

/// Igual que [`mount_text_field`] pero aplica los overrides de
/// [`EditorTextStyle`] después de resolver props y tema.
///
/// Campos aplicados: `font_size`, `text_color`, `placeholder_color`,
/// `caret_color`, `caret_width` y `selection_color`. El fondo no se configura
/// aquí: el control lo deriva del estado (foco/error/deshabilitado) y del tema.
#[must_use]
pub fn mount_text_field_styled(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    props: TextFieldProps,
    style: &EditorTextStyle,
) -> TextFieldHandle {
    mount_text_field_styled_with_height(tree, scope, ctx, parent, props, style, None)
}

/// Igual que [`mount_text_field_styled`] pero permite al builder de `ui`
/// pasar un alto exterior sin cambiar [`TextFieldProps`] (compatibilidad de
/// literales completos). `None` conserva `FIELD_HEIGHT`.
#[must_use]
pub(crate) fn mount_text_field_styled_with_height(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    props: TextFieldProps,
    style: &EditorTextStyle,
    height: Option<f32>,
) -> TextFieldHandle {
    match scope.bind(tree) {
        Ok(()) => {}
        Err(crate::scope::ScopeBindError::Disposed) => {
            // Caso legítimo 2A/2B: scope terminal; handle muerto sin nodos.
            return TextFieldHandle::dead(tree.id());
        }
        Err(crate::scope::ScopeBindError::TreeMismatch { .. }) => {
            debug_assert!(false, "mount_text_field: el scope pertenece a otro árbol");
            return TextFieldHandle::dead(tree.id());
        }
    }
    let TextFieldProps {
        placeholder,
        placeholder_color,
        initial_value,
        variant,
        editable,
        enabled,
        border,
        corner_radius,
        horizontal_padding,
        validator,
        keyboard,
        filter,
    } = props;

    // Nombre accesible v1: el placeholder (ver "Accesibilidad" en la doc).
    let label = placeholder.clone();
    let theme = ctx.resolve::<Theme>().unwrap_or_else(|_| Theme::light());

    let wrapper = match parent {
        Some(parent) => parent,
        None => {
            let wrapper = tree.create_widget(None, Style::default(), Paint::None);
            // Contenedor raíz transparente de ESTE control: no interactivo ni
            // destino de `Tab` (nace `FocusPolicy::NONE`); el campo es su hijo.
            match scope.own_in(tree, wrapper) {
                Ok(owned) => {
                    debug_assert_eq!(owned, wrapper, "Scope::own_in devuelve el mismo id");
                }
                Err(error) => {
                    debug_assert!(
                        false,
                        "mount_text_field: own_in(wrapper) falló tras validar procedencia ({error})"
                    );
                    if tree.contains(wrapper) {
                        tree.remove(wrapper);
                    }
                    return TextFieldHandle::dead(tree.id());
                }
            }
            wrapper
        }
    };

    let mut opts = TextFieldOpts {
        placeholder,
        height: height.unwrap_or(FIELD_HEIGHT),
        horizontal_padding,
        corner_radius,
        background: field_background(&theme),
        background_focused: focus_background(&theme),
        text_color: theme.on_surface.to_array(),
        keyboard,
        filter,
        ..TextFieldOpts::default()
    };
    if let Some(color) = placeholder_color {
        opts.placeholder_color = color;
    }
    opts.border = border;
    style.apply_to_text_field(&mut opts);

    let mut field = TextField::new(tree, wrapper, opts);

    {
        let state = field.state();
        let mut state = state.borrow_mut();
        if !initial_value.is_empty() {
            state.insert_str(&initial_value);
        }
    }
    // Pinta el valor inicial y el placeholder nativo antes de conectar el
    // callback: el valor inicial NO es una edición del usuario y no emite
    // `on_change`.
    field.sync_visuals(tree);

    let id = field.widget();

    // Los hijos nativos del subárbol (selección, label, placeholder, caret y
    // los subrayados que el engine cree bajo demanda) nacen con
    // `FocusPolicy::NONE`. El input enfoca el hit crudo (o su ancestro
    // enfocable más cercano) al pulsar y las teclas NO hacen bubble: sin este
    // contrato, pulsar el texto/placeholder enfocaría un hijo decorativo y el
    // contenedor no recibiría teclado ni IME. Mismo patrón que
    // button/checkbox/dialog.
    let state = field.state();

    let shared = Rc::new(Shared {
        protection: Default::default(),
        restore: Rc::default(),
        restore_focus: Cell::new(true),
        restored: RefCell::new(None),
        alive: Cell::new(true),
        valid: Cell::new(true),
        enter_action: Cell::new(EnterAction::default()),
        ime_action_override: Cell::new(None),
        explicit_background: Cell::new(None),
        events: RefCell::new(TextFieldEvents {
            on_change: None,
            on_submit: None,
        }),
        events_epoch: Cell::new(0),
        tree_events: RefCell::new(TreeEvents {
            on_change: Vec::new(),
            on_submit: Vec::new(),
        }),
        tree_change_epoch: Cell::new(0),
        tree_submit_epoch: Cell::new(0),
        validator,
        theme,
    });

    // Liveness del handle para los métodos sin árbol: se apaga en el cleanup
    // del scope (equivalente a `contains` para esos métodos). El mismo cleanup
    // invalida las generaciones y suelta los callbacks: rompe ciclos
    // closure→handle→Shared y evita que un emisor restaure un callback tras
    // el dismount.
    {
        let shared = Rc::clone(&shared);
        scope.on_cleanup(move || {
            shared.alive.set(false);
            drop(shared.restored.take());
            shared
                .events_epoch
                .set(shared.events_epoch.get().wrapping_add(1));
            let old_events = {
                let mut slot = shared.events.borrow_mut();
                std::mem::replace(
                    &mut *slot,
                    TextFieldEvents {
                        on_change: None,
                        on_submit: None,
                    },
                )
            };
            shared
                .tree_change_epoch
                .set(shared.tree_change_epoch.get().wrapping_add(1));
            shared
                .tree_submit_epoch
                .set(shared.tree_submit_epoch.get().wrapping_add(1));
            let old_tree = {
                let mut slot = shared.tree_events.borrow_mut();
                std::mem::replace(
                    &mut *slot,
                    TreeEvents {
                        on_change: Vec::new(),
                        on_submit: Vec::new(),
                    },
                )
            };
            drop(old_events);
            drop(old_tree);
        });
    }

    {
        let text = state.borrow().text().to_owned();
        let valid = shared
            .validator
            .as_ref()
            .is_none_or(|validator| validator(&text));
        shared.valid.set(valid);
    }

    // `Enter`: el engine consume la tecla siempre y llama a este handler. Aquí
    // se conserva la política del control (`Submit`/`Next`) sin reimplementar
    // la edición. Se configura ANTES de envolver el campo en `Rc` porque
    // `set_on_enter` requiere `&mut`.
    {
        let shared = Rc::clone(&shared);
        let state = Rc::clone(&state);
        field.set_on_enter(Some(Box::new(move |tree: &mut WidgetTree| {
            match shared.enter_action.get() {
                EnterAction::Submit => {
                    let text = state.borrow().text().to_owned();
                    emit_submit(&shared, &text);
                    emit_submit_with_tree(&shared, tree, id, &text);
                }
                // Next no emite eventos ni toca el valor: solo navega.
                EnterAction::Next => route_enter_next(tree, id),
            }
        })));
    }

    let field = Rc::new(field);

    // El contexto de aplicación comparte el store con el publicador nativo.
    // Un listener propio no puede ser reemplazado por los callbacks de la app.
    if let Ok(semantics) = ctx.resolve::<SemanticsHandle>() {
        shared.protection.attach_semantics(&semantics, id);
        let observed = Rc::clone(&shared);
        let placeholder = label.clone();
        let initial = state.borrow().text().to_owned();
        semantics.with_store_mut(|store| {
            if store.semantic(id).is_none() {
                store.set_semantic(
                    id,
                    SemanticInfo::new(SemanticRole::TextField, &placeholder)
                        .with_placeholder(&placeholder)
                        .with_value(initial),
                );
            }
        });
        let listener = Rc::clone(&field).add_change_listener(
            tree,
            ListenerPhase::Component,
            Box::new(move |_tree, _target, text| {
                // Corre antes que los callbacks de la app: un `secure` puesto
                // en el store protege la señal antes de que reciba el texto.
                observed.protection.adopt_semantic_secure();
                semantics.set_text_value(id, text);
            }),
        );
        let _ = scope.own_listener(listener);
    }

    // El engine es la ÚNICA fuente de notificación de texto. Este listener
    // Component valida, reemite al evento público y reaplica el tinte; el slot
    // `set_on_change` del engine queda libre para la app. El closure captura un
    // `Weak` (no un clon fuerte) para no crear un ciclo listener↔campo.
    {
        let shared = Rc::clone(&shared);
        let weak = Rc::downgrade(&field);
        let listener = Rc::clone(&field).add_change_listener(
            tree,
            ListenerPhase::Component,
            Box::new(
                move |tree: &mut WidgetTree, _target: WidgetId, text: &str| {
                    let valid = shared
                        .validator
                        .as_ref()
                        .is_none_or(|validator| validator(text));
                    shared.valid.set(valid);
                    emit_change(&shared, text);
                    emit_change_with_tree_if_live(&shared, tree, id, text);
                    if let Some(field) = weak.upgrade() {
                        apply_state_paint(tree, id, &field, &shared);
                    }
                },
            ),
        );
        let _ = scope.own_listener(listener);
    }

    // Hook visual del engine: corre al final de CADA sincronización (click,
    // tecla, IME legacy, commit de protocolo, blur/set_value) y reaplica el
    // tinte invalid/disabled DESPUÉS del paint base. Captura un `Weak` del
    // campo (nunca un clon fuerte: el campo posee la ranura del hook) y lee
    // `is_enabled()` del engine.
    {
        let weak = Rc::downgrade(&field);
        let shared = Rc::clone(&shared);
        Rc::clone(&field).set_visual_sync_handler(Some(Box::new(move |tree: &mut WidgetTree| {
            if let Some(field) = weak.upgrade() {
                apply_state_paint(tree, id, &field, &shared);
            }
        })));
    }

    // Los dos flags del engine nacen desde las props: editable (fail-closed
    // del protocolo) y enabled (política de interacción/foco/IME/teclado).
    field.set_editable(tree, editable);
    field.set_enabled(tree, enabled);

    // Estado inicial completo: valor + validación + disabled. El engine ya
    // pintó texto/placeholder; aquí se añade el tinte de estado.
    refresh(tree, id, &field, &shared);

    // Click: NO se reemplaza el handler del engine. `TextField::new` instala
    // un handler CON POSICIÓN (`set_on_click_at`): dentro del preedit mueve el
    // cursor del IME y fuera mueve la selección confirmada con el mapeo de
    // presentación; después re-sincroniza y el hook reaplica el tinte.

    // Foco/blur/teclado: la política esencial (IME, caret, placeholder,
    // composición, edición y `on_change`) vive en los listeners Internal del
    // engine, que corren ANTES que cualquier slot. Esta capa NO reemplaza los
    // slots `set_on_*` (quedan libres para el usuario): solo añade listeners
    // Component/Observer para reaplicar su tinte de estado (invalid/disabled)
    // después de la sincronización del engine. Los `ListenerId` se registran
    // en el scope para que `dismount` los libere.
    {
        let weak = Rc::downgrade(&field);
        let shared = Rc::clone(&shared);
        let listener = tree.add_focus_listener_with_phase(
            id,
            ListenerPhase::Component,
            Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                // El engine ya pidió el IME (si el campo está habilitado) y
                // sincronizó caret/placeholder; aquí solo se reaplica el tinte.
                if let Some(field) = weak.upgrade() {
                    refresh(tree, id, &field, &shared);
                }
            }),
        );
        let _ = scope.own_listener(listener);
    }
    {
        let weak = Rc::downgrade(&field);
        let shared = Rc::clone(&shared);
        let listener = tree.add_blur_listener_with_phase(
            id,
            ListenerPhase::Component,
            Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                // Toda la política de blur ya corrió en el listener Internal
                // del engine (`handle_blur`); esta capa no la duplica, solo
                // reafirma su tinte de estado.
                if let Some(field) = weak.upgrade() {
                    apply_state_paint(tree, id, &field, &shared);
                }
            }),
        );
        let _ = scope.own_listener(listener);
    }
    {
        let weak = Rc::downgrade(&field);
        let shared = Rc::clone(&shared);
        let listener = tree.add_key_listener(
            id,
            Box::new(
                move |tree: &mut WidgetTree, _info: &KeyInfo, consumed: bool| {
                    // Observer: no edita ni altera el consumo. Si el engine (o
                    // cualquier capa consumible) procesó la tecla, reaplica el
                    // tinte: `on_change` pudo haber cambiado `valid` DESPUÉS de
                    // la sincronización visual del engine.
                    if consumed && let Some(field) = weak.upgrade() {
                        apply_state_paint(tree, id, &field, &shared);
                    }
                },
            ),
        );
        let _ = scope.own_listener(listener);
    }

    // El scope es el dueño del nodo (el handle no es RAII). La procedencia ya
    // se validó: un error aquí es una invariante rota.
    match scope.own_in(tree, id) {
        Ok(owned) => {
            debug_assert_eq!(owned, id, "Scope::own_in devuelve el mismo id");
        }
        Err(error) => {
            debug_assert!(
                false,
                "mount_text_field: own_in(id) falló tras validar procedencia ({error})"
            );
            if tree.contains(id) {
                tree.remove(id);
            }
            return TextFieldHandle::dead(tree.id());
        }
    }

    TextFieldHandle {
        id,
        tree: tree.id(),
        label: RefCell::new(label),
        variant,
        field: Some(field),
        state,
        shared,
    }
}

/// Lo que ve el registro de restauración. Solo referencias débiles.
struct FieldAccess {
    field: std::rc::Weak<TextField>,
    shared: std::rc::Weak<Shared>,
    id: WidgetId,
    tree: TreeId,
}

impl crate::restore::EditorAccess for FieldAccess {
    fn widget(&self) -> WidgetId {
        self.id
    }

    fn restores_focus(&self) -> bool {
        self.shared
            .upgrade()
            .is_some_and(|shared| shared.restore_focus.get())
    }

    fn address(&self) -> usize {
        self.field.as_ptr() as *const () as usize
    }

    fn is_alive(&self) -> bool {
        self.shared
            .upgrade()
            .is_some_and(|shared| shared.alive.get())
            && self.field.strong_count() > 0
    }

    fn holds_sensitive(&self) -> bool {
        self.shared.upgrade().is_none_or(|shared| {
            shared.protection.is_sensitive() || shared.protection.holds_sensitive()
        })
    }

    fn inspect(&self, visit: &mut dyn FnMut(&str, usize, usize)) {
        if let Some(field) = self.field.upgrade() {
            let state = field.state();
            let state = state.borrow();
            let caret = state.cursor();
            let anchor = field.selection().map_or(caret, |(anchor, _)| anchor);
            visit(state.text(), anchor, caret);
        }
    }

    fn revision(&self) -> Option<u64> {
        let field = self.field.upgrade()?;
        let revision = field.state().borrow().revision();
        Some(revision)
    }

    fn busy(&self, tree: &WidgetTree) -> bool {
        tree.focused() == Some(self.id)
            || self
                .field
                .upgrade()
                .is_some_and(|field| field.state().borrow().preedit().is_some())
    }

    fn restore(&self, tree: &mut WidgetTree, text: Option<&str>, anchor: usize, caret: usize) {
        let (Some(field), Some(shared)) = (self.field.upgrade(), self.shared.upgrade()) else {
            return;
        };
        if !same_tree(self.tree, tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(text) = text {
            // Directo sobre el estado: es la ruta que no notifica `on_change`.
            {
                let state = field.state();
                let mut state = state.borrow_mut();
                state.clear_preedit();
                state.select_all();
                state.insert_str(text);
            }
            let now = field.state().borrow().text().to_owned();
            let valid = shared
                .validator
                .as_ref()
                .is_none_or(|validator| validator(&now));
            shared.valid.set(valid);
            shared.protection.publish_value(&now);
        }
        // Sin `on_change`: el texto confirmado ya no cambia aquí.
        field.set_selection(tree, anchor, caret);
        apply_state_paint(tree, self.id, &field, &shared);
    }

    #[cfg(debug_assertions)]
    fn commit_composition(&self) {
        if let Some(field) = self.field.upgrade() {
            let state = field.state();
            let mut state = state.borrow_mut();
            if let Some(text) = state.preedit().map(|preedit| preedit.text.clone()) {
                state.commit_preedit(text);
            }
        }
    }

    fn track(&self) -> Rc<crate::restore::Track> {
        self.shared
            .upgrade()
            .map_or_else(Rc::default, |shared| Rc::clone(&shared.restore))
    }
}

/// Acción `Next` de `Enter`: reutiliza el ruteo de `Tab` del engine.
///
/// Solo actúa si ESTE campo sigue teniendo el foco: así un `Enter` invocado
/// fuera de la ruta real (p. ej. `invoke_on_key` directo sin foco en el campo)
/// no mueve el foco de otro widget ni consume una navegación ajena. El
/// `route_key` de `Tab` es el MISMO que usa `InputState`: entrega la tecla al
/// foco, hace bubbling a los ancestros (trap modal del diálogo) y solo si nadie
/// la consume navega en orden lógico con wrap-around.
///
/// # Reentrada
///
/// Nos invoca el listener **Internal** de teclado del engine, dentro de
/// [`WidgetTree::invoke_on_key`]. El `route_key` de `Tab` vuelve a apuntar al
/// mismo nodo; la política de reentrancia por `(nodo, kind)` del engine
/// RECHAZA ese `Key` anidado y devuelve `false` sin correr ninguna capa, así
/// que `Tab` asciende a los ancestros (trap modal) en vez de recursar. Aun sin
/// ese guard, `Tab` cae en `EditAction::None` (no se consume). No se retiene
/// ningún borrow de `RefCell` aquí: el blur/foco que dispara la navegación
/// puede reentrar en los callbacks del control. No se usa `focus_next` directo
/// porque eso saltaría el bubbling y escaparía del scope de un panel modal.
fn route_enter_next(tree: &mut WidgetTree, id: WidgetId) {
    if tree.focused() != Some(id) {
        return;
    }
    let info = KeyInfo {
        key: EngineKey::Tab,
        text: None,
        modifiers: KeyModifiers::default(),
    };
    // El resultado no cambia el contrato: `Enter` se consume siempre.
    let _ = route_key(tree, &info);
}

/// Sincroniza los visuales del engine y reaplica el tinte de estado.
fn refresh(tree: &mut WidgetTree, id: WidgetId, field: &TextField, shared: &Rc<Shared>) {
    if !tree.contains(id) {
        return;
    }
    field.sync_visuals(tree);
    apply_state_paint(tree, id, field, shared);
}

/// Aplica el color de fondo del estado. Es paint-only: `Paint::Solid` con otro
/// color NO altera el medido (M-04), así que no sube `layout_dirty`. El estado
/// Disabled se lee del engine (`is_enabled`), no de un flag duplicado.
fn apply_state_paint(tree: &mut WidgetTree, id: WidgetId, field: &TextField, shared: &Rc<Shared>) {
    if !tree.contains(id) {
        return;
    }
    let color = shared.explicit_background.get().unwrap_or_else(|| {
        if !field.is_enabled() {
            disabled_background(&shared.theme)
        } else if !shared.valid.get() {
            invalid_background(&shared.theme)
        } else if tree.focused() == Some(id) {
            focus_background(&shared.theme)
        } else {
            field_background(&shared.theme)
        }
    });
    tree.set_paint(id, Paint::Solid { color });
}

/// Emite `on_change`. El callback se extrae antes de invocarlo (mismo patrón
/// que los handlers del motor) para no mantener un borrow de `RefCell`
/// durante código de usuario.
fn emit_change(shared: &Shared, text: &str) {
    let epoch = shared.events_epoch.get();
    let mut callback = shared.events.borrow_mut().on_change.take();
    if let Some(callback) = callback.as_mut() {
        callback(text);
    }
    if shared.events_epoch.get() == epoch {
        shared.events.borrow_mut().on_change = callback;
    }
}

/// Emite `on_submit` con el mismo contrato de borrow y epoch que
/// [`emit_change`].
fn emit_submit(shared: &Shared, text: &str) {
    let epoch = shared.events_epoch.get();
    let mut callback = shared.events.borrow_mut().on_submit.take();
    if let Some(callback) = callback.as_mut() {
        callback(text);
    }
    if shared.events_epoch.get() == epoch {
        shared.events.borrow_mut().on_submit = callback;
    }
}

/// Emite los handlers con árbol del slot de Change con un snapshot `String`
/// propio del evento.
///
/// Take de la lista completa → invocar en orden → restaurar solo si la
/// generación no cambió y el control sigue vivo. Antes de cada handler a
/// partir del segundo se verifica `tree.contains(id) && alive && epoch`; si
/// algo falla se cortan los restantes. Un reemplazo/limpieza/`push` hecho por
/// un handler incrementa la epoch y cancela el conjunto viejo de ese evento.
/// El `&mut WidgetTree` no se retiene al volver (no hay borrow del `RefCell`
/// durante las llamadas).
fn emit_change_with_tree(shared: &Shared, tree: &mut WidgetTree, id: WidgetId, text: &str) {
    // Sin handlers con árbol no hay evento que despachar: salir ANTES de
    // construir el snapshot evita la copia `String` por evento. El borrow
    // inmutable es corto y no ejecuta callbacks ni dropea capturas.
    if shared.tree_events.borrow().on_change.is_empty() {
        return;
    }
    let epoch = shared.tree_change_epoch.get();
    let mut handlers = {
        let mut slot = shared.tree_events.borrow_mut();
        std::mem::take(&mut slot.on_change)
    };
    let snapshot = text.to_owned();
    for (index, handler) in handlers.iter_mut().enumerate() {
        if index > 0
            && !(tree.contains(id) && shared.alive.get() && shared.tree_change_epoch.get() == epoch)
        {
            break;
        }
        handler(tree, &snapshot);
    }
    if shared.alive.get() && shared.tree_change_epoch.get() == epoch {
        let old = {
            let mut slot = shared.tree_events.borrow_mut();
            std::mem::replace(&mut slot.on_change, handlers)
        };
        drop(old);
    } else {
        // Reemplazado/limpiado durante el despacho o control muerto: el
        // conjunto viejo se descarta fuera de cualquier borrow.
        drop(handlers);
    }
}

/// Emite el callback con árbol solo si el editor sigue vivo después de la
/// fase clásica. Separa la frontera entre capas para que un emisor destruido
/// (por cualquier ruta) no reciba el callback con árbol.
fn emit_change_with_tree_if_live(shared: &Shared, tree: &mut WidgetTree, id: WidgetId, text: &str) {
    if tree.contains(id) {
        emit_change_with_tree(shared, tree, id, text);
    }
}

/// Variante de [`emit_change_with_tree`] para `Enter`/Submit.
fn emit_submit_with_tree(shared: &Shared, tree: &mut WidgetTree, id: WidgetId, text: &str) {
    // Sin handlers con árbol no se construye snapshot (ver
    // `emit_change_with_tree`).
    if shared.tree_events.borrow().on_submit.is_empty() {
        return;
    }
    let epoch = shared.tree_submit_epoch.get();
    let mut handlers = {
        let mut slot = shared.tree_events.borrow_mut();
        std::mem::take(&mut slot.on_submit)
    };
    let snapshot = text.to_owned();
    for (index, handler) in handlers.iter_mut().enumerate() {
        if index > 0
            && !(tree.contains(id) && shared.alive.get() && shared.tree_submit_epoch.get() == epoch)
        {
            break;
        }
        handler(tree, &snapshot);
    }
    if shared.alive.get() && shared.tree_submit_epoch.get() == epoch {
        let old = {
            let mut slot = shared.tree_events.borrow_mut();
            std::mem::replace(&mut slot.on_submit, handlers)
        };
        drop(old);
    } else {
        drop(handlers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::{Cell, RefCell};
    use std::rc::{Rc, Weak};

    use engine::config::ImeHandler;
    use engine::input::hit_test;
    use engine::keyboard::{KeyModifiers, route_key};
    use engine::taffy::prelude::Size;
    use engine::text::TextStyle;
    use engine::tree::{FocusDirection, FocusPolicy};

    fn tree_with_root() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        (tree, root)
    }

    fn props(placeholder: &str, initial_value: &str, disabled: bool) -> TextFieldProps {
        TextFieldProps {
            placeholder: placeholder.to_string(),
            placeholder_color: None,
            initial_value: initial_value.to_string(),
            variant: Variant::Neutral,
            editable: true,
            enabled: !disabled,
            border: None,
            corner_radius: CORNER_RADIUS,
            horizontal_padding: 10.0,
            validator: None,
            keyboard: KeyboardType::Text,
            filter: InputFilter::None,
        }
    }

    fn key_char(c: char) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Character(c),
            text: Some(c),
            modifiers: KeyModifiers::default(),
        }
    }

    fn key_named(key: EngineKey) -> KeyInfo {
        KeyInfo {
            key,
            text: None,
            modifiers: KeyModifiers::default(),
        }
    }

    fn key_cmd(c: char) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Character(c),
            text: Some(c),
            modifiers: KeyModifiers {
                cmd: true,
                ..KeyModifiers::default()
            },
        }
    }

    fn type_text(tree: &mut WidgetTree, handle: &TextFieldHandle, text: &str) {
        for c in text.chars() {
            assert!(
                tree.invoke_on_key(handle.id(), &key_char(c)),
                "el carácter '{c}' debe consumirse"
            );
        }
    }

    #[test]
    fn semantic_value_tracks_edits_and_secure_stays_hidden() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let semantics = SemanticsHandle::new();
        ctx.provide(semantics.clone());
        let mut field = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Campo", "", false),
        );
        let id = field.id();
        assert!(semantics.publish_tree(&tree).tree.is_some());
        let value = || semantics.with_store(|s| s.semantic(id).unwrap().value.clone());
        type_text(&mut tree, &field, "ab");
        assert_eq!(value().as_deref(), Some("ab"));
        assert!(tree.invoke_on_key(id, &key_named(EngineKey::Backspace)));
        assert_eq!(value().as_deref(), Some("a"));
        field.focus(&mut tree);
        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("ñ".into())));
        assert_eq!(value().as_deref(), Some("añ"));
        field.set_value(&mut tree, "nuevo");
        assert_eq!(value().as_deref(), Some("nuevo"));
        let update = semantics.publish_tree(&tree);
        assert!(update.tree.is_none());
        assert!(
            update
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some("nuevo"))
        );
        assert!(
            semantics
                .latest_update()
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some("nuevo"))
        );
        semantics.with_store_mut(|s| {
            let mut info = s.semantic(id).unwrap().clone();
            info.secure = true;
            s.set_semantic(id, info);
        });
        field.set_value(&mut tree, "secreto");
        assert_eq!(value(), None);
        semantics.with_store_mut(|store| field.describe_semantics(store));
        assert_eq!(value(), None);
        let update = semantics.publish_tree(&tree);
        assert!(
            !update
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some("secreto"))
        );
    }

    /// Los hijos directos del campo son decorativos y NO deben ser candidatos
    /// de foco (selección, label, placeholder y caret).
    fn assert_decorations_not_focusable(tree: &WidgetTree, id: WidgetId) {
        let children = tree.children(id).to_vec();
        assert_eq!(
            children.len(),
            4,
            "subárbol del engine: selección, label, placeholder y caret"
        );
        for child in children {
            assert!(
                !tree.widget_data(child).focusable(),
                "el hijo decorativo {child:?} no debe ser enfocable"
            );
        }
    }

    /// Resolución de click-to-focus con la MISMA regla del input: primer
    /// widget enfocable de la cadena `from` → raíz.
    ///
    /// El helper real (`focus_ancestor_or_self`) es privado del engine y `ui`
    /// no depende de `winit`, así que no puede construir un `WindowEvent` para
    /// `InputState::handle_window_event`. Esta caminata replica el contrato
    /// documentado usando solo API pública (`WidgetData::focusable` +
    /// `WidgetTree::parent`); el hit sí es REAL
    /// (`engine::input::hit_test`) y la tecla se enruta con
    /// `engine::keyboard::route_key`, la misma función que usa
    /// `InputState::handle_window_event`.
    fn focus_candidate(tree: &WidgetTree, from: WidgetId) -> Option<WidgetId> {
        let mut current = Some(from);
        while let Some(id) = current {
            if tree.widget_data(id).focusable() {
                return Some(id);
            }
            current = tree.parent(id);
        }
        None
    }

    /// ¿`id` está dentro del subárbol de `ancestor` (incluido él mismo)? Misma
    /// caminata de padres que usa el trap del diálogo.
    fn is_within(tree: &WidgetTree, ancestor: WidgetId, mut id: WidgetId) -> bool {
        loop {
            if id == ancestor {
                return true;
            }
            match tree.parent(id) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    /// Hijo directo del campo que pinta exactamente `text` (label o
    /// placeholder), localizado por su paint para no depender del orden.
    fn text_child(tree: &WidgetTree, id: WidgetId, text: &str) -> WidgetId {
        tree.children(id)
            .iter()
            .copied()
            .find(|&child| {
                matches!(
                    tree.paint(child),
                    Paint::Text { content, .. } if content.as_str() == text
                )
            })
            .expect("nodo de texto del campo")
    }

    /// Centro del `child` en px de VENTANA (origen del padre + layout relativo
    /// del hijo, la misma geometría que usa `engine::input::hit_test`).
    fn child_center(tree: &WidgetTree, parent: WidgetId, child: WidgetId) -> [f32; 2] {
        let origin = tree.layout(parent).expect("layout del contenedor").location;
        let layout = tree.layout(child).expect("layout del hijo");
        [
            origin.x + layout.location.x + layout.size.width * 0.5,
            origin.y + layout.location.y + layout.size.height * 0.5,
        ]
    }

    fn solid_color(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
        match tree.paint(id) {
            Paint::Solid { color, .. } => *color,
            other => panic!("se esperaba Paint::Solid, obtuve {other:?}"),
        }
    }

    /// ¿Algún hijo del contenedor pinta exactamente `needle` como texto? Es
    /// la forma de observar el placeholder nativo de la v1 sin tocar sus
    /// campos privados.
    fn child_text_equals(tree: &WidgetTree, id: WidgetId, needle: &str) -> bool {
        tree.children(id).iter().any(|&child| {
            matches!(
                tree.paint(child),
                Paint::Text { content, .. } if content.as_str() == needle
            )
        })
    }

    fn viewport() -> Size<f32> {
        Size {
            width: 400.0,
            height: 300.0,
        }
    }

    /// Tema efectivo de los tests: sin `provide`, el control cae a
    /// `Theme::light` (fallback documentado), así que los asserts de color
    /// comparan contra ese tema.
    fn test_theme() -> Theme {
        Theme::light()
    }

    /// 1. Tecleo simulado → el valor real del editor lo refleja y `on_change`
    ///    corre con cada texto intermedio.
    #[test]
    fn typing_changes_value_and_fires_on_change() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));

        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new(move |text: &str| {
                sink.borrow_mut().push(text.to_string());
            })),
            on_submit: None,
        });

        type_text(&mut tree, &handle, "Ana");

        assert_eq!(handle.value(&tree), "Ana");
        let expected: Vec<String> = ["A", "An", "Ana"]
            .iter()
            .map(|text| (*text).to_string())
            .collect();
        assert_eq!(
            *seen.borrow(),
            expected,
            "on_change corre por cada cambio de texto, con el valor vigente"
        );
    }

    /// 2. `set_value` es la MISMA ruta de notificación que el tecleo: no es
    ///    una escritura silenciosa.
    #[test]
    fn set_value_is_same_route() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("", "inicial", false),
        );

        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new(move |text: &str| {
                sink.borrow_mut().push(text.to_string());
            })),
            on_submit: None,
        });

        handle.set_value(&mut tree, "hola");

        assert_eq!(handle.value(&tree), "hola");
        assert_eq!(
            *seen.borrow(),
            vec!["hola".to_string()],
            "set_value dispara on_change, igual que el tecleo"
        );
    }

    /// 3. El validator marca inválido sin bloquear la edición; corregir el
    ///    texto lo devuelve a válido y el tinte de error se aplica/quita.
    #[test]
    fn validator_marks_invalid() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextFieldProps {
                validator: Some(Box::new(|text: &str| text != "error")),
                ..props("", "", false)
            },
        );

        type_text(&mut tree, &handle, "error");

        assert_eq!(
            handle.value(&tree),
            "error",
            "la edición NUNCA se bloquea por validación"
        );
        assert!(!handle.is_valid(), "el validator rechaza 'error'");
        assert_eq!(
            solid_color(&tree, handle.id()),
            invalid_background(&test_theme()),
            "el estado inválido se pinta como tinte de error"
        );

        // Corregir: cinco backspaces y luego "ok" (sin usar set_value, para
        // demostrar que el teclado sigue editando con el campo inválido).
        for _ in 0..5 {
            assert!(tree.invoke_on_key(
                handle.id(),
                &KeyInfo {
                    key: EngineKey::Backspace,
                    text: None,
                    modifiers: KeyModifiers::default(),
                }
            ));
        }
        type_text(&mut tree, &handle, "ok");

        assert_eq!(handle.value(&tree), "ok");
        assert!(handle.is_valid(), "el valor corregido vuelve a ser válido");
        assert_ne!(
            solid_color(&tree, handle.id()),
            invalid_background(&test_theme()),
            "el tinte de error desaparece al corregir"
        );
    }

    /// 4. `disabled` bloquea el tecleo: las teclas no cambian el valor.
    #[test]
    fn disabled_blocks_typing() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", true));

        type_text_disabled(&mut tree, &handle, "abc");

        assert_eq!(handle.value(&tree), "", "deshabilitado no edita");
        assert_eq!(
            solid_color(&tree, handle.id()),
            disabled_background(&test_theme()),
            "el fondo deshabilitado está aplicado"
        );

        // Rehabilitar devuelve la edición normal.
        handle.set_disabled(&mut tree, false);
        type_text(&mut tree, &handle, "abc");
        assert_eq!(handle.value(&tree), "abc");
    }

    /// Variante del helper para teclas que deben ser rechazadas.
    fn type_text_disabled(tree: &mut WidgetTree, handle: &TextFieldHandle, text: &str) {
        for c in text.chars() {
            assert!(
                !tree.invoke_on_key(handle.id(), &key_char(c)),
                "deshabilitado: la tecla no debe consumirse ni editar"
            );
        }
    }

    /// U3b-1: los slots `set_on_*` del nodo quedan LIBRES para el usuario.
    /// Aun con los tres ocupados, un campo deshabilitado sigue bloqueando el
    /// tipeo y el IME (política Internal del engine) y conserva su tinte.
    #[test]
    fn text_field_control_listener_user_slots_do_not_break_disabled_gate() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let id = handle.id();

        let focus_runs = Rc::new(Cell::new(0u32));
        let blur_runs = Rc::new(Cell::new(0u32));
        let key_runs = Rc::new(Cell::new(0u32));
        {
            let runs = Rc::clone(&focus_runs);
            tree.set_on_focus(id, Box::new(move |_tree, _id| runs.set(runs.get() + 1)));
        }
        {
            let runs = Rc::clone(&blur_runs);
            tree.set_on_blur(id, Box::new(move |_tree, _id| runs.set(runs.get() + 1)));
        }
        {
            let runs = Rc::clone(&key_runs);
            tree.set_on_key(
                id,
                Box::new(move |_tree, _info| {
                    runs.set(runs.get() + 1);
                    false
                }),
            );
        }

        // Foco externo con el campo HABILITADO: el slot del usuario corre y el
        // engine pide IME.
        tree.set_focus(Some(id));
        assert_eq!(focus_runs.get(), 1, "el slot on_focus del usuario corre");
        assert_eq!(tree.focused(), Some(id));
        assert_eq!(tree.ime_active(), Some(id));

        // Al deshabilitarlo, el contrato nuevo LIBERA el foco: corre el blur
        // del usuario, la política pasa a NONE y el tinte es el deshabilitado.
        handle.set_disabled(&mut tree, true);
        assert_eq!(blur_runs.get(), 1, "el slot on_blur del usuario corre");
        assert_eq!(tree.focused(), None, "Disabled libera el foco");
        assert_eq!(tree.focus_policy(id), FocusPolicy::NONE);
        assert!(!tree.can_focus(id));
        assert_eq!(tree.ime_active(), None, "deshabilitado no pide IME");
        assert_eq!(
            solid_color(&tree, id),
            disabled_background(&test_theme()),
            "el tinte deshabilitado está aplicado"
        );

        // Un foco programático posterior se rechaza (política NONE): el slot
        // de usuario no vuelve a correr.
        tree.set_focus(Some(id));
        assert_eq!(tree.focused(), None);
        assert_eq!(focus_runs.get(), 1, "no se reenfoca un Disabled");

        // La tecla no se consume ni edita: cae al slot del usuario (false).
        assert!(!tree.invoke_on_key(id, &key_char('a')));
        assert_eq!(key_runs.get(), 1, "el slot on_key del usuario corre");
        assert_eq!(handle.value(&tree), "", "deshabilitado no edita");
    }

    /// U3b-1: con el slot `set_on_key` del usuario ocupado, el observer del
    /// control sigue reaplicando el tinte invalid tras una tecla consumida por
    /// el engine.
    #[test]
    fn text_field_control_listener_user_key_slot_keeps_invalid_tint() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextFieldProps {
                validator: Some(Box::new(|text: &str| text != "x")),
                ..props("", "", false)
            },
        );
        let id = handle.id();
        let runs = Rc::new(Cell::new(0u32));
        {
            let runs = Rc::clone(&runs);
            tree.set_on_key(
                id,
                Box::new(move |_tree, _info| {
                    runs.set(runs.get() + 1);
                    false
                }),
            );
        }

        type_text(&mut tree, &handle, "x");

        assert_eq!(handle.value(&tree), "x");
        assert!(!handle.is_valid());
        assert_eq!(
            solid_color(&tree, id),
            invalid_background(&test_theme()),
            "el tinte invalid se mantiene con el slot del usuario ocupado"
        );
        assert_eq!(
            runs.get(),
            0,
            "el slot on_key no corre: el engine consumió la tecla"
        );
    }

    /// U3b-1: `add_focus_listener` del usuario corre junto al listener
    /// Component del control sin pisarlo (el IME lo pide el engine).
    #[test]
    fn text_field_control_listener_user_focus_observer_runs_alongside_control() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let id = handle.id();
        let runs = Rc::new(Cell::new(0u32));
        let listener = {
            let runs = Rc::clone(&runs);
            tree.add_focus_listener(id, Box::new(move |_tree, _id| runs.set(runs.get() + 1)))
        };
        let _ = scope.own_listener(listener);

        tree.set_focus(Some(id));

        assert_eq!(runs.get(), 1, "el observer de foco del usuario corre");
        assert_eq!(tree.focused(), Some(id));
        assert_eq!(
            tree.ime_active(),
            Some(id),
            "el engine pidió el IME con el campo habilitado"
        );
        assert_eq!(
            solid_color(&tree, id),
            focus_background(&test_theme()),
            "el control sigue aplicando su tinte de foco"
        );
    }

    /// 5. El placeholder nativo de la v1 se ve con el valor vacío y
    ///    desaparece en cuanto hay texto.
    #[test]
    fn placeholder_when_empty() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Escribe tu nombre", "", false),
        );

        assert!(
            child_text_equals(&tree, handle.id(), "Escribe tu nombre"),
            "vacío y sin foco → placeholder visible"
        );

        let handle = handle;
        type_text(&mut tree, &handle, "a");

        assert!(
            !child_text_equals(&tree, handle.id(), "Escribe tu nombre"),
            "con texto → placeholder oculto"
        );
    }

    /// 6. Focus/invalid/disabled son paint-only: no suben `layout_dirty`.
    #[test]
    fn paint_only_states() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextFieldProps {
                validator: Some(Box::new(|text: &str| text != "error")),
                ..props("", "error", false)
            },
        );

        let vp = viewport();
        assert!(tree.compute_layout(root, vp), "layout inicial");
        assert!(
            !tree.needs_layout(vp),
            "baseline estable tras el layout inicial"
        );

        // Focus sobre un campo ya inválido: caret + tinte, sin re-layout.
        handle.focus(&mut tree);
        assert_eq!(tree.focused(), Some(handle.id()));
        assert!(
            !tree.needs_layout(vp),
            "focus no sube layout_dirty (paint-only)"
        );
        assert_eq!(
            solid_color(&tree, handle.id()),
            invalid_background(&test_theme()),
            "el tinte inválido sobrevive al focus"
        );

        // Deshabilitar tampoco re-layouta.
        handle.set_disabled(&mut tree, true);
        assert!(
            !tree.needs_layout(vp),
            "disabled no sube layout_dirty (paint-only)"
        );
        assert_eq!(
            solid_color(&tree, handle.id()),
            disabled_background(&test_theme())
        );
    }

    /// 7. Semántica declarativa: rol TextField, placeholder como nombre
    ///    accesible y valor vigente. Re-describir tras `set_value` refresca el
    ///    store (v1 sin auto-sync).
    #[test]
    fn text_field_semantics_role_label_value() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Escribe tu nombre", "Ana", false),
        );
        let id = handle.id();
        let mut store = SemanticStore::default();
        handle.describe_semantics(&mut store);

        let info = match store.semantic(id) {
            Some(info) => info,
            None => panic!("describe_semantics debió insertar la info del campo"),
        };
        assert!(
            matches!(info.role, SemanticRole::TextField),
            "rol TextField"
        );
        assert_eq!(
            info.label, "Escribe tu nombre",
            "el placeholder es el nombre accesible v1"
        );
        assert_eq!(
            info.value.as_deref().map(|value| value.to_string()),
            Some("Ana".to_string()),
            "el valor es el texto vigente del editor"
        );
        assert!(!info.disabled, "habilitado por defecto");

        handle.set_value(&mut tree, "Bea");
        handle.describe_semantics(&mut store);

        let info = match store.semantic(id) {
            Some(info) => info,
            None => panic!("la descripción sigue instalada"),
        };
        assert_eq!(
            info.value.as_deref().map(|value| value.to_string()),
            Some("Bea".to_string()),
            "re-describir toma el valor nuevo"
        );
    }

    /// 8. Enfocar pide el teclado virtual (IME) de forma AUTOMÁTICA: el árbol
    ///    marca `ime_active` al enfocar y lo retira al salir. Cubre tanto
    ///    `tree.set_focus` como [`TextFieldHandle::focus`].
    #[test]
    fn focus_activates_ime_and_blur_clears_it() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));

        assert_eq!(tree.ime_active(), None, "sin foco no se pide el IME");

        // Foco externo (click/foco de la app): pasa por el handler del
        // control, que debe reproducir la señal del engine.
        tree.set_focus(Some(handle.id()));
        assert_eq!(
            tree.ime_active(),
            Some(handle.id()),
            "el foco pide el IME del campo"
        );
        assert_eq!(
            tree.ime_active(),
            tree.focused(),
            "la condición que consume el motor (foco == ime_active) se cumple"
        );

        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None, "el blur apaga el IME");

        // `.focus()` sigue reafirmando la petición aunque el foco no cambie:
        // ahora lo hace el propio `set_focus` del árbol (sin `set_ime_active`
        // manual), que re-sincroniza `ime_active` con el foco.
        tree.set_ime_active(handle.id(), false);
        handle.focus(&mut tree);
        assert_eq!(
            tree.ime_active(),
            Some(handle.id()),
            "el set_focus de focus() reafirma el IME automáticamente"
        );
    }

    /// 9. Un campo deshabilitado no se enfoca ni pide teclado virtual: su
    ///    tecleo también está bloqueado.
    #[test]
    fn disabled_field_does_not_request_ime_or_focus() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", true));

        handle.focus(&mut tree);

        assert_eq!(tree.focused(), None, "deshabilitado no se enfoca");
        assert_eq!(tree.ime_active(), None, "deshabilitado no pide el teclado");
    }

    /// 10. El click posiciona el caret donde se pulsó: el control ui NO
    ///     reemplaza el handler CON POSICIÓN del engine (que el input invoca
    ///     DESPUÉS del clásico) ni devuelve el cursor al final.
    #[test]
    fn click_positions_caret_instead_of_moving_to_end() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("", "abcdef", false),
        );
        tree.set_focus(Some(handle.id()));

        let vp = viewport();
        assert!(tree.compute_layout(root, vp), "layout del campo");

        let opts = TextFieldOpts::default();
        let style = TextStyle {
            font_size: opts.font_size,
            family: None,
            weight: None,
        };

        // El handler clásico (si existiera) no debe mover el caret: tras dos
        // flechas queda en el índice 4 y "Z" se inserta ahí.
        for _ in 0..2 {
            assert!(tree.invoke_on_key(handle.id(), &key_named(EngineKey::ArrowLeft)));
        }
        tree.invoke_on_click(handle.id());
        type_text(&mut tree, &handle, "Z");
        assert_eq!(
            handle.value(&tree),
            "abcdZef",
            "el click clásico no devuelve el caret al final"
        );

        // Dispatch real de input: clásico y después con posición. El punto
        // medio de la celda del índice 3 (mismo shaping que el engine).
        let layout = tree.text_system_mut().layout_text("abcdZef", &style, None);
        let local_x = (layout.caret_x(2) + layout.caret_x(3)) * 0.5;
        let origin = tree
            .layout(handle.id())
            .expect("layout del contenedor")
            .location;
        tree.invoke_on_click(handle.id());
        tree.invoke_on_click_at(
            handle.id(),
            [origin.x + opts.horizontal_padding + local_x, 10.0],
        );
        type_text(&mut tree, &handle, "Y");
        assert_eq!(
            handle.value(&tree),
            "abcYdZef",
            "el caret se coloca en el índice pulsado (3), no al final"
        );
    }

    /// 11. El commit IME fluye por `on_change` como el tecleo; el preedit no
    ///     toca el texto ni notifica y sin foco (o deshabilitado) se ignora.
    #[test]
    fn ime_commit_flows_through_on_change() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "A", false));

        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new(move |text: &str| {
                sink.borrow_mut().push(text.to_string());
            })),
            on_submit: None,
        });

        // Sin foco el engine ignora el evento y la capa ui devuelve false.
        assert!(
            !handle.handle_ime_event(
                &mut tree,
                &ImeEvent::Preedit {
                    text: "ñ".to_string(),
                    cursor: Some((0, 2)),
                },
            ),
            "sin foco no se procesa IME"
        );
        assert_eq!(handle.value(&tree), "A");

        handle.focus(&mut tree);

        // Preedit: se registra en el estado pero NO es texto real.
        assert!(handle.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: Some((0, 2)),
            },
        ));
        assert_eq!(handle.value(&tree), "A", "el preedit no entra al texto");
        assert!(seen.borrow().is_empty(), "el preedit no emite on_change");

        // Commit: inserta el texto confirmado y notifica como el tecleo.
        assert!(handle.handle_ime_event(&mut tree, &ImeEvent::Commit("ñ".to_string())));
        assert_eq!(handle.value(&tree), "Añ");
        assert_eq!(*seen.borrow(), vec!["Añ".to_string()]);

        // Deshabilitado: no toca el texto ni notifica (igual que el tecleo).
        handle.set_disabled(&mut tree, true);
        assert_eq!(tree.ime_active(), None, "deshabilitar retira el IME");
        assert!(!handle.handle_ime_event(&mut tree, &ImeEvent::Commit("x".to_string())));
        assert_eq!(handle.value(&tree), "Añ");
        assert_eq!(seen.borrow().len(), 1, "no hubo un segundo on_change");
    }

    /// 12. Un commit IME inválido corre el validator y reaplica el tinte de
    ///     error, igual que el tecleo (el engine sincroniza el fondo de foco
    ///     y la capa ui recupera su estado).
    #[test]
    fn ime_commit_revalidates_and_repaints_state() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextFieldProps {
                validator: Some(Box::new(|text: &str| text != "x")),
                ..props("", "", false)
            },
        );

        handle.focus(&mut tree);
        assert!(handle.handle_ime_event(&mut tree, &ImeEvent::Commit("x".to_string())));

        assert_eq!(handle.value(&tree), "x");
        assert!(!handle.is_valid(), "el commit corre el validator");
        assert_eq!(
            solid_color(&tree, handle.id()),
            invalid_background(&test_theme()),
            "el estado inválido se repinta tras el commit"
        );
    }

    /// 13. Los hijos decorativos no son candidatos de foco: `Tab` cae directo
    ///     en el contenedor del campo, no en label/placeholder/caret/selection.
    #[test]
    fn decorations_are_not_focusable_and_tab_lands_on_field() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Nombre", "Ana", false),
        );
        let id = handle.id();

        assert_decorations_not_focusable(&tree, id);
        assert!(
            tree.widget_data(id).focusable(),
            "el contenedor sí acepta foco"
        );
        assert_eq!(
            tree.focus_next(FocusDirection::Forward, None),
            Some(id),
            "Tab va al campo, no a sus nodos decorativos"
        );
    }

    /// 14. Click REAL sobre el placeholder: `hit_test` devuelve el nodo
    ///     decorativo, el click-to-focus resuelve al contenedor y el campo
    ///     acepta tecleo con IME activo.
    #[test]
    fn real_hit_over_placeholder_focuses_container_and_accepts_typing() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Nombre", "", false),
        );
        let id = handle.id();
        assert_decorations_not_focusable(&tree, id);

        assert!(tree.compute_layout(root, viewport()), "layout del campo");
        let placeholder = text_child(&tree, id, "Nombre");
        // Centro real del nodo de placeholder, en px de ventana.
        let point = child_center(&tree, id, placeholder);
        let hit = hit_test(&tree, [400.0, 300.0], point).expect("hit sobre el placeholder");
        assert_eq!(hit, placeholder, "el hit crudo es el nodo del placeholder");
        assert_ne!(hit, id, "el hit crudo es un hijo decorativo");
        assert_eq!(tree.parent(hit), Some(id), "el hit cuelga del campo");
        assert!(!tree.widget_data(hit).focusable());

        // Contraste: con el default del engine (hijo enfocable) el
        // click-to-focus caería en el decorativo; el montaje lo apaga para
        // que resuelva al contenedor.
        tree.set_focusable(placeholder, true);
        assert_eq!(
            focus_candidate(&tree, placeholder),
            Some(placeholder),
            "sin el recorte, el click enfocaría el nodo decorativo"
        );
        tree.set_focusable(placeholder, false);
        assert_eq!(focus_candidate(&tree, placeholder), Some(id));

        let target = focus_candidate(&tree, hit).expect("hay un ancestro enfocable");
        assert_eq!(target, id, "el click-to-focus resuelve al contenedor");
        // Réplica exacta del efecto del press del input: `handle_press`
        // ejecuta `tree.set_focus(Some(focus))` con este mismo candidato.
        tree.set_focus(Some(target));
        assert_eq!(tree.focused(), Some(id), "el contenedor queda enfocado");
        assert_eq!(tree.ime_active(), Some(id), "enfocar por click pide el IME");

        assert!(
            route_key(&mut tree, &key_char('z')),
            "la tecla llega al contenedor enfocado"
        );
        assert_eq!(handle.value(&tree), "z");
    }

    /// 15. Mismo dispatch real sobre el TEXTO ya escrito: el hit es el label
    ///     decorativo y el foco resuelve igualmente al contenedor.
    #[test]
    fn real_hit_over_text_focuses_container_and_accepts_typing() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "Ana", false));
        let id = handle.id();
        assert_decorations_not_focusable(&tree, id);

        assert!(tree.compute_layout(root, viewport()), "layout del campo");
        let label = text_child(&tree, id, "Ana");
        let point = child_center(&tree, id, label);
        let hit = hit_test(&tree, [400.0, 300.0], point).expect("hit sobre el texto");
        assert_eq!(hit, label, "el hit crudo es el label del texto");
        assert_ne!(hit, id, "el hit crudo es un hijo decorativo");
        assert_eq!(tree.parent(hit), Some(id));
        assert!(!tree.widget_data(hit).focusable());

        let target = focus_candidate(&tree, hit).expect("hay un ancestro enfocable");
        assert_eq!(target, id, "el click-to-focus resuelve al contenedor");
        tree.set_focus(Some(target));
        assert_eq!(tree.focused(), Some(id));
        assert_eq!(tree.ime_active(), Some(id), "enfocar por click pide el IME");

        assert!(route_key(&mut tree, &key_char('z')));
        assert_eq!(handle.value(&tree), "Anaz", "el caret estaba al final");
    }

    /// 16. Un campo deshabilitado no se enfoca; al rehabilitarlo el foco
    ///     explícito vuelve a funcionar y pide el IME.
    #[test]
    fn enabling_disabled_field_allows_explicit_focus_and_ime() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", true));
        let id = handle.id();

        handle.focus(&mut tree);
        assert_eq!(tree.focused(), None, "deshabilitado no se enfoca");
        assert_eq!(tree.ime_active(), None, "deshabilitado no pide IME");

        handle.set_disabled(&mut tree, false);
        handle.focus(&mut tree);

        assert_eq!(tree.focused(), Some(id), "habilitado sí se enfoca");
        assert_eq!(
            tree.ime_active(),
            Some(id),
            "habilitado con foco pide el IME"
        );
        assert!(route_key(&mut tree, &key_char('a')));
        assert_eq!(handle.value(&tree), "a", "el campo habilitado teclea");
    }

    /// 17. Rehabilitar un campo SIN foco no roba el IME del campo enfocado.
    #[test]
    fn enabling_unfocused_field_does_not_steal_ime() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut a = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", true));
        let mut b = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));

        b.focus(&mut tree);
        assert_eq!(tree.focused(), Some(b.id()));
        assert_eq!(tree.ime_active(), Some(b.id()));

        a.set_disabled(&mut tree, false);
        assert_eq!(
            tree.ime_active(),
            Some(b.id()),
            "el IME sigue en el campo enfocado"
        );

        // Deshabilitar el campo enfocado sí retira su petición (blur).
        b.set_disabled(&mut tree, true);
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None);
    }

    /// 18. Enrutado IME app-level con el handle tras `Rc`: `handle_ime_event` y
    ///     `describe_semantics` son `&self`, así que `on_change` refresca la
    ///     semántica con el MISMO `Rc` sin `RefCell` (sin `BorrowMutError`).
    ///     Cubre además `Enabled`, `Disabled` y el commit vacío.
    #[test]
    fn ime_handler_with_shared_rc_handle_refreshes_semantics() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Nombre", "", false),
        );
        handle.focus(&mut tree);
        let id = handle.id();

        let store = Rc::new(RefCell::new(SemanticStore::default()));
        // Slot para publicar el Rc del handle DESPUÉS de instalar `on_change`:
        // un `Weak` evita el ciclo handle → events → handle.
        let slot: Rc<RefCell<Option<Weak<TextFieldHandle>>>> = Rc::new(RefCell::new(None));
        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        {
            let slot = Rc::clone(&slot);
            let store = Rc::clone(&store);
            let changes = Rc::clone(&changes);
            handle.set_events(TextFieldEvents {
                on_change: Some(Box::new(move |text: &str| {
                    changes.borrow_mut().push(text.to_string());
                    if let Some(handle) = slot.borrow().as_ref().and_then(Weak::upgrade) {
                        // `&self`: refresca la semántica desde el callback.
                        handle.describe_semantics(&mut store.borrow_mut());
                    }
                })),
                on_submit: None,
            });
        }

        // El MISMO handle (un solo `Rc`) lo comparten la UI y el handler IME:
        // este es el shape real de `EngineConfig::with_ime_handler`
        // (`ImeHandler` devuelve `()`; `handle_ime_event` devuelve `bool`).
        let handle = Rc::new(handle);
        *slot.borrow_mut() = Some(Rc::downgrade(&handle));
        let handled = Rc::new(RefCell::new(Vec::<bool>::new()));
        let mut ime_handler: ImeHandler = Box::new({
            let handle = Rc::clone(&handle);
            let handled = Rc::clone(&handled);
            move |tree: &mut WidgetTree, event: &ImeEvent| {
                handled
                    .borrow_mut()
                    .push(handle.handle_ime_event(tree, event));
            }
        });
        let last_handled = || *handled.borrow().last().expect("evento IME procesado");

        // Enabled: se procesa sin efectos.
        ime_handler(&mut tree, &ImeEvent::Enabled);
        assert!(last_handled(), "Enabled se procesa");
        assert!(changes.borrow().is_empty());

        // Preedit: composición sin tocar el texto real ni notificar.
        ime_handler(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: Some((0, 2)),
            },
        );
        assert!(last_handled(), "Preedit se procesa");
        assert_eq!(handle.value(&tree), "");
        assert!(changes.borrow().is_empty());

        // Commit: texto + `on_change` + semántica refrescada en el callback.
        ime_handler(&mut tree, &ImeEvent::Commit("ñ".to_string()));
        assert!(last_handled(), "Commit se procesa");
        assert_eq!(handle.value(&tree), "ñ");
        assert_eq!(*changes.borrow(), vec!["ñ".to_string()]);
        let semantic = store
            .borrow()
            .semantic(id)
            .and_then(|info| info.value.clone());
        assert_eq!(
            semantic.as_deref(),
            Some("ñ"),
            "on_change refrescó la semántica"
        );

        // Commit vacío: se procesa pero no cambia el texto ni notifica.
        ime_handler(&mut tree, &ImeEvent::Commit(String::new()));
        assert!(last_handled(), "el commit vacío se procesa");
        assert_eq!(handle.value(&tree), "ñ");
        assert_eq!(changes.borrow().len(), 1);

        // Disabled: descarta la composición sin tocar texto ni notificar.
        ime_handler(&mut tree, &ImeEvent::Disabled);
        assert!(last_handled(), "Disabled se procesa");
        assert_eq!(handle.value(&tree), "ñ");
        assert_eq!(changes.borrow().len(), 1);

        // Un segundo commit sigue refrescando con el mismo Rc compartido.
        ime_handler(&mut tree, &ImeEvent::Commit("a".to_string()));
        assert!(last_handled(), "el segundo commit se procesa");
        assert_eq!(handle.value(&tree), "ña");
        let semantic = store
            .borrow()
            .semantic(id)
            .and_then(|info| info.value.clone());
        assert_eq!(semantic.as_deref(), Some("ña"));
    }

    /// 19. `Enter` single-line entregado con `text: Some('\n')` (la ruta real
    ///     de Android/winit 0.30, ya normalizada por el engine) dispara
    ///     `on_submit` sin `on_change` ni cambio de valor.
    #[test]
    fn enter_with_newline_text_submits_without_change() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "Ana", false));

        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        {
            let changes = Rc::clone(&changes);
            let submits = Rc::clone(&submits);
            handle.set_events(TextFieldEvents {
                on_change: Some(Box::new(move |text: &str| {
                    changes.borrow_mut().push(text.to_string());
                })),
                on_submit: Some(Box::new(move |text: &str| {
                    submits.borrow_mut().push(text.to_string());
                })),
            });
        }
        handle.focus(&mut tree);

        let info = KeyInfo {
            key: EngineKey::Enter,
            text: Some('\n'),
            modifiers: KeyModifiers::default(),
        };
        assert!(
            tree.invoke_on_key(handle.id(), &info),
            "Enter con text '\\n' se consume"
        );

        assert_eq!(handle.value(&tree), "Ana", "Enter no inserta texto");
        assert!(changes.borrow().is_empty(), "Enter no emite on_change");
        assert_eq!(
            *submits.borrow(),
            vec!["Ana".to_string()],
            "on_submit recibe el valor vigente"
        );
    }

    #[test]
    fn physical_enter_during_ime_preedit_does_not_submit_on_desktop() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        let submit_sink = Rc::clone(&submits);
        handle.set_events(TextFieldEvents {
            on_change: None,
            on_submit: Some(Box::new(move |text: &str| {
                submit_sink.borrow_mut().push(text.to_string());
            })),
        });
        handle.focus(&mut tree);

        assert!(handle.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "に".to_string(),
                cursor: Some((0, "に".len())),
            },
        ));
        assert!(
            route_key(&mut tree, &key_named(EngineKey::Enter)),
            "Enter físico se consume mientras el IME conserva el preedit"
        );

        assert_eq!(handle.value(&tree), "", "el preedit no se confirma");
        assert!(
            submits.borrow().is_empty(),
            "Enter físico confirma la composición, no envía el formulario"
        );
    }

    /// 20. Los saltos INTERIORES de un `Commit` IME no son Enter. Siguen siendo
    ///     texto single-line saneado ("a b"), emiten `on_change` y no hacen
    ///     `on_submit`; solo un salto terminal se interpreta como Enter.
    #[test]
    fn ime_commit_newlines_stay_text_and_never_submit() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));

        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        {
            let changes = Rc::clone(&changes);
            let submits = Rc::clone(&submits);
            handle.set_events(TextFieldEvents {
                on_change: Some(Box::new(move |text: &str| {
                    changes.borrow_mut().push(text.to_string());
                })),
                on_submit: Some(Box::new(move |text: &str| {
                    submits.borrow_mut().push(text.to_string());
                })),
            });
        }
        handle.focus(&mut tree);

        assert!(handle.handle_ime_event(&mut tree, &ImeEvent::Commit("a\nb".to_string())));

        assert_eq!(
            handle.value(&tree),
            "a b",
            "un salto interior en Commit se sanea a espacio (single-line)"
        );
        assert_eq!(
            *changes.borrow(),
            vec!["a b".to_string()],
            "el commit es un cambio de TEXTO"
        );
        assert!(
            submits.borrow().is_empty(),
            "un commit sin salto terminal no se interpreta como Enter/submit"
        );
    }

    /// 21. `EnterAction` es `Submit` por defecto y se cambia en runtime:
    ///     `Submit` emite `on_submit` sin tocar el texto ni el foco; `Next`
    ///     mueve el foco y NO emite ningún callback ni cambia el valor.
    #[test]
    fn enter_action_defaults_to_submit_and_switches_at_runtime() {
        assert_eq!(
            EnterAction::default(),
            EnterAction::Submit,
            "el modo por defecto conserva el contrato previo"
        );

        let (mut tree, root) = tree_with_root();

        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "Ana", false));
        let next = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(next, true);

        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        {
            let changes = Rc::clone(&changes);
            let submits = Rc::clone(&submits);
            handle.set_events(TextFieldEvents {
                on_change: Some(Box::new(move |text: &str| {
                    changes.borrow_mut().push(text.to_string());
                })),
                on_submit: Some(Box::new(move |text: &str| {
                    submits.borrow_mut().push(text.to_string());
                })),
            });
        }
        handle.focus(&mut tree);

        assert!(
            route_key(&mut tree, &key_named(EngineKey::Enter)),
            "Submit consume Enter"
        );
        assert_eq!(
            *submits.borrow(),
            vec!["Ana".to_string()],
            "Submit emite on_submit con el valor vigente"
        );
        assert!(changes.borrow().is_empty(), "Submit no emite on_change");
        assert_eq!(tree.focused(), Some(handle.id()), "Submit no mueve el foco");

        handle.set_enter_action(EnterAction::Next);
        assert!(
            route_key(&mut tree, &key_named(EngineKey::Enter)),
            "Next consume Enter igualmente"
        );
        assert_eq!(
            tree.focused(),
            Some(next),
            "Next mueve el foco al siguiente enfocable"
        );
        assert_eq!(submits.borrow().len(), 1, "Next no emite on_submit");
        assert!(changes.borrow().is_empty(), "Next no emite on_change");
        assert_eq!(handle.value(&tree), "Ana", "Next no cambia el valor");

        // Volver a Submit en runtime: el siguiente Enter vuelve a notificar.
        handle.set_enter_action(EnterAction::Submit);
        tree.set_focus(Some(handle.id()));
        assert!(route_key(&mut tree, &key_named(EngineKey::Enter)));
        assert_eq!(
            *submits.borrow(),
            vec!["Ana".to_string(), "Ana".to_string()],
            "volver a Submit reactiva on_submit"
        );
        assert_eq!(
            tree.focused(),
            Some(handle.id()),
            "Submit no navega tras el cambio de vuelta"
        );
        assert!(changes.borrow().is_empty());
    }

    #[test]
    fn enter_action_maps_to_done_or_next_for_android_snapshot() {
        assert_eq!(
            text_input_action_for_enter(EnterAction::Submit),
            TextInputAction::Done
        );
        assert_eq!(
            text_input_action_for_enter(EnterAction::Next),
            TextInputAction::Next
        );
    }

    /// 22. `Next` entre dos campos: el foco y la petición de IME pasan al
    ///     segundo sin callbacks ni cambios de valor en ninguno.
    #[test]
    fn next_moves_focus_and_ime_between_text_fields_without_events() {
        let (mut tree, root) = tree_with_root();

        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut first =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "uno", false));
        let mut second =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "dos", false));

        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        for (handle, changes, submits) in [
            (&mut first, Rc::clone(&changes), Rc::clone(&submits)),
            (&mut second, Rc::clone(&changes), Rc::clone(&submits)),
        ] {
            handle.set_events(TextFieldEvents {
                on_change: Some(Box::new(move |text: &str| {
                    changes.borrow_mut().push(text.to_string());
                })),
                on_submit: Some(Box::new(move |text: &str| {
                    submits.borrow_mut().push(text.to_string());
                })),
            });
        }

        first.focus(&mut tree);
        assert_eq!(tree.ime_active(), Some(first.id()));
        first.set_enter_action(EnterAction::Next);

        assert!(route_key(&mut tree, &key_named(EngineKey::Enter)));

        assert_eq!(tree.focused(), Some(second.id()), "el foco avanza");
        assert_eq!(
            tree.ime_active(),
            Some(second.id()),
            "el IME lo pide el campo destino (blur del primero + focus del segundo)"
        );
        assert!(changes.borrow().is_empty(), "Next no emite on_change");
        assert!(submits.borrow().is_empty(), "Next no emite on_submit");
        assert_eq!(first.value(&tree), "uno", "el valor del primero no cambia");
        assert_eq!(second.value(&tree), "dos", "el valor del segundo no cambia");
    }

    /// 23. `Next` envuelve: del ÚLTIMO candidato al primero y, con un único
    ///     enfocable, el foco se queda en él sin efectos.
    #[test]
    fn next_wraps_and_stays_with_a_single_candidate() {
        let (mut tree, root) = tree_with_root();

        let scope = Scope::new();
        let ctx = ContextStore::new();
        let first = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "a", false));
        let mut second =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "b", false));

        second.focus(&mut tree);
        second.set_enter_action(EnterAction::Next);
        assert!(route_key(&mut tree, &key_named(EngineKey::Enter)));
        assert_eq!(
            tree.focused(),
            Some(first.id()),
            "el último candidato envuelve al primero"
        );

        // Un único candidato: `focus_next` devuelve el mismo widget y el foco
        // no cambia; `Enter` se consume igualmente.
        let (mut solo_tree, solo_root) = tree_with_root();

        let solo_scope = Scope::new();
        let mut solo = mount_text_field(
            &mut solo_tree,
            &solo_scope,
            &ctx,
            Some(solo_root),
            props("", "solo", false),
        );
        solo.focus(&mut solo_tree);
        solo.set_enter_action(EnterAction::Next);
        assert!(route_key(&mut solo_tree, &key_named(EngineKey::Enter)));
        assert_eq!(
            solo_tree.focused(),
            Some(solo.id()),
            "con un único candidato el wrap se queda en el mismo campo"
        );
        assert_eq!(solo.value(&solo_tree), "solo");
    }

    /// 24. `Next` hacia un widget que NO es un `TextField`: el blur retira la
    ///     petición de IME (nadie la reclama) y el valor no cambia.
    #[test]
    fn next_to_plain_widget_clears_ime() {
        let (mut tree, root) = tree_with_root();

        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "Ana", false));
        let plain = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(plain, true);

        handle.focus(&mut tree);
        assert_eq!(tree.ime_active(), Some(handle.id()));
        handle.set_enter_action(EnterAction::Next);

        assert!(route_key(&mut tree, &key_named(EngineKey::Enter)));

        assert_eq!(tree.focused(), Some(plain));
        assert_eq!(
            tree.ime_active(),
            None,
            "el destino no pide IME y el blur del campo lo retira"
        );
        assert_eq!(handle.value(&tree), "Ana", "Next no edita el valor");

        // `Enter` invocado DIRECTAMENTE sobre el campo sin foco (ruta fuera de
        // `InputState`/`route_key`): `Next` no mueve el foco de otro widget.
        let stray = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(stray, true);
        tree.set_focus(Some(stray));
        assert!(
            tree.invoke_on_key(handle.id(), &key_named(EngineKey::Enter)),
            "Enter se consume igualmente"
        );
        assert_eq!(
            tree.focused(),
            Some(stray),
            "Next solo navega si el campo tiene el foco"
        );
    }

    /// 25. `Next` dentro de un diálogo modal respeta el trap de `Tab` del
    ///     panel. Con el campo como ÚLTIMO candidato del panel, el trap de
    ///     `Tab` envuelve al panel enfocable (el mismo destino que produce la
    ///     tecla `Tab` desde el campo): si `Next` fuera un no-op el foco
    ///     seguiría en el campo, y con `focus_next` GLOBAL (sin scope) habría
    ///     envuelto al PRIMER candidato global, el widget externo. Tampoco
    ///     emite `on_submit` ni cambia el valor.
    #[test]
    fn next_respects_dialog_tab_trap() {
        use crate::controls::dialog::{Dialog, DialogProps};

        let (mut tree, root) = tree_with_root();
        let outside = tree.create_widget(Some(root), Style::default(), Paint::None);
        let scope = Scope::new();
        let slot: Rc<RefCell<Option<TextFieldHandle>>> = Rc::new(RefCell::new(None));
        let slot_mount = Rc::clone(&slot);

        let mut dialog = Dialog::new(
            &scope,
            &mut tree,
            DialogProps {
                title: String::from("Entrar"),
                dismiss_on_escape: true,
                close_on_backdrop: true,
                initial_focus: None,
            },
            move |tree, content_scope, panel| {
                let body = tree.create_widget(Some(panel), Style::default(), Paint::None);
                // El body nace `NONE`: solo el campo y el panel compiten por
                // el foco dentro del diálogo.
                content_scope
                    .own_in(tree, body)
                    .expect("diálogo de test vinculado al árbol");
                let ctx = ContextStore::new();
                let handle = mount_text_field(
                    tree,
                    content_scope,
                    &ctx,
                    Some(body),
                    props("", "Ana", false),
                );
                *slot_mount.borrow_mut() = Some(handle);
                body
            },
        );
        dialog.open(&mut tree);
        let panel = dialog.panel().expect("el diálogo abierto expone el panel");
        let mut handle = slot
            .borrow_mut()
            .take()
            .expect("el body montó el campo de texto");

        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        {
            let submits = Rc::clone(&submits);
            handle.set_events(TextFieldEvents {
                on_change: None,
                on_submit: Some(Box::new(move |text: &str| {
                    submits.borrow_mut().push(text.to_string());
                })),
            });
        }
        handle.focus(&mut tree);
        assert_eq!(tree.focused(), Some(handle.id()));
        handle.set_enter_action(EnterAction::Next);

        assert!(
            route_key(&mut tree, &key_named(EngineKey::Enter)),
            "Next consume Enter"
        );

        let focused = tree.focused().expect("el trap mantiene el foco");
        assert_eq!(
            focused, panel,
            "el trap envuelve al panel enfocable (no queda en el campo)"
        );
        assert_ne!(focused, handle.id(), "Next movió el foco: no es un no-op");
        assert!(
            is_within(&tree, panel, focused),
            "el foco sigue dentro del panel"
        );
        assert_ne!(focused, outside, "el foco no escapa al widget externo");
        assert_eq!(
            tree.ime_active(),
            None,
            "el panel no pide IME y el blur lo retira"
        );
        assert!(submits.borrow().is_empty(), "Next no emite on_submit");
        assert_eq!(handle.value(&tree), "Ana", "Next no cambia el valor");
        assert!(dialog.is_open(), "navegar no cierra el diálogo");
    }

    /// 26. `Next` sigue el orden LÓGICO del engine (DFS pre-orden), no el
    ///     z-index con el que se pinta.
    #[test]
    fn next_follows_logical_order_not_z_index() {
        let (mut tree, root) = tree_with_root();

        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "Ana", false));
        let logical_next = tree.create_widget(Some(root), Style::default(), Paint::None);
        let elevated = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(logical_next, true);
        tree.set_focusable(elevated, true);
        tree.set_z_index(logical_next, -5);
        tree.set_z_index(elevated, 10);

        handle.focus(&mut tree);
        handle.set_enter_action(EnterAction::Next);
        assert!(route_key(&mut tree, &key_named(EngineKey::Enter)));

        assert_eq!(
            tree.focused(),
            Some(logical_next),
            "Next usa el orden lógico de `children`, no el z-index de pintado"
        );
        assert_ne!(tree.focused(), Some(elevated));
    }

    /// 27. Una sola notificación por mutación confirmada: tecla, `set_value` y
    ///     commit IME legacy emiten exactamente una vez; foco, flechas,
    ///     selección y `disabled` no emiten.
    #[test]
    fn confirmed_changes_notify_exactly_once_and_navigation_does_not() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));

        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new(move |text: &str| {
                sink.borrow_mut().push(text.to_string());
            })),
            on_submit: None,
        });

        handle.focus(&mut tree);
        assert!(seen.borrow().is_empty(), "el foco no notifica");

        type_text(&mut tree, &handle, "a");
        assert_eq!(*seen.borrow(), vec!["a".to_string()], "tecla: una vez");

        assert!(
            tree.invoke_on_key(handle.id(), &key_named(EngineKey::ArrowLeft)),
            "la flecha se consume"
        );
        assert!(
            tree.invoke_on_key(handle.id(), &key_cmd('a')),
            "cmd+a se consume"
        );
        assert_eq!(
            seen.borrow().len(),
            1,
            "mover cursor o seleccionar no notifica"
        );

        handle.set_value(&mut tree, "ab");
        assert_eq!(
            *seen.borrow(),
            vec!["a".to_string(), "ab".to_string()],
            "set_value: una vez"
        );

        assert!(handle.handle_ime_event(&mut tree, &ImeEvent::Commit("c".to_string())));
        assert_eq!(
            *seen.borrow(),
            vec!["a".to_string(), "ab".to_string(), "abc".to_string()],
            "commit legacy: una vez"
        );

        handle.set_disabled(&mut tree, true);
        assert!(
            !handle.handle_ime_event(&mut tree, &ImeEvent::Commit("d".to_string())),
            "deshabilitado no procesa IME legacy"
        );
        handle.focus(&mut tree);
        assert_eq!(
            seen.borrow().len(),
            3,
            "disabled/foco no emiten ni duplican el commit"
        );
    }

    /// 28. El preedit legacy se pinta como presentación (label con el texto
    ///     crudo) sin entrar al valor confirmado ni notificar.
    #[test]
    fn legacy_preedit_paints_without_changing_value_or_notifying() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Escribe", "", false),
        );

        let seen = Rc::new(Cell::new(0u32));
        let sink = Rc::clone(&seen);
        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new(move |_text: &str| {
                sink.set(sink.get() + 1);
            })),
            on_submit: None,
        });
        handle.focus(&mut tree);

        assert!(handle.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "か".to_string(),
                cursor: Some((0, 3)),
            },
        ));

        assert_eq!(handle.value(&tree), "", "el preedit no es texto confirmado");
        assert_eq!(seen.get(), 0, "componer no emite on_change");
        assert!(
            child_text_equals(&tree, handle.id(), "か"),
            "el label pinta el preedit de presentación"
        );
        assert!(
            !child_text_equals(&tree, handle.id(), "Escribe"),
            "con composición el placeholder no se pinta"
        );

        assert!(handle.handle_ime_event(&mut tree, &ImeEvent::Disabled));
        assert_eq!(handle.value(&tree), "");
        assert_eq!(seen.get(), 0);
        assert!(
            !child_text_equals(&tree, handle.id(), "か"),
            "Descartar la composición limpia la presentación"
        );
    }

    /// 29. El tinte invalid sobrevive a un click (sync visual con hook).
    #[test]
    fn invalid_tint_survives_click_sync() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextFieldProps {
                validator: Some(Box::new(|text: &str| text != "x")),
                ..props("", "", false)
            },
        );
        handle.focus(&mut tree);
        type_text(&mut tree, &handle, "x");
        assert_eq!(
            solid_color(&tree, handle.id()),
            invalid_background(&test_theme())
        );

        assert!(tree.compute_layout(root, viewport()), "layout del campo");
        tree.invoke_on_click_at(handle.id(), [10.0, 10.0]);

        assert_eq!(
            solid_color(&tree, handle.id()),
            invalid_background(&test_theme()),
            "el click/sync no pisa el tinte invalid"
        );
    }

    /// 30. El tinte disabled sobrevive a un click (sync visual con hook).
    #[test]
    fn disabled_tint_survives_click_sync() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", true));

        assert!(tree.compute_layout(root, viewport()), "layout del campo");
        tree.invoke_on_click_at(handle.id(), [10.0, 10.0]);

        assert_eq!(
            solid_color(&tree, handle.id()),
            disabled_background(&test_theme()),
            "el click/sync no pisa el tinte disabled"
        );
    }

    /// 31. Blur confirma el preedit antes de exponer el valor y notifica una vez.
    #[test]
    fn blur_commits_preedit_and_shows_value() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Escribe", "", false),
        );
        let changes = Rc::new(Cell::new(0u32));
        {
            let changes = Rc::clone(&changes);
            handle.set_events(TextFieldEvents {
                on_change: Some(Box::new(move |_text: &str| {
                    changes.set(changes.get() + 1);
                })),
                on_submit: None,
            });
        }
        handle.focus(&mut tree);
        assert!(handle.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "k".to_string(),
                cursor: Some((0, 1)),
            }
        ));
        assert!(child_text_equals(&tree, handle.id(), "k"));

        tree.set_focus(None);

        assert_eq!(handle.value(&tree), "k");
        assert!(handle.state.borrow().preedit().is_none());
        assert_eq!(changes.get(), 1, "blur confirma y emite on_change");
        assert!(child_text_equals(&tree, handle.id(), "k"));
        assert!(!child_text_equals(&tree, handle.id(), "Escribe"));
    }

    /// 32. `set_disabled(true)` cancela composición sin `on_change` y deja el
    ///     tinte deshabilitado.
    #[test]
    fn disabling_during_preedit_cancels_without_change() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let changes = Rc::new(Cell::new(0u32));
        {
            let changes = Rc::clone(&changes);
            handle.set_events(TextFieldEvents {
                on_change: Some(Box::new(move |_text: &str| {
                    changes.set(changes.get() + 1);
                })),
                on_submit: None,
            });
        }
        handle.focus(&mut tree);
        assert!(handle.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "k".to_string(),
                cursor: Some((0, 1)),
            }
        ));

        handle.set_disabled(&mut tree, true);

        assert_eq!(handle.value(&tree), "");
        assert!(handle.state.borrow().preedit().is_none());
        assert_eq!(changes.get(), 0);
        assert_eq!(
            solid_color(&tree, handle.id()),
            disabled_background(&test_theme())
        );
    }

    /// 33. El wrapper de blur delega en `TextField::handle_blur`: apaga el
    ///     IME, deselecciona, cancela el preedit y conserva el tinte de estado
    ///     sin emitir `on_change`.
    #[test]
    fn wrapper_blur_delegates_selection_and_composition_policy() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Escribe", "Ana", false),
        );
        let changes = Rc::new(Cell::new(0u32));
        {
            let changes = Rc::clone(&changes);
            handle.set_events(TextFieldEvents {
                on_change: Some(Box::new(move |_text: &str| {
                    changes.set(changes.get() + 1);
                })),
                on_submit: None,
            });
        }
        handle.focus(&mut tree);
        assert_eq!(tree.ime_active(), Some(handle.id()));

        // Selección + composición: el blur real debe limpiar ambas.
        assert!(tree.invoke_on_key(handle.id(), &key_cmd('a')));
        assert!(handle.state.borrow().selection().is_some());
        assert!(handle.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "k".to_string(),
                cursor: Some((0, 1)),
            }
        ));
        assert!(handle.state.borrow().preedit().is_some());

        tree.set_focus(None);

        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None, "el blur apaga el IME");
        assert!(
            handle.state.borrow().selection().is_none(),
            "el blur real deselecciona"
        );
        assert!(
            handle.state.borrow().preedit().is_none(),
            "el blur confirma y limpia la composición"
        );
        assert_eq!(handle.value(&tree), "Anak", "blur confirma el preedit");
        assert_eq!(changes.get(), 1, "blur notifica el valor confirmado");
        assert_eq!(
            solid_color(&tree, handle.id()),
            field_background(&test_theme()),
            "el tinte de estado sin foco se reafirma"
        );
    }

    /// U7 (1D): placeholder inicial y dinámico desde el wrapper ui.
    #[test]
    fn ui_1d_text_field_placeholder_initial_and_dynamic() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Pista", "", false),
        );
        assert!(
            child_text_equals(&tree, handle.id(), "Pista"),
            "placeholder inicial visible con valor vacío"
        );

        handle.set_placeholder(&mut tree, "Otra pista");

        assert_eq!(handle.placeholder(), "Otra pista");
        assert!(
            !child_text_equals(&tree, handle.id(), "Pista"),
            "el placeholder anterior desaparece"
        );
        assert!(child_text_equals(&tree, handle.id(), "Otra pista"));
    }

    /// U7 (1D): ReadOnly/Disabled desde ui y compatibilidad de `set_disabled`.
    #[test]
    fn ui_1d_text_field_readonly_disabled_and_set_disabled_compat() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let id = handle.id();

        type_text(&mut tree, &handle, "a");
        assert_eq!(handle.value(&tree), "a");

        handle.set_editable(&mut tree, false);
        assert!(!handle.is_editable());
        assert!(!tree.invoke_on_key(id, &key_char('b')), "ReadOnly no edita");
        assert_eq!(handle.value(&tree), "a");

        handle.set_enabled(&mut tree, false);
        assert!(!handle.is_enabled());
        assert_eq!(tree.focus_policy(id), FocusPolicy::NONE);
        assert!(!tree.invoke_on_key(id, &key_char('c')), "Disabled no edita");

        handle.set_disabled(&mut tree, false);
        assert!(handle.is_enabled());
        assert!(
            !handle.is_editable(),
            "set_disabled ya no toca editable (diferencia documentada)"
        );
        assert!(!tree.invoke_on_key(id, &key_char('d')));

        handle.set_editable(&mut tree, true);
        assert!(tree.invoke_on_key(id, &key_char('d')));
        assert_eq!(handle.value(&tree), "ad");
    }

    /// U7 (1D): la política de foco se guarda al deshabilitar y se restaura.
    #[test]
    fn ui_1d_text_field_focus_policy_restored() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let id = handle.id();

        handle.set_focus_policy(&mut tree, FocusPolicy::ALL);
        handle.set_enabled(&mut tree, false);
        assert_eq!(tree.focus_policy(id), FocusPolicy::NONE);

        handle.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(id),
            FocusPolicy::ALL,
            "se restaura la política guardada"
        );
    }

    /// U7 (1D): selección, caret e inserción programática delegados.
    #[test]
    fn ui_1d_text_field_selection_caret_and_insert_text() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("", "abcdef", false),
        );

        handle.set_selection(&mut tree, 1, 4);
        assert_eq!(handle.selection(), Some((1, 4)));
        assert_eq!(handle.caret(), 4);

        handle.insert_text(&mut tree, "X");
        assert_eq!(handle.value(&tree), "aXef");
        assert_eq!(handle.caret(), 2);

        handle.clear_selection(&mut tree);
        assert_eq!(handle.selection(), None);
        handle.set_caret(&mut tree, 0);
        handle.insert_text(&mut tree, "Z");
        assert_eq!(handle.value(&tree), "ZaXef");
        assert_eq!(handle.caret(), 1);

        handle.select_all(&mut tree);
        assert_eq!(handle.selection(), Some((0, 5)));
    }

    /// U7 (1D): el observador agregado por el handle se libera al desmontar.
    #[test]
    fn ui_1d_text_field_handle_change_observer_released_on_dismount() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let runs = Rc::new(Cell::new(0u32));
        let sink = Rc::clone(&runs);
        let listener = handle
            .add_change_listener(
                &mut tree,
                &scope,
                Box::new(move |_tree, _id, _text| sink.set(sink.get() + 1)),
            )
            .expect("handle vivo registra el observador");
        assert!(tree.has_listener(listener));

        type_text(&mut tree, &handle, "a");
        assert_eq!(runs.get(), 1);

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(
            !tree.has_listener(listener),
            "el scope desmontado libera el observador"
        );
    }

    /// 1D ownership: un scope ajeno ya desmontado no registra el observador.
    #[test]
    fn ownership_1d_text_field_dead_scope_listener_not_registered() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));

        let valid = Rc::new(Cell::new(0u32));
        let valid_sink = Rc::clone(&valid);
        let listener = handle
            .add_change_listener(
                &mut tree,
                &scope,
                Box::new(move |_tree, _id, _text| valid_sink.set(valid_sink.get() + 1)),
            )
            .expect("scope vivo registra");
        assert!(tree.has_listener(listener));

        let mut dead = Scope::new();
        dead.bind(&tree).expect("bind de test");
        dead.dismount(&mut tree);
        let orphan = Rc::new(Cell::new(0u32));
        let orphan_sink = Rc::clone(&orphan);
        let rejected = handle.add_change_listener(
            &mut tree,
            &dead,
            Box::new(move |_tree, _id, _text| orphan_sink.set(orphan_sink.get() + 1)),
        );
        assert!(rejected.is_none(), "un scope desmontado no registra");

        type_text(&mut tree, &handle, "a");
        assert_eq!(valid.get(), 1, "el observador válido sigue vivo");
        assert_eq!(orphan.get(), 0, "el handler del scope muerto no corre");
    }

    /// 1D ownership: desmontar el scope del observador durante la notificación
    /// no paniquea y el observer removido no corre en eventos posteriores.
    #[test]
    fn ownership_1d_text_field_dismount_observer_scope_during_notify() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));

        let foreign = Scope::new();
        foreign.bind(&tree).expect("bind de test");
        let mut owned_foreign = foreign.clone();
        let trigger_runs = Rc::new(Cell::new(0u32));
        let trigger_sink = Rc::clone(&trigger_runs);
        handle
            .add_change_listener(
                &mut tree,
                &scope,
                Box::new(move |tree, _id, _text| {
                    trigger_sink.set(trigger_sink.get() + 1);
                    owned_foreign.dismount(tree);
                }),
            )
            .expect("observer que desmonta al otro");

        let foreign_runs = Rc::new(Cell::new(0u32));
        let removed_sink = Rc::clone(&foreign_runs);
        let removed = handle
            .add_change_listener(
                &mut tree,
                &foreign,
                Box::new(move |_tree, _id, _text| {
                    removed_sink.set(removed_sink.get() + 1);
                }),
            )
            .expect("scope ajeno vivo registra");
        assert!(tree.has_listener(removed));

        type_text(&mut tree, &handle, "a");
        assert_eq!(trigger_runs.get(), 1);
        assert_eq!(foreign_runs.get(), 0, "el observer removido no corre");
        assert!(!tree.has_listener(removed));
        assert!(tree.contains(handle.id()), "el nodo del editor sigue vivo");

        type_text(&mut tree, &handle, "b");
        assert_eq!(trigger_runs.get(), 2);
        assert_eq!(foreign_runs.get(), 0, "no revive en eventos posteriores");
    }

    /// 1D ownership: destruir el editor con cambios encolados desde un callback
    /// descarta los eventos pendientes sin pánico.
    #[test]
    fn ownership_1d_text_field_pending_changes_discarded_on_destroy() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let id = handle.id();
        let Some(field) = handle.field_rc() else {
            panic!("el campo montado debe existir");
        };
        let field = Rc::clone(field);
        let mut owned_scope = scope.clone();
        let runs = Rc::new(Cell::new(0u32));
        let pending_seen = Rc::new(Cell::new(0usize));
        let sink = Rc::clone(&runs);
        let pending_sink = Rc::clone(&pending_seen);
        handle
            .add_change_listener(
                &mut tree,
                &scope,
                Box::new(move |tree, _id, _text| {
                    sink.set(sink.get() + 1);
                    field.set_value(tree, "pendiente-1");
                    field.set_value(tree, "pendiente-2");
                    pending_sink.set(tree.change_dispatch_diagnostics().pending);
                    owned_scope.dismount(tree);
                }),
            )
            .expect("observer vivo");

        let _ = tree.invoke_on_key(handle.id(), &key_char('a'));

        assert_eq!(runs.get(), 1, "la notificación inicial corre una vez");
        assert!(
            pending_seen.get() >= 1,
            "el callback dejó eventos encolados"
        );
        assert_eq!(
            tree.change_dispatch_diagnostics().pending,
            0,
            "la cola queda vacía"
        );
        assert!(!tree.contains(id), "el editor fue destruido");
    }

    /// 1D ownership: remover un observador individual no afecta a los demás.
    #[test]
    fn ownership_1d_text_field_remove_one_observer_keeps_others() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));

        let first = Rc::new(Cell::new(0u32));
        let second = Rc::new(Cell::new(0u32));
        let first_sink = Rc::clone(&first);
        let second_sink = Rc::clone(&second);
        let first_id = handle
            .add_change_listener(
                &mut tree,
                &scope,
                Box::new(move |_tree, _id, _text| {
                    first_sink.set(first_sink.get() + 1);
                }),
            )
            .expect("primer observador");
        handle
            .add_change_listener(
                &mut tree,
                &scope,
                Box::new(move |_tree, _id, _text| {
                    second_sink.set(second_sink.get() + 1);
                }),
            )
            .expect("segundo observador");

        type_text(&mut tree, &handle, "a");
        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 1);

        assert!(tree.remove_listener(first_id));
        type_text(&mut tree, &handle, "b");
        assert_eq!(first.get(), 1, "el removido no vuelve a correr");
        assert_eq!(second.get(), 2, "el otro observador sigue");
    }

    /// 1D ownership: un evento pendiente de un editor destruido no llega al
    /// editor nuevo que reutiliza el slot (guard generacional de `contains`).
    #[test]
    fn ownership_1d_text_field_stale_event_not_delivered_to_reused_slot() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let old = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let old_id = old.id();
        let Some(old_field) = old.field_rc() else {
            panic!("el campo montado debe existir");
        };
        let old_field = Rc::clone(old_field);
        let new_id = Rc::new(Cell::new(None));
        let new_runs = Rc::new(Cell::new(0u32));
        let new_id_sink = Rc::clone(&new_id);
        let new_runs_sink = Rc::clone(&new_runs);
        let new_ctx = ContextStore::new();
        old.add_change_listener(
            &mut tree,
            &scope,
            Box::new(move |tree, _id, _text| {
                old_field.set_value(tree, "viejo");
                tree.remove(old_id);
                let new_scope = Scope::new();
                let new_handle =
                    mount_text_field(tree, &new_scope, &new_ctx, Some(root), props("", "", false));
                let runs = Rc::clone(&new_runs_sink);
                new_handle
                    .add_change_listener(
                        tree,
                        &new_scope,
                        Box::new(move |_tree, _id, _text| {
                            runs.set(runs.get() + 1);
                        }),
                    )
                    .expect("scope nuevo vivo");
                new_id_sink.set(Some(new_handle.id()));
            }),
        )
        .expect("observer del editor viejo");

        let _ = tree.invoke_on_key(old.id(), &key_char('a'));

        let new_id = new_id.get().expect("se montó el editor nuevo");
        assert_ne!(new_id, old_id, "la generación del slot es distinta");
        assert!(!tree.contains(old_id), "el id viejo quedó obsoleto");
        assert!(tree.contains(new_id), "el editor nuevo vive");
        assert_eq!(new_runs.get(), 0, "el evento viejo no llega al nuevo");
        assert_eq!(
            tree.change_dispatch_diagnostics().pending,
            0,
            "la cola quedó drenada"
        );
    }

    /// U7 (1D): el slot `set_on_change` del engine queda libre para la app y
    /// el `on_change` del wrapper sigue emitiendo una vez.
    #[test]
    fn ui_1d_text_field_engine_on_change_and_wrapper_emit_once() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let wrapped = Rc::new(Cell::new(0u32));
        let app = Rc::new(Cell::new(0u32));

        let sink = Rc::clone(&wrapped);
        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new(move |_text: &str| {
                sink.set(sink.get() + 1);
            })),
            on_submit: None,
        });
        let sink = Rc::clone(&app);
        let Some(field) = handle.field() else {
            panic!("el campo montado debe existir");
        };
        field.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        handle.set_value(&mut tree, "hola");

        assert_eq!(wrapped.get(), 1, "on_change del wrapper una vez");
        assert_eq!(app.get(), 1, "slot del engine una vez");
    }

    /// U7 (1D): un handle obsoleto no panica ni escribe.
    #[test]
    fn ui_1d_text_field_stale_handle_is_inert() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Pista", "base", false),
        );
        let id = handle.id();
        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        let mut store = SemanticStore::default();

        handle.set_value(&mut tree, "x");
        handle.set_placeholder(&mut tree, "Otra");
        handle.set_placeholder_color(&mut tree, [1.0; 4]);
        handle.set_editable(&mut tree, true);
        handle.set_enabled(&mut tree, true);
        handle.set_focus_policy(&mut tree, FocusPolicy::ALL);
        handle.set_selection(&mut tree, 0, 1);
        handle.set_caret(&mut tree, 1);
        handle.select_all(&mut tree);
        handle.clear_selection(&mut tree);
        handle.insert_text(&mut tree, "X");
        assert!(!handle.copy(&mut tree));
        assert!(!handle.cut(&mut tree));
        assert!(!handle.paste(&mut tree));
        handle.focus(&mut tree);
        handle.set_border(&mut tree, None);
        handle.set_corner_radius(&mut tree, 3.0);
        assert!(
            handle
                .add_change_listener(&mut tree, &scope, Box::new(|_, _, _| {}))
                .is_none()
        );
        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new(|_text: &str| {})),
            on_submit: None,
        });
        assert!(
            handle.shared.events.borrow().on_change.is_none(),
            "set_events no escribe en un handle obsoleto"
        );
        handle.set_enter_action(EnterAction::Next);
        handle.describe_semantics(&mut store);

        assert!(store.semantic(id).is_none(), "no escribe semántica");
        assert_eq!(handle.value(&tree), "base", "no muta el texto huérfano");
        assert!(!tree.contains(id));
    }

    /// Getter reads tras el dismount: último estado conocido, sin pánico ni
    /// mutaciones.
    #[test]
    fn ui_1d_text_field_getters_read_after_dismount_without_panic() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Pista", "base", false),
        );
        let id = handle.id();
        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert_eq!(handle.value(&tree), "base");
        assert!(handle.is_valid());
        assert!(handle.is_enabled());
        assert!(handle.is_editable());
        assert_eq!(handle.placeholder(), "Pista");
        assert_eq!(handle.selection(), None);
        assert_eq!(handle.caret(), 4);
        assert!(!tree.contains(id));
    }

    /// 1E E4: paridad de scroll con el área de texto y guard de handle
    /// obsoleto.
    #[test]
    fn ui_scroll_1e_text_field_scroll_parity_and_stale_guard() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let id = handle.id();
        assert!(tree.compute_layout(root, viewport()), "layout del campo");

        let metrics = handle
            .scroll_metrics(&tree)
            .expect("métricas del contenedor vivo");
        assert!(metrics.viewport[0] > 0.0, "viewport del campo");

        handle.scroll_to_start(&mut tree, Axis::X);
        handle.scroll_to_end(&mut tree, Axis::X);
        assert_eq!(
            tree.scroll_offset(id)[0],
            0.0,
            "single-line vacío no tiene overflow X"
        );

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(!tree.contains(id));
        assert!(
            handle.scroll_metrics(&tree).is_none(),
            "handle obsoleto no lee métricas"
        );
        handle.scroll_to_start(&mut tree, Axis::X);
        handle.scroll_to_end(&mut tree, Axis::X);
    }

    fn subtree_snapshot_2b(tree: &WidgetTree, root: WidgetId) -> Vec<(String, Paint)> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            out.push((format!("{:?}", tree.style(id)), tree.paint(id).clone()));
            stack.extend(tree.children(id).iter().rev().copied());
        }
        out
    }

    fn text_paint_2b(tree: &WidgetTree, root: WidgetId, needle: &str) -> Option<(f32, [f32; 4])> {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if let Paint::Text {
                content,
                font_size,
                color,
                ..
            } = tree.paint(id)
                && content.as_str() == needle
            {
                return Some((*font_size, *color));
            }
            stack.extend(tree.children(id).iter().copied());
        }
        None
    }

    fn has_solid_2b(tree: &WidgetTree, root: WidgetId, color: [f32; 4]) -> bool {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if matches!(tree.paint(id), Paint::Solid { color: painted, .. } if *painted == color) {
                return true;
            }
            stack.extend(tree.children(id).iter().copied());
        }
        false
    }

    #[test]
    fn controls_2b_style_text_field_default_matches_classic() {
        let (mut classic_tree, classic_root) = tree_with_root();
        let classic_scope = Scope::new();
        let ctx = ContextStore::new();
        let classic = mount_text_field(
            &mut classic_tree,
            &classic_scope,
            &ctx,
            Some(classic_root),
            props("Pista", "hola", false),
        );

        let (mut styled_tree, styled_root) = tree_with_root();
        let styled_scope = Scope::new();
        let styled = mount_text_field_styled(
            &mut styled_tree,
            &styled_scope,
            &ctx,
            Some(styled_root),
            props("Pista", "hola", false),
            &EditorTextStyle::default(),
        );

        assert_eq!(
            subtree_snapshot_2b(&classic_tree, classic.id()),
            subtree_snapshot_2b(&styled_tree, styled.id()),
            "el estilo por defecto no cambia Paint/Style del subárbol"
        );
    }

    #[test]
    fn controls_2b_style_text_field_applies_font_and_colors() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let text = [0.1, 0.2, 0.3, 1.0];
        let placeholder = [0.4, 0.5, 0.6, 1.0];
        let caret = [0.7, 0.8, 0.9, 1.0];
        let selection = [0.2, 0.3, 0.4, 0.5];
        let mut handle = mount_text_field_styled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("Pista", "", false),
            &EditorTextStyle {
                font_size: Some(23.0),
                text_color: Some(text),
                placeholder_color: Some(placeholder),
                caret_color: Some(caret),
                caret_width: Some(5.0),
                selection_color: Some(selection),
            },
        );
        let id = handle.id();

        let (label_size, label_color) = text_paint_2b(&tree, id, "").expect("label");
        assert_eq!(label_size, 23.0, "font_size en el label");
        assert_eq!(label_color, text, "text_color en el label");
        let (placeholder_size, placeholder_color) =
            text_paint_2b(&tree, id, "Pista").expect("placeholder");
        assert_eq!(placeholder_size, 23.0, "font_size en el placeholder");
        assert_eq!(placeholder_color, placeholder, "placeholder_color");

        handle.set_value(&mut tree, "hola");
        handle.focus(&mut tree);
        assert!(has_solid_2b(&tree, id, caret), "caret_color aplicado");
        handle.set_selection(&mut tree, 0, 2);
        assert!(
            has_solid_2b(&tree, id, selection),
            "selection_color aplicado"
        );
    }

    #[test]
    fn controls_2b_style_text_field_overrides_survive_refocus() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let text = [0.11, 0.22, 0.33, 1.0];
        let caret = [0.44, 0.55, 0.66, 1.0];
        let mut handle = mount_text_field_styled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("", "hola", false),
            &EditorTextStyle {
                text_color: Some(text),
                caret_color: Some(caret),
                ..EditorTextStyle::default()
            },
        );
        let id = handle.id();

        handle.focus(&mut tree);
        assert!(has_solid_2b(&tree, id, caret));
        tree.set_focus(None);
        handle.focus(&mut tree);
        assert_eq!(
            text_paint_2b(&tree, id, "hola").map(|(_, color)| color),
            Some(text),
            "text_color persiste tras foco/blur"
        );
        assert!(
            has_solid_2b(&tree, id, caret),
            "caret_color persiste tras foco/blur"
        );
    }

    /// Orden completo de capas del editor: clásico → con árbol → slot
    /// `SLOT_CHANGE` del engine → Observer. El slot no es accesible desde la
    /// API pública del handle, así que se cubre aquí dentro del módulo.
    #[test]
    fn event_context_2c_slot_runs_between_tree_callback_and_observers() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let log = Rc::new(RefCell::new(Vec::<String>::new()));

        let Some(field) = handle.field() else {
            panic!("el campo montado debe existir");
        };
        field.set_on_change(Some(Box::new({
            let log = Rc::clone(&log);
            move |text: &str| log.borrow_mut().push(format!("slot:{text}"))
        })));
        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new({
                let log = Rc::clone(&log);
                move |text: &str| log.borrow_mut().push(format!("classic:{text}"))
            })),
            on_submit: None,
        });
        handle.set_on_change_with_tree(Some(Box::new({
            let log = Rc::clone(&log);
            move |_tree, text: &str| log.borrow_mut().push(format!("tree:{text}"))
        })));
        handle
            .add_change_listener(
                &mut tree,
                &scope,
                Box::new({
                    let log = Rc::clone(&log);
                    move |_tree, _id, text| log.borrow_mut().push(format!("observer:{text}"))
                }),
            )
            .expect("observer registrado");

        type_text(&mut tree, &handle, "a");
        assert_eq!(
            *log.borrow(),
            vec!["classic:a", "tree:a", "slot:a", "observer:a"],
            "el slot corre después del callback con árbol y antes del Observer"
        );
    }

    /// El `on_change` clásico no recibe árbol, así que no puede destruir el
    /// nodo directamente. Este test cubre la frontera real entre fases: si el
    /// emisor muere después de la fase clásica y antes de la fase con árbol,
    /// el callback con árbol se salta sin panic.
    #[test]
    fn event_context_2c_tree_callback_skipped_if_node_dies_after_classic() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let mut handle =
            mount_text_field(&mut tree, &scope, &ctx, Some(root), props("", "", false));
        let id = handle.id();
        let log = Rc::new(RefCell::new(Vec::<String>::new()));

        handle.set_events(TextFieldEvents {
            on_change: Some(Box::new({
                let log = Rc::clone(&log);
                move |text: &str| log.borrow_mut().push(format!("classic:{text}"))
            })),
            on_submit: None,
        });
        handle.set_on_change_with_tree(Some(Box::new({
            let log = Rc::clone(&log);
            move |_tree, text: &str| log.borrow_mut().push(format!("tree:{text}"))
        })));

        emit_change(&handle.shared, "a");
        tree.remove(id);
        emit_change_with_tree_if_live(&handle.shared, &mut tree, id, "a");

        assert_eq!(
            *log.borrow(),
            vec!["classic:a"],
            "el callback con árbol no corre si el nodo murió tras la fase clásica"
        );
    }
}
