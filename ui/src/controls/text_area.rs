//! `TextArea`: envoltura delgada y honesta sobre el área multilínea v1 del
//! engine ([`engine::text_area::TextArea`]).
//!
//! El control NO reimplementa el editor: el subárbol (viewport scrolleable,
//! content, texto con wrap, caret y pool de selección), la edición
//! (`TextEditState` multilínea), la geometría por línea visual de parley y el
//! scroll viven en [`engine::text_area::TextArea`]. Esta capa añade:
//!
//! * **Props mínimas**: valor inicial, variante y tamaño del viewport.
//! * **Tema**: colores base desde el [`Theme`] resuelto por
//!   [`mount_text_area`] (fallback `Theme::light`).
//! * **Eventos**: [`TextAreaEvents::on_change`], conectado con
//!   [`TextAreaHandle::set_events`] a UN callback del engine. El callback lee
//!   el struct compartido y NO reemplaza los handlers de foco/tecla/click del
//!   engine: esa fue justamente la fuente de bugs del primer wrapper de
//!   `TextField` y aquí se evita. `set_events` desde el propio callback es
//!   explícito y se respeta (epoch); una edición anidada no re-emite
//!   `on_change` de forma inmediata (política acotada, sin recursión).
//!
//! # API
//!
//! ```text
//! mount_text_area(tree, scope, ctx, parent, props) -> TextAreaHandle
//!     .id()                 WidgetId del contenedor (foco/IME)
//!     .value(tree)          texto actual
//!     .set_value(tree, s)   escritura programática + on_change
//!     .focus(tree)          foco (IME automático del árbol)
//!     .handle_ime_event(t,e) commit multilínea + on_change
//!     .set_events(events)   conecta on_change (no hay on_submit)
//!     .sync(tree)           visuales + publica/arma reveal post-layout
//!     .set_height_mode(t,m) Fixed (default), Content (auto) o Auto {..}
//!     .height_mode()        modo vigente
//!     .scroll_metrics(t)    Option<ScrollMetrics> del contenedor
//!     .scroll_to(t,x,y)     ScrollResult (delegado al árbol)
//!     .scroll_by(t,dx,dy)   ScrollResult
//!     .scroll_to_start/end(t, Axis)
//! ```
//!
//! Todos los métodos toman `&self` salvo que necesiten mutar el handle (no es
//! el caso): el `Rc<TextArea>` interno comparte estado de forma segura y el
//! handle puede compartirse por `Rc` sin `RefCell<TextAreaHandle>`.
//!
//! # Enter y límites v1
//!
//! `Enter` inserta un `\n` y emite `on_change`; **no existe `on_submit`**.
//! El wrap está siempre activo y el control no ofrece placeholder, validator,
//! `disabled`, selección por arrastre de ratón, blink, caret bidi/RTL perfecto
//! ni emoji a color. El preedit IME se pinta (texto de presentación +
//! subrayado por línea visual) y el hit-test mapea durante la composición al
//! índice confirmado. El click degrada a "caret al final" si aún no hay layout.
//!
//! # IME
//!
//! El engine instala un receptor IME en el contenedor y el árbol activa
//! `ime_active` automáticamente al enfocar. `App` entrega los `ImeEvent` con
//! `tree.dispatch_ime` (sin handler manual); la ruta manual con
//! `EngineConfig::with_ime_handler` sigue disponible y delega en
//! [`TextAreaHandle::handle_ime_event`].
//!
//! Un commit IME cuyo payload termina en LF, CRLF o CR confirma primero el
//! prefijo y después pasa el salto por `Enter`: `on_enter` puede consumirlo;
//! si devuelve `false` o no está configurado, se inserta el salto normal. Los
//! eventos `Preedit`, incluso el vacío que cancela composición, nunca disparan
//! el interceptor.
//!
//! # Selección táctil
//!
//! El motor instala el gesto completo en [`engine::text_area::TextArea`]: long
//! press de 500 ms sobre una palabra, menú contextual one-shot
//! (`Copiar/Cortar/Pegar/Seleccionar todo`) y tiradores 18×18. Esta capa NO
//! reemplaza esos handlers ni añade `on_touch_drag` al contenedor/texto: el pan
//! normal sigue igual y solo los tiradores capturan arrastre. Un pan > 8 px
//! antes del deadline conserva scroll/foco/IME. El menú despacha el atajo
//! exacto por `TextArea::handle_key` y deja `ime_active = false`; la selección
//! no emite `on_change` y el portapapeles solo se lee en un click explícito de
//! Pegar. En blur, el engine conserva la selección si el foco se movió al menú
//! y la limpia si el foco se fue de verdad (ruta pública
//! [`engine::text_area::TextArea::handle_blur`]).
//!
//! # Scroll vertical y modos de altura
//!
//! El viewport es un scroll container **solo vertical**: el engine enmascara
//! internamente el eje X y activa `overflow-wrap: anywhere` en el nodo de
//! texto del área. Las palabras largas/URLs sin espacios envuelven por
//! grafema, por lo que no existe pan/rueda horizontal (ni transitorio) y el
//! clipping del content box queda solo para el límite de un grafema más ancho
//! que la línea.
//!
//! [`TextAreaProps::height_mode`] fija el modo inicial y
//! [`TextAreaHandle::set_height_mode`] lo cambia en runtime. El engine es la
//! única autoridad de la geometría:
//! * [`TextAreaHeightMode::Fixed`] (default): alto de `props.height` y
//!   autoscroll Y.
//! * [`TextAreaHeightMode::Content`]: alto automático medido por taffy desde
//!   el texto envuelto, con un mínimo de una línea y offset `[0, 0]`. El hook
//!   post-layout no escribe alturas numéricas. Si el control fuera la raíz,
//!   el motor normaliza la raíz a `100%`: montarlo bajo un padre normal.
//! * `TextAreaHeightMode::Auto { min_height, max_height }`: alto automático
//!   acotado (medidas exteriores `BorderBox`) con scroll vertical interno
//!   cuando el contenido excede el alto efectivo. El engine eleva el mínimo a
//!   una línea real y normaliza `NaN`, negativos y `min > max`.
//!
//! **Scroll delegado:** el handle no mide texto ni copia offsets o límites.
//! [`TextAreaHandle::scroll_metrics`], `scroll_to`, `scroll_by`,
//! `scroll_to_start` y `scroll_to_end` delegan en el árbol sobre el `WidgetId`
//! del contenedor. El engine NO expone una API pública `ensure_caret_visible`,
//! así que el wrapper no la ofrece: el reveal del caret se arma con
//! [`TextAreaHandle::sync`] y lo consume el hook post-layout del engine. Todos
//! los métodos comprueban `contains` + `alive` y son inertes tras el dismount.
//!
//! **Autoscroll post-layout (cerrado vía hook del engine):** los handlers del
//! engine sincronizan antes de que el árbol re-calcule layout, pero el
//! componente registra un hook post-layout que `App` despacha tras
//! `compute_layout` y antes de `build_scene`. El hook mueve el scroll solo si
//! hay un reveal de caret pendiente (armado por una edición/IME/click/foco),
//! no en cada layout: un pan o resize sin cambio de caret conserva el offset.
//! El foco puede consumir su reveal en el acto SOLO si el árbol reporta layout
//! fresco (`layout_is_dirty() == false`, incluido viewport fraccionario); sin
//! compute o con invalidación interna queda para el hook. No se promete
//! detectar un resize externo que aún no haya invalidado el árbol. Un
//! consumidor CPU directo del árbol debe llamar a
//! `WidgetTree::run_post_layout_hooks` tras `compute_layout`; el runtime `App`
//! lo hace automáticamente. [`TextAreaHandle::sync`] publica/arma el estado
//! pero el reveal se completa en el hook post-layout (o en el foco si el
//! layout ya está fresco).
//!
//! El portapapeles se hereda del engine (`TextAreaOpts::default`): en Android
//! aporta el handle perezoso del puente y en desktop de producción un handle
//! perezoso del sistema que abre `arboard` en el primer copy/cut/paste (bajo
//! `cfg(test)` el default desktop sigue siendo `None`). Montar no lee ni abre
//! el clipboard. Si el backend falla al abrirse, la operación falla cerrada; en
//! Android además falla cerrado si el puente no está instalado o no hay primer
//! plano. No se promete funcionamiento de runtime.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use engine::config::ImeEvent;
use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore, SemanticsHandle};
use engine::taffy::Style;
use engine::text::TextLayoutOptions;
use engine::text_area::{TextArea, TextAreaOpts};
use engine::text_field::{BackspaceAtStartHandler, EnterInterceptor};
use engine::{ChangeListener, ListenerId, ListenerPhase};

use crate::controls::editor_style::EditorTextStyle;
use crate::controls::text_field::TreeChangeCallback;
use engine::tree::{
    Axis, Border, FocusPolicy, Paint, ScrollMetrics, ScrollResult, TreeId, WidgetId, WidgetTree,
};

pub use engine::text_area::TextAreaHeightMode;

use crate::compose::TreeHandle;
use crate::context::ContextStore;
use crate::scope::Scope;
use crate::theme::{Theme, Variant, focus_background};
use crate::tree_identity::same_tree;

/// Alto por defecto del viewport en px lógicos.
const DEFAULT_HEIGHT: f32 = 160.0;
/// Ancho por defecto del viewport en px lógicos.
const DEFAULT_WIDTH: f32 = 320.0;
/// Radio de esquina del viewport en px lógicos.
const CORNER_RADIUS: f32 = 10.0;
/// Padding interior en px lógicos (horizontal y vertical).
const PADDING: f32 = 10.0;

/// Callback invocado con el texto vigente tras un cambio real de texto.
pub type TextAreaChangeCallback = Box<dyn FnMut(&str)>;

/// Props de montaje de un [`TextAreaHandle`].
///
/// `variant` viaja con el control por paridad con los demás controles de
/// `controls`; los colores salen del [`Theme`] resuelto por contexto.
pub struct TextAreaProps {
    /// Valor inicial (se normaliza CRLF/CR a LF, como cualquier edición).
    pub initial_value: String,
    /// Placeholder mostrado cuando el valor está vacío (vacío = sin
    /// placeholder).
    pub placeholder: String,
    /// Color del placeholder. `None` conserva el default del engine.
    pub placeholder_color: Option<[f32; 4]>,
    /// Variante semántica del control (paridad con `TextFieldProps`).
    pub variant: Variant,
    /// Ancho del viewport en px lógicos.
    pub width: f32,
    /// Alto del viewport en px lógicos.
    pub height: f32,
    /// Modo de altura inicial del viewport (default
    /// [`TextAreaHeightMode::Fixed`], sin cambio de apariencia).
    ///
    /// [`TextAreaHeightMode::Auto`] permite un alto automático acotado entre
    /// `min_height` y `max_height` con scroll vertical interno. El modo se
    /// aplica al engine al montar (el engine deriva overflow, mínimos reales y
    /// scroll) y puede cambiarse después con
    /// [`TextAreaHandle::set_height_mode`].
    pub height_mode: TextAreaHeightMode,
    /// Si `false`, permite seleccionar/copiar pero no editar (ReadOnly).
    pub editable: bool,
    /// Si `false`, el área queda Disabled (sin foco, IME ni interacción).
    pub enabled: bool,
    /// Borde del viewport. `None` = sin borde (default actual).
    pub border: Option<Border>,
    /// Radio de las esquinas en px lógicos (default 10.0).
    pub corner_radius: f32,
    /// Padding horizontal interior en px lógicos (default 10.0).
    pub horizontal_padding: f32,
    /// Padding vertical interior en px lógicos (default 10.0).
    pub vertical_padding: f32,
}

impl TextAreaProps {
    /// Props con `initial_value` y el tamaño por defecto.
    #[must_use]
    pub fn new(initial_value: impl Into<String>) -> Self {
        Self {
            initial_value: initial_value.into(),
            placeholder: String::new(),
            placeholder_color: None,
            variant: Variant::Neutral,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            height_mode: TextAreaHeightMode::Fixed,
            editable: true,
            enabled: true,
            border: None,
            corner_radius: CORNER_RADIUS,
            horizontal_padding: PADDING,
            vertical_padding: PADDING,
        }
    }
}

/// Eventos del área de texto.
///
/// Solo `on_change`: no hay submit, porque `Enter` pertenece al contenido
/// (`\n`) y no a una confirmación.
pub struct TextAreaEvents {
    /// Se invoca por cada cambio **de texto** (tecleo, borrado, pegar con
    /// portapapeles configurado, commit IME o [`TextAreaHandle::set_value`]).
    /// No se invoca al mover el cursor ni al cambiar la selección.
    pub on_change: Option<TextAreaChangeCallback>,
}

/// Estado compartido entre el handle y el callback del engine.
struct Shared {
    /// Liveness del handle: el cleanup del scope la apaga al desmontar. Es el
    /// equivalente a `tree.contains` para los métodos que no reciben árbol.
    alive: Cell<bool>,
    events: RefCell<TextAreaEvents>,
    /// Epoch de `set_events`: detecta reemplazos/limpiezas explícitos hechos
    /// desde el propio callback y evita restaurar el callback viejo.
    events_epoch: Cell<u64>,
    /// Callback con árbol, separado de [`TextAreaEvents`] para conservar la
    /// API pública existente.
    tree_events: RefCell<TreeEvents>,
    /// Generación del único slot con árbol (`on_change`).
    tree_change_epoch: Cell<u64>,
    /// Protección de datos sensibles (ver `crate::sensitivity`).
    protection: crate::sensitivity::Protection,
    /// Base del borrador para la restauración; inactiva si no participa.
    restore: Rc<crate::restore::Track>,
    /// La restauración de estado puede devolverle el foco
    /// ([`crate::restore::FocusRestore`]).
    restore_focus: Cell<bool>,
    /// El editor mientras participa en la restauración, aunque la app suelte
    /// su handle. Se suelta al desmontar el scope.
    restored: RefCell<Option<Rc<TextArea>>>,
}

/// Callback con acceso al árbol; privado para no ampliar [`TextAreaEvents`].
///
/// El slot guarda una LISTA en orden de registro: el builder acumula varios
/// handlers y el emisor los recorre con comprobaciones de liveness/generación.
struct TreeEvents {
    on_change: Vec<TreeChangeCallback>,
}

/// Handle de un área de texto montada.
///
/// ⚠️ No es RAII del nodo: el dueño es el [`Scope`]. Tras
/// `scope.dismount(&mut tree)` los mutadores son no-op silenciosos (guard
/// `contains`); [`Self::value`] sigue leyendo el estado huérfano pero ya no se
/// pinta.
pub struct TextAreaHandle {
    id: WidgetId,
    tree: TreeId,
    variant: Variant,
    /// `None` en un handle muerto: un montaje rechazado por `TreeMismatch` no
    /// crea árbol, nodos, listeners ni área del engine.
    field: Option<Rc<TextArea>>,
    shared: Rc<Shared>,
}

impl TreeHandle for TextAreaHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl TextAreaHandle {
    /// Handle muerto para un montaje rechazado por `TreeMismatch` o por un
    /// scope ya desmontado (2D.0 §5.4/§5.7).
    ///
    /// No crea `WidgetTree`, nodos, listeners ni área del engine: el id es
    /// [`WidgetId::dangling`] y el estado compartido nace con `alive = false`,
    /// así que todos los métodos son no-op sin paniqueo. Conserva el `TreeId`
    /// recibido para que la liveness contra ese árbol sea siempre `false`.
    fn dead(tree: TreeId) -> Self {
        Self {
            id: WidgetId::dangling(),
            tree,
            variant: Variant::Neutral,
            field: None,
            shared: Rc::new(Shared {
                protection: Default::default(),
                restore: Rc::default(),
                restore_focus: Cell::new(true),
                restored: RefCell::new(None),
                alive: Cell::new(false),
                events: RefCell::new(TextAreaEvents { on_change: None }),
                events_epoch: Cell::new(0),
                tree_events: RefCell::new(TreeEvents {
                    on_change: Vec::new(),
                }),
                tree_change_epoch: Cell::new(0),
            }),
        }
    }

    /// Área del engine, si este handle nació de un montaje real.
    fn field(&self) -> Option<&TextArea> {
        self.field.as_deref()
    }

    /// `Rc` del área para registrar listeners, si existe.
    fn field_rc(&self) -> Option<&Rc<TextArea>> {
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

    /// Id del contenedor (el widget que recibe foco y teclas).
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// Variante semántica con la que se montó (paridad con `TextField`).
    #[must_use]
    pub fn variant(&self) -> &Variant {
        &self.variant
    }

    /// Texto actual del editor (ya normalizado a LF). Tras el dismount devuelve
    /// el último estado conocido; no muta nada.
    #[must_use]
    pub fn value(&self, _tree: &WidgetTree) -> String {
        self.field
            .as_deref()
            .map_or_else(String::new, TextArea::text)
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
        Some(Rc::new(AreaAccess {
            field: Rc::downgrade(field),
            shared: Rc::downgrade(&self.shared),
            id: self.id,
            tree: self.tree,
        }))
    }

    /// El modelo enlazado escribió el texto actual: es la nueva base del
    /// borrador. Solo trabaja si el editor participa en la restauración.
    pub(crate) fn model_synced(&self) {
        if let Some(field) = self.field.as_deref() {
            let state = field.state();
            let state = state.borrow();
            self.shared.restore.synced(state.text(), state.revision());
        }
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

    /// Publica rol, nombre, valor y placeholder actuales en el store semántico.
    /// El llamador debe volver a invocarlo tras cambios posteriores.
    pub fn describe_semantics(&self, store: &mut SemanticStore) {
        if !self.shared.alive.get() {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        let placeholder = self.placeholder();
        let secure = self.shared.protection.is_secure()
            || store.semantic(self.id).is_some_and(|info| info.secure);
        if secure {
            self.shared.protection.mark_sensitive();
        }
        store.set_semantic(
            self.id,
            SemanticInfo::new(SemanticRole::TextField, placeholder.as_str())
                .with_secure(secure)
                .with_value(field.text())
                .with_placeholder(placeholder)
                .with_disabled(!field.is_enabled()),
        );
    }

    /// Escritura programática: reemplaza todo el texto, deja el cursor al
    /// final y dispara `on_change` si el valor cambió. No-op tras el
    /// dismount.
    pub fn set_value(&self, tree: &mut WidgetTree, value: &str) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_value(tree, value);
    }

    /// Reemplaza el texto y fija el caret en chars; `on_change` se emite como
    /// máximo una vez por el cambio de texto.
    pub fn set_text_and_caret(&self, tree: &mut WidgetTree, value: &str, caret: usize) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.set_text_and_caret(tree, value, caret);
        }
    }

    /// Reemplaza el texto y fija una selección dirigida `(anchor, cursor)`.
    pub fn set_text_and_selection(
        &self,
        tree: &mut WidgetTree,
        value: &str,
        anchor: usize,
        cursor: usize,
    ) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.set_text_and_selection(tree, value, anchor, cursor);
        }
    }

    /// Habilita o deshabilita el área delegando en el engine. Al deshabilitar
    /// guarda la `FocusPolicy`, la deja en `NONE`, libera el foco y cancela
    /// composición/sesión; al rehabilitar restaura la política sin recuperar
    /// el foco ni tocar `editable`. No-op tras el dismount.
    pub fn set_enabled(&self, tree: &mut WidgetTree, enabled: bool) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_enabled(tree, enabled);
    }

    /// ¿El área está habilitada para interacción? Tras el dismount devuelve el
    /// último estado conocido; no muta nada.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.field
            .as_deref()
            .is_some_and(|field| field.is_enabled())
    }

    /// Conmutador `ReadOnly` del editor. No-op tras el dismount.
    pub fn set_editable(&self, tree: &mut WidgetTree, editable: bool) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_editable(tree, editable);
    }

    /// ¿El área admite edición interactiva? Tras el dismount devuelve el último
    /// estado conocido; no muta nada.
    #[must_use]
    pub fn is_editable(&self) -> bool {
        self.field
            .as_deref()
            .is_some_and(|field| field.is_editable())
    }

    /// Placeholder vigente (vacío = sin placeholder). Tras el dismount devuelve
    /// el último estado conocido; no muta nada.
    #[must_use]
    pub fn placeholder(&self) -> String {
        self.field
            .as_deref()
            .map_or_else(String::new, TextArea::placeholder)
    }

    /// Sustituye el placeholder y refresca visuales. No emite `on_change`.
    /// No-op tras el dismount.
    pub fn set_placeholder(&self, tree: &mut WidgetTree, placeholder: &str) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_placeholder(tree, placeholder);
    }

    /// Sustituye el color del placeholder y refresca visuales. No-op tras el
    /// dismount.
    pub fn set_placeholder_color(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_placeholder_color(tree, color);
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

    /// Cambia el padding interior en ambos ejes sin remontar el editor.
    pub fn set_padding(&self, tree: &mut WidgetTree, horizontal: f32, vertical: f32) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.set_padding(tree, horizontal, vertical);
        }
    }

    /// Restaura los paddings interiores configurados al montar el editor.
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
        if let Some(field) = self.field() {
            field.set_background(tree, color);
        }
    }

    /// Restaura los fondos definidos por el tema de montaje.
    pub fn reset_background(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        if let Some(field) = self.field() {
            field.reset_background(tree);
        }
    }

    /// Instala un interceptor de Enter. `false` conserva la inserción normal
    /// del salto multilínea.
    pub fn set_on_enter_intercept(&self, handler: Option<EnterInterceptor>) {
        if let Some(field) = self.field() {
            field.set_on_enter_intercept(handler);
        }
    }

    /// Instala el callback para Backspace al inicio del texto.
    pub fn set_on_backspace_at_start(&self, handler: Option<BackspaceAtStartHandler>) {
        if let Some(field) = self.field() {
            field.set_on_backspace_at_start(handler);
        }
    }

    /// Cambia la política de foco del editor (se guarda si está Disabled).
    /// No-op tras el dismount.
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
        self.field.as_deref().and_then(TextArea::selection)
    }

    /// Selección vigente como rango normalizado en chars.
    #[must_use]
    pub fn selection_range(&self) -> Option<std::ops::Range<usize>> {
        self.field.as_deref().and_then(TextArea::selection_range)
    }

    /// Posición del caret en chars. Tras el dismount devuelve el último estado
    /// conocido; no muta nada.
    #[must_use]
    pub fn caret(&self) -> usize {
        self.field.as_deref().map_or(0, TextArea::caret)
    }

    /// Fija la selección programática. Permitida en ReadOnly y Disabled.
    /// No-op tras el dismount.
    pub fn set_selection(&self, tree: &mut WidgetTree, anchor: usize, cursor: usize) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_selection(tree, anchor, cursor);
    }

    /// Fija el caret programático. Permitida en ReadOnly y Disabled. No-op
    /// tras el dismount.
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

    /// Inserta texto reemplazando la selección. Permitida en ReadOnly y
    /// Disabled. No-op tras el dismount.
    pub fn insert_text(&self, tree: &mut WidgetTree, text: &str) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.insert_text(tree, text);
    }

    /// Copia la selección. No-op (false) tras el dismount.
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

    /// Corta la selección (respeta ReadOnly/Disabled). No-op (false) tras el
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

    /// Pega (respeta ReadOnly/Disabled). No-op (false) tras el dismount.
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

    /// Aplica un borde al viewport vía árbol. `None` lo retira. No-op tras el
    /// dismount.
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
        let listener = Rc::clone(field).add_change_listener(tree, ListenerPhase::Observer, handler);
        Some(scope.own_listener(listener))
    }

    /// Lleva el foco al área y pide el IME. No-op tras el dismount.
    pub fn focus(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.focus(tree);
    }

    /// Aplica un evento IME al área enfocada. Devuelve `true` si lo procesó.
    ///
    /// El engine instala un receptor IME en el árbol: `App` enruta los
    /// `ImeEvent` automáticamente con `tree.dispatch_ime` (sin handler manual).
    /// Este método sigue disponible para la ruta manual
    /// (`EngineConfig::with_ime_handler`).
    ///
    /// `Preedit`/`Disabled` no cambian el texto y no notifican; `Commit`
    /// inserta con saltos normalizados y emite `on_change` solo si el texto
    /// cambió. Sin foco devuelve `false`.
    #[must_use]
    pub fn handle_ime_event(&self, tree: &mut WidgetTree, event: &ImeEvent) -> bool {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return false;
        }
        let Some(field) = self.field() else {
            return false;
        };
        field.handle_ime_event(tree, event)
    }

    /// Conecta (o reemplaza/limpia) los eventos del control. El callback del
    /// engine lee este struct compartido, así que no hace falta remontar.
    /// Llamarlo DESDE `on_change` es explícito y se respeta: la epoch impide
    /// que el emisor restaure el callback anterior. Ediciones anidadas no
    /// re-emiten inmediatamente (ver [`emit_change`]). Si el callback captura
    /// el `Rc<TextAreaHandle>` para reemplazar eventos, usa `Weak` para evitar
    /// un ciclo `Rc` (ver tests).
    pub fn set_events(&self, events: TextAreaEvents) {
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
    /// árbol. Se guarda fuera de [`TextAreaEvents`]; corre tras el
    /// `on_change` clásico y antes del slot `SLOT_CHANGE`/Observers. Sin
    /// efecto tras el dismount.
    ///
    /// Un `Some` reemplaza la lista del slot por un único callback; `None` la
    /// deja vacía. Llamarlo desde el propio callback cancela los handlers
    /// restantes del conjunto viejo en ese evento; el nuevo corre a partir del
    /// siguiente.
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

    /// Agrega un handler con árbol al final del slot de cambio (uso interno del
    /// builder, que acumula varios en orden de registro). Incrementa la
    /// generación para que un `push` durante el despacho cancele los handlers
    /// restantes del conjunto viejo, igual que un reemplazo.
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

    /// Re-sincroniza visuales/pools, publica el estado de composición y ARMA un
    /// reveal de caret pendiente. NO mueve el scroll inmediatamente ni emite
    /// `on_change`: si hubo mutación externa de estado, el reveal se completa
    /// en el hook post-layout tras `compute_layout`. Sin foco solo ajusta el
    /// scroll interno del editor; la página no se mueve.
    pub fn sync(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.sync_visuals(tree);
    }

    /// Cambia entre alto fijo, alto automático por contenido y alto automático
    /// acotado con scroll interno.
    ///
    /// `Fixed` (default) conserva `props.height`; `Content` deja que taffy mida
    /// el alto desde el texto envuelto (mínimo una línea); `Auto { min_height,
    /// max_height }` acota el alto automático (`BorderBox`) y habilita scroll
    /// vertical interno cuando el contenido excede el alto efectivo. El engine
    /// normaliza NaN/negativos/min>max, restaura el alto/min-size/alineación
    /// originales al volver a `Fixed` y mantiene el ancho vigente. No-op tras
    /// el dismount.
    pub fn set_height_mode(&self, tree: &mut WidgetTree, mode: TextAreaHeightMode) {
        if !self.tree_matches(tree) || !tree.contains(self.id) {
            return;
        }
        let Some(field) = self.field() else {
            return;
        };
        field.set_height_mode(tree, mode);
    }

    /// Modo de altura vigente del control.
    #[must_use]
    pub fn height_mode(&self) -> TextAreaHeightMode {
        self.field
            .as_deref()
            .map_or(TextAreaHeightMode::default(), TextArea::height_mode)
    }

    /// Métricas de scroll del contenedor según el último layout calculado.
    ///
    /// Delega en [`WidgetTree::scroll_metrics`] sobre el id del contenedor: el
    /// wrapper no mide texto ni copia offsets/límites. Devuelve `None` si el
    /// handle quedó obsoleto (dismount) o si el nodo nunca tuvo layout.
    #[must_use]
    pub fn scroll_metrics(&self, tree: &WidgetTree) -> Option<ScrollMetrics> {
        if tree.id() != self.tree || !self.shared.alive.get() || !tree.contains(self.id) {
            return None;
        }
        tree.scroll_metrics(self.id)
    }

    /// Fija el offset del contenedor a `(x, y)` y reporta lo aplicado.
    ///
    /// Delegado en [`WidgetTree::scroll_to`]. Un handle obsoleto devuelve un
    /// [`ScrollResult`] nulo sin tocar el árbol.
    #[must_use]
    pub fn scroll_to(&self, tree: &mut WidgetTree, x: f32, y: f32) -> ScrollResult {
        if !self.shared.alive.get() || !tree.contains(self.id) {
            return ScrollResult::default();
        }
        tree.scroll_to(self.id, x, y)
    }

    /// Desplaza el contenedor por `(dx, dy)` y reporta lo aplicado.
    ///
    /// Delegado en [`WidgetTree::scroll_by`]. Un handle obsoleto devuelve un
    /// [`ScrollResult`] nulo sin tocar el árbol.
    #[must_use]
    pub fn scroll_by(&self, tree: &mut WidgetTree, dx: f32, dy: f32) -> ScrollResult {
        if !self.shared.alive.get() || !tree.contains(self.id) {
            return ScrollResult::default();
        }
        tree.scroll_by(self.id, dx, dy)
    }

    /// Lleva el eje `axis` al inicio (offset 0), preservando el otro eje.
    ///
    /// Delegado en [`WidgetTree::scroll_to_start`]. No-op tras el dismount.
    pub fn scroll_to_start(&self, tree: &mut WidgetTree, axis: Axis) {
        if !self.shared.alive.get() || !tree.contains(self.id) {
            return;
        }
        tree.scroll_to_start(self.id, axis);
    }

    /// Lleva el eje `axis` a su máximo vigente, preservando el otro eje.
    ///
    /// Delegado en [`WidgetTree::scroll_to_end`]. No-op tras el dismount.
    pub fn scroll_to_end(&self, tree: &mut WidgetTree, axis: Axis) {
        if !self.shared.alive.get() || !tree.contains(self.id) {
            return;
        }
        tree.scroll_to_end(self.id, axis);
    }
}

/// Monta un área de texto bajo `parent` (o como raíz si `parent == None`), la
/// registra en `scope` y devuelve su handle.
///
/// Con `parent == None` se crea un contenedor raíz transparente (no
/// enfocable) que aloja el área: `create_widget(None, …)` reemplaza la raíz
/// anterior, y el scope posee ese contenedor para que el dismount lo destruya
/// completo.
#[must_use]
pub fn mount_text_area(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    props: TextAreaProps,
) -> TextAreaHandle {
    mount_text_area_styled(tree, scope, ctx, parent, props, &EditorTextStyle::default())
}

/// Igual que [`mount_text_area`] pero aplica los overrides de
/// [`EditorTextStyle`] después de resolver props y tema.
///
/// Campos aplicados: `font_size`, `text_color`, `placeholder_color`,
/// `caret_color`, `caret_width` y `selection_color`. El fondo se sigue
/// resolviendo del tema y del estado de foco del engine.
#[must_use]
pub fn mount_text_area_styled(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    props: TextAreaProps,
    style: &EditorTextStyle,
) -> TextAreaHandle {
    match scope.bind(tree) {
        Ok(()) => {}
        Err(crate::scope::ScopeBindError::Disposed) => {
            // Caso legítimo 2A/2B: scope terminal; handle muerto sin nodos.
            return TextAreaHandle::dead(tree.id());
        }
        Err(crate::scope::ScopeBindError::TreeMismatch { .. }) => {
            debug_assert!(false, "mount_text_area: el scope pertenece a otro árbol");
            return TextAreaHandle::dead(tree.id());
        }
    }
    let TextAreaProps {
        initial_value,
        placeholder,
        placeholder_color,
        variant,
        width,
        height,
        height_mode,
        editable,
        enabled,
        border,
        corner_radius,
        horizontal_padding,
        vertical_padding,
    } = props;

    let theme = ctx.resolve::<Theme>().unwrap_or_else(|_| Theme::light());

    let wrapper = match parent {
        Some(parent) => parent,
        None => {
            let wrapper = tree.create_widget(None, Style::default(), Paint::None);
            match scope.own_in(tree, wrapper) {
                Ok(owned) => {
                    debug_assert_eq!(owned, wrapper, "Scope::own_in devuelve el mismo id");
                }
                Err(error) => {
                    debug_assert!(
                        false,
                        "mount_text_area: own_in(wrapper) falló tras validar procedencia ({error})"
                    );
                    if tree.contains(wrapper) {
                        tree.remove(wrapper);
                    }
                    return TextAreaHandle::dead(tree.id());
                }
            }
            wrapper
        }
    };

    let mut opts = TextAreaOpts {
        width,
        height,
        horizontal_padding,
        vertical_padding,
        corner_radius,
        background: theme.surface.to_array(),
        background_focused: focus_background(&theme),
        text_color: theme.on_surface.to_array(),
        placeholder,
        ..TextAreaOpts::default()
    };
    if let Some(color) = placeholder_color {
        opts.placeholder_color = color;
    }
    opts.border = border;
    style.apply_to_text_area(&mut opts);

    let field = Rc::new(TextArea::new(tree, wrapper, opts));
    // Modo inicial: el engine es la única autoridad (altura mínima real de
    // línea, overflow y scroll). `Fixed` es idempotente y no cambia la
    // apariencia.
    field.set_height_mode(tree, height_mode);
    // Valor inicial ANTES de conectar eventos: no es una edición del usuario y
    // no debe emitir on_change.
    if !initial_value.is_empty() {
        field.set_value(tree, &initial_value);
    } else {
        field.sync_visuals(tree);
    }

    let id = field.widget();

    let shared = Rc::new(Shared {
        protection: Default::default(),
        restore: Rc::default(),
        restore_focus: Cell::new(true),
        restored: RefCell::new(None),
        alive: Cell::new(true),
        events: RefCell::new(TextAreaEvents { on_change: None }),
        events_epoch: Cell::new(0),
        tree_events: RefCell::new(TreeEvents {
            on_change: Vec::new(),
        }),
        tree_change_epoch: Cell::new(0),
    });

    // Liveness del handle para los métodos sin árbol. El cleanup también
    // invalida generaciones y suelta callbacks: rompe ciclos
    // closure→handle→Shared y evita restaurar tras el dismount.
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
                std::mem::replace(&mut *slot, TextAreaEvents { on_change: None })
            };
            shared
                .tree_change_epoch
                .set(shared.tree_change_epoch.get().wrapping_add(1));
            let old_tree = {
                let mut slot = shared.tree_events.borrow_mut();
                std::mem::replace(
                    &mut *slot,
                    TreeEvents {
                        on_change: Vec::new(),
                    },
                )
            };
            drop(old_events);
            drop(old_tree);
        });
    }

    // El contexto de aplicación comparte el store con el publicador nativo.
    // Un listener propio no puede ser reemplazado por los callbacks de la app.
    if let Ok(semantics) = ctx.resolve::<SemanticsHandle>() {
        shared.protection.attach_semantics(&semantics, id);
        let observed = Rc::clone(&shared);
        let placeholder = field.placeholder();
        let initial = field.text();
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

    // La reemisión del wrapper corre en la capa Component; el slot
    // `set_on_change` del engine queda libre para la app.
    {
        let shared = Rc::clone(&shared);
        let field_id = id;
        let listener = Rc::clone(&field).add_change_listener(
            tree,
            ListenerPhase::Component,
            Box::new(
                move |tree: &mut WidgetTree, _target: WidgetId, text: &str| {
                    emit_change(&shared, text);
                    emit_change_with_tree_if_live(&shared, tree, field_id, text);
                },
            ),
        );
        let _ = scope.own_listener(listener);
    }

    // Flags del engine desde las props.
    field.set_editable(tree, editable);
    field.set_enabled(tree, enabled);

    // La procedencia ya se validó: un error de `own_in` es una invariante
    // rota. Deshace el nodo recién creado y devuelve un handle muerto.
    match scope.own_in(tree, id) {
        Ok(owned) => {
            debug_assert_eq!(owned, id, "Scope::own_in devuelve el mismo id");
        }
        Err(error) => {
            debug_assert!(
                false,
                "mount_text_area: own_in(id) falló tras validar procedencia ({error})"
            );
            if tree.contains(id) {
                tree.remove(id);
            }
            return TextAreaHandle::dead(tree.id());
        }
    }

    TextAreaHandle {
        id,
        tree: tree.id(),
        variant,
        field: Some(field),
        shared,
    }
}

/// Emite `on_change` sin retener el préstamo del `RefCell` durante el callback
/// (take → invocar → restaurar) y sin pisar reemplazos/limpiezas explícitos
/// hechos por el propio callback (epoch).
///
/// Ediciones anidadas: si el callback provoca otra emisión, la ranura ya está
/// tomada, así que la emisión interna no vuelve a invocar el callback; el
/// texto sí cambia. Política acotada, sin recursión infinita.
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

/// Emite los handlers con árbol del slot de Change con snapshot `String`
/// propio.
///
/// Take de la lista completa → invocar en orden → restaurar solo si la
/// generación no cambió y el control sigue vivo. Antes de cada handler a
/// partir del segundo se verifica `tree.contains(id) && alive && epoch`; si
/// algo falla se cortan los restantes. Un reemplazo/limpieza/`push` hecho por
/// un handler cancela el conjunto viejo de ese evento. Sin préstamo del editor
/// durante la llamada; el `&mut WidgetTree` no escapa del callback.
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
        drop(handlers);
    }
}

/// Emite `on_change` con árbol solo si el editor sigue vivo después de la fase
/// clásica.
fn emit_change_with_tree_if_live(shared: &Shared, tree: &mut WidgetTree, id: WidgetId, text: &str) {
    if tree.contains(id) {
        emit_change_with_tree(shared, tree, id, text);
    }
}

/// Lo que ve el registro de restauración. Solo referencias débiles.
struct AreaAccess {
    field: std::rc::Weak<TextArea>,
    shared: std::rc::Weak<Shared>,
    id: WidgetId,
    tree: TreeId,
}

impl crate::restore::EditorAccess for AreaAccess {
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
            let caret = field.caret();
            let anchor = field.selection().map_or(caret, |(anchor, _)| anchor);
            let state = field.state();
            let state = state.borrow();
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
            shared.protection.publish_value(&now);
        }
        // Sin `on_change`: el texto confirmado ya no cambia aquí.
        field.set_selection(tree, anchor, caret);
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

#[cfg(test)]
mod tests {
    use super::*;

    use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
    use engine::taffy::prelude::Size;
    use engine::tree::{FocusDirection, FocusPolicy};

    use crate::controls::text_field::{TextFieldProps, mount_text_field};

    fn tree_with_root() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        (tree, root)
    }

    fn props(initial_value: &str) -> TextAreaProps {
        TextAreaProps {
            initial_value: initial_value.to_string(),
            placeholder: String::new(),
            placeholder_color: None,
            variant: Variant::Neutral,
            width: 260.0,
            height: 140.0,
            height_mode: TextAreaHeightMode::Fixed,
            editable: true,
            enabled: true,
            border: None,
            corner_radius: CORNER_RADIUS,
            horizontal_padding: PADDING,
            vertical_padding: PADDING,
        }
    }

    /// Compute + hook post-layout: el pipeline real de un frame.
    fn dispatch(tree: &mut WidgetTree, root: WidgetId) {
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
    }

    /// ¿Algún nodo del subárbol pinta exactamente `needle` como texto?
    fn subtree_has_text(tree: &WidgetTree, parent: WidgetId, needle: &str) -> bool {
        let mut stack = tree.children(parent).to_vec();
        while let Some(id) = stack.pop() {
            if matches!(
                tree.paint(id),
                Paint::Text { content, .. } if content.as_str() == needle
            ) {
                return true;
            }
            stack.extend(tree.children(id).iter().copied());
        }
        false
    }

    fn key_char(ch: char) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Character(ch),
            text: Some(ch),
            modifiers: KeyModifiers::default(),
        }
    }

    fn key_enter() -> KeyInfo {
        KeyInfo {
            key: EngineKey::Enter,
            text: Some('\r'),
            modifiers: KeyModifiers::default(),
        }
    }

    fn viewport() -> Size<f32> {
        Size {
            width: 600.0,
            height: 400.0,
        }
    }

    fn assert_decorations_not_focusable(tree: &WidgetTree, parent: WidgetId) {
        let mut stack = tree.children(parent).to_vec();
        while let Some(id) = stack.pop() {
            assert!(
                !tree.widget_data(id).focusable(),
                "el subárbol decorativo debe ser no enfocable ({id:?})"
            );
            stack.extend(tree.children(id).iter().copied());
        }
    }

    #[test]
    fn semantic_value_tracks_text_area_changes() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let semantics = SemanticsHandle::new();
        ctx.provide(semantics.clone());
        let field = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        let id = field.id();
        let value = || semantics.with_store(|s| s.semantic(id).unwrap().value.clone());
        assert!(tree.invoke_on_key(id, &key_char('x')));
        assert_eq!(value().as_deref(), Some("x"));
        assert!(tree.invoke_on_key(
            id,
            &KeyInfo {
                key: EngineKey::Backspace,
                text: None,
                modifiers: KeyModifiers::default()
            }
        ));
        assert_eq!(value().as_deref(), Some(""));
        field.focus(&mut tree);
        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("ñ".into())));
        assert_eq!(value().as_deref(), Some("ñ"));
        field.set_value(&mut tree, "línea");
        assert_eq!(value().as_deref(), Some("línea"));
        assert!(
            semantics
                .publish_tree(&tree)
                .nodes
                .iter()
                .any(|(_, n)| n.value() == Some("línea"))
        );
        semantics.with_store_mut(|s| {
            let mut info = s.semantic(id).unwrap().clone();
            info.secure = true;
            s.set_semantic(id, info);
        });
        field.set_value(&mut tree, "secreto");
        assert_eq!(value(), None);
        semantics.with_store_mut(|s| field.describe_semantics(s));
        assert_eq!(value(), None);
    }

    /// 1. Montaje con valor inicial: el handle lee el valor real, el
    ///    contenedor cuelga de la raíz y las decoraciones no son enfocables.
    #[test]
    fn mount_reads_initial_value_and_decorations_are_not_focusable() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props("uno\ndos"));

        assert!(tree.contains(handle.id()));
        assert_eq!(tree.parent(handle.id()), Some(root));
        assert_eq!(handle.value(&tree), "uno\ndos");
        assert_eq!(tree.focused(), None, "montar no roba el foco");
        assert_decorations_not_focusable(&tree, handle.id());
    }

    /// 2. Tecleo + Enter: el valor contiene un `\n` real y `on_change` corre
    ///    por cada cambio de texto. No existe `on_submit`.
    #[test]
    fn typing_enter_inserts_newline_and_fires_on_change() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));

        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(move |text: &str| {
                sink.borrow_mut().push(text.to_string());
            })),
        });

        assert!(tree.invoke_on_key(handle.id(), &key_char('a')));
        assert!(tree.invoke_on_key(handle.id(), &key_enter()));
        assert!(tree.invoke_on_key(handle.id(), &key_char('b')));

        assert_eq!(handle.value(&tree), "a\nb");
        assert_eq!(
            *seen.borrow(),
            vec!["a".to_string(), "a\n".to_string(), "a\nb".to_string()],
            "on_change sigue cada edición; Enter NO produce submit"
        );
    }

    /// 3. Foco/IME: `focus()` pide IME, el preedit no cambia el valor, el
    ///    commit multilínea sí (y notifica), y sin foco el IME se ignora.
    #[test]
    fn focus_ime_commit_and_blur_route_through_engine() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));

        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(move |text: &str| {
                sink.borrow_mut().push(text.to_string());
            })),
        });

        assert!(!handle.handle_ime_event(&mut tree, &ImeEvent::Commit("x".to_string())));
        assert_eq!(handle.value(&tree), "");

        handle.focus(&mut tree);
        assert_eq!(tree.focused(), Some(handle.id()));
        assert_eq!(tree.ime_active(), Some(handle.id()));

        assert!(handle.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: Some((0, 2)),
            }
        ));
        assert_eq!(handle.value(&tree), "");
        assert_eq!(seen.borrow().len(), 0);

        assert!(handle.handle_ime_event(&mut tree, &ImeEvent::Commit("x\r\ny".to_string())));
        assert_eq!(handle.value(&tree), "x\ny");
        assert_eq!(*seen.borrow(), vec!["x\ny".to_string()]);

        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None);
        assert!(!handle.handle_ime_event(&mut tree, &ImeEvent::Commit("z".to_string())));
        assert_eq!(handle.value(&tree), "x\ny");
    }

    /// 4. `set_value` usa la misma ruta de notificación que el tecleo y
    ///    normaliza los finales de línea.
    #[test]
    fn set_value_notifies_and_normalizes() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));

        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(move |text: &str| {
                sink.borrow_mut().push(text.to_string());
            })),
        });

        handle.set_value(&mut tree, "a\r\nb");
        assert_eq!(handle.value(&tree), "a\nb");
        assert_eq!(*seen.borrow(), vec!["a\nb".to_string()]);

        // Mismo valor: sin evento.
        handle.set_value(&mut tree, "a\nb");
        assert_eq!(seen.borrow().len(), 1);
    }

    /// 5. `on_change` puede reemplazarse a sí mismo sin que el emisor restaure
    ///    el callback viejo (epoch del wrapper).
    #[test]
    fn on_change_can_replace_itself_during_callback() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = Rc::new(mount_text_area(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props(""),
        ));
        let weak = Rc::downgrade(&handle);
        let first = Rc::new(Cell::new(0_u32));
        let second = Rc::new(Cell::new(0_u32));
        let first_sink = Rc::clone(&first);
        let second_sink = Rc::clone(&second);

        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(move |_text: &str| {
                first_sink.set(first_sink.get() + 1);
                if let Some(handle) = weak.upgrade() {
                    let second_sink = Rc::clone(&second_sink);
                    handle.set_events(TextAreaEvents {
                        on_change: Some(Box::new(move |_text: &str| {
                            second_sink.set(second_sink.get() + 1);
                        })),
                    });
                }
            })),
        });

        assert!(tree.invoke_on_key(handle.id(), &key_char('a')));
        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 0);
        assert!(tree.invoke_on_key(handle.id(), &key_char('b')));
        assert_eq!(first.get(), 1, "no se restaura el callback viejo");
        assert_eq!(second.get(), 1);
        assert_eq!(handle.value(&tree), "ab");
    }

    /// 6. `on_change` puede limpiarse a sí mismo; el wrapper no lo restaura.
    #[test]
    fn on_change_can_clear_itself_during_callback() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = Rc::new(mount_text_area(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props(""),
        ));
        let weak = Rc::downgrade(&handle);
        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(move |_text: &str| {
                sink.set(sink.get() + 1);
                if let Some(handle) = weak.upgrade() {
                    handle.set_events(TextAreaEvents { on_change: None });
                }
            })),
        });

        assert!(tree.invoke_on_key(handle.id(), &key_char('a')));
        assert_eq!(calls.get(), 1);
        assert!(tree.invoke_on_key(handle.id(), &key_char('b')));
        assert_eq!(calls.get(), 1, "el callback limpiado no se restaura");
        assert_eq!(handle.value(&tree), "ab");
    }

    /// 7. Montaje como raíz: el wrapper pertenece al scope y el dismount
    ///    elimina también el área. El wrapper no compite por foco.
    #[test]
    fn mount_without_parent_creates_owned_transparent_root() {
        let mut tree = WidgetTree::new();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, None, props("hola"));

        let root = tree.root().expect("wrapper raíz");
        assert!(!tree.widget_data(root).focusable());
        assert_eq!(tree.parent(handle.id()), Some(root));
        assert!(tree.compute_layout(root, viewport()));

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(!tree.contains(root));
        assert!(!tree.contains(handle.id()));

        // Los métodos del handle tras el dismount son no-op silenciosos.
        handle.set_value(&mut tree, "otra");
        handle.focus(&mut tree);
        handle.sync(&mut tree);
        assert!(!handle.handle_ime_event(&mut tree, &ImeEvent::Commit("z".to_string())));
    }

    /// Getters tras el dismount: último estado conocido, sin pánico ni
    /// mutaciones.
    #[test]
    fn getters_read_after_dismount_without_panic() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props("uno\ndos"));
        let id = handle.id();
        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert_eq!(handle.value(&tree), "uno\ndos");
        assert!(handle.is_enabled());
        assert!(handle.is_editable());
        assert_eq!(handle.placeholder(), "");
        assert_eq!(handle.selection(), None);
        assert_eq!(handle.caret(), 7);
        assert!(!tree.contains(id));
    }

    /// 7b. `set_height_mode` es aditivo (no cambia el literal de props), cambia
    ///     el alto medido y es no-op silencioso tras el dismount.
    #[test]
    fn height_mode_setter_is_additive_and_guards_after_dismount() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        assert_eq!(handle.height_mode(), TextAreaHeightMode::Fixed);
        assert!(tree.compute_layout(root, viewport()));
        let fixed_height = tree
            .layout(handle.id())
            .expect("layout del área")
            .size
            .height;
        assert!((fixed_height - 140.0).abs() < 0.01);

        handle.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert_eq!(handle.height_mode(), TextAreaHeightMode::Content);
        assert!(tree.compute_layout(root, viewport()));
        let content_height = tree
            .layout(handle.id())
            .expect("layout del área")
            .size
            .height;
        assert!(
            content_height < fixed_height,
            "Content vacío mide una línea ({content_height} < {fixed_height})"
        );
        assert_eq!(tree.scroll_max(handle.id())[0], 0.0);

        handle.set_height_mode(&mut tree, TextAreaHeightMode::Fixed);
        assert_eq!(handle.height_mode(), TextAreaHeightMode::Fixed);
        assert!(tree.compute_layout(root, viewport()));
        let restored = tree
            .layout(handle.id())
            .expect("layout del área")
            .size
            .height;
        assert!((restored - fixed_height).abs() < 0.01);

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(!tree.contains(handle.id()));
        handle.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert_eq!(
            handle.height_mode(),
            TextAreaHeightMode::Fixed,
            "el setter no muta el modo huérfano"
        );
    }

    /// 8. El wrapper no duplica `on_change`: cada cambio confirmado del engine
    ///    se emite UNA vez, `Preedit` no notifica y `set_events` sigue
    ///    reemplazando el callback vigente.
    #[test]
    fn on_change_is_emitted_once_and_set_events_keeps_working() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        handle.focus(&mut tree);

        let first = Rc::new(Cell::new(0_u32));
        let second = Rc::new(Cell::new(0_u32));
        let first_sink = Rc::clone(&first);
        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(move |_text: &str| {
                first_sink.set(first_sink.get() + 1);
            })),
        });

        assert!(tree.invoke_on_key(handle.id(), &key_char('a')));
        assert_eq!(first.get(), 1);
        assert!(handle.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: None,
            }
        ));
        assert_eq!(first.get(), 1, "el preedit no emite on_change");
        assert!(handle.handle_ime_event(&mut tree, &ImeEvent::Commit("b\r\nc".to_string())));
        assert_eq!(handle.value(&tree), "ab\nc");
        assert_eq!(first.get(), 2, "el commit confirma una sola vez");

        let second_sink = Rc::clone(&second);
        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(move |_text: &str| {
                second_sink.set(second_sink.get() + 1);
            })),
        });
        assert!(tree.invoke_on_key(handle.id(), &key_char('d')));
        assert_eq!(handle.value(&tree), "ab\ncd");
        assert_eq!(first.get(), 2, "el callback viejo no se restaura");
        assert_eq!(second.get(), 1, "set_events sigue conectando el nuevo");
    }

    /// 9. La navegación por Tab no se detiene en decoraciones: el único
    ///    candidato del subárbol es el contenedor del área.
    #[test]
    fn tab_navigation_only_lands_on_the_area_container() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props("x"));

        let first = tree.focus_next(FocusDirection::Forward, Some(root));
        assert_eq!(first, Some(handle.id()), "el primero es el contenedor");
        tree.set_focus(first);
        assert_eq!(tree.focused(), Some(handle.id()), "foco real en el área");
        let next = tree.focus_next(FocusDirection::Forward, Some(root));
        assert_eq!(
            next,
            Some(handle.id()),
            "con foco en el único candidato, Tab cicla al contenedor (no a decoraciones)"
        );
    }

    /// 10. El wrapper NO reemplaza los gestos táctiles del engine: el long
    ///     press se resuelve en el contenedor y ni el contenedor ni el texto
    ///     declaran `on_touch_drag` (solo los tiradores, creados bajo demanda,
    ///     capturan arrastre).
    #[test]
    fn mount_keeps_engine_touch_gestures_and_no_touch_drag_on_text() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props("uno\ndos"));

        assert_eq!(
            tree.long_press_ancestor_or_self(handle.id()),
            Some(handle.id()),
            "el engine instala long press en el contenedor"
        );
        assert_eq!(
            tree.touch_drag_ancestor_or_self(handle.id()),
            None,
            "el contenedor no captura touch drag"
        );
        for child in tree.children(handle.id()).to_vec() {
            assert_eq!(
                tree.touch_drag_ancestor_or_self(child),
                None,
                "texto/content tampoco capturan touch drag"
            );
        }
    }

    /// U7 (1D): placeholder inicial y dinámico desde el wrapper ui.
    #[test]
    fn ui_1d_text_area_placeholder_initial_and_dynamic() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextAreaProps {
                placeholder: "Pista".to_string(),
                ..props("")
            },
        );
        assert!(
            subtree_has_text(&tree, handle.id(), "Pista"),
            "placeholder inicial visible con valor vacío"
        );

        handle.set_placeholder(&mut tree, "Otra pista");

        assert_eq!(handle.placeholder(), "Otra pista");
        assert!(!subtree_has_text(&tree, handle.id(), "Pista"));
        assert!(subtree_has_text(&tree, handle.id(), "Otra pista"));
    }

    /// U7 (1D): ReadOnly/Disabled desde ui.
    #[test]
    fn ui_1d_text_area_readonly_and_disabled() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props("a"));
        let id = handle.id();

        assert!(tree.invoke_on_key(id, &key_char('b')));
        assert_eq!(handle.value(&tree), "ab");

        handle.set_editable(&mut tree, false);
        assert!(!handle.is_editable());
        assert!(!tree.invoke_on_key(id, &key_char('c')), "ReadOnly no edita");
        assert_eq!(handle.value(&tree), "ab");

        handle.set_enabled(&mut tree, false);
        assert!(!handle.is_enabled());
        assert_eq!(tree.focus_policy(id), FocusPolicy::NONE);
        assert!(!tree.invoke_on_key(id, &key_char('d')), "Disabled no edita");

        handle.set_enabled(&mut tree, true);
        handle.set_editable(&mut tree, true);
        assert!(tree.invoke_on_key(id, &key_char('e')));
        assert_eq!(handle.value(&tree), "abe");
    }

    /// U7 (1D): la política de foco se guarda al deshabilitar y se restaura.
    #[test]
    fn ui_1d_text_area_focus_policy_restored() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        let id = handle.id();

        handle.set_focus_policy(&mut tree, FocusPolicy::ALL);
        handle.set_enabled(&mut tree, false);
        assert_eq!(tree.focus_policy(id), FocusPolicy::NONE);

        handle.set_enabled(&mut tree, true);
        assert_eq!(tree.focus_policy(id), FocusPolicy::ALL);
    }

    /// U7 (1D): selección, caret e inserción programática delegados.
    #[test]
    fn ui_1d_text_area_selection_caret_and_insert_text() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props("abcdef"));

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
    fn ui_1d_text_area_handle_change_observer_released_on_dismount() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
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

        assert!(tree.invoke_on_key(handle.id(), &key_char('a')));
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
    fn ownership_1d_text_area_dead_scope_listener_not_registered() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));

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

        assert!(tree.invoke_on_key(handle.id(), &key_char('a')));
        assert_eq!(valid.get(), 1, "el observador válido sigue vivo");
        assert_eq!(orphan.get(), 0, "el handler del scope muerto no corre");
    }

    /// 1D ownership: desmontar el scope del observador durante la notificación
    /// no paniquea y el observer removido no corre en eventos posteriores.
    #[test]
    fn ownership_1d_text_area_dismount_observer_scope_during_notify() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));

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

        assert!(tree.invoke_on_key(handle.id(), &key_char('a')));
        assert_eq!(trigger_runs.get(), 1);
        assert_eq!(foreign_runs.get(), 0, "el observer removido no corre");
        assert!(!tree.has_listener(removed));
        assert!(tree.contains(handle.id()), "el nodo del editor sigue vivo");

        assert!(tree.invoke_on_key(handle.id(), &key_char('b')));
        assert_eq!(trigger_runs.get(), 2);
        assert_eq!(foreign_runs.get(), 0, "no revive en eventos posteriores");
    }

    /// 1D ownership: destruir el editor con cambios encolados desde un callback
    /// descarta los eventos pendientes sin pánico.
    #[test]
    fn ownership_1d_text_area_pending_changes_discarded_on_destroy() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        let id = handle.id();
        let Some(field) = handle.field_rc() else {
            panic!("el área montada debe existir");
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
    fn ownership_1d_text_area_remove_one_observer_keeps_others() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));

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

        assert!(tree.invoke_on_key(handle.id(), &key_char('a')));
        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 1);

        assert!(tree.remove_listener(first_id));
        assert!(tree.invoke_on_key(handle.id(), &key_char('b')));
        assert_eq!(first.get(), 1, "el removido no vuelve a correr");
        assert_eq!(second.get(), 2, "el otro observador sigue");
    }

    /// 1D ownership: un evento pendiente de un editor destruido no llega al
    /// editor nuevo que reutiliza el slot (guard generacional de `contains`).
    #[test]
    fn ownership_1d_text_area_stale_event_not_delivered_to_reused_slot() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let old = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        let old_id = old.id();
        let Some(old_field) = old.field_rc() else {
            panic!("el área montada debe existir");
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
                let new_handle = mount_text_area(tree, &new_scope, &new_ctx, Some(root), props(""));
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
    fn ui_1d_text_area_engine_on_change_and_wrapper_emit_once() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        let wrapped = Rc::new(Cell::new(0u32));
        let app = Rc::new(Cell::new(0u32));

        let sink = Rc::clone(&wrapped);
        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(move |_text: &str| {
                sink.set(sink.get() + 1);
            })),
        });
        let sink = Rc::clone(&app);
        let Some(field) = handle.field() else {
            panic!("el área montada debe existir");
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
    fn ui_1d_text_area_stale_handle_is_inert() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props("base"));
        let id = handle.id();
        let mut owned = scope.clone();
        owned.dismount(&mut tree);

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
        handle.set_events(TextAreaEvents {
            on_change: Some(Box::new(|_text: &str| {})),
        });
        assert!(
            handle.shared.events.borrow().on_change.is_none(),
            "set_events no escribe en un handle obsoleto"
        );
        handle.sync(&mut tree);
        handle.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert_eq!(handle.height_mode(), TextAreaHeightMode::Fixed);
        assert!(!handle.handle_ime_event(&mut tree, &ImeEvent::Commit("z".to_string())));

        assert_eq!(handle.value(&tree), "base", "no muta el texto huérfano");
        assert!(!tree.contains(id));
    }

    /// 1E E4: `TextAreaProps::height_mode = Auto` crece al escribir hasta el
    /// máximo y entonces habilita scroll interno; al borrar se reduce y el
    /// offset vuelve a 0.
    #[test]
    fn ui_scroll_1e_auto_props_grow_to_max_then_scroll_and_shrink() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextAreaProps {
                height_mode: TextAreaHeightMode::Auto {
                    min_height: 0.0,
                    max_height: Some(80.0),
                },
                ..props("")
            },
        );
        let id = handle.id();
        dispatch(&mut tree, root);
        let empty = tree.layout(id).expect("layout del área").size.height;
        assert!(empty < 80.0, "vacío arranca por debajo del máximo: {empty}");

        handle.focus(&mut tree);
        for _ in 0..8 {
            assert!(tree.invoke_on_key(id, &key_char('x')));
            assert!(tree.invoke_on_key(id, &key_enter()));
        }
        dispatch(&mut tree, root);

        let grown = tree.layout(id).expect("layout del área").size.height;
        assert!(
            grown > empty,
            "el área crece al escribir: {grown} > {empty}"
        );
        assert!(
            grown <= 80.0 + 1.5,
            "el alto se topa en max_height: {grown}"
        );
        let metrics = handle.scroll_metrics(&tree).expect("métricas del área");
        let max = metrics.max_offset[1];
        assert!(max > 0.0, "el exceso habilita scroll interno: {max}");

        handle.scroll_to_end(&mut tree, Axis::Y);
        assert!(
            (tree.scroll_offset(id)[1] - max).abs() < 0.01,
            "scroll_to_end llega al máximo"
        );

        handle.set_value(&mut tree, "una");
        dispatch(&mut tree, root);
        let shrunk = tree.layout(id).expect("layout del área").size.height;
        assert!(shrunk < grown, "borrar reduce el alto: {shrunk} < {grown}");
        assert_eq!(tree.scroll_offset(id)[1], 0.0, "el clamp vuelve a 0");
        assert_eq!(
            handle
                .scroll_metrics(&tree)
                .expect("métricas tras borrar")
                .max_offset[1],
            0.0,
            "sin exceso no queda scroll interno"
        );
    }

    /// 1E E4: cambio dinámico Fixed→Auto→Fixed restaurando la geometría.
    #[test]
    fn ui_scroll_1e_set_height_mode_dynamic_fixed_auto_fixed() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        let id = handle.id();
        assert_eq!(handle.height_mode(), TextAreaHeightMode::Fixed);
        dispatch(&mut tree, root);
        let fixed_height = tree.layout(id).expect("layout del área").size.height;
        assert!((fixed_height - 140.0).abs() < 0.01);

        handle.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: Some(80.0),
            },
        );
        assert!(matches!(
            handle.height_mode(),
            TextAreaHeightMode::Auto { .. }
        ));
        dispatch(&mut tree, root);
        let auto_height = tree.layout(id).expect("layout del área").size.height;
        assert!(
            auto_height <= 80.0 + 1.5,
            "Auto respeta max_height: {auto_height}"
        );
        assert!(
            (auto_height - fixed_height).abs() > 0.5,
            "Auto cambia el alto aparente"
        );

        handle.set_height_mode(&mut tree, TextAreaHeightMode::Fixed);
        assert_eq!(handle.height_mode(), TextAreaHeightMode::Fixed);
        dispatch(&mut tree, root);
        let restored = tree.layout(id).expect("layout del área").size.height;
        assert!(
            (restored - fixed_height).abs() < 0.01,
            "Fixed restaura el alto original: {restored}"
        );
    }

    /// 1E E4: operaciones de scroll delegadas (`scroll_by`, `scroll_to`,
    /// `scroll_to_end`/`scroll_to_start`) sobre el contenedor del área.
    #[test]
    fn ui_scroll_1e_scroll_to_by_end_and_start() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextAreaProps {
                height_mode: TextAreaHeightMode::Auto {
                    min_height: 0.0,
                    max_height: Some(80.0),
                },
                ..props(&"linea\n".repeat(20))
            },
        );
        let id = handle.id();
        dispatch(&mut tree, root);

        let metrics = handle.scroll_metrics(&tree).expect("métricas del área");
        let max = metrics.max_offset[1];
        assert!(max > 0.0, "fixture con overflow vertical");

        handle.scroll_to_start(&mut tree, Axis::Y);
        assert_eq!(
            tree.scroll_offset(id)[1],
            0.0,
            "precondición: el reveal del caret no deja offset 0"
        );

        let by = handle.scroll_by(&mut tree, 0.0, 10.0);
        assert!((by.applied[1] - 10.0).abs() < 0.01);
        assert!((tree.scroll_offset(id)[1] - 10.0).abs() < 0.01);

        handle.scroll_to_end(&mut tree, Axis::Y);
        assert!(
            (tree.scroll_offset(id)[1] - max).abs() < 0.01,
            "scroll_to_end al máximo"
        );

        handle.scroll_to_start(&mut tree, Axis::Y);
        assert_eq!(tree.scroll_offset(id)[1], 0.0, "scroll_to_start a 0");

        let to = handle.scroll_to(&mut tree, 0.0, max);
        assert!((to.applied[1] - max).abs() < 0.01);
    }

    /// 1E E4: un handle obsoleto no lee métricas ni mueve offsets.
    #[test]
    fn ui_scroll_1e_stale_handle_scroll_is_inert() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_text_area(&mut tree, &scope, &ctx, Some(root), props("base"));
        let id = handle.id();
        dispatch(&mut tree, root);

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(!tree.contains(id));
        assert!(handle.scroll_metrics(&tree).is_none());
        assert_eq!(
            handle.scroll_to(&mut tree, 1.0, 2.0),
            ScrollResult::default()
        );
        assert_eq!(
            handle.scroll_by(&mut tree, 1.0, 2.0),
            ScrollResult::default()
        );
        handle.scroll_to_start(&mut tree, Axis::Y);
        handle.scroll_to_end(&mut tree, Axis::Y);

        handle.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: Some(40.0),
            },
        );
        assert_eq!(
            handle.height_mode(),
            TextAreaHeightMode::Fixed,
            "el setter no muta el modo huérfano"
        );
    }

    /// El fondo enfocado del área de `ui` es el MISMO que el del campo de
    /// `ui`: ambos consumen el helper compartido `focus_background`.
    #[test]
    fn focused_background_matches_ui_text_field() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let area = mount_text_area(&mut tree, &scope, &ctx, Some(root), props(""));
        let mut field = mount_text_field(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextFieldProps::default(),
        );

        area.focus(&mut tree);
        let area_focused = tree.paint(area.id()).clone();
        assert!(
            matches!(&area_focused, Paint::Solid { .. }),
            "el área enfocada pinta un fondo sólido"
        );

        field.focus(&mut tree);
        let field_focused = tree.paint(field.id()).clone();
        assert_eq!(
            area_focused, field_focused,
            "el fondo enfocado del área debe ser el del campo"
        );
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
    fn controls_2b_style_text_area_default_matches_classic() {
        let (mut classic_tree, classic_root) = tree_with_root();
        let classic_scope = Scope::new();
        let ctx = ContextStore::new();
        let classic = mount_text_area(
            &mut classic_tree,
            &classic_scope,
            &ctx,
            Some(classic_root),
            props("uno\ndos"),
        );

        let (mut styled_tree, styled_root) = tree_with_root();
        let styled_scope = Scope::new();
        let styled = mount_text_area_styled(
            &mut styled_tree,
            &styled_scope,
            &ctx,
            Some(styled_root),
            props("uno\ndos"),
            &EditorTextStyle::default(),
        );

        assert_eq!(
            subtree_snapshot_2b(&classic_tree, classic.id()),
            subtree_snapshot_2b(&styled_tree, styled.id()),
            "el estilo por defecto no cambia Paint/Style del subárbol"
        );
    }

    #[test]
    fn controls_2b_style_text_area_applies_font_and_colors() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let text = [0.1, 0.2, 0.3, 1.0];
        let placeholder = [0.4, 0.5, 0.6, 1.0];
        let caret = [0.7, 0.8, 0.9, 1.0];
        let selection = [0.2, 0.3, 0.4, 0.5];
        let handle = mount_text_area_styled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            TextAreaProps {
                placeholder: String::from("Pista"),
                ..props("")
            },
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

        let (label_size, label_color) = text_paint_2b(&tree, id, "").expect("texto");
        assert_eq!(label_size, 23.0, "font_size en el texto");
        assert_eq!(label_color, text, "text_color en el texto");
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
    fn controls_2b_style_text_area_overrides_survive_refocus() {
        let (mut tree, root) = tree_with_root();
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let text = [0.11, 0.22, 0.33, 1.0];
        let caret = [0.44, 0.55, 0.66, 1.0];
        let handle = mount_text_area_styled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("hola"),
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
}
