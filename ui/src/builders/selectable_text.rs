//! `SelectableTextBuilder`: builder de texto estático seleccionable ligado a un
//! [`UiContext`].
//!
//! Encapsula [`SelectableTextProps`] y los overrides de [`EditorTextStyle`] sin
//! tocar el árbol. La terminal monta con [`mount_selectable_text_styled`], la
//! misma ruta del control clásico: el builder no duplica el subárbol ni los
//! gestos de selección.
//!
//! # ContextStore obligatorio
//!
//! El control resuelve el [`crate::theme::Theme`] contra el
//! [`crate::ContextStore`] del contexto (con fallback `Theme::light`). Igual que
//! el resto de builders de control, este exige que el contexto tenga uno: sin
//! store, [`SelectableTextBuilder::try_mount`] devuelve
//! [`UiContextError::MissingContextStore`] sin crear nodos.
//!
//! # Capacidades expuestas
//!
//! Todos los setters corresponden a campos REALES de [`SelectableTextProps`]:
//! `text` (constructor [`UiContext::selectable_text`]), `font_size`, `color`,
//! `padding`, `selection_color`, `wrap_anywhere` y `clipboard`. El estilo
//! aplica `font_size`, `text_color` y `selection_color`; `placeholder_color`,
//! `caret_color` y `caret_width` se ignoran porque este control no tiene
//! placeholder ni caret, así que no se exponen.
//!
//! NO hay eventos de edición: el control no tiene `on_change` ni `on_submit`.
//! El texto solo cambia con [`SelectableTextHandle::set_text`].
//!
//! # Terminales
//!
//! [`Self::mount`] devuelve `Option<SelectableTextHandle>`: aunque
//! [`SelectableTextHandle::alive`] consulta `scope.disposed()` y
//! `tree.contains`, los campos del handle son privados al control y su
//! componente exige un árbol para construirse, así que no se puede fabricar un
//! handle muerto desde fuera sin crear nodos. Ante un fallo se devuelve `None`.

use engine::taffy::AlignItems;

use crate::builders::text_field::{ExteriorLayout, MarginOp};
use crate::builders::units::{Extent, LengthAuto, percent};
use crate::controls::editor_style::EditorTextStyle;
use crate::controls::selectable_text::{
    SelectableClipboard, SelectableTextHandle, SelectableTextProps, mount_selectable_text_styled,
};
use crate::ui_context::{UiContext, UiContextError};

/// Builder de un texto seleccionable ligado a un [`UiContext`].
///
/// NADA se monta hasta [`Self::mount`]/[`Self::try_mount`].
#[must_use = "un builder no monta nada hasta llamar mount/try_mount"]
pub struct SelectableTextBuilder<'ui, 't> {
    ui: &'ui mut UiContext<'t>,
    props: SelectableTextProps,
    style: EditorTextStyle,
    layout: ExteriorLayout,
}

impl<'t> UiContext<'t> {
    /// Builder de texto seleccionable con el texto inicial y los defaults de
    /// [`SelectableTextProps`] y [`EditorTextStyle`].
    ///
    /// Requiere que el contexto transporte un [`crate::ContextStore`]; la
    /// comprobación ocurre en la terminal, sin crear nodos si falta.
    pub fn selectable_text(&mut self, text: impl Into<String>) -> SelectableTextBuilder<'_, 't> {
        SelectableTextBuilder::new(self, text)
    }
}

impl<'ui, 't> SelectableTextBuilder<'ui, 't> {
    fn new(ui: &'ui mut UiContext<'t>, text: impl Into<String>) -> Self {
        Self {
            ui,
            props: SelectableTextProps::new(text),
            style: EditorTextStyle::default(),
            layout: ExteriorLayout::default(),
        }
    }

    /// Tamaño de fuente en px lógicos (`SelectableTextProps::font_size`).
    pub fn font_size(mut self, size: f32) -> Self {
        self.props.font_size = size;
        self
    }

    /// Color RGBA sRGB del texto; reemplaza el token `Theme::on_surface`.
    pub fn color(mut self, color: [f32; 4]) -> Self {
        self.props.color = Some(color);
        self
    }

    /// Padding interior en px lógicos, aplicado en los cuatro lados.
    pub fn padding(mut self, padding: f32) -> Self {
        self.props.padding = padding;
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

    /// `flex-grow` del raíz del editor.
    pub fn grow(mut self, grow: f32) -> Self {
        self.layout.grow = Some(grow);
        self
    }

    /// `flex-shrink` del raíz del editor (D-L1). Default: 0 (el engine ya fija
    /// `flex_shrink:0`). En un padre columna, `shrink > 0` puede comprimir la
    /// altura.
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

    /// Color RGBA sRGB del rectángulo de selección; reemplaza el derivado del
    /// tema (`Theme::primary` con alpha `0.30`).
    pub fn selection_color(mut self, color: [f32; 4]) -> Self {
        self.props.selection_color = Some(color);
        self
    }

    /// Activa/desactiva `overflow-wrap: anywhere` en el nodo de texto.
    pub fn wrap_anywhere(mut self, wrap_anywhere: bool) -> Self {
        self.props.wrap_anywhere = wrap_anywhere;
        self
    }

    /// Origen del portapapeles para `Copiar` (plataforma, deshabilitado o
    /// handle compartido).
    pub fn clipboard(mut self, clipboard: SelectableClipboard) -> Self {
        self.props.clipboard = clipboard;
        self
    }

    /// Implementación ÚNICA de montaje.
    ///
    /// En error devuelve también el contexto para que las terminales no vuelvan
    /// a tocar el árbol.
    fn build(
        self,
    ) -> Result<
        (&'ui mut UiContext<'t>, SelectableTextHandle),
        (&'ui mut UiContext<'t>, UiContextError),
    > {
        let Self {
            ui,
            props,
            style,
            layout,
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
            mount_selectable_text_styled(ui.tree_mut(), &scope, store, Some(parent), props, &style);

        layout.apply(ui.tree_mut(), handle.id());

        Ok((ui, handle))
    }

    /// Monta y devuelve el handle, o `None` sin crear nodos si falla la
    /// prevalidación o falta el [`crate::ContextStore`].
    #[must_use]
    pub fn mount(self) -> Option<SelectableTextHandle> {
        self.build().ok().map(|(_, handle)| handle)
    }

    /// Monta y propaga el error (sin crear nodo si falla la prevalidación).
    pub fn try_mount(self) -> Result<SelectableTextHandle, UiContextError> {
        self.build()
            .map(|(_, handle)| handle)
            .map_err(|(_, error)| error)
    }
}

#[cfg(test)]
mod tests {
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
            width: 180.0,
            height: 300.0,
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

    /// Crear y descartar el builder no toca el árbol.
    #[test]
    fn builders_2b_st_builder_has_no_side_effects() {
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
                .selectable_text("hola")
                .font_size(18.0)
                .color([0.1, 0.2, 0.3, 1.0])
                .padding(4.0)
                .selection_color([0.2, 0.3, 0.4, 0.5])
                .wrap_anywhere(true)
                .clipboard(SelectableClipboard::Disabled);
        }

        assert_eq!(cx.tree().len(), nodes, "crear/descartar no crea nodos");
        assert_eq!(cx.tree().revision(), revision, "no hay mutaciones");
        assert_eq!(cx.tree().needs_layout(viewport()), needs_layout);
    }

    /// El builder produce el mismo subárbol (Style/Paint) que el montaje
    /// clásico con las mismas props y estilo.
    #[test]
    fn builders_2b_st_matches_classic_mount_selectable_text() {
        let store = ContextStore::new();
        let style = EditorTextStyle {
            font_size: Some(20.0),
            text_color: Some([0.2, 0.4, 0.6, 1.0]),
            selection_color: Some([0.1, 0.2, 0.3, 0.4]),
            ..EditorTextStyle::default()
        };

        let mut modern_tree = WidgetTree::new();
        let modern_root = ui_root(&mut modern_tree);
        let modern_scope = Scope::new();
        let modern = {
            let mut cx = UiContext::new(&mut modern_tree, &modern_scope, modern_root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.selectable_text("uno\ndos")
                .font_size(20.0)
                .color([0.2, 0.4, 0.6, 1.0])
                .padding(6.0)
                .selection_color([0.1, 0.2, 0.3, 0.4])
                .wrap_anywhere(true)
                .clipboard(SelectableClipboard::Disabled)
                .mount()
                .expect("montaje válido")
        };

        let mut classic_tree = WidgetTree::new();
        let classic_root = ui_root(&mut classic_tree);
        let classic_scope = Scope::new();
        let classic = mount_selectable_text_styled(
            &mut classic_tree,
            &classic_scope,
            &store,
            Some(classic_root),
            SelectableTextProps {
                text: "uno\ndos".to_string(),
                font_size: 20.0,
                color: Some([0.2, 0.4, 0.6, 1.0]),
                padding: 6.0,
                selection_color: Some([0.1, 0.2, 0.3, 0.4]),
                wrap_anywhere: true,
                clipboard: SelectableClipboard::Disabled,
            },
            &style,
        );

        let modern_snapshot = snapshot(&modern_tree, modern.id());
        let classic_snapshot = snapshot(&classic_tree, classic.id());
        assert_eq!(
            modern_snapshot, classic_snapshot,
            "mismo Paint/Style en todo el subárbol"
        );
        assert!(
            modern_snapshot.len() > 1,
            "el texto seleccionable tiene subárbol propio"
        );
    }

    /// Sin ContextStore: error tipado y cero nodos.
    #[test]
    fn builders_2b_st_missing_store_returns_error_without_nodes() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let baseline = cx.tree().len();

        assert_eq!(
            cx.selectable_text("hola").try_mount().err(),
            Some(UiContextError::MissingContextStore)
        );
        assert!(cx.selectable_text("hola").mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// Scope desmontado: error / `None`, sin nodos y sin panic.
    #[test]
    fn builders_2b_st_disposed_scope_fails_without_nodes() {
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
            cx.selectable_text("hola").try_mount().err(),
            Some(UiContextError::ScopeDisposed)
        );
        assert!(cx.selectable_text("hola").mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// Padre destruido: error / `None`, sin nodos y sin panic.
    #[test]
    fn builders_2b_st_destroyed_parent_fails_without_nodes() {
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
            cx.selectable_text("hola").try_mount().err(),
            Some(UiContextError::ParentNotFound(parent))
        );
        assert!(cx.selectable_text("hola").mount().is_none());
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// `wrap_anywhere` llega al layout real: la misma URL ocupa más alto.
    #[test]
    fn builders_2b_st_wrap_anywhere_changes_height() {
        const URL: &str = "https://example.invalid/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let store = ContextStore::new();
        let measure = |wrap_anywhere: bool| {
            let mut tree = WidgetTree::new();
            let root = ui_root(&mut tree);
            let scope = Scope::new();
            let id = {
                let mut cx = UiContext::new(&mut tree, &scope, root)
                    .expect("contexto válido")
                    .with_context_store(&store);
                cx.selectable_text(URL)
                    .padding(0.0)
                    .wrap_anywhere(wrap_anywhere)
                    .clipboard(SelectableClipboard::Disabled)
                    .mount()
                    .expect("montaje válido")
                    .id()
            };
            assert!(tree.compute_layout(root, viewport()));
            let text_id = tree.children(id)[0];
            tree.layout(text_id).expect("layout del texto").size.height
        };

        let one_line = measure(false);
        let wrapped = measure(true);
        assert!(
            wrapped > one_line,
            "wrap anywhere produce más líneas ({wrapped} > {one_line})"
        );
    }

    /// El texto con ZWJ se conserva byte a byte.
    #[test]
    fn builders_2b_st_preserves_zwj_emoji_text() {
        const EMOJI: &str = "👨\u{200d}👩\u{200d}👧 🦀";
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.selectable_text(EMOJI)
                .clipboard(SelectableClipboard::Disabled)
                .mount()
                .expect("montaje válido")
        };

        let text = handle.text();
        assert_eq!(text, EMOJI);
        assert_eq!(text.as_bytes(), EMOJI.as_bytes(), "byte a byte");
    }

    /// El dismount del scope elimina todo el subárbol del texto.
    #[test]
    fn builders_2b_st_scope_dismount_removes_subtree() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();
        let baseline = tree.len();

        let id = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.selectable_text("hola")
                .clipboard(SelectableClipboard::Disabled)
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
    fn builders_2b_st_handle_keeps_widget_id_and_apis() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let store = ContextStore::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);
            cx.selectable_text("inicial")
                .clipboard(SelectableClipboard::Disabled)
                .mount()
                .expect("montaje válido")
        };
        let id = handle.id();

        handle.set_text(&mut tree, "nuevo");
        assert_eq!(handle.id(), id, "conserva WidgetId");
        assert_eq!(handle.text(), "nuevo");
        assert!(handle.alive(&tree));
        assert!(tree.contains(id));

        handle.clear_selection(&mut tree);
        assert_eq!(handle.id(), id);
    }
}
