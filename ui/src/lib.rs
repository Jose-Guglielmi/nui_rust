//! Framework de componentes retained-mode sobre el motor [`engine`].
//!
//! `ui` separa dos mundos que nunca se mezclan:
//!
//! - **Jerarquía lógica**: los [`Scope`] forman un árbol de
//!   ownership (scopes padre → hijos) que gobierna el ciclo de vida de los
//!   recursos: cada recurso suscrito, callback de limpieza y handle vive y
//!   muere con su scope. Esta jerarquía es puramente lógica y no guarda
//!   ninguna relación con el árbol visual del motor.
//! - **Jerarquía visual**: los nodos que `engine` layouta y dibuja. Los
//!   constructores de composición ([`compose`]) crean esos nodos y devuelven
//!   handles ligeros que los controles guardan para mutarlos.
//!
//! Las reglas de dependencia son estrictas:
//!
//! - `ui` depende de `engine`; `engine` nunca depende de `ui`.
//! - Los controles del framework no tocan el renderer: solo operan sobre
//!   scopes y handles. Todo acceso al árbol visual pasa por los constructores
//!   y funciones de composición.
//!
//! # Módulos
//!
//! - [`scope`]: F-01, ownership y limpieza de la jerarquía lógica.
//! - [`context`]: F-04, contexto jerárquico tipado por scope.
//! - [`compose`]: F-02, composición (constructores de nodos + handles).
//! - [`show`]: F-03, condicionales; monta o desmonta su contenido según una
//!   condición, preservando la jerarquía lógica de los scopes.
//! - [`list`]: F-03, listas con claves estables; el reorden conserva la
//!   identidad de cada elemento (su scope y sus recursos).
//! - [`virtual_list`]: lista virtual retained-mode; monta solo la ventana
//!   visible + overscan sobre un scroll container existente, con alturas
//!   estimadas/medidas y reconciliación por clave de las filas montadas.
//! - [`fragment`]: F-03, fragmentos; agrupan varios nodos en la jerarquía
//!   lógica sin introducir un contenedor artificial en el árbol visual.
//! - [`ime`]: evitación del teclado virtual sobre un scroll externo y su spacer.
//! - [`theme`]: F-05, tokens y estados del tema.
//! - [`controls`]: F-06, controles base con contratos semánticos (botón,
//!   checkbox y campo de texto).
//! - [`overlay`]: M-07, overlays anclados; posiciona (no monta) subárboles en
//!   una capa root para que escapen el clipping de su ancla, los reposiciona
//!   en la fase post-layout (scroll/resize/DPI), los ajusta al viewport
//!   (flip + clamp) y reporta las anclas muertas para que su dueño los cierre.
//!   Ver el contrato M-07 y las limitaciones v1 en la doc del módulo.
//! - [`portal`]: M-08, portales; montan un subárbol visual fuera de su
//!   contenedor lógico (capa root), preservando la jerarquía de scopes del
//!   llamador.
//!
//! El crate compila también para Android (workspace), sin dependencias
//! gateadas por plataforma.

pub mod animation; // animaciones declarativas y scroll programático desde handles
pub mod app; // ciclo de vida y configuración de una app ui
pub mod back; // handler de botón Back con ownership de Scope
pub mod builders; // NUI 2B: unidades, layout compartido y configuraciones
pub mod compose; // F-02: composición (constructores + handles)
pub mod context; // F-04: contexto jerárquico por scope
pub mod controls; // F-06: controles base con contratos semánticos
pub mod focus; // referencias declarativas y solicitudes diferidas de foco para editores
pub mod fragment; // F-03: fragmentos — varios nodos sin contenedor artificial
pub mod hot; // hot reload de `view!` (solo debug; no-op en release)
pub mod hot_expr; // intérprete acotado de expresiones de la IR en hot reload
#[cfg(debug_assertions)]
mod hot_overlay;
mod hot_state;
mod identity; // identidad jerárquica de páginas, componentes y filas
pub mod image; // Image: carga asíncrona, fit y caché de texturas
pub mod ime; // IME: evitación del teclado — scroll externo + spacer dedicado
pub mod list; // F-03: lista con claves estables — reorden conserva identidad
pub mod nav; // navegación retained de páginas con scopes independientes
pub mod overlay; // M-07: overlays anclados — posicionamiento post-layout
pub mod portal;
pub mod restore; // restauración de estado temporal de interfaz (experimental)
pub mod scope; // F-01: ownership y limpieza
mod sensitivity; // P053: protección de datos sensibles en editores
pub mod show; // F-03: condicional — monta/desmonta por condición
pub mod theme; // F-05: tokens y estados del tema // M-08: portales — montaje visual fuera del contenedor lógico
pub(crate) mod tree_identity; // 2D.0: identidad de árbol compartida por los handles
pub mod ui_context; // NUI 2A: contexto de montaje — árbol + scope + padre
pub mod view_runtime;
pub mod virtual_list; // lista virtual — ventana + overscan sobre KeyedList // montaje interpretado de la IR `view!`

pub use image::{Fit, ImageBuilder, ImageHandle, ImageSource};

pub use animation::{
    Animatable, ChoreographyHandles, Scrollable, choreo, scroll_timeline, view_timeline,
};
pub use builders::container::{ContainerMountError, ForeignTree};
pub use builders::{
    Auto, ContainerBuilder, ContainerConfig, Extent, Length, LengthAuto, Percent,
    SelectableTextBuilder, TextAreaBuilder, TextBuilder, TextFieldBuilder, auto, percent,
};
pub use compose::TreeHandle;
pub use context::{ContextStore, MissingContext};
pub use controls::EditorTextStyle;
pub use controls::text_field::{InputFilter, KeyboardType, TreeChangeCallback};
pub use engine::text_edit::TextEditSnapshot;
pub use engine::tree::ScrollPolicy;
pub use engine::{
    AnimProp, Animation, AnimationEvent, AnimationEventKind, AnimationId, AnimationRange,
    AnimationRangeEndpoint, AnimationRangeName, AnimationTimeline, BackfaceVisibility, BoxShadow,
    Choreography, ChoreographyId, ClipPath, ColorSpace, CompositeOperation, Direction,
    DoubleTapHandler, DoubleTapInfo, DragHandler, DragInfo, DragPhase, Easing, FillMode, FilterFn,
    HueInterpolation, Iterations, Keyframes, OffsetPath, OffsetRotate, PinchHandler, PinchInfo,
    PinchPhase, ScrollAxis, ScrollBehavior, ScrollResult, ScrollSnapAlign, ScrollSnapStop,
    ScrollSnapStrictness, ScrollSnapType, Spring, StepPosition, Strictness, TransformStyle,
    Transition, TransitionEvent, TransitionEventKind, TransitionProp, ViewTransitionId,
    ViewTransitionOptions, ViewTransitionStyle,
};
pub use focus::EditorRef;
pub use scope::{PersistOnDismount, Scope, ScopeBindError, ScopeTreeError};
pub use ui_context::{UiContext, UiContextError, UiMountError};
pub use virtual_list::{
    VirtualList, VirtualListOptions, VirtualListSync, VirtualListSyncParams, VirtualRefine,
    VirtualViewport,
};

/// Macro declarativa `view!` (ver la documentación del crate `ui-macros`).
pub use ui_macros::{component, view};

/// Utilidades compartidas SOLO por los tests del crate.
///
/// Los `Signal` viven sobre el hub reactivo por defecto del proceso: cualquier
/// test que haga `set` + `drain` (o `drain_ui`) sobre ese hub puede consumir
/// las notificaciones pendientes de OTRO test que corra en paralelo en el
/// mismo binario. Este lock serializa todos esos tests entre módulos, no solo
/// dentro de uno (antes `compose` tenía su propio lock y `scope`/`context`
/// drenaban el hub sin él: una carrera latente).
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Mutex;
    use std::sync::MutexGuard;

    /// Lock global de los tests que tocan el hub reactivo por defecto.
    static HUB_LOCK: Mutex<()> = Mutex::new(());

    /// Toma el lock con recuperación de poison (misma política del engine).
    pub(crate) fn lock_hub() -> MutexGuard<'static, ()> {
        HUB_LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Superficie interna de apoyo a la macro [`view`].
///
/// Es `#[doc(hidden)]`: no forma parte de la API estable del crate. Existe para
/// que el código generado por `ui-macros` dependa solo de `::ui` (no de
/// `engine` ni de rutas internas de `ui`). Contiene los helpers que consume
/// la expansión de `view!`.
#[doc(hidden)]
pub mod __view {
    use std::any::Any;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::fmt;
    use std::hash::Hash;
    use std::rc::Rc;

    use engine::semantics::{SemanticInfo, SemanticRole, SemanticsHandle};
    use engine::state::Signal;
    use engine::state::binding::BindingHandle;
    use engine::taffy::Display;
    use engine::taffy::FlexDirection;
    use engine::taffy::LengthPercentageAuto;
    use engine::taffy::prelude::{auto, length};
    use engine::tree::TreeId;

    use crate::Scope;
    use crate::context::ContextStore;
    use crate::controls::button::{ButtonHandle, ButtonProps, mount_button as mount_button_raw};
    use crate::controls::checkbox::{
        CheckboxHandle, mount_checkbox_controlled, mount_checkbox_uncontrolled,
    };
    use crate::controls::editor_style::EditorTextStyle;
    use crate::controls::slider::{SliderHandle, SliderProps, mount_slider as mount_slider_raw};
    use crate::controls::switch::{SwitchHandle, mount_switch as mount_switch_raw};
    use crate::controls::text_area::{TextAreaHandle, TextAreaProps, mount_text_area_styled};
    use crate::controls::text_field::{
        TextFieldHandle, TextFieldProps, mount_text_field_styled_with_height,
    };
    use crate::list::KeyedList;
    use crate::show::Show;
    use crate::theme::Variant;
    use crate::ui_context::UiContext;

    impl<'a> UiContext<'a> {
        /// Re-presta el contexto actual para helpers de montaje generados por
        /// `view!`, tanto si la macro recibió un valor como una referencia
        /// mutable.
        #[doc(hidden)]
        pub fn with_view_context<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
            f(self)
        }
    }

    pub use engine::taffy::{AlignItems, JustifyContent};
    pub use engine::taffy::{Dimension, Style};
    pub use engine::tree::Paint;
    /// Tipos que necesita el código generado por `view!` para el registro de
    /// hot reload (mismos tipos del engine, sin exponer rutas internas).
    pub use engine::tree::{WidgetId, WidgetTree};

    /// Publica semántica inicial de una vista cuando su `ContextStore`
    /// contiene un `SemanticsHandle`. La app conserva la propiedad del store.
    #[doc(hidden)]
    pub fn describe_view_node(
        ui: &UiContext<'_>,
        id: WidgetId,
        kind: crate::hot::Kind,
        props: &[(crate::hot::PropName, crate::hot::Value)],
    ) {
        let Some(handle) = ui
            .context_store()
            .and_then(|store| store.resolve::<SemanticsHandle>().ok())
        else {
            return;
        };
        describe_node_semantics(&handle, id, kind, props);
    }

    /// Actualiza la semántica de un nodo tras aplicar sus props por hot reload.
    #[cfg(debug_assertions)]
    pub(crate) fn refresh_hot_view_node(
        context: Option<&ContextStore>,
        id: WidgetId,
        kind: crate::hot::Kind,
        props: &[(crate::hot::PropName, crate::hot::Value)],
    ) {
        let Some(handle) = context.and_then(|store| store.resolve::<SemanticsHandle>().ok()) else {
            return;
        };
        describe_node_semantics(&handle, id, kind, props);
    }

    fn describe_node_semantics(
        handle: &SemanticsHandle,
        id: WidgetId,
        kind: crate::hot::Kind,
        props: &[(crate::hot::PropName, crate::hot::Value)],
    ) {
        let value = |wanted| {
            props
                .iter()
                .find(|(prop, _)| *prop == wanted)
                .map(|(_, v)| v)
        };
        let string = |wanted| match value(wanted) {
            Some(crate::hot::Value::Str(text)) => Some(text.as_str()),
            _ => None,
        };
        let number = |wanted| match value(wanted) {
            Some(crate::hot::Value::Num(number)) if number.is_finite() => Some(*number),
            _ => None,
        };
        #[cfg(debug_assertions)]
        let previous = handle.with_store(|store| store.semantic(id).cloned());
        if kind == crate::hot::Kind::Image
            && string(crate::hot::PropName::Alt).is_none()
            && string(crate::hot::PropName::A11yLabel).is_none()
        {
            handle.with_store_mut(|store| store.clear_semantic(id));
            return;
        }
        if matches!(kind, crate::hot::Kind::Column | crate::hot::Kind::Row) {
            handle.with_store_mut(|store| {
                if let Some(label) = string(crate::hot::PropName::A11yLabel) {
                    store.set_semantic(id, SemanticInfo::new(SemanticRole::Container, label));
                } else {
                    store.clear_semantic(id);
                }
            });
            return;
        }
        let (role, label) = match kind {
            crate::hot::Kind::Button => (SemanticRole::Button, string(crate::hot::PropName::Text)),
            crate::hot::Kind::Checkbox => {
                (SemanticRole::Checkbox, string(crate::hot::PropName::Label))
            }
            crate::hot::Kind::Switch => (SemanticRole::Switch, string(crate::hot::PropName::Label)),
            crate::hot::Kind::Slider => (
                SemanticRole::Slider,
                string(crate::hot::PropName::A11yLabel).or(string(crate::hot::PropName::Label)),
            ),
            crate::hot::Kind::TextField | crate::hot::Kind::TextArea => (
                SemanticRole::TextField,
                string(crate::hot::PropName::Placeholder),
            ),
            crate::hot::Kind::Text => (SemanticRole::Text, string(crate::hot::PropName::Text)),
            crate::hot::Kind::Image => (SemanticRole::Image, string(crate::hot::PropName::Alt)),
            crate::hot::Kind::Scroll => (SemanticRole::ScrollView, None),
            crate::hot::Kind::Column | crate::hot::Kind::Row => unreachable!(),
        };
        let explicit_label = string(crate::hot::PropName::A11yLabel);
        let label = explicit_label.or(label).unwrap_or_default();
        let mut info = SemanticInfo::new(role, label);
        if kind == crate::hot::Kind::Text && explicit_label.is_none() {
            info = info.with_dynamic_label(true);
        }
        if kind == crate::hot::Kind::TextField || kind == crate::hot::Kind::TextArea {
            if let Some(placeholder) = string(crate::hot::PropName::Placeholder) {
                info = info.with_description(placeholder);
            }
            if let Some(crate::hot::Value::Str(text)) = value(crate::hot::PropName::Text) {
                info = info.with_value(text.clone());
            }
            if value(crate::hot::PropName::Secure) == Some(&crate::hot::Value::Bool(true)) {
                info = info.with_secure(true);
            }
        }
        if kind == crate::hot::Kind::Checkbox
            && let Some(crate::hot::Value::Bool(checked)) = value(crate::hot::PropName::Checked)
        {
            info = info.with_checked(*checked);
        }
        if kind == crate::hot::Kind::Switch
            && let Some(crate::hot::Value::Bool(checked)) = value(crate::hot::PropName::Checked)
        {
            info = info.with_checked(*checked);
        }
        if kind == crate::hot::Kind::Slider
            && let (Some(current), Some(min), Some(max)) = (
                number(crate::hot::PropName::Value),
                number(crate::hot::PropName::Min),
                number(crate::hot::PropName::Max),
            )
        {
            let step = number(crate::hot::PropName::Step)
                .filter(|value| *value > 0.0)
                .unwrap_or_else(|| ((max - min) / 100.0).max(0.01));
            info = info.with_numeric_range(current, min, max, step);
        }
        #[cfg(debug_assertions)]
        if let Some(previous) = previous.filter(|previous| previous.role == info.role) {
            if matches!(
                (kind, value(crate::hot::PropName::Text)),
                (
                    crate::hot::Kind::TextField | crate::hot::Kind::TextArea,
                    Some(crate::hot::Value::Bind(_)),
                )
            ) {
                info.value = previous.value.clone();
            }
            // `secure` no se pierde por un cambio visual, venga de la vista o
            // de la aplicación.
            info.secure |= previous.secure;
            if matches!(
                (kind, value(crate::hot::PropName::Checked)),
                (
                    crate::hot::Kind::Checkbox | crate::hot::Kind::Switch,
                    Some(crate::hot::Value::Bind(_)),
                )
            ) {
                info.checked = previous.checked;
            }
            if kind == crate::hot::Kind::Slider
                && matches!(
                    value(crate::hot::PropName::Value),
                    Some(crate::hot::Value::Bind(_))
                )
            {
                info.numeric_value = previous.numeric_value;
                info.min_numeric_value = previous.min_numeric_value;
                info.max_numeric_value = previous.max_numeric_value;
                info.numeric_value_step = previous.numeric_value_step;
            }
        }
        handle.with_store_mut(|store| store.set_semantic(id, info));
    }

    type FlowKey = (TreeId, WidgetId);
    type BoolFlow = Rc<RefCell<Box<dyn FnMut(&mut WidgetTree, bool)>>>;
    type ListFlow<T> = Rc<RefCell<Box<dyn FnMut(&mut WidgetTree, &Vec<T>)>>>;
    type BranchMount = Box<dyn for<'a> FnMut(&mut UiContext<'a>) -> WidgetId>;
    type SharedBranchMount = Rc<RefCell<BranchMount>>;
    type SharedOptionalBranchMount = Rc<RefCell<Option<BranchMount>>>;
    type ItemMount<T> = Box<dyn for<'a> FnMut(&mut UiContext<'a>, &T) -> WidgetId>;
    type SharedItemMount<T> = Rc<RefCell<ItemMount<T>>>;
    #[cfg(debug_assertions)]
    type ItemUpdate<T> = Box<dyn FnMut(&mut WidgetTree, WidgetId, &T)>;
    #[cfg(debug_assertions)]
    type SharedItemUpdate<T> = Rc<RefCell<ItemUpdate<T>>>;
    type KeyExtractor<T, K> = Box<dyn FnMut(&T) -> K>;
    type SharedKeyExtractor<T, K> = Rc<RefCell<KeyExtractor<T, K>>>;

    thread_local! {
        static BOOL_FLOWS: RefCell<HashMap<FlowKey, BoolFlow>> = RefCell::new(HashMap::new());
        static LIST_FLOWS: RefCell<HashMap<FlowKey, Box<dyn Any>>> = RefCell::new(HashMap::new());
    }

    /// Widgets de un `if`/`for` de `view!` entre los hijos de su contenedor.
    #[cfg(debug_assertions)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum FlowWidget {
        /// Un `if` es un solo widget.
        If,
        /// Un `for` son dos: el que contiene las filas y, detrás, este.
        ForSentinel,
    }

    #[cfg(debug_assertions)]
    pub(crate) fn flow_widget(tree: TreeId, widget: WidgetId) -> Option<FlowWidget> {
        let key = (tree, widget);
        if BOOL_FLOWS.with(|flows| flows.borrow().contains_key(&key)) {
            Some(FlowWidget::If)
        } else if LIST_FLOWS.with(|flows| flows.borrow().contains_key(&key)) {
            Some(FlowWidget::ForSentinel)
        } else {
            None
        }
    }

    fn flow_sentinel(ui: &mut UiContext<'_>) -> (WidgetId, TreeId, WidgetId) {
        let parent = ui.parent();
        let scope = ui.scope().clone();
        let tree = ui.tree_mut();
        let sentinel =
            tree.create_widget(Some(parent), flow_layout_style(Display::None), Paint::None);
        let _ = scope.own_in(tree, sentinel);
        (sentinel, tree.id(), parent)
    }

    /// Estilo neutro de los hosts de flujo: una rama/fila es una columna
    /// transparente de ancho flexible, no un flex item con mínimo intrínseco.
    ///
    /// Los hijos de `view!` pueden declarar `width: 100%`. Si el wrapper
    /// sintético conserva `min-width: auto` y la dirección Row predeterminada,
    /// ese porcentaje se resuelve contra el tamaño intrínseco y desborda el
    /// viewport aunque el padre sea una columna/scroll vertical.
    fn flow_layout_style(display: Display) -> Style {
        Style {
            display,
            flex_direction: FlexDirection::Column,
            min_size: engine::taffy::Size {
                width: LengthPercentageAuto::length(0.0),
                height: LengthPercentageAuto::auto(),
            },
            ..Style::default()
        }
    }

    fn flow_wrapper_style() -> Style {
        flow_layout_style(Display::Flex)
    }

    fn flow_list_host_style(parent: &Style) -> Style {
        Style {
            flex_direction: parent.flex_direction,
            flex_wrap: parent.flex_wrap,
            gap: parent.gap,
            align_items: parent.align_items,
            justify_content: parent.justify_content,
            min_size: engine::taffy::Size {
                width: LengthPercentageAuto::length(0.0),
                height: LengthPercentageAuto::auto(),
            },
            ..Style::default()
        }
    }

    fn apply_bool_flow(tree: &mut WidgetTree, widget: WidgetId, value: &bool) {
        let flow = BOOL_FLOWS.with(|flows| flows.borrow().get(&(tree.id(), widget)).cloned());
        if let Some(flow) = flow {
            (flow.borrow_mut())(tree, *value);
        }
    }

    fn apply_list_flow<T>(tree: &mut WidgetTree, widget: WidgetId, value: &Vec<T>)
    where
        T: Clone + Send + Sync + 'static,
    {
        let flow = LIST_FLOWS.with(|flows| {
            flows
                .borrow()
                .get(&(tree.id(), widget))
                .and_then(|flow| flow.downcast_ref::<ListFlow<T>>())
                .cloned()
        });
        if let Some(flow) = flow {
            (flow.borrow_mut())(tree, value);
        }
    }

    fn mount_flow_context<'a>(
        tree: &'a mut WidgetTree,
        scope: &Scope,
        parent: WidgetId,
        store: &'a Option<ContextStore>,
    ) -> UiContext<'a> {
        let mut context = UiContext::new(tree, scope, parent)
            .expect("el scope y el padre del bloque reactivo siguen vivos");
        if let Some(store) = store {
            context.set_context_store(store);
        }
        context
    }

    /// Monta una rama reactiva `if` como un `Show`; la señal se entrega en
    /// `drain_ui` por un binding oculto y el cuerpo se ejecuta en el hilo UI.
    pub fn mount_view_if(
        ui: &mut UiContext<'_>,
        signal: &Signal<bool>,
        then_mount: impl for<'a> FnMut(&mut UiContext<'a>) -> WidgetId + 'static,
        else_mount: Option<BranchMount>,
    ) -> WidgetId {
        let parent_scope = ui.scope().clone();
        let store = ui.context_store().cloned();
        let (sentinel, tree_id, _) = flow_sentinel(ui);
        ui.tree_mut()
            .set_style(sentinel, flow_layout_style(Display::Flex));
        let show = Rc::new(RefCell::new(Show::new(&parent_scope)));
        let then_mount: SharedBranchMount = Rc::new(RefCell::new(Box::new(then_mount)));
        let else_mount: SharedOptionalBranchMount = Rc::new(RefCell::new(else_mount));
        let flow: BoolFlow = Rc::new(RefCell::new(Box::new({
            let show = Rc::clone(&show);
            let then_mount = Rc::clone(&then_mount);
            let else_mount = Rc::clone(&else_mount);
            let store = store.clone();
            move |tree, visible| {
                let then_mount = Rc::clone(&then_mount);
                let else_mount = Rc::clone(&else_mount);
                let mount = |tree: &mut WidgetTree, branch_scope: &Scope, _| {
                    let wrapper =
                        tree.create_widget(Some(sentinel), flow_wrapper_style(), Paint::None);
                    if !branch_scope.own_in(tree, wrapper).is_ok() {
                        return WidgetId::dangling();
                    }
                    let mut context = mount_flow_context(tree, branch_scope, wrapper, &store);
                    let root = if visible {
                        (then_mount.borrow_mut())(&mut context)
                    } else if let Some(mount) = else_mount.borrow_mut().as_mut() {
                        mount(&mut context)
                    } else {
                        WidgetId::dangling()
                    };
                    if context.tree().contains(root) {
                        context.tree_mut().set_children(wrapper, &[root]);
                    }
                    wrapper
                };
                if else_mount.borrow().is_some() {
                    show.borrow_mut()
                        .set_visible(tree, false, |_, _, _| WidgetId::dangling());
                    show.borrow_mut().set_visible(tree, true, mount);
                } else {
                    show.borrow_mut().set_visible(tree, visible, mount);
                }
            }
        })));
        BOOL_FLOWS.with(|flows| {
            flows
                .borrow_mut()
                .insert((tree_id, sentinel), Rc::clone(&flow));
        });
        let _ = bind_with_at(ui.tree_mut(), sentinel, signal, apply_bool_flow);
        parent_scope.on_release(move || {
            BOOL_FLOWS.with(|flows| {
                flows.borrow_mut().remove(&(tree_id, sentinel));
            });
        });
        (flow.borrow_mut())(ui.tree_mut(), signal.get());
        sentinel
    }

    /// Variante debug de `if` que interpreta las ramas desde IR mutable.
    #[cfg(debug_assertions)]
    #[allow(clippy::too_many_arguments)] // helper interno generado por `view!`
    #[doc(hidden)]
    pub fn mount_view_if_hot(
        ui: &mut UiContext<'_>,
        signal: &Signal<bool>,
        then_template: Rc<RefCell<crate::hot::ViewNode>>,
        then_nodes: crate::hot::FlowNodeRegistry,
        then_paths: std::collections::HashSet<&'static str>,
        then_mount: impl for<'a> FnMut(&mut UiContext<'a>) -> WidgetId + 'static,
        else_template: Option<Rc<RefCell<crate::hot::ViewNode>>>,
        else_nodes: Option<crate::hot::FlowNodeRegistry>,
        else_paths: Option<std::collections::HashSet<&'static str>>,
        else_mount: Option<BranchMount>,
    ) -> (WidgetId, crate::hot::FlowHandle) {
        let parent_scope = ui.scope().clone();
        let store = ui.context_store().cloned();
        let (sentinel, tree_id, _) = flow_sentinel(ui);
        ui.tree_mut()
            .set_style(sentinel, flow_layout_style(Display::Flex));
        let show = Rc::new(RefCell::new(Show::new(&parent_scope)));
        let then_mount: SharedBranchMount = Rc::new(RefCell::new(Box::new(then_mount)));
        let else_mount: SharedOptionalBranchMount = Rc::new(RefCell::new(else_mount));
        let current_signal = Rc::new(RefCell::new(signal.clone()));
        let current_visible = Rc::new(std::cell::Cell::new(signal.get()));
        let flow: BoolFlow = Rc::new(RefCell::new(Box::new({
            let show = Rc::clone(&show);
            let then_mount = Rc::clone(&then_mount);
            let else_mount = Rc::clone(&else_mount);
            let store = store.clone();
            let current_visible = Rc::clone(&current_visible);
            move |tree, visible| {
                current_visible.set(visible);
                let then_mount = Rc::clone(&then_mount);
                let else_mount = Rc::clone(&else_mount);
                let mount = |tree: &mut WidgetTree, branch_scope: &Scope, _| {
                    let wrapper =
                        tree.create_widget(Some(sentinel), flow_wrapper_style(), Paint::None);
                    if branch_scope.own_in(tree, wrapper).is_err() {
                        return WidgetId::dangling();
                    }
                    let mut context = mount_flow_context(tree, branch_scope, wrapper, &store);
                    let root = if visible {
                        (then_mount.borrow_mut())(&mut context)
                    } else if let Some(mount) = else_mount.borrow_mut().as_mut() {
                        mount(&mut context)
                    } else {
                        WidgetId::dangling()
                    };
                    if context.tree().contains(root) {
                        context.tree_mut().set_children(wrapper, &[root]);
                    }
                    wrapper
                };
                if else_mount.borrow().is_some() {
                    show.borrow_mut()
                        .set_visible(tree, false, |_, _, _| WidgetId::dangling());
                    show.borrow_mut().set_visible(tree, true, mount);
                } else {
                    show.borrow_mut().set_visible(tree, visible, mount);
                }
            }
        })));
        BOOL_FLOWS.with(|flows| {
            flows
                .borrow_mut()
                .insert((tree_id, sentinel), Rc::clone(&flow));
        });
        let binding = Rc::new(RefCell::new(Some(bind_with_at(
            ui.tree_mut(),
            sentinel,
            signal,
            apply_bool_flow,
        ))));
        let condition_subscriptions =
            Rc::new(RefCell::new(Vec::<engine::state::Subscription>::new()));
        parent_scope.on_release(move || {
            BOOL_FLOWS.with(|flows| {
                flows.borrow_mut().remove(&(tree_id, sentinel));
            });
        });
        (flow.borrow_mut())(ui.tree_mut(), signal.get());

        let mut templates = vec![then_template];
        let mut template_nodes = vec![then_nodes];
        let mut paths = then_paths;
        if let Some(template) = else_template {
            templates.push(template);
        }
        if let Some(nodes) = else_nodes {
            template_nodes.push(nodes);
        }
        if let Some(else_paths) = else_paths {
            paths.extend(else_paths);
        }
        let remount = {
            let flow = Rc::clone(&flow);
            let show = Rc::clone(&show);
            let signal = Rc::clone(&current_signal);
            Rc::new(move |tree: &mut WidgetTree| {
                show.borrow_mut()
                    .set_visible(tree, false, |_, _, _| WidgetId::dangling());
                let visible = signal.borrow().get();
                (flow.borrow_mut())(tree, visible);
            }) as Rc<dyn Fn(&mut WidgetTree)>
        };
        let update_condition = {
            let flow = Rc::clone(&flow);
            let show = Rc::clone(&show);
            let signal = Rc::clone(&current_signal);
            let binding = Rc::clone(&binding);
            let current_visible = Rc::clone(&current_visible);
            let condition_subscriptions = Rc::clone(&condition_subscriptions);
            Rc::new(
                move |tree: &mut WidgetTree,
                      next: Signal<bool>,
                      subscriptions: Vec<engine::state::Subscription>| {
                    if let Some(previous) = binding.borrow_mut().take() {
                        previous.cancel();
                    }
                    for mut previous in condition_subscriptions.borrow_mut().drain(..) {
                        previous.cancel();
                    }
                    *signal.borrow_mut() = next.clone();
                    *condition_subscriptions.borrow_mut() = subscriptions;
                    *binding.borrow_mut() =
                        Some(bind_with_at(tree, sentinel, &next, apply_bool_flow));
                    let visible = next.get();
                    if current_visible.get() != visible {
                        show.borrow_mut()
                            .set_visible(tree, false, |_, _, _| WidgetId::dangling());
                        (flow.borrow_mut())(tree, visible);
                    }
                },
            )
                as Rc<dyn Fn(&mut WidgetTree, Signal<bool>, Vec<engine::state::Subscription>)>
        };
        (
            sentinel,
            crate::hot::FlowHandle {
                templates,
                template_nodes,
                paths,
                remount,
                update_condition: Some(update_condition),
                can_update_each: None,
                update_each: None,
            },
        )
    }

    #[derive(Clone, PartialEq, Eq, Hash)]
    struct FlowItemKey<K>(K);

    impl<K> std::fmt::Debug for FlowItemKey<K> {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("<view key>")
        }
    }

    /// Monta una lista reactiva retained con una clave estable por elemento.
    /// El host copia la dirección flex del padre y `KeyedList` reconcilia los
    /// nodos del cuerpo sin perder identidad al reordenar.
    pub fn mount_view_for<T, K>(
        ui: &mut UiContext<'_>,
        signal: &Signal<Vec<T>>,
        key_of: impl FnMut(&T) -> K + 'static,
        mount_item: impl for<'a> FnMut(&mut UiContext<'a>, &T) -> WidgetId + 'static,
    ) -> WidgetId
    where
        T: Clone + PartialEq + Send + Sync + 'static,
        K: Clone + Eq + Hash + 'static,
    {
        mount_view_list(ui, None, signal, key_of, mount_item)
    }

    /// [`mount_view_for`] con el nombre que `view!` da al `for` dentro de su
    /// vista. Sin nombre, sus filas no guardan ni reciben estado restaurado.
    pub fn mount_view_list<T, K>(
        ui: &mut UiContext<'_>,
        name: Option<&str>,
        signal: &Signal<Vec<T>>,
        key_of: impl FnMut(&T) -> K + 'static,
        mount_item: impl for<'a> FnMut(&mut UiContext<'a>, &T) -> WidgetId + 'static,
    ) -> WidgetId
    where
        T: Clone + PartialEq + Send + Sync + 'static,
        K: Clone + Eq + Hash + 'static,
    {
        let parent_scope = ui.scope().clone();
        let store = ui.context_store().cloned();
        let parent = ui.parent();
        let parent_style = ui.tree().style(parent).clone();
        let host = ui.tree_mut().create_widget(
            Some(parent),
            flow_list_host_style(&parent_style),
            Paint::None,
        );
        let _ = parent_scope.own_in(ui.tree(), host);
        let (sentinel, tree_id, _) = flow_sentinel(ui);
        let list = Rc::new(RefCell::new(
            KeyedList::<FlowItemKey<K>, WidgetId>::declared(&parent_scope, name, |scope, key| {
                scope.child_row(&key.0, || &key.0)
            }),
        ));
        let mount_item: SharedItemMount<T> = Rc::new(RefCell::new(Box::new(mount_item)));
        let key_of: SharedKeyExtractor<T, K> = Rc::new(RefCell::new(Box::new(key_of)));
        let flow: ListFlow<T> = Rc::new(RefCell::new(Box::new({
            let list = Rc::clone(&list);
            let mount_item = Rc::clone(&mount_item);
            let key_of = Rc::clone(&key_of);
            let store = store.clone();
            move |tree, items| {
                let mount_item = Rc::clone(&mount_item);
                let store = store.clone();
                list.borrow_mut().set_items(
                    tree,
                    host,
                    items,
                    |item| FlowItemKey((key_of.borrow_mut())(item)),
                    move |tree, scope, parent, _key, item| {
                        let mut context =
                            mount_flow_context(tree, scope, parent.expect("list parent"), &store);
                        (mount_item.borrow_mut())(&mut context, item)
                    },
                    |_tree, _root, _item| {},
                );
            }
        })));
        LIST_FLOWS.with(|flows| {
            flows
                .borrow_mut()
                .insert((tree_id, sentinel), Box::new(Rc::clone(&flow)));
        });
        let _ = bind_with_at(ui.tree_mut(), sentinel, signal, apply_list_flow::<T>);
        parent_scope.on_release(move || {
            LIST_FLOWS.with(|flows| {
                flows.borrow_mut().remove(&(tree_id, sentinel));
            });
        });
        (flow.borrow_mut())(ui.tree_mut(), &signal.get());
        host
    }

    /// Variante debug de `mount_view_for` cuyo cuerpo se interpreta desde la
    /// plantilla mutable. La versión release sigue usando la expansión normal.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn mount_view_for_hot<T, K>(
        ui: &mut UiContext<'_>,
        name: Option<&str>,
        signal: &Signal<Vec<T>>,
        key_of: impl FnMut(&T) -> K + 'static,
        template: Rc<RefCell<crate::hot::ViewNode>>,
        nodes: crate::hot::FlowNodeRegistry,
        paths: std::collections::HashSet<&'static str>,
        mount_item: impl for<'a> FnMut(&mut UiContext<'a>, &T) -> WidgetId + 'static,
        update_item: impl FnMut(&mut WidgetTree, WidgetId, &T) + 'static,
    ) -> (WidgetId, crate::hot::FlowHandle)
    where
        T: Clone + PartialEq + Send + Sync + 'static,
        K: Clone + Eq + Hash + 'static,
    {
        let parent_scope = ui.scope().clone();
        let store = ui.context_store().cloned();
        let parent = ui.parent();
        let parent_style = ui.tree().style(parent).clone();
        let host = ui.tree_mut().create_widget(
            Some(parent),
            flow_list_host_style(&parent_style),
            Paint::None,
        );
        let _ = parent_scope.own_in(ui.tree(), host);
        let (sentinel, tree_id, _) = flow_sentinel(ui);
        let list = Rc::new(RefCell::new(
            KeyedList::<FlowItemKey<K>, WidgetId>::declared(&parent_scope, name, |scope, key| {
                scope.child_row(&key.0, || &key.0)
            }),
        ));
        let latest = Rc::new(RefCell::new(signal.get()));
        let key_of: SharedKeyExtractor<T, K> = Rc::new(RefCell::new(Box::new(key_of)));
        let mount_item: SharedItemMount<T> = Rc::new(RefCell::new(Box::new(mount_item)));
        let update_item: SharedItemUpdate<T> = Rc::new(RefCell::new(Box::new(update_item)));

        let update = {
            let list = Rc::clone(&list);
            let latest = Rc::clone(&latest);
            let key_of = Rc::clone(&key_of);
            let mount_item = Rc::clone(&mount_item);
            let update_item = Rc::clone(&update_item);
            let store = store.clone();
            move |tree: &mut WidgetTree, items: &[T]| {
                *latest.borrow_mut() = items.to_vec();
                let mount_item = Rc::clone(&mount_item);
                let update_item = Rc::clone(&update_item);
                let store = store.clone();
                list.borrow_mut().set_items(
                    tree,
                    host,
                    items,
                    |item| FlowItemKey((key_of.borrow_mut())(item)),
                    move |tree, scope, row_parent, _key, item| {
                        let Some(row_parent) = row_parent else {
                            return WidgetId::dangling();
                        };
                        let wrapper =
                            tree.create_widget(Some(row_parent), flow_wrapper_style(), Paint::None);
                        if scope.own_in(tree, wrapper).is_err() {
                            return WidgetId::dangling();
                        }
                        let mut context = mount_flow_context(tree, scope, wrapper, &store);
                        let root = (mount_item.borrow_mut())(&mut context, item);
                        if context.tree().contains(root) {
                            context.tree_mut().set_children(wrapper, &[root]);
                        }
                        wrapper
                    },
                    move |tree, root, item| {
                        (update_item.borrow_mut())(tree, *root, item);
                    },
                );
            }
        };
        let flow: ListFlow<T> = Rc::new(RefCell::new(Box::new({
            let update = Rc::new(RefCell::new(update));
            move |tree, items| (update.borrow_mut())(tree, items)
        })));
        LIST_FLOWS.with(|flows| {
            flows
                .borrow_mut()
                .insert((tree_id, sentinel), Box::new(Rc::clone(&flow)));
        });
        let binding = Rc::new(RefCell::new(Some(bind_with_at(
            ui.tree_mut(),
            sentinel,
            signal,
            apply_list_flow::<T>,
        ))));
        let binding_for_cleanup = Rc::clone(&binding);
        parent_scope.on_release(move || {
            if let Some(binding) = binding_for_cleanup.borrow_mut().take() {
                binding.cancel();
            }
            LIST_FLOWS.with(|flows| {
                flows.borrow_mut().remove(&(tree_id, sentinel));
            });
        });
        (flow.borrow_mut())(ui.tree_mut(), &signal.get());

        let remount = {
            let list = Rc::clone(&list);
            let latest = Rc::clone(&latest);
            let key_of = Rc::clone(&key_of);
            let mount_item = Rc::clone(&mount_item);
            let update_item = Rc::clone(&update_item);
            let store = store.clone();
            Rc::new(move |tree: &mut WidgetTree| {
                // Vaciar primero obliga a KeyedList a desmontar todas las filas.
                let empty: Vec<T> = Vec::new();
                list.borrow_mut().set_items(
                    tree,
                    host,
                    &empty,
                    |item| FlowItemKey((key_of.borrow_mut())(item)),
                    |_tree, _scope, _parent, _key, _item| WidgetId::dangling(),
                    |_tree, _root, _item| {},
                );
                let items = latest.borrow().clone();
                let mount_item = Rc::clone(&mount_item);
                let update_item = Rc::clone(&update_item);
                let store = store.clone();
                list.borrow_mut().set_items(
                    tree,
                    host,
                    &items,
                    |item| FlowItemKey((key_of.borrow_mut())(item)),
                    move |tree, scope, row_parent, _key, item| {
                        let Some(row_parent) = row_parent else {
                            return WidgetId::dangling();
                        };
                        let wrapper =
                            tree.create_widget(Some(row_parent), flow_wrapper_style(), Paint::None);
                        if scope.own_in(tree, wrapper).is_err() {
                            return WidgetId::dangling();
                        }
                        let mut context = mount_flow_context(tree, scope, wrapper, &store);
                        let root = (mount_item.borrow_mut())(&mut context, item);
                        if context.tree().contains(root) {
                            context.tree_mut().set_children(wrapper, &[root]);
                        }
                        wrapper
                    },
                    move |tree, root, item| {
                        (update_item.borrow_mut())(tree, *root, item);
                    },
                );
            }) as Rc<dyn Fn(&mut WidgetTree)>
        };
        let can_update_each: crate::hot::FlowEachSupports =
            Rc::new(|candidate| candidate.is::<Signal<Vec<T>>>());
        let update_each = {
            let binding = Rc::clone(&binding);
            let flow = Rc::clone(&flow);
            let list = Rc::clone(&list);
            let key_of = Rc::clone(&key_of);
            Rc::new(
                move |tree: &mut WidgetTree, candidate: &dyn std::any::Any| {
                    let Some(next) = candidate.downcast_ref::<Signal<Vec<T>>>().cloned() else {
                        return false;
                    };
                    if let Some(previous) = binding.borrow_mut().take() {
                        previous.cancel();
                    }
                    // Es otra colección: sus filas no son las anteriores
                    // aunque repitan las claves.
                    list.borrow_mut().set_items(
                        tree,
                        host,
                        &[],
                        |item| FlowItemKey((key_of.borrow_mut())(item)),
                        |_tree, _scope, _parent, _key, _item| WidgetId::dangling(),
                        |_tree, _root, _item| {},
                    );
                    *binding.borrow_mut() =
                        Some(bind_with_at(tree, sentinel, &next, apply_list_flow::<T>));
                    (flow.borrow_mut())(tree, &next.get());
                    true
                },
            ) as crate::hot::FlowEachUpdate
        };
        let handle = crate::hot::FlowHandle {
            templates: vec![template],
            template_nodes: vec![nodes],
            paths,
            remount,
            update_condition: None,
            can_update_each: Some(can_update_each),
            update_each: Some(update_each),
        };
        (host, handle)
    }

    /// Decodifica `0xRRGGBB` + alfa a RGBA sRGB (reexport de `engine`).
    pub use engine::color::srgb_rgba_from_hex;

    /// Texto inicial de una prop `bind(<ruta>)`.
    pub fn signal_text<T>(signal: &Signal<T>) -> String
    where
        T: fmt::Display + Clone + PartialEq + Send + Sync + 'static,
    {
        signal.get().to_string()
    }

    /// Vincula el texto de `widget` a `signal` (ver `engine::state::binding`).
    ///
    /// El [`BindingHandle`] devuelto puede descartarse: por contrato del
    /// engine el binding vive mientras el nodo siga en el árbol.
    pub fn bind_text<T>(
        ui: &mut UiContext<'_>,
        widget: WidgetId,
        signal: &Signal<T>,
    ) -> BindingHandle
    where
        T: fmt::Display + Clone + PartialEq + Send + Sync + 'static,
    {
        engine::state::binding::bind_text(ui.tree_mut(), widget, signal)
    }

    /// Variante sin [`UiContext`] para el registro de hot reload: vincula
    /// `widget` a `signal` directamente sobre el árbol.
    pub fn bind_text_at<T>(
        tree: &mut engine::tree::WidgetTree,
        widget: WidgetId,
        signal: &Signal<T>,
    ) where
        T: fmt::Display + Clone + PartialEq + Send + Sync + 'static,
    {
        let _ = engine::state::binding::bind_text(tree, widget, signal);
    }

    /// Binding genérico para los valores internos de controles retenidos.
    pub fn bind_with_at<T>(
        tree: &mut engine::tree::WidgetTree,
        widget: WidgetId,
        signal: &Signal<T>,
        apply: fn(&mut engine::tree::WidgetTree, WidgetId, &T),
    ) -> BindingHandle
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        engine::state::binding::bind_with(tree, widget, signal, apply)
    }

    /// Monta un botón bajo el contexto actual.
    ///
    /// Usa el [`ContextStore`] heredado del [`UiContext`]; si no hay, monta
    /// contra un store vacío (el control cae a `Theme::light`). La variante es
    /// la por defecto del control (`Neutral`).
    pub fn mount_button(
        ui: &mut UiContext<'_>,
        label: impl Into<String>,
        on_activate: Option<Box<dyn FnMut()>>,
    ) -> ButtonHandle {
        let props = ButtonProps {
            label: label.into(),
            variant: Variant::Neutral,
            disabled: false,
            on_activate,
        };
        let scope = ui.scope().clone();
        let parent = Some(ui.parent());
        let mut handle = if let Some(store) = ui.context_store() {
            mount_button_raw(ui.tree_mut(), &scope, store, parent, props)
        } else {
            let fallback = ContextStore::new();
            mount_button_raw(ui.tree_mut(), &scope, &fallback, parent, props)
        };
        if let Some(semantics) = ui
            .context_store()
            .and_then(|store| store.resolve::<SemanticsHandle>().ok())
        {
            semantics.with_store_mut(|store| handle.describe_semantics(store));
        }
        handle
    }

    /// Monta un checkbox controlado bajo el contexto actual.
    pub fn mount_checkbox(
        ui: &mut UiContext<'_>,
        label: impl Into<String>,
        value: &Signal<bool>,
        on_change: Option<Box<dyn FnMut(bool)>>,
    ) -> CheckboxHandle {
        let scope = ui.scope().clone();
        let parent = Some(ui.parent());
        let fallback;
        let store = if let Some(store) = ui.context_store() {
            store.clone()
        } else {
            fallback = ContextStore::new();
            fallback.clone()
        };
        mount_checkbox_controlled(
            ui.tree_mut(),
            &scope,
            &store,
            parent,
            &label.into(),
            value,
            on_change,
        )
    }

    pub fn mount_checkbox_local(
        ui: &mut UiContext<'_>,
        label: impl Into<String>,
        initial: bool,
        on_change: Option<Box<dyn FnMut(bool)>>,
    ) -> CheckboxHandle {
        let scope = ui.scope().clone();
        let parent = Some(ui.parent());
        let fallback;
        let store = if let Some(store) = ui.context_store() {
            store.clone()
        } else {
            fallback = ContextStore::new();
            fallback.clone()
        };
        mount_checkbox_uncontrolled(
            ui.tree_mut(),
            &scope,
            &store,
            parent,
            &label.into(),
            initial,
            on_change,
        )
    }

    /// Monta un switch controlado bajo el contexto actual.
    pub fn mount_switch(
        ui: &mut UiContext<'_>,
        label: impl Into<String>,
        value: &Signal<bool>,
        on_change: Option<Box<dyn FnMut(bool) + 'static>>,
    ) -> SwitchHandle {
        let scope = ui.scope().clone();
        let parent = Some(ui.parent());
        let fallback;
        let store = if let Some(store) = ui.context_store() {
            store.clone()
        } else {
            fallback = ContextStore::new();
            fallback.clone()
        };
        mount_switch_raw(
            ui.tree_mut(),
            &scope,
            &store,
            parent,
            &label.into(),
            value,
            on_change,
        )
    }

    /// Monta un slider controlado bajo el contexto actual.
    pub fn mount_slider(ui: &mut UiContext<'_>, props: SliderProps) -> SliderHandle {
        let scope = ui.scope().clone();
        let parent = Some(ui.parent());
        let fallback;
        let store = if let Some(store) = ui.context_store() {
            store.clone()
        } else {
            fallback = ContextStore::new();
            fallback.clone()
        };
        mount_slider_raw(ui.tree_mut(), &scope, &store, parent, props)
    }

    /// Monta un editor de `view!` aunque el UiContext no tenga store.
    /// El store vacío vive durante el montaje; el control captura su tema.
    #[allow(clippy::too_many_arguments)]
    pub fn mount_view_text_field(
        ui: &mut UiContext<'_>,
        initial: String,
        placeholder: &str,
        on_change: Option<crate::controls::text_field::TreeChangeCallback>,
        width: Option<engine::taffy::Dimension>,
        height: Option<engine::taffy::Dimension>,
        color: Option<[f32; 4]>,
        background: Option<[f32; 4]>,
    ) -> TextFieldHandle {
        let fallback = ContextStore::new();
        let store = ui.context_store().unwrap_or(&fallback);
        let props = TextFieldProps {
            initial_value: initial,
            placeholder: placeholder.to_owned(),
            ..TextFieldProps::default()
        };
        let style = EditorTextStyle {
            text_color: color,
            ..EditorTextStyle::default()
        };
        let scope = ui.scope().clone();
        let parent = Some(ui.parent());
        let handle = mount_text_field_styled_with_height(
            ui.tree_mut(),
            &scope,
            store,
            parent,
            props,
            &style,
            None,
        );
        handle.set_on_change_with_tree(on_change);
        let parent = ui.parent();
        set_view_editor_size(ui.tree_mut(), handle.id(), parent, width, height);
        if let Some(color) = background {
            handle.set_background(ui.tree_mut(), color);
        }
        handle
    }

    /// Monta TextArea con las mismas reglas de fallback y sizing que TextField.
    #[allow(clippy::too_many_arguments)]
    pub fn mount_view_text_area(
        ui: &mut UiContext<'_>,
        initial: String,
        placeholder: &str,
        on_change: Option<crate::controls::text_field::TreeChangeCallback>,
        width: Option<engine::taffy::Dimension>,
        height: Option<engine::taffy::Dimension>,
        color: Option<[f32; 4]>,
        background: Option<[f32; 4]>,
    ) -> TextAreaHandle {
        let fallback = ContextStore::new();
        let store = ui.context_store().unwrap_or(&fallback);
        let mut props = TextAreaProps::new(initial);
        props.placeholder = placeholder.to_owned();
        let style = EditorTextStyle {
            text_color: color,
            ..EditorTextStyle::default()
        };
        let scope = ui.scope().clone();
        let parent = Some(ui.parent());
        let handle = mount_text_area_styled(ui.tree_mut(), &scope, store, parent, props, &style);
        handle.set_on_change_with_tree(on_change);
        let parent = ui.parent();
        set_view_editor_size(ui.tree_mut(), handle.id(), parent, width, height);
        if let Some(color) = background {
            ui.tree_mut().set_paint(handle.id(), Paint::Solid { color });
        }
        handle
    }

    fn set_view_editor_size(
        tree: &mut WidgetTree,
        id: WidgetId,
        parent: WidgetId,
        width: Option<Dimension>,
        height: Option<Dimension>,
    ) {
        if tree.contains(id) {
            let mut style = tree.style(id).clone();
            set_view_editor_width_style(tree, parent, width, &mut style);
            if let Some(height) = height {
                style.size.height = height;
            }
            tree.set_style(id, style);
        }
    }

    /// Configura el ancho del editor según su padre. También se usa al
    /// actualizar `width` en caliente para quitar los valores flex heredados.
    #[cfg(debug_assertions)]
    pub(crate) fn set_view_editor_width(
        tree: &mut WidgetTree,
        id: WidgetId,
        width: Option<Dimension>,
    ) {
        if !tree.contains(id) {
            return;
        }
        let parent = tree.parent(id).unwrap_or(WidgetId::dangling());
        let mut style = tree.style(id).clone();
        set_view_editor_width_style(tree, parent, width, &mut style);
        tree.set_style(id, style);
    }

    fn set_view_editor_width_style(
        tree: &WidgetTree,
        parent: WidgetId,
        width: Option<Dimension>,
        style: &mut Style,
    ) {
        if let Some(width) = width {
            // An explicit width takes precedence over the parent-aware default.
            style.size.width = width;
            style.flex_grow = 0.0;
            style.flex_shrink = 0.0;
            style.min_size.width = auto();
        } else if tree.contains(parent)
            && matches!(
                tree.style(parent).flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
        {
            // In a horizontal flex container, consume only the remaining space.
            style.size.width = auto();
            style.flex_grow = 1.0;
            style.flex_shrink = 1.0;
            style.min_size.width = length(0.0);
        } else {
            // Keep the historical stretch behavior for Column (and other parents).
            style.size.width = Dimension::percent(1.0);
            style.flex_grow = 0.0;
            style.flex_shrink = 0.0;
            style.min_size.width = auto();
        }
    }

    /// Sobrescribe el color de texto de los descendientes de un control view.
    pub fn set_view_text_color(tree: &mut WidgetTree, root: WidgetId, color: [f32; 4]) {
        let mut stack = tree.children(root).to_vec();
        while let Some(id) = stack.pop() {
            let mut paint = tree.paint(id).clone();
            if let Paint::Text {
                color: text_color, ..
            } = &mut paint
            {
                *text_color = color;
                tree.set_paint(id, paint);
            }
            stack.extend_from_slice(tree.children(id));
        }
    }
}
