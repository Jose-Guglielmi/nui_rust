//! `TextAreaBuilder`: builder del área de texto multilínea ligado a un
//! [`UiContext`].
//!
//! Encapsula [`TextAreaProps`] y los overrides de [`EditorTextStyle`] sin tocar
//! el árbol. La terminal monta con [`mount_text_area_styled`], la misma ruta del
//! control clásico: el builder no duplica el subárbol ni la lógica de edición.
//!
//! # ContextStore obligatorio
//!
//! Igual que el resto de builders de control, el contexto debe transportar un
//! [`crate::ContextStore`]. Sin store, [`TextAreaBuilder::try_mount`] devuelve
//! [`UiContextError::MissingContextStore`] sin crear nodos.
//!
//! # Capacidades expuestas
//!
//! Los setters corresponden a campos REALES de [`TextAreaProps`],
//! [`EditorTextStyle`] o al estilo editable del engine:
//!
//! * props: `initial_value` ([`Self::value`]), `placeholder`,
//!   `placeholder_color`, `variant`, `width`, `height`, `height_mode`
//!   ([`Self::auto_height`], [`Self::min_height`], [`Self::max_height`]),
//!   `editable` ([`Self::editable`]/[`Self::read_only`]), `enabled`
//!   ([`Self::enabled`]/[`Self::disabled`]), `border`, `corner_radius`
//!   ([`Self::radius`]), `horizontal_padding` ([`Self::padding_x`]) y
//!   `vertical_padding` ([`Self::padding_y`]).
//! * estilo: `font_size`, `text_color`, `caret_color`, `caret_width`,
//!   `selection_color`, `weight`/`bold`, `line_height`, `text_align` y
//!   `background`; `no_border` y paddings de cero permiten quitar borde y
//!   relleno interior.
//!
//! `weight`, `line_height`, `text_align` y `background` se mantienen fuera de
//! [`EditorTextStyle`] para preservar los literales públicos completos de esa
//! estructura. No se expone `font_family` ni hay `on_submit`. En un área
//! multilínea `Enter` inserta un salto de línea salvo que [`Self::on_enter`]
//! lo consuma. El wrap está SIEMPRE activo en el engine (con
//! `overflow-wrap: anywhere` en el nodo de texto); no existe una prop para
//! desactivarlo y este builder no inventa una.
//!
//! # Modos de altura
//!
//! Los setters son secuenciales y operan sobre el MISMO `height_mode`: el
//! último que fija cotas manda.
//!
//! * [`Self::auto_height`] fija [`TextAreaHeightMode::Content`]: alto medido por
//!   el layout desde el texto envuelto, con mínimo de una línea. DESCARTA
//!   cualquier cota `min`/`max` previa (el modo `Content` no tiene cotas
//!   propias).
//! * [`Self::min_height`]/[`Self::max_height`] fijan
//!   [`TextAreaHeightMode::Auto`] (alto automático acotado con scroll vertical
//!   interno). Son acumulativos ENTRE SÍ: `min_height` conserva el `max` ya
//!   fijado y viceversa. Si el modo previo NO era `Auto` (p. ej. tras
//!   `auto_height()`), la cota no fijada arranca neutral (`min = 0`,
//!   `max = None`).
//!
//! # Eventos acumulativos
//!
//! [`Self::on_change`] ACUMULA handlers en orden de registro. En la terminal se
//! instala UN solo [`TextAreaEvents`] cuyo callback invoca a todos ellos. Sin
//! handlers no se llama a `set_events` y el control conserva sus eventos
//! vacíos. [`Self::on_enter`] recibe un snapshot y devuelve `true` para
//! consumir Enter o `false` para insertar el salto normal.
//! [`Self::on_backspace_at_start`] recibe el snapshot y consume Backspace al
//! inicio. El valor inicial NO emite `Change` (contrato de
//! [`mount_text_area_styled`]).
//!
//! # Terminales
//!
//! [`Self::mount`] devuelve `Option<TextAreaHandle>`: los campos del handle son
//! privados al control y montar con un scope desmontado sí crearía nodos, así
//! que no se puede fabricar un handle muerto desde fuera; ante un fallo se
//! devuelve `None` sin crear nada.

use engine::text::{TextAlign, TextLayoutOptions};
use engine::text_edit::TextEditSnapshot;
use engine::text_field::{BackspaceAtStartHandler, EnterInterceptor};
use engine::tree::{Border, WidgetTree};

use crate::builders::text_field::{ExteriorLayout, MarginOp};
use crate::builders::units::{Extent, LengthAuto, percent};
use crate::controls::editor_style::EditorTextStyle;
use crate::controls::text_area::{
    TextAreaChangeCallback, TextAreaEvents, TextAreaHandle, TextAreaHeightMode, TextAreaProps,
    mount_text_area_styled,
};
use crate::controls::text_field::TreeChangeCallback;
use crate::theme::Variant;
use crate::ui_context::{UiContext, UiContextError};

/// Builder de un área de texto ligada a un [`UiContext`].
///
/// NADA se monta hasta [`Self::mount`]/[`Self::try_mount`]. Los handlers de
/// cambio se acumulan y solo se conectan tras un montaje válido.
#[must_use = "un builder no monta nada hasta llamar mount/try_mount"]
pub struct TextAreaBuilder<'ui, 't> {
    ui: &'ui mut UiContext<'t>,
    props: TextAreaProps,
    style: EditorTextStyle,
    font_weight: Option<f32>,
    line_height: Option<f32>,
    text_align: TextAlign,
    background: Option<[f32; 4]>,
    layout: ExteriorLayout,
    on_change: Vec<TextAreaChangeCallback>,
    on_change_with_tree: Vec<TreeChangeCallback>,
    on_enter_intercept: Vec<EnterInterceptor>,
    on_backspace_at_start: Vec<BackspaceAtStartHandler>,
    secure: bool,
    sensitive: bool,
    linked_signals: Vec<Box<dyn FnOnce(&TextAreaHandle)>>,
    /// Nombre y modelo con que participa en la restauración.
    restore: Option<(String, Option<engine::state::Signal<String>>)>,
    restore_focus: bool,
}

impl<'t> UiContext<'t> {
    /// Builder de área de texto con los defaults de [`TextAreaProps`] y
    /// [`EditorTextStyle`].
    ///
    /// Requiere que el contexto transporte un [`crate::ContextStore`]; la
    /// comprobación ocurre en la terminal, sin crear nodos si falta.
    pub fn text_area(&mut self) -> TextAreaBuilder<'_, 't> {
        TextAreaBuilder::new(self)
    }
}

impl<'ui, 't> TextAreaBuilder<'ui, 't> {
    fn new(ui: &'ui mut UiContext<'t>) -> Self {
        Self {
            ui,
            props: TextAreaProps::new(""),
            style: EditorTextStyle::default(),
            font_weight: None,
            line_height: None,
            text_align: TextAlign::Start,
            background: None,
            layout: ExteriorLayout::default(),
            on_change: Vec::new(),
            on_change_with_tree: Vec::new(),
            on_enter_intercept: Vec::new(),
            on_backspace_at_start: Vec::new(),
            secure: false,
            sensitive: false,
            linked_signals: Vec::new(),
            restore: None,
            restore_focus: true,
        }
    }

    /// Valor inicial del editor (`TextAreaProps::initial_value`). Se normaliza
    /// a LF y no emite `Change`.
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
    /// [`crate::restore::text_area`].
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

    /// Texto de placeholder mostrado cuando el valor está vacío.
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

    /// Variante semántica del control (paridad con el resto de controles).
    pub fn variant(mut self, variant: Variant) -> Self {
        self.props.variant = variant;
        self
    }

    /// Ancho exterior: px lógicos (`280.0`) o porcentaje (`percent(50.0)`).
    ///
    /// Los px siguen viajando por `TextAreaProps::width`; además se fijan en
    /// el parche exterior para que el último `width` gane. El porcentaje solo
    /// existe en el parche (el engine no reescribe `size.width`).
    ///
    /// `props.width` solo alimenta el estilo inicial del engine. El parche
    /// exterior se aplica después del montaje y es la autoridad final sobre
    /// `size.width`.
    pub fn width(mut self, width: impl Into<Extent>) -> Self {
        let width: Extent = width.into();
        if let Extent::Absolute(px) = width {
            self.props.width = px;
        }
        self.layout.width = Some(width);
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

    /// `flex-grow` del raíz del editor.
    ///
    /// Regla TA: en un padre columna, el flex del padre puede imponer la
    /// altura y ganar sobre la altura de contenido de `Content`/`Auto`.
    pub fn grow(mut self, grow: f32) -> Self {
        self.layout.grow = Some(grow);
        self
    }

    /// `flex-shrink` del raíz del editor (D-L1). Default: 0 (el engine ya fija
    /// `flex_shrink:0`). En un padre columna, `shrink > 0` puede comprimir la
    /// altura del área.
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

    /// Alto fijo del viewport en px lógicos (solo relevante en
    /// [`TextAreaHeightMode::Fixed`]).
    pub fn height(mut self, height: f32) -> Self {
        self.props.height = height;
        self
    }

    /// Alto automático por contenido ([`TextAreaHeightMode::Content`]), con
    /// mínimo de una línea y sin cotas propias.
    ///
    /// Pasa a `Content` y DESCARTA las cotas previas fijadas con
    /// [`Self::min_height`]/[`Self::max_height`]. Un `min_height`/`max_height`
    /// posterior vuelve a `Auto` partiendo de la otra cota neutral.
    pub fn auto_height(mut self) -> Self {
        self.props.height_mode = TextAreaHeightMode::Content;
        self
    }

    /// Alto automático acotado ([`TextAreaHeightMode::Auto`]) con `min` como
    /// cota inferior (`BorderBox`).
    ///
    /// Conserva la cota superior SOLO si el modo previo ya era `Auto`; tras
    /// `auto_height()` (o desde `Fixed`) el `max` arranca en `None`. Pasa a
    /// `Auto` aunque el modo previo fuera `Content`/`Fixed`.
    pub fn min_height(mut self, min: f32) -> Self {
        let max = match self.props.height_mode {
            TextAreaHeightMode::Auto { max_height, .. } => max_height,
            _ => None,
        };
        self.props.height_mode = TextAreaHeightMode::Auto {
            min_height: min,
            max_height: max,
        };
        self
    }

    /// Alto automático acotado ([`TextAreaHeightMode::Auto`]) con `max` como
    /// cota superior (`BorderBox`, scroll vertical interno si se excede).
    ///
    /// Conserva la cota inferior SOLO si el modo previo ya era `Auto`; tras
    /// `auto_height()` (o desde `Fixed`) el `min` arranca en `0` y pasa a
    /// `Auto` aunque el modo previo fuera `Content`/`Fixed`.
    pub fn max_height(mut self, max: f32) -> Self {
        let min = match self.props.height_mode {
            TextAreaHeightMode::Auto { min_height, .. } => min_height,
            _ => 0.0,
        };
        self.props.height_mode = TextAreaHeightMode::Auto {
            min_height: min,
            max_height: Some(max),
        };
        self
    }

    /// Permite seleccionar/copiar pero no editar
    /// (`TextAreaProps::editable = false`).
    pub fn read_only(mut self) -> Self {
        self.props.editable = false;
        self
    }

    /// Fija `TextAreaProps::editable`.
    pub fn editable(mut self, editable: bool) -> Self {
        self.props.editable = editable;
        self
    }

    /// Deja el área deshabilitada (sin foco, IME ni interacción).
    pub fn disabled(mut self) -> Self {
        self.props.enabled = false;
        self
    }

    /// Fija `TextAreaProps::enabled`.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.props.enabled = enabled;
        self
    }

    /// Borde exterior uniforme del viewport.
    pub fn border(mut self, width: f32, color: [f32; 4]) -> Self {
        self.props.border = Some(Border { width, color });
        self
    }

    /// Quita el borde exterior del viewport.
    pub fn no_border(mut self) -> Self {
        self.props.border = None;
        self
    }

    /// Radio de las esquinas del viewport en px lógicos.
    pub fn radius(mut self, radius: f32) -> Self {
        self.props.corner_radius = radius;
        self
    }

    /// Padding horizontal interior en px lógicos.
    pub fn padding_x(mut self, padding: f32) -> Self {
        self.props.horizontal_padding = padding;
        self
    }

    /// Padding vertical interior en px lógicos.
    pub fn padding_y(mut self, padding: f32) -> Self {
        self.props.vertical_padding = padding;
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

    /// Acumula un handler de cambio con acceso temporal al árbol, en orden de
    /// registro. Corre después de los [`Self::on_change`] clásicos.
    pub fn on_change_with_tree(
        mut self,
        handler: impl FnMut(&mut WidgetTree, &str) + 'static,
    ) -> Self {
        self.on_change_with_tree.push(Box::new(handler));
        self
    }

    /// Intercepta Enter antes del salto multilínea. Devuelve `true` para
    /// consumirlo; `false` inserta el salto de línea normal.
    pub fn on_enter(
        mut self,
        handler: impl FnMut(&mut WidgetTree, &TextEditSnapshot) -> bool + 'static,
    ) -> Self {
        self.on_enter_intercept.push(Box::new(handler));
        self
    }

    /// Se invoca y consume Backspace cuando el caret está en cero y no hay
    /// selección, también con el área vacía.
    pub fn on_backspace_at_start(
        mut self,
        handler: impl FnMut(&mut WidgetTree, &TextEditSnapshot) + 'static,
    ) -> Self {
        self.on_backspace_at_start.push(Box::new(handler));
        self
    }

    /// Implementación ÚNICA de montaje.
    ///
    /// En error devuelve también el contexto para que las terminales no vuelvan
    /// a tocar el árbol.
    fn build(
        self,
    ) -> Result<(&'ui mut UiContext<'t>, TextAreaHandle), (&'ui mut UiContext<'t>, UiContextError)>
    {
        let Self {
            ui,
            props,
            style,
            font_weight,
            line_height,
            text_align,
            background,
            layout,
            on_change,
            on_change_with_tree,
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
        let handle =
            mount_text_area_styled(ui.tree_mut(), &scope, store, Some(parent), props, &style);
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
            let _ = crate::restore::text_area(ui, id, &handle, model.as_ref());
        }
        handle.set_text_style(
            ui.tree_mut(),
            font_weight,
            TextLayoutOptions {
                line_height,
                align: text_align,
                wrap: true,
                ..TextLayoutOptions::default()
            },
        );
        if let Some(background) = background {
            handle.set_background(ui.tree_mut(), background);
        }

        if let Some(on_change) = combine(on_change) {
            handle.set_events(TextAreaEvents {
                on_change: Some(on_change),
            });
        }
        // Cada handler conserva su entrada en la lista del slot: el control
        // decide entre handlers si el anterior desmontó/reemplazó el slot.
        for handler in on_change_with_tree {
            handle.push_on_change_with_tree(handler);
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
    #[must_use]
    pub fn mount(self) -> Option<TextAreaHandle> {
        self.build().ok().map(|(_, handle)| handle)
    }

    /// Monta y propaga el error (sin crear nodo si falla la prevalidación).
    pub fn try_mount(self) -> Result<TextAreaHandle, UiContextError> {
        self.build()
            .map(|(_, handle)| handle)
            .map_err(|(_, error)| error)
    }
}

/// Combina los handlers acumulados en UN callback que los invoca en orden.
/// `None` si la lista está vacía (no se instala `TextAreaEvents`).
fn combine(mut handlers: Vec<TextAreaChangeCallback>) -> Option<TextAreaChangeCallback> {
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
    use crate::scope::Scope;

    fn ui_root(tree: &mut WidgetTree) -> WidgetId {
        tree.create_widget(None, engine::taffy::Style::default(), Paint::None)
    }

    fn viewport() -> Size<f32> {
        Size {
            width: 600.0,
            height: 400.0,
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

    fn type_text(tree: &mut WidgetTree, handle: &TextAreaHandle, text: &str) {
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

    /// Altura medida del área tras el pipeline real de un frame.
    fn measured_height(tree: &mut WidgetTree, root: WidgetId, id: WidgetId) -> f32 {
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
        tree.layout(id).expect("layout del área").size.height
    }

    #[test]
    fn builders_2b_ta_typography_block_events_and_programmatic_caret() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let enters = Rc::new(RefCell::new(Vec::new()));
        let backspaces = Rc::new(RefCell::new(Vec::new()));
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            let enter_sink = Rc::clone(&enters);
            let backspace_sink = Rc::clone(&backspaces);
            cx.text_area()
                .value("Subtítulo")
                .placeholder("nota")
                .font_size(20.0)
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
                && content == "Subtítulo"
            {
                title_paint = Some((*font_size, *weight));
                break;
            }
            stack.extend(tree.children(id).iter().copied());
        }
        assert_eq!(title_paint, Some((20.0, Some(700.0))));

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
    fn builders_2b_ta_builder_has_no_side_effects() {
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
                .text_area()
                .value("hola")
                .placeholder("Pista")
                .width(280.0)
                .height(120.0)
                .auto_height()
                .min_height(40.0)
                .padding_y(4.0)
                .font_size(18.0)
                .on_change(|_| {});
        }

        assert_eq!(cx.tree().len(), nodes, "crear/descartar no crea nodos");
        assert_eq!(cx.tree().revision(), revision, "no hay mutaciones");
        assert_eq!(cx.tree().needs_layout(viewport()), needs_layout);
    }

    /// El builder produce el mismo subárbol (Style/Paint) que el montaje
    /// clásico con las mismas props y estilo.
    #[test]
    fn builders_2b_ta_matches_classic_mount_text_area() {
        let store = ContextStore::new();
        let style = EditorTextStyle {
            font_size: Some(16.0),
            text_color: Some([0.1, 0.2, 0.3, 1.0]),
            ..EditorTextStyle::default()
        };

        let mut modern_tree = WidgetTree::new();
        let modern_root = ui_root(&mut modern_tree);
        let modern_scope = Scope::new();
        let modern = {
            let mut cx = UiContext::new(&mut modern_tree, &modern_scope, modern_root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_area()
                .value("uno\ndos")
                .placeholder("Pista")
                .width(280.0)
                .height(120.0)
                .border(1.0, [0.0, 0.0, 0.0, 1.0])
                .radius(8.0)
                .padding_x(7.0)
                .padding_y(5.0)
                .font_size(16.0)
                .text_color([0.1, 0.2, 0.3, 1.0])
                .mount()
                .expect("montaje válido")
        };

        let mut classic_tree = WidgetTree::new();
        let classic_root = ui_root(&mut classic_tree);
        let classic_scope = Scope::new();
        let classic = mount_text_area_styled(
            &mut classic_tree,
            &classic_scope,
            &store,
            Some(classic_root),
            TextAreaProps {
                initial_value: "uno\ndos".to_string(),
                placeholder: "Pista".to_string(),
                width: 280.0,
                height: 120.0,
                border: Some(Border {
                    width: 1.0,
                    color: [0.0, 0.0, 0.0, 1.0],
                }),
                corner_radius: 8.0,
                horizontal_padding: 7.0,
                vertical_padding: 5.0,
                ..TextAreaProps::new("")
            },
            &style,
        );

        let modern_snapshot = snapshot(&modern_tree, modern.id());
        let classic_snapshot = snapshot(&classic_tree, classic.id());
        assert_eq!(
            modern_snapshot, classic_snapshot,
            "mismo Paint/Style en todo el subárbol"
        );
        assert!(modern_snapshot.len() > 1, "el área tiene subárbol propio");
    }

    /// Sin ContextStore: error tipado y cero nodos.
    #[test]
    fn builders_2b_ta_missing_store_returns_error_without_nodes() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let baseline = cx.tree().len();

        assert_eq!(
            cx.text_area().try_mount().err(),
            Some(UiContextError::MissingContextStore)
        );
        assert!(cx.text_area().mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// Scope desmontado: error / `None`, sin nodos y sin panic.
    #[test]
    fn builders_2b_ta_disposed_scope_fails_without_nodes() {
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
            cx.text_area().try_mount().err(),
            Some(UiContextError::ScopeDisposed)
        );
        assert!(cx.text_area().mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// Padre destruido: error / `None`, sin nodos y sin panic.
    #[test]
    fn builders_2b_ta_destroyed_parent_fails_without_nodes() {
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
            cx.text_area().try_mount().err(),
            Some(UiContextError::ParentNotFound(parent))
        );
        assert!(cx.text_area().mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// El valor inicial se pinta pero NO emite `Change`.
    #[test]
    fn builders_2b_ta_initial_value_does_not_emit_change() {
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
            cx.text_area()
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
    fn builders_2b_ta_on_change_accumulates_in_order() {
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
            cx.text_area()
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

    /// `auto_height` crece con el contenido multilínea tras `compute_layout`.
    #[test]
    fn builders_2b_ta_auto_height_grows_with_content() {
        let store = ContextStore::new();
        let measure = |value: &str| {
            let mut tree = WidgetTree::new();
            let root = ui_root(&mut tree);
            let scope = Scope::new();
            let id = {
                let mut cx = UiContext::new(&mut tree, &scope, root)
                    .expect("contexto válido")
                    .with_context_store(&store);
                cx.text_area()
                    .value(value)
                    .auto_height()
                    .mount()
                    .expect("montaje válido")
                    .id()
            };
            measured_height(&mut tree, root, id)
        };

        let one_line = measure("una");
        let many_lines = measure("uno\ndos\ntres\ncuatro\ncinco");
        assert!(
            many_lines > one_line,
            "el alto crece con el contenido ({many_lines} > {one_line})"
        );
    }

    /// `max_height` acota el alto automático (`Auto`) y habilita scroll interno.
    #[test]
    fn builders_2b_ta_auto_height_respects_max() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let many = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\nl11\nl12";

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_area()
                .value(many)
                .min_height(20.0)
                .max_height(90.0)
                .mount()
                .expect("montaje válido")
        };
        assert!(matches!(
            handle.height_mode(),
            TextAreaHeightMode::Auto { .. }
        ));

        let height = measured_height(&mut tree, root, handle.id());
        assert!(height <= 90.0 + 0.01, "respeta max_height ({height})");
        assert!(
            tree.scroll_max(handle.id())[1] > 0.0,
            "el exceso se recorre con scroll vertical interno"
        );
    }

    /// Los setters de altura son secuenciales sobre el mismo `height_mode`:
    /// `min`/`max` se acumulan entre sí, `auto_height` descarta cotas y una
    /// cota posterior a `auto_height` pasa a `Auto` con la otra neutral.
    #[test]
    fn builders_2b_ta_height_setter_order_is_sequential() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);

        let builder = cx.text_area().min_height(20.0).max_height(80.0);
        assert_eq!(
            builder.props.height_mode,
            TextAreaHeightMode::Auto {
                min_height: 20.0,
                max_height: Some(80.0),
            },
            "min y max se acumulan"
        );

        let builder = builder.auto_height();
        assert_eq!(
            builder.props.height_mode,
            TextAreaHeightMode::Content,
            "auto_height descarta las cotas previas"
        );

        let builder = builder.max_height(70.0);
        assert_eq!(
            builder.props.height_mode,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: Some(70.0),
            },
            "tras auto_height, max pasa a Auto con min neutral"
        );

        let builder = builder.min_height(10.0).auto_height().min_height(15.0);
        assert_eq!(
            builder.props.height_mode,
            TextAreaHeightMode::Auto {
                min_height: 15.0,
                max_height: None,
            },
            "auto_height descarta el max y el min posterior arranca sin tope"
        );
    }

    /// `read_only`/`disabled` se reflejan en el handle.
    #[test]
    fn builders_2b_ta_read_only_and_disabled_are_reflected() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let read_only = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_area().read_only().mount().expect("montaje válido")
        };
        assert!(!read_only.is_editable());
        assert!(read_only.is_enabled());

        let disabled = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_area().disabled().mount().expect("montaje válido")
        };
        assert!(!disabled.is_enabled());
    }

    /// El valor con ZWJ se conserva byte a byte.
    #[test]
    fn builders_2b_ta_preserves_zwj_emoji_value() {
        const EMOJI: &str = "👨\u{200d}👩\u{200d}👧 🦀";
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_area().value(EMOJI).mount().expect("montaje válido")
        };

        let value = handle.value(&tree);
        assert_eq!(value, EMOJI);
        assert_eq!(value.as_bytes(), EMOJI.as_bytes(), "byte a byte");
    }

    /// El dismount del scope elimina todo el subárbol del área.
    #[test]
    fn builders_2b_ta_scope_dismount_removes_subtree() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let baseline = tree.len();

        let id = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_area()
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

    /// El handle conserva su `WidgetId` tras las APIs existentes del control.
    #[test]
    fn builders_2b_ta_handle_keeps_widget_id_and_apis() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.text_area()
                .value("inicial")
                .placeholder("Pista")
                .mount()
                .expect("montaje válido")
        };
        let id = handle.id();

        handle.set_value(&mut tree, "nuevo");
        handle.set_placeholder(&mut tree, "Otra");
        assert_eq!(handle.id(), id, "conserva WidgetId");
        assert_eq!(handle.value(&tree), "nuevo");
        assert_eq!(handle.placeholder(), "Otra");
        assert!(tree.contains(id));
    }
}
