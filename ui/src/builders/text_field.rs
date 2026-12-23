//! `TextFieldBuilder`: builder de campo de texto ligado a un [`UiContext`].
//!
//! Encapsula [`TextFieldProps`] y los overrides de [`EditorTextStyle`] sin
//! tocar el árbol. La terminal monta con [`mount_text_field_styled`], que es
//! exactamente la ruta del control clásico: el builder no duplica el subárbol
//! ni la lógica de edición.
//!
//! # ContextStore obligatorio
//!
//! El control resuelve el [`Theme`] contra el [`ContextStore`] del contexto
//! (con fallback `Theme::light`). Este builder exige que el contexto tenga uno:
//! sin store, [`TextFieldBuilder::try_mount`] devuelve
//! [`UiContextError::MissingContextStore`] sin crear nodos.
//!
//! # Capacidades expuestas
//!
//! Los setters corresponden a campos REALES de [`TextFieldProps`],
//! [`EditorTextStyle`] o al estilo editable del engine:
//!
//! * props: `initial_value` ([`Self::value`]), `placeholder`,
//!   `placeholder_color`, `editable` ([`Self::editable`]/[`Self::read_only`]),
//!   `enabled` ([`Self::enabled`]/[`Self::disabled`]), `variant`, `border`,
//!   `corner_radius` ([`Self::radius`]), `horizontal_padding`
//!   ([`Self::padding_x`]) y `validator`.
//! * estilo: `font_size`, `text_color`, `caret_color`, `caret_width`,
//!   `selection_color`, `weight`/`bold`, `line_height`, `text_align` y
//!   `background`; `no_border` y `padding_x(0.0)` permiten quitar el borde y
//!   el relleno interior.
//!
//! `weight`, `line_height`, `text_align` y `background` se mantienen fuera de
//! [`EditorTextStyle`] para preservar los literales públicos completos de esa
//! estructura. No se expone `font_family`.
//!
//! # Layout exterior
//!
//! Los setters de layout (`width`, `min_width`, `max_width`, `fill_width`,
//! `height`, `grow`, `shrink`, `margin*`, `align_self`) aplican un parche de
//! [`engine::taffy::Style`] por lista blanca **una vez** tras montar el raíz:
//! clonan el Style vigente, tocan solo esos campos y lo reescriben con
//! `set_style`. Nunca exponen `padding`/`border` genéricos (siguen siendo
//! props del editor) ni `position`. `height` no usa Style: viaja por
//! [`TextFieldOpts::height`](engine::text_field::TextFieldOpts::height).
//!
//! `shrink` (D-L1) tiene default 0 (el mismo `flex_shrink:0` que fija el
//! engine). En un padre columna, un `shrink > 0` puede comprimir la altura.
//!
//! # Eventos acumulativos
//!
//! [`Self::on_change`] y [`Self::on_submit`] ACUMULAN handlers en orden de
//! registro. En la terminal se instala UN solo [`TextFieldEvents`] cuyos
//! callbacks invocan a todos los handlers acumulados, en ese orden. Si no hay
//! ninguno no se llama a `set_events` y el control conserva sus eventos
//! vacíos. [`Self::on_enter`] también acumula interceptores con snapshot:
//! `true` consume Enter y `false` continúa con Submit/Next. El handler de
//! [`Self::on_backspace_at_start`] siempre consume Backspace al inicio.
//!
//! El valor inicial NO emite `Change` (contrato de
//! [`mount_text_field_styled`]): no es una edición del usuario.
//!
//! # Terminales
//!
//! [`Self::mount`] devuelve `Option<TextFieldHandle>`: un
//! [`TextFieldHandle`] muerto no se puede fabricar desde fuera del control
//! (sus campos son privados) y el montaje con un scope desmontado sí crearía
//! nodos, así que ante un fallo se devuelve `None` sin crear nada. Es la
//! diferencia con [`crate::builders::TextBuilder`] y
//! [`crate::builders::ContainerBuilder`], que sí pueden delegar en `compose`
//! con un scope ya desmontado para producir un handle muerto.
//!
//! # Ejemplo
//!
//! ```
//! use engine::taffy::Style;
//! use engine::tree::{Paint, WidgetTree};
//! use ui::{ContextStore, Scope, UiContext};
//!
//! let mut tree = WidgetTree::new();
//! let root = tree.create_widget(None, Style::default(), Paint::None);
//! let scope = Scope::new();
//! let store = ContextStore::new();
//! let mut cx = UiContext::new(&mut tree, &scope, root)
//!     .unwrap()
//!     .with_context_store(&store);
//! let field = cx
//!     .text_field()
//!     .value("hola")
//!     .placeholder("Nombre")
//!     .mount()
//!     .expect("contexto válido");
//! assert!(cx.tree().contains(field.id()));
//! ```

use engine::taffy::AlignItems;
use engine::text::{TextAlign, TextLayoutOptions};
use engine::text_edit::TextEditSnapshot;
use engine::text_field::{BackspaceAtStartHandler, EnterInterceptor};
use engine::tree::{Border, WidgetId, WidgetTree};

use crate::builders::layout;
use crate::builders::units::{Extent, LengthAuto, percent};
use crate::controls::editor_style::EditorTextStyle;
use crate::controls::text_field::{
    ChangeCallback, InputFilter, KeyboardType, TextFieldEvents, TextFieldHandle, TextFieldProps,
    TreeChangeCallback, mount_text_field_styled_with_height,
};
use crate::theme::Variant;
use crate::ui_context::{UiContext, UiContextError};

/// Builder de un campo de texto ligado a un [`UiContext`].
///
/// NADA se monta hasta [`Self::mount`]/[`Self::try_mount`]. Los handlers de
/// eventos se acumulan y solo se conectan tras un montaje válido.
#[must_use = "un builder no monta nada hasta llamar mount/try_mount"]
pub struct TextFieldBuilder<'ui, 't> {
    ui: &'ui mut UiContext<'t>,
    props: TextFieldProps,
    style: EditorTextStyle,
    font_weight: Option<f32>,
    line_height: Option<f32>,
    text_align: TextAlign,
    background: Option<[f32; 4]>,
    height: Option<f32>,
    layout: ExteriorLayout,
    on_change: Vec<ChangeCallback>,
    on_submit: Vec<ChangeCallback>,
    on_change_with_tree: Vec<TreeChangeCallback>,
    on_submit_with_tree: Vec<TreeChangeCallback>,
    on_enter_intercept: Vec<EnterInterceptor>,
    on_backspace_at_start: Vec<BackspaceAtStartHandler>,
    secure: bool,
    sensitive: bool,
    linked_signals: Vec<Box<dyn FnOnce(&TextFieldHandle)>>,
    /// Nombre y modelo con que participa en la restauración.
    restore: Option<(String, Option<engine::state::Signal<String>>)>,
    restore_focus: bool,
}

impl<'t> UiContext<'t> {
    /// Builder de campo de texto con los defaults de [`TextFieldProps`] y
    /// [`EditorTextStyle`].
    ///
    /// Requiere que el contexto transporte un [`crate::ContextStore`]; la
    /// comprobación ocurre en la terminal, sin crear nodos si falta.
    pub fn text_field(&mut self) -> TextFieldBuilder<'_, 't> {
        TextFieldBuilder::new(self)
    }
}

impl<'ui, 't> TextFieldBuilder<'ui, 't> {
    fn new(ui: &'ui mut UiContext<'t>) -> Self {
        Self {
            ui,
            props: TextFieldProps::default(),
            style: EditorTextStyle::default(),
            font_weight: None,
            line_height: None,
            text_align: TextAlign::Start,
            background: None,
            height: None,
            layout: ExteriorLayout::default(),
            on_change: Vec::new(),
            on_submit: Vec::new(),
            on_change_with_tree: Vec::new(),
            on_submit_with_tree: Vec::new(),
            on_enter_intercept: Vec::new(),
            on_backspace_at_start: Vec::new(),
            secure: false,
            sensitive: false,
            linked_signals: Vec::new(),
            restore: None,
            restore_focus: true,
        }
    }

    /// Valor inicial del editor (`TextFieldProps::initial_value`). No emite
    /// `Change` por sí mismo: el control lo pinta antes de conectar eventos.
    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.props.initial_value = value.into();
        self
    }

    /// Contraseña: equivale a [`Self::sensitive`] y publica además semántica
    /// segura. No dibuja puntos ni cambia el teclado.
    pub fn secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    /// Contenido sensible aunque el texto siga visible: queda fuera de los
    /// mecanismos automáticos de conservación de estado, junto con las señales
    /// declaradas en [`Self::link_signal`].
    pub fn sensitive(mut self, sensitive: bool) -> Self {
        self.sensitive = sensitive;
        self
    }

    /// Guarda el borrador, el cursor y la selección con el nombre `id`, único
    /// en el scope, si la app activó la restauración. Ver
    /// [`crate::restore::text_field`].
    pub fn restore(mut self, id: impl Into<String>) -> Self {
        self.restore = Some((id.into(), None));
        self
    }

    /// `false`: la restauración no le devuelve el foco a este editor. Por
    /// defecto lo recupera si lo tenía al guardar, según
    /// [`crate::restore::FocusRestore`]. Ver [`Self::restore`].
    pub fn restore_focus(mut self, restore: bool) -> Self {
        self.restore_focus = restore;
        self
    }

    /// Como [`Self::restore`], con `model` como la señal que la app mantiene
    /// igual al texto del editor.
    pub fn restore_with(
        mut self,
        id: impl Into<String>,
        model: &engine::state::Signal<String>,
    ) -> Self {
        self.restore = Some((id.into(), Some(model.clone())));
        self
    }

    /// Declara la señal que recibe el texto de este editor, para que herede su
    /// protección. No crea un binding: solo describe la relación que la app ya
    /// establece en `on_change`.
    pub fn link_signal<T>(mut self, signal: &engine::state::Signal<T>) -> Self
    where
        T: Clone + PartialEq + Send + Sync + 'static,
    {
        let signal = signal.clone();
        self.linked_signals
            .push(Box::new(move |handle| handle.link_signal(&signal)));
        self
    }

    /// Texto de placeholder (también nombre accesible v1 del control).
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.props.placeholder = placeholder.into();
        self
    }

    /// Color RGBA sRGB del placeholder.
    pub fn placeholder_color(mut self, color: [f32; 4]) -> Self {
        self.props.placeholder_color = Some(color);
        self
    }

    /// Peso tipográfico CSS (400 regular, 700 negrita).
    pub fn weight(mut self, weight: f32) -> Self {
        self.font_weight = Some(weight);
        self
    }

    /// Atajo de peso negrita.
    pub fn bold(self) -> Self {
        self.weight(700.0)
    }

    /// Interlineado como múltiplo positivo del tamaño de fuente.
    pub fn line_height(mut self, line_height: f32) -> Self {
        self.line_height = Some(line_height);
        self
    }

    /// Alineación horizontal del texto.
    pub fn text_align(mut self, align: TextAlign) -> Self {
        self.text_align = align;
        self
    }

    /// Fondo RGBA sRGB, igual con y sin foco.
    pub fn background(mut self, color: [f32; 4]) -> Self {
        self.background = Some(color);
        self
    }

    /// Permite seleccionar/copiar pero no editar (`TextFieldProps::editable =
    /// false`).
    pub fn read_only(mut self) -> Self {
        self.props.editable = false;
        self
    }

    /// Fija `TextFieldProps::editable`.
    pub fn editable(mut self, editable: bool) -> Self {
        self.props.editable = editable;
        self
    }

    /// Deja el campo deshabilitado (sin foco, IME ni interacción).
    pub fn disabled(mut self) -> Self {
        self.props.enabled = false;
        self
    }

    /// Fija `TextFieldProps::enabled`.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.props.enabled = enabled;
        self
    }

    /// Variante semántica del control (paridad F-06).
    pub fn variant(mut self, variant: Variant) -> Self {
        self.props.variant = variant;
        self
    }

    /// Tipo de teclado solicitado al IME ([`KeyboardType`]).
    ///
    /// Si se deja en [`KeyboardType::Text`], el engine lo deriva del
    /// [`Self::input_filter`] cuando el filtro es numérico.
    pub fn keyboard(mut self, keyboard: KeyboardType) -> Self {
        self.props.keyboard = keyboard;
        self
    }

    /// Filtro aplicado a cada inserción de texto ([`InputFilter`]).
    ///
    /// Afecta tecleo, commit IME, pegado y reemplazo de la selección. No muta
    /// un valor inicial ya insertado. Default [`InputFilter::None`].
    pub fn input_filter(mut self, filter: InputFilter) -> Self {
        self.props.filter = filter;
        self
    }

    /// Borde exterior uniforme (`TextFieldProps::border`).
    pub fn border(mut self, width: f32, color: [f32; 4]) -> Self {
        self.props.border = Some(Border { width, color });
        self
    }

    /// Quita el borde exterior del editor.
    pub fn no_border(mut self) -> Self {
        self.props.border = None;
        self
    }

    /// Radio de las esquinas del fondo en px lógicos.
    pub fn radius(mut self, radius: f32) -> Self {
        self.props.corner_radius = radius;
        self
    }

    /// Padding horizontal interior en px lógicos. El control NO tiene padding
    /// vertical propio, así que no se expone.
    pub fn padding_x(mut self, padding: f32) -> Self {
        self.props.horizontal_padding = padding;
        self
    }

    /// Ancho exterior: px lógicos (`240.0`) o porcentaje (`percent(100.0)`).
    pub fn width(mut self, width: impl Into<Extent>) -> Self {
        self.layout.width = Some(width.into());
        self
    }

    /// Ancho mínimo exterior.
    pub fn min_width(mut self, width: impl Into<Extent>) -> Self {
        self.layout.min_width = Some(width.into());
        self
    }

    /// Ancho máximo exterior.
    pub fn max_width(mut self, width: impl Into<Extent>) -> Self {
        self.layout.max_width = Some(width.into());
        self
    }

    /// Atajo de `width(percent(100.0))`: ocupa todo el ancho disponible.
    pub fn fill_width(mut self) -> Self {
        self.layout.width = Some(percent(100.0).into());
        self
    }

    /// Alto exterior en px lógicos. Se aplica vía
    /// [`TextFieldOpts::height`](engine::text_field::TextFieldOpts::height),
    /// no vía Style. Default sin llamar: 40 px (sin cambio de comportamiento).
    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// `flex-grow` del raíz del editor.
    pub fn grow(mut self, grow: f32) -> Self {
        self.layout.grow = Some(grow);
        self
    }

    /// `flex-shrink` del raíz del editor (D-L1). Default: 0 (el engine ya fija
    /// `flex_shrink:0`). En un padre columna, `shrink > 0` puede comprimir la
    /// altura del campo.
    pub fn shrink(mut self, shrink: f32) -> Self {
        self.layout.shrink = Some(shrink);
        self
    }

    /// Margin exterior uniforme (admite `auto()`).
    pub fn margin(mut self, value: impl Into<LengthAuto>) -> Self {
        self.layout.margin.push(MarginOp::All(value.into()));
        self
    }

    /// Margin exterior horizontal (izquierda + derecha).
    pub fn margin_x(mut self, value: impl Into<LengthAuto>) -> Self {
        self.layout.margin.push(MarginOp::X(value.into()));
        self
    }

    /// Margin exterior vertical (arriba + abajo).
    pub fn margin_y(mut self, value: impl Into<LengthAuto>) -> Self {
        self.layout.margin.push(MarginOp::Y(value.into()));
        self
    }

    /// Margin exterior superior.
    pub fn margin_top(mut self, value: impl Into<LengthAuto>) -> Self {
        self.layout.margin.push(MarginOp::Top(value.into()));
        self
    }

    /// Margin exterior derecho.
    pub fn margin_right(mut self, value: impl Into<LengthAuto>) -> Self {
        self.layout.margin.push(MarginOp::Right(value.into()));
        self
    }

    /// Margin exterior inferior.
    pub fn margin_bottom(mut self, value: impl Into<LengthAuto>) -> Self {
        self.layout.margin.push(MarginOp::Bottom(value.into()));
        self
    }

    /// Margin exterior izquierdo.
    pub fn margin_left(mut self, value: impl Into<LengthAuto>) -> Self {
        self.layout.margin.push(MarginOp::Left(value.into()));
        self
    }

    /// Auto-alineación del raíz en el eje cruzado del padre.
    pub fn align_self(mut self, value: AlignItems) -> Self {
        self.layout.align_self = Some(value);
        self
    }

    /// Validación que corre en cada cambio de texto. Solo actualiza
    /// `TextFieldHandle::is_valid` y el tinte de error; nunca bloquea la
    /// edición.
    pub fn validator(mut self, validator: impl Fn(&str) -> bool + 'static) -> Self {
        self.props.validator = Some(Box::new(validator));
        self
    }

    /// Tamaño de fuente en px lógicos (`EditorTextStyle::font_size`).
    pub fn font_size(mut self, size: f32) -> Self {
        self.style.font_size = Some(size);
        self
    }

    /// Color RGBA sRGB del texto (`EditorTextStyle::text_color`).
    pub fn text_color(mut self, color: [f32; 4]) -> Self {
        self.style.text_color = Some(color);
        self
    }

    /// Color RGBA sRGB del caret (`EditorTextStyle::caret_color`).
    pub fn caret_color(mut self, color: [f32; 4]) -> Self {
        self.style.caret_color = Some(color);
        self
    }

    /// Ancho del caret en px lógicos (`EditorTextStyle::caret_width`).
    pub fn caret_width(mut self, width: f32) -> Self {
        self.style.caret_width = Some(width);
        self
    }

    /// Color RGBA sRGB del rectángulo de selección
    /// (`EditorTextStyle::selection_color`).
    pub fn selection_color(mut self, color: [f32; 4]) -> Self {
        self.style.selection_color = Some(color);
        self
    }

    /// Acumula un handler de cambio de texto, en orden de registro.
    pub fn on_change(mut self, handler: impl FnMut(&str) + 'static) -> Self {
        self.on_change.push(Box::new(handler));
        self
    }

    /// Acumula un handler de `Enter` (Submit), en orden de registro.
    pub fn on_submit(mut self, handler: impl FnMut(&str) + 'static) -> Self {
        self.on_submit.push(Box::new(handler));
        self
    }

    /// Acumula un handler de cambio de texto con acceso temporal al árbol, en
    /// orden de registro. Corre después de los [`Self::on_change`] clásicos.
    pub fn on_change_with_tree(
        mut self,
        handler: impl FnMut(&mut WidgetTree, &str) + 'static,
    ) -> Self {
        self.on_change_with_tree.push(Box::new(handler));
        self
    }

    /// Acumula un handler de Submit con acceso temporal al árbol, en orden de
    /// registro. Corre después de los [`Self::on_submit`] clásicos.
    pub fn on_submit_with_tree(
        mut self,
        handler: impl FnMut(&mut WidgetTree, &str) + 'static,
    ) -> Self {
        self.on_submit_with_tree.push(Box::new(handler));
        self
    }

    /// Intercepta Enter antes de `on_submit`. Devuelve `true` para consumir
    /// la tecla; `false` continúa al comportamiento Submit/Next vigente.
    pub fn on_enter(
        mut self,
        handler: impl FnMut(&mut WidgetTree, &TextEditSnapshot) -> bool + 'static,
    ) -> Self {
        self.on_enter_intercept.push(Box::new(handler));
        self
    }

    /// Se invoca y consume Backspace cuando el caret está en cero y no hay
    /// selección, también con el campo vacío.
    pub fn on_backspace_at_start(
        mut self,
        handler: impl FnMut(&mut WidgetTree, &TextEditSnapshot) + 'static,
    ) -> Self {
        self.on_backspace_at_start.push(Box::new(handler));
        self
    }

    /// Implementación ÚNICA de montaje.
    ///
    /// En error devuelve también el contexto para que las terminales no
    /// vuelvan a tocar el árbol.
    fn build(
        self,
    ) -> Result<(&'ui mut UiContext<'t>, TextFieldHandle), (&'ui mut UiContext<'t>, UiContextError)>
    {
        let Self {
            ui,
            props,
            style,
            font_weight,
            line_height,
            text_align,
            background,
            height,
            layout,
            on_change,
            on_submit,
            on_change_with_tree,
            on_submit_with_tree,
            mut on_enter_intercept,
            mut on_backspace_at_start,
            secure,
            sensitive,
            linked_signals,
            restore,
            restore_focus,
        } = self;

        let store = match ui.require_context_store() {
            Ok(store) => store,
            Err(error) => return Err((ui, error)),
        };
        if let Err(error) = ui.validate() {
            return Err((ui, error));
        }

        let parent = ui.parent();
        let scope = ui.scope().clone();
        let mut handle = mount_text_field_styled_with_height(
            ui.tree_mut(),
            &scope,
            store,
            Some(parent),
            props,
            &style,
            height,
        );
        // Antes de conectar callbacks: ninguna edición llega a la app sin la
        // protección ya aplicada.
        if secure {
            handle.mark_secure();
        } else if sensitive {
            handle.mark_sensitive();
        }
        for link in linked_signals {
            link(&handle);
        }
        // Después de proteger: el registro ya ve si es sensible.
        handle.set_restore_focus(restore_focus);
        if let Some((id, model)) = &restore {
            let _ = crate::restore::text_field(ui, id, &handle, model.as_ref());
        }
        handle.set_text_style(
            ui.tree_mut(),
            font_weight,
            TextLayoutOptions {
                line_height,
                align: text_align,
                wrap: false,
                ..TextLayoutOptions::default()
            },
        );
        if let Some(background) = background {
            handle.set_background(ui.tree_mut(), background);
        }

        let on_change = combine(on_change);
        let on_submit = combine(on_submit);
        if on_change.is_some() || on_submit.is_some() {
            handle.set_events(TextFieldEvents {
                on_change,
                on_submit,
            });
        }
        // Cada handler conserva su entrada en la lista del slot: el control
        // decide entre handlers si el anterior desmontó/reemplazó el slot.
        for handler in on_change_with_tree {
            handle.push_on_change_with_tree(handler);
        }
        for handler in on_submit_with_tree {
            handle.push_on_submit_with_tree(handler);
        }
        if !on_enter_intercept.is_empty() {
            handle.set_on_enter_intercept(Some(Box::new(move |tree, snapshot| {
                for handler in &mut on_enter_intercept {
                    if handler(tree, snapshot) {
                        return true;
                    }
                }
                false
            })));
        }
        if !on_backspace_at_start.is_empty() {
            handle.set_on_backspace_at_start(Some(Box::new(move |tree, snapshot| {
                for handler in &mut on_backspace_at_start {
                    handler(tree, snapshot);
                }
            })));
        }

        layout.apply(ui.tree_mut(), handle.id());

        Ok((ui, handle))
    }

    /// Monta y devuelve el handle, o `None` sin crear nodos si falla la
    /// prevalidación o falta el [`crate::ContextStore`].
    ///
    /// A diferencia de los builders de contenedor y texto, aquí NO se puede
    /// fabricar un [`TextFieldHandle`] muerto: sus campos son privados al
    /// control y el montaje con un scope desmontado sí crearía nodos.
    #[must_use]
    pub fn mount(self) -> Option<TextFieldHandle> {
        self.build().ok().map(|(_, handle)| handle)
    }

    /// Monta y propaga el error (sin crear nodo si falla la prevalidación).
    pub fn try_mount(self) -> Result<TextFieldHandle, UiContextError> {
        self.build()
            .map(|(_, handle)| handle)
            .map_err(|(_, error)| error)
    }
}

/// Operación de margin en orden de llamada (la última gana por campo).
#[derive(Clone, Copy)]
pub(crate) enum MarginOp {
    All(LengthAuto),
    X(LengthAuto),
    Y(LengthAuto),
    Top(LengthAuto),
    Right(LengthAuto),
    Bottom(LengthAuto),
    Left(LengthAuto),
}

/// Campos exteriores de layout que los builders de editor aplican UNA vez tras
/// el montaje (compartido por TextField, TextArea y SelectableText).
///
/// Solo guarda lo pedido: si un setter no se llama, el campo no se toca y el
/// Style previo del engine queda intacto.
#[derive(Default)]
pub(crate) struct ExteriorLayout {
    pub(crate) width: Option<Extent>,
    pub(crate) min_width: Option<Extent>,
    pub(crate) max_width: Option<Extent>,
    pub(crate) grow: Option<f32>,
    pub(crate) shrink: Option<f32>,
    pub(crate) margin: Vec<MarginOp>,
    pub(crate) align_self: Option<AlignItems>,
}

impl ExteriorLayout {
    fn is_empty(&self) -> bool {
        self.width.is_none()
            && self.min_width.is_none()
            && self.max_width.is_none()
            && self.grow.is_none()
            && self.shrink.is_none()
            && self.margin.is_empty()
            && self.align_self.is_none()
    }

    /// Parche por lista blanca: clona el Style vigente, modifica solo campos
    /// exteriores pedidos y lo reescribe con `set_style`.
    pub(crate) fn apply(self, tree: &mut WidgetTree, id: WidgetId) {
        if self.is_empty() {
            return;
        }
        if !tree.contains(id) {
            return;
        }
        let mut style = tree.style(id).clone();
        if let Some(width) = self.width {
            layout::set_width(&mut style, width);
        }
        if let Some(min_width) = self.min_width {
            layout::set_min_width(&mut style, min_width);
        }
        if let Some(max_width) = self.max_width {
            layout::set_max_width(&mut style, max_width);
        }
        if let Some(grow) = self.grow {
            layout::set_grow(&mut style, grow);
        }
        if let Some(shrink) = self.shrink {
            layout::set_shrink(&mut style, shrink);
        }
        for op in self.margin {
            match op {
                MarginOp::All(value) => layout::set_margin(&mut style, value),
                MarginOp::X(value) => layout::set_margin_x(&mut style, value),
                MarginOp::Y(value) => layout::set_margin_y(&mut style, value),
                MarginOp::Top(value) => layout::set_margin_top(&mut style, value),
                MarginOp::Right(value) => layout::set_margin_right(&mut style, value),
                MarginOp::Bottom(value) => layout::set_margin_bottom(&mut style, value),
                MarginOp::Left(value) => layout::set_margin_left(&mut style, value),
            }
        }
        if let Some(align_self) = self.align_self {
            layout::set_align_self(&mut style, align_self);
        }
        tree.set_style(id, style);
    }
}

/// Combina los handlers acumulados en UN callback que los invoca en orden.
/// `None` si la lista está vacía (no se instala `TextFieldEvents`).
fn combine(mut handlers: Vec<ChangeCallback>) -> Option<ChangeCallback> {
    if handlers.is_empty() {
        return None;
    }
    Some(Box::new(move |text: &str| {
        for handler in &mut handlers {
            handler(text);
        }
    }))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
    use engine::taffy::Size;
    use engine::tree::{Paint, WidgetId, WidgetTree};

    use super::*;
    use crate::context::ContextStore;
    use crate::controls::text_field::mount_text_field_styled;
    use crate::scope::Scope;

    fn ui_root(tree: &mut WidgetTree) -> WidgetId {
        tree.create_widget(None, engine::taffy::Style::default(), Paint::None)
    }

    fn viewport() -> Size<f32> {
        Size {
            width: 400.0,
            height: 300.0,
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

    fn type_text(tree: &mut WidgetTree, handle: &TextFieldHandle, text: &str) {
        for c in text.chars() {
            assert!(
                tree.invoke_on_key(handle.id(), &key_char(c)),
                "el carácter '{c}' debe consumirse"
            );
        }
    }

    fn snapshot(tree: &WidgetTree, root: WidgetId) -> Vec<(String, Paint)> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            out.push((format!("{:?}", tree.style(id)), tree.paint(id).clone()));
            stack.extend(tree.children(id).iter().rev().copied());
        }
        out
    }

    fn text_paint(tree: &WidgetTree, root: WidgetId, needle: &str) -> Option<(f32, [f32; 4])> {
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

    fn has_solid(tree: &WidgetTree, root: WidgetId, color: [f32; 4]) -> bool {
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
    fn builders_2b_tf_typography_block_events_and_programmatic_caret() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let enters = Rc::new(RefCell::new(Vec::new()));
        let backspaces = Rc::new(RefCell::new(Vec::new()));
        let mut handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            let enter_sink = Rc::clone(&enters);
            let backspace_sink = Rc::clone(&backspaces);
            cx.text_field()
                .value("Título")
                .placeholder("pista")
                .font_size(30.0)
                .bold()
                .line_height(1.6)
                .text_align(engine::text::TextAlign::Center)
                .background([0.0; 4])
                .on_enter(move |_tree, snapshot| {
                    enter_sink
                        .borrow_mut()
                        .push((snapshot.text.clone(), snapshot.caret));
                    true
                })
                .on_backspace_at_start(move |_tree, snapshot| {
                    backspace_sink
                        .borrow_mut()
                        .push((snapshot.text.clone(), snapshot.caret));
                })
                .mount()
                .expect("montaje válido")
        };

        let mut stack = vec![handle.id()];
        let mut title_paint = None;
        while let Some(id) = stack.pop() {
            if let Paint::Text {
                content,
                font_size,
                weight,
                ..
            } = tree.paint(id)
                && content == "Título"
            {
                title_paint = Some((*font_size, *weight));
                break;
            }
            stack.extend(tree.children(id).iter().copied());
        }
        assert_eq!(title_paint, Some((30.0, Some(700.0))));

        handle.set_text_and_caret(&mut tree, "## ", 3);
        assert_eq!(handle.value(&tree), "## ");
        assert_eq!(handle.caret(), 3);
        handle.set_selection(&mut tree, 0, 2);
        assert_eq!(handle.selection(), Some((0, 2)));
        handle.set_caret(&mut tree, 3);
        assert_eq!(handle.selection(), None);
        assert_eq!(handle.caret(), 3);

        assert!(tree.invoke_on_key(handle.id(), &key_named(EngineKey::Enter)));
        assert_eq!(*enters.borrow(), vec![("## ".to_string(), 3)]);
        handle.set_text_and_caret(&mut tree, "", 0);
        assert!(tree.invoke_on_key(handle.id(), &key_named(EngineKey::Backspace)));
        assert_eq!(*backspaces.borrow(), vec![(String::new(), 0)]);
        assert_eq!(handle.value(&tree), "");
    }

    /// Crear y descartar el builder no toca el árbol.
    #[test]
    fn builders_2b_tf_builder_has_no_side_effects() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);
        let nodes = cx.tree().len();
        let revision = cx.tree().revision();
        let needs_layout = cx.tree().needs_layout(viewport());

        {
            let _builder = cx
                .text_field()
                .value("hola")
                .placeholder("Pista")
                .font_size(18.0)
                .padding_x(4.0)
                .on_change(|_| {})
                .on_submit(|_| {});
        }

        assert_eq!(cx.tree().len(), nodes, "crear/descartar no crea nodos");
        assert_eq!(cx.tree().revision(), revision, "no hay mutaciones");
        assert_eq!(cx.tree().needs_layout(viewport()), needs_layout);
    }

    /// El builder produce el mismo subárbol (Style/Paint) que el montaje
    /// clásico con las mismas props.
    #[test]
    fn builders_2b_tf_matches_classic_mount_text_field() {
        let store = ContextStore::new();

        let mut modern_tree = WidgetTree::new();
        let modern_root = ui_root(&mut modern_tree);
        let modern_scope = Scope::new();
        let modern = {
            let mut cx = UiContext::new(&mut modern_tree, &modern_scope, modern_root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field()
                .value("hola")
                .placeholder("Pista")
                .radius(10.0)
                .padding_x(10.0)
                .mount()
                .expect("montaje válido")
        };

        let mut classic_tree = WidgetTree::new();
        let classic_root = ui_root(&mut classic_tree);
        let classic_scope = Scope::new();
        let classic = mount_text_field_styled(
            &mut classic_tree,
            &classic_scope,
            &store,
            Some(classic_root),
            TextFieldProps {
                placeholder: "Pista".to_string(),
                initial_value: "hola".to_string(),
                ..TextFieldProps::default()
            },
            &EditorTextStyle::default(),
        );

        let modern_snapshot = snapshot(&modern_tree, modern.id());
        let classic_snapshot = snapshot(&classic_tree, classic.id());
        assert_eq!(
            modern_snapshot, classic_snapshot,
            "mismo Paint/Style en todo el subárbol"
        );
        assert_eq!(
            modern_snapshot.len(),
            classic_snapshot.len(),
            "mismo número de nodos en el subárbol"
        );
        assert!(modern_snapshot.len() > 1, "el campo tiene subárbol propio");
    }

    /// Sin ContextStore: error tipado y cero nodos.
    #[test]
    fn builders_2b_tf_missing_store_returns_error_without_nodes() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let baseline = cx.tree().len();

        assert_eq!(
            cx.text_field().try_mount().err(),
            Some(UiContextError::MissingContextStore)
        );
        assert!(cx.text_field().mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// Scope desmontado: error / `None`, sin nodos y sin panic.
    #[test]
    fn builders_2b_tf_disposed_scope_fails_without_nodes() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);

        let mut doomed = scope.clone();
        doomed.dismount(cx.tree_mut());
        let baseline = cx.tree().len();

        assert_eq!(
            cx.text_field().try_mount().err(),
            Some(UiContextError::ScopeDisposed)
        );
        assert!(cx.text_field().mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// Padre destruido: error / `None`, sin nodos y sin panic.
    #[test]
    fn builders_2b_tf_destroyed_parent_fails_without_nodes() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let parent = tree.create_widget(Some(root), engine::taffy::Style::default(), Paint::None);
        let scope = Scope::new();
        let store = ContextStore::new();
        let mut cx = UiContext::new(&mut tree, &scope, parent)
            .expect("contexto válido")
            .with_context_store(&store);

        cx.tree_mut().remove(parent);
        let baseline = cx.tree().len();

        assert_eq!(
            cx.text_field().try_mount().err(),
            Some(UiContextError::ParentNotFound(parent))
        );
        assert!(cx.text_field().mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// El valor inicial se pinta pero NO emite `Change`.
    #[test]
    fn builders_2b_tf_initial_value_does_not_emit_change() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            let sink = Rc::clone(&seen);
            cx.text_field()
                .value("inicial")
                .on_change(move |text: &str| sink.borrow_mut().push(text.to_string()))
                .mount()
                .expect("montaje válido")
        };

        assert_eq!(handle.value(&tree), "inicial");
        assert!(seen.borrow().is_empty(), "el valor inicial no emite Change");
    }

    /// Dos `on_change` acumulados se invocan ambos, en orden de registro.
    #[test]
    fn builders_2b_tf_on_change_accumulates_in_order() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let order = Rc::new(RefCell::new(Vec::<u8>::new()));

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            let first = Rc::clone(&order);
            let second = Rc::clone(&order);
            cx.text_field()
                .on_change(move |_| first.borrow_mut().push(1))
                .on_change(move |_| second.borrow_mut().push(2))
                .mount()
                .expect("montaje válido")
        };

        type_text(&mut tree, &handle, "A");
        assert_eq!(*order.borrow(), vec![1u8, 2], "ambos handlers, en orden");

        type_text(&mut tree, &handle, "B");
        assert_eq!(*order.borrow(), vec![1u8, 2, 1, 2]);
    }

    /// Dos `on_submit` acumulados se invocan ambos, en orden.
    #[test]
    fn builders_2b_tf_on_submit_accumulates_in_order() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let order = Rc::new(RefCell::new(Vec::<u8>::new()));

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            let first = Rc::clone(&order);
            let second = Rc::clone(&order);
            cx.text_field()
                .value("Ana")
                .on_submit(move |_| first.borrow_mut().push(1))
                .on_submit(move |_| second.borrow_mut().push(2))
                .mount()
                .expect("montaje válido")
        };

        let enter = KeyInfo {
            key: EngineKey::Enter,
            text: None,
            modifiers: KeyModifiers::default(),
        };
        assert!(tree.invoke_on_key(handle.id(), &enter));
        assert_eq!(*order.borrow(), vec![1u8, 2], "ambos submit, en orden");
    }

    /// `read_only`/`disabled` se reflejan en el handle.
    #[test]
    fn builders_2b_tf_read_only_and_disabled_are_reflected() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let read_only = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field().read_only().mount().expect("montaje válido")
        };
        assert!(!read_only.is_editable());
        assert!(read_only.is_enabled());

        let disabled = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field().disabled().mount().expect("montaje válido")
        };
        assert!(!disabled.is_enabled());
    }

    /// `font_size` y `caret_color` llegan al subárbol.
    #[test]
    fn builders_2b_tf_applies_font_size_and_caret_color() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let caret = [0.7, 0.8, 0.9, 1.0];

        let mut handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field()
                .font_size(23.0)
                .caret_color(caret)
                .mount()
                .expect("montaje válido")
        };
        let id = handle.id();

        let (size, _) = text_paint(&tree, id, "").expect("label del campo");
        assert_eq!(size, 23.0, "font_size aplicado al label");

        handle.set_value(&mut tree, "hola");
        handle.focus(&mut tree);
        assert!(has_solid(&tree, id, caret), "caret_color aplicado");
    }

    /// El handle conserva su `WidgetId` tras `set_value` y expone las APIs
    /// existentes del control.
    #[test]
    fn builders_2b_tf_handle_keeps_widget_id_and_apis() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let mut handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field()
                .value("inicial")
                .placeholder("Pista")
                .mount()
                .expect("montaje válido")
        };
        let id = handle.id();

        handle.set_value(&mut tree, "nuevo");
        assert_eq!(handle.id(), id, "conserva WidgetId");
        assert_eq!(handle.value(&tree), "nuevo");
        assert_eq!(handle.placeholder(), "Pista");
        assert!(tree.contains(id));
    }

    /// El dismount del scope elimina todo el subárbol del campo.
    #[test]
    fn builders_2b_tf_scope_dismount_removes_subtree() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let baseline = tree.len();

        let id = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field()
                .value("hola")
                .mount()
                .expect("montaje válido")
                .id()
        };
        assert!(tree.len() > baseline);

        let mut owned = scope.clone();
        owned.dismount(&mut tree);

        assert!(!tree.contains(id));
        assert_eq!(tree.len(), baseline, "0 nodos del subárbol");
    }

    /// El valor con ZWJ se conserva byte a byte.
    #[test]
    fn builders_2b_tf_preserves_zwj_emoji_value() {
        const EMOJI: &str = "👨\u{200d}👩\u{200d}👧 🦀";
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field()
                .value(EMOJI)
                .mount()
                .expect("montaje válido")
        };

        let value = handle.value(&tree);
        assert_eq!(value, EMOJI);
        assert_eq!(value.as_bytes(), EMOJI.as_bytes(), "byte a byte");
    }

    /// Los defaults del builder coinciden con el montaje clásico.
    #[test]
    fn builders_2b_tf_defaults_match_classic_defaults() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let modern = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field().mount().expect("montaje válido")
        };

        let mut classic_tree = WidgetTree::new();
        let classic_root = ui_root(&mut classic_tree);
        let classic_scope = Scope::new();
        let classic = mount_text_field_styled(
            &mut classic_tree,
            &classic_scope,
            &store,
            Some(classic_root),
            TextFieldProps::default(),
            &EditorTextStyle::default(),
        );

        assert_eq!(
            snapshot(&tree, modern.id()),
            snapshot(&classic_tree, classic.id())
        );
    }

    /// `.keyboard()` e `.input_filter()` llegan al campo del engine montado:
    /// el filtro `Digits` descarta las letras de cada tecla ("1a2" queda "12").
    /// El engine no expone getter público del teclado en desktop, así que el
    /// montaje con `KeyboardType::Number` se valida por el efecto del filtro
    /// sobre el estado real del editor.
    #[test]
    fn builders_2b_tf_keyboard_and_filter_reach_mounted_engine_field() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_field()
                .keyboard(KeyboardType::Number)
                .input_filter(InputFilter::Digits)
                .mount()
                .expect("montaje válido")
        };

        type_text(&mut tree, &handle, "1a2");
        assert_eq!(
            handle.value(&tree),
            "12",
            "el filtro Digits llega al engine"
        );
    }
}
