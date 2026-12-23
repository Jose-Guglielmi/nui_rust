//! `TextBuilder`: builder de texto ligado a un [`UiContext`].
//!
//! Acumula contenido y tipografía sin tocar el árbol. El texto se convierte a
//! [`String`] UNA sola vez al crear el builder, de modo que el nodo no depende
//! del lifetime del texto original (`&str`, `format!()`, etc.).
//!
//! # Fuente única del contenido
//!
//! El `content` del builder es la ÚNICA fuente del texto inicial. A propósito
//! NO se expone un `.paint()`: el [`Paint::Text`] se construye en la terminal
//! a partir de `content` + tipografía, así `Paint::Text.content` y el contenido
//! no pueden divergir. Para cambiar el texto tras montar usá
//! [`TextHandle::set_text`] o [`TextHandle::bind`].
//!
//! # Sin rich text
//!
//! El builder permite configurar interlineado, alineación y truncamiento con
//! elipsis; los setters de layout (`padding`, `size`, etc.) son los mismos del
//! contenedor (macro compartida) y afectan al nodo, no a la tipografía.
//!
//! # Ejemplo
//!
//! ```
//! use engine::taffy::Style;
//! use engine::tree::{Paint, WidgetTree};
//! use ui::{Scope, UiContext};
//!
//! let mut tree = WidgetTree::new();
//! let root = tree.create_widget(None, Style::default(), Paint::None);
//! let scope = Scope::new();
//! let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
//! let label = cx
//!     .text(format!("hola {}", "mundo"))
//!     .font_size(18.0)
//!     .bold()
//!     .padding(2.0)
//!     .mount();
//! assert!(label.alive(cx.tree()));
//! drop(cx);
//! assert!(label.alive(&tree));
//! ```

use engine::semantics::{SemanticInfo, SemanticRole, SemanticsHandle};
use engine::taffy::{FlexDirection, Style};
use engine::text::{TextAlign, TextLayoutOptions};
use engine::tree::{Paint, WidgetId, WidgetTree};
use engine::{ClickHandler, ListenerId, Transition};

use crate::compose::{self, TextHandle};
use crate::scope::Scope;
use crate::ui_context::{UiContext, UiContextError};

use super::container::{PendingListener, register_listeners};
use super::layout::impl_layout_methods;

/// Builder de un nodo de texto ligado a un [`UiContext`].
///
/// NADA se monta hasta [`Self::mount`]/[`Self::try_mount`]. Los listeners se
/// acumulan y solo se registran tras un montaje válido, en orden. Si el
/// montaje falla (scope desmontado o padre destruido) el handle resultante
/// nace muerto y no se registra ningún listener.
///
/// Un builder consumido no se puede montar dos veces:
///
/// ```compile_fail
/// use engine::taffy::Style;
/// use engine::tree::{Paint, WidgetTree};
/// use ui::{Scope, UiContext};
///
/// let mut tree = WidgetTree::new();
/// let root = tree.create_widget(None, Style::default(), Paint::None);
/// let scope = Scope::new();
/// let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
/// let builder = cx.text("hola");
/// let _ = builder.mount();
/// let _ = builder.mount();
/// ```
#[must_use = "un builder no monta nada hasta llamar mount/try_mount"]
pub struct TextBuilder<'ui, 't> {
    ui: &'ui mut UiContext<'t>,
    content: String,
    font_size: f32,
    color: [f32; 4],
    family: Option<String>,
    weight: Option<f32>,
    line_height: Option<f32>,
    text_align: TextAlign,
    max_lines: Option<usize>,
    style: Style,
    transition: Option<Transition>,
    letter_spacing: Option<f32>,
    /// `view-transition-name` inicial (fase 9b).
    view_transition_name: Option<String>,
    listeners: Vec<PendingListener>,
}

impl<'t> UiContext<'t> {
    /// Builder de texto con los defaults de tipografía de [`crate::compose`].
    ///
    /// El contenido se materializa una sola vez: `format!()` se mueve sin
    /// clonar y un `&str` se copia una vez.
    pub fn text(&mut self, content: impl Into<String>) -> TextBuilder<'_, 't> {
        TextBuilder::new(self, content.into())
    }
}

impl<'ui, 't> TextBuilder<'ui, 't> {
    fn new(ui: &'ui mut UiContext<'t>, content: String) -> Self {
        Self {
            ui,
            content,
            font_size: compose::DEFAULT_TEXT_FONT_SIZE,
            color: compose::DEFAULT_TEXT_COLOR,
            family: None,
            weight: None,
            line_height: None,
            text_align: TextAlign::Start,
            max_lines: None,
            style: Style::default(),
            transition: None,
            letter_spacing: None,
            view_transition_name: None,
            listeners: Vec::new(),
        }
    }

    /// `style_mut` que consume la macro de layout.
    fn style_mut(&mut self) -> &mut Style {
        &mut self.style
    }

    impl_layout_methods!();

    /// Tamaño de fuente en px lógicos.
    pub fn font_size(mut self, value: f32) -> Self {
        self.font_size = value;
        self
    }

    /// Color RGBA sRGB del texto.
    pub fn color(mut self, value: [f32; 4]) -> Self {
        self.color = value;
        self
    }

    /// Familia tipográfica explícita (`None` = sans-serif del sistema).
    pub fn family(mut self, value: impl Into<String>) -> Self {
        self.family = Some(value.into());
        self
    }

    /// Peso CSS (100..=900; `None` = 400 regular en el engine).
    pub fn weight(mut self, value: f32) -> Self {
        self.weight = Some(value);
        self
    }

    /// Espaciado extra por glifo en px lógicos (`letter-spacing`).
    ///
    /// Se aplica al montar con [`WidgetTree::set_letter_spacing`]; cambia el
    /// shaping y el measure del texto (re-layout). Admite negativos; los no
    /// finitos se sanean a `0` en el motor.
    pub fn letter_spacing(mut self, value: f32) -> Self {
        self.letter_spacing = Some(value);
        self
    }

    /// Atajo de peso negrita (`weight(700.0)`).
    pub fn bold(self) -> Self {
        self.weight(700.0)
    }

    /// Interlineado como múltiplo positivo del tamaño de fuente.
    pub fn line_height(mut self, value: f32) -> Self {
        self.line_height = Some(value);
        self
    }

    /// Alineación horizontal de cada línea.
    pub fn text_align(mut self, value: TextAlign) -> Self {
        self.text_align = value;
        self
    }

    /// Limita el texto a `count` líneas y agrega `…` si se trunca.
    ///
    /// La decisión usa el shaping tipográfico real y no corta grafemas por la
    /// mitad. `0` equivale a desactivar el límite.
    pub fn max_lines(mut self, count: usize) -> Self {
        self.max_lines = (count > 0).then_some(count);
        self
    }

    /// `view-transition-name` inicial del texto (fase 9b).
    ///
    /// Se aplica al montar con [`WidgetTree::set_view_transition_name`]. El
    /// nombre solo lo consumen las capturas de
    /// [`WidgetTree::start_view_transition`]: no participa del layout, del paint
    /// normal ni del hit-test. El motor exige nombres ÚNICOS (un duplicado se
    /// ignora) y trata la cadena vacía como `None`.
    pub fn view_transition_name(mut self, name: impl Into<String>) -> Self {
        self.view_transition_name = Some(name.into());
        self
    }

    /// Reemplaza el [`Style`] ENTERO del nodo (no toca la tipografía).
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    /// Transición implícita que se instala en el nodo al montar.
    ///
    /// Tras el montaje, los setters públicos (width/height por `set_style`,
    /// color de texto por `set_paint`) animan solos hacia el nuevo valor. La
    /// transición se aplica DESPUÉS de los valores iniciales, así que el
    /// montaje no anima desde defaults.
    pub fn transition(mut self, transition: Transition) -> Self {
        self.transition = Some(transition);
        self
    }

    /// Acumula un handler de click (fase Observer), en orden de registro.
    pub fn on_click(mut self, handler: ClickHandler) -> Self {
        self.listeners.push(PendingListener::Click(handler));
        self
    }

    /// Acumula un registro de listener arbitrario, en orden de registro.
    pub fn listen(
        mut self,
        register: impl FnOnce(&mut WidgetTree, WidgetId) -> ListenerId + 'static,
    ) -> Self {
        self.listeners
            .push(PendingListener::Custom(Box::new(register)));
        self
    }

    /// Implementación ÚNICA de montaje.
    ///
    /// En error devuelve también el contexto para que las terminales puedan
    /// fabricar un handle muerto sin volver a tocar el árbol.
    fn build(
        self,
    ) -> Result<(&'ui mut UiContext<'t>, TextHandle), (&'ui mut UiContext<'t>, UiContextError)>
    {
        let Self {
            ui,
            content,
            font_size,
            color,
            family,
            weight,
            line_height,
            text_align,
            max_lines,
            style,
            transition,
            letter_spacing,
            view_transition_name,
            listeners,
        } = self;

        // El contenido viaja como argumento de `try_mount_text`; el paint solo
        // aporta la tipografía y `compose::mount_text` lo reescribe con ese
        // MISMO contenido (sin clonar).
        let paint = Paint::Text {
            content: String::new(),
            font_size,
            color,
            family,
            weight,
        };
        let handle = match ui.try_mount_text(content, style, paint) {
            Ok(handle) => handle,
            Err(error) => return Err((ui, error)),
        };
        ui.tree_mut().set_text_layout_options(
            handle.id(),
            TextLayoutOptions {
                line_height,
                align: text_align,
                max_lines,
                ..TextLayoutOptions::default()
            },
        );
        if let Some(semantics) = ui
            .context_store()
            .and_then(|store| store.resolve::<SemanticsHandle>().ok())
        {
            semantics.with_store_mut(|store| {
                store.set_semantic(
                    handle.id(),
                    SemanticInfo::new(SemanticRole::Text, "").with_dynamic_label(true),
                );
            });
        }

        // El espaciado se aplica antes de la transición para que el valor
        // inicial no se anime desde defaults.
        if let Some(value) = letter_spacing {
            ui.tree_mut().set_letter_spacing(handle.id(), value);
        }

        // Fase 9b: nombre de View Transition (el motor trata "" como None).
        if let Some(name) = view_transition_name {
            ui.tree_mut()
                .set_view_transition_name(handle.id(), Some(name));
        }

        // La transición se declara después del montaje: el valor inicial no se
        // anima desde defaults.
        if let Some(transition) = transition {
            ui.tree_mut().set_transition(handle.id(), transition);
        }

        // Listeners solo tras montaje válido, en orden. Si el scope se
        // desmontó entre la prevalidación y el registro, se corta sin
        // rollback (misma política que el contenedor).
        register_listeners(ui, handle.id(), listeners);
        Ok((ui, handle))
    }

    /// Monta y devuelve el handle; un fallo produce un handle MUERTO.
    #[must_use]
    pub fn mount(self) -> TextHandle {
        match self.build() {
            Ok((_, handle)) => handle,
            Err((ui, _)) => dead_text(ui.tree_mut()),
        }
    }

    /// Monta y propaga el error (sin crear nodo si falla la prevalidación).
    pub fn try_mount(self) -> Result<TextHandle, UiContextError> {
        self.build()
            .map(|(_, handle)| handle)
            .map_err(|(_, error)| error)
    }
}

/// Handle muerto con el MISMO mecanismo de 2A: un scope ya desmontado hace
/// que `compose::mount_text` retorne antes de crear el nodo.
fn dead_text(tree: &mut WidgetTree) -> TextHandle {
    let mut dead = Scope::new();
    // Scope recién creado y vivo: `bind` no puede fallar (sin vínculo previo).
    dead.bind(tree)
        .expect("el scope del handle muerto debe poder vincularse");
    dead.dismount(tree);
    compose::mount_text(
        tree,
        &dead,
        None,
        String::new(),
        Style::default(),
        Paint::None,
    )
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;
    use engine::taffy::{Dimension, Rect, Size};

    const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
    const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

    fn ui_root(tree: &mut WidgetTree) -> WidgetId {
        tree.create_widget(None, Style::default(), Paint::None)
    }

    fn viewport() -> Size<f32> {
        Size {
            width: 400.0,
            height: 300.0,
        }
    }

    fn text_parts(paint: &Paint) -> (&str, f32, [f32; 4], Option<&str>, Option<f32>) {
        match paint {
            Paint::Text {
                content,
                font_size,
                color,
                family,
                weight,
            } => (
                content.as_str(),
                *font_size,
                *color,
                family.as_deref(),
                *weight,
            ),
            other => panic!("se esperaba Paint::Text, llegó {other:?}"),
        }
    }

    #[test]
    fn builders_2b_text_builder_does_not_mutate_tree() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let nodes = cx.tree().len();
        let revision = cx.tree().revision();
        let needs_layout = cx.tree().needs_layout(viewport());
        let hits = Rc::new(Cell::new(0_u32));

        {
            let hits = Rc::clone(&hits);
            let _builder = cx
                .text("hola")
                .font_size(20.0)
                .color(RED)
                .family("Inter")
                .weight(600.0)
                .padding(4.0)
                .on_click(Box::new(move |_, _| hits.set(hits.get() + 1)));
        }

        assert_eq!(cx.tree().len(), nodes, "crear/descartar no crea nodos");
        assert_eq!(cx.tree().revision(), revision, "no hay mutaciones");
        assert_eq!(cx.tree().needs_layout(viewport()), needs_layout);
        assert!(
            !cx.tree_mut().try_invoke_on_click(root),
            "no se registraron listeners"
        );
        assert_eq!(hits.get(), 0);
    }

    #[test]
    fn builders_2b_text_matches_classic_mount_text() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let style = Style {
            size: Size {
                width: Dimension::length(120.0),
                height: Dimension::length(30.0),
            },
            padding: Rect::length(3.0),
            ..Style::default()
        };

        let modern = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("hola")
                .style(style.clone())
                .font_size(20.0)
                .color(RED)
                .family("Inter")
                .weight(600.0)
                .mount()
        };
        let classic = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.mount_text(
                "hola",
                style,
                Paint::Text {
                    content: String::new(),
                    font_size: 20.0,
                    color: RED,
                    family: Some("Inter".to_string()),
                    weight: Some(600.0),
                },
            )
        };

        assert_eq!(tree.style(modern.id()), tree.style(classic.id()));
        assert_eq!(tree.paint(modern.id()), tree.paint(classic.id()));
        assert_eq!(
            text_parts(tree.paint(modern.id())),
            ("hola", 20.0, RED, Some("Inter"), Some(600.0))
        );
        assert_eq!(tree.parent(modern.id()), Some(root));
    }

    #[test]
    fn builders_2b_text_accepts_str_and_owned_string() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let (borrowed, owned) = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            let borrowed = cx.text("literal").mount();
            let owned = cx.text(format!("contador {}", 42)).mount();
            (borrowed, owned)
        };

        assert_eq!(text_parts(tree.paint(borrowed.id())).0, "literal");
        assert_eq!(text_parts(tree.paint(owned.id())).0, "contador 42");
    }

    #[test]
    fn builders_2b_text_preserves_emoji_bytes() {
        const EMOJI: &str = "👨\u{200d}👩\u{200d}👧 🦀";
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text(EMOJI).mount()
        };

        let content = text_parts(tree.paint(handle.id())).0;
        assert_eq!(content, EMOJI);
        assert_eq!(content.as_bytes(), EMOJI.as_bytes(), "byte a byte");
    }

    #[test]
    fn builders_2b_text_defaults() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("x").mount()
        };

        assert_eq!(tree.style(handle.id()), &Style::default());
        assert_eq!(
            text_parts(tree.paint(handle.id())),
            (
                "x",
                compose::DEFAULT_TEXT_FONT_SIZE,
                compose::DEFAULT_TEXT_COLOR,
                None,
                None
            )
        );
    }

    #[test]
    fn builders_2b_text_letter_spacing_is_applied_on_mount() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("x").letter_spacing(2.5).mount()
        };

        assert_eq!(tree.letter_spacing(handle.id()), Some(2.5));
    }

    #[test]
    fn builders_9b_text_view_transition_name_is_mounted() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("x").view_transition_name("dato").mount()
        };

        assert_eq!(tree.view_transition_name(handle.id()), Some("dato"));
    }

    #[test]
    fn builders_2b_text_transition_is_mounted() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let transition = engine::Transition::all(250.0);
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("x").transition(transition.clone()).mount()
        };
        assert_eq!(tree.transition(handle.id()), Some(&transition));
    }

    #[test]
    fn builders_2b_text_last_setter_wins() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("x")
                .font_size(10.0)
                .font_size(22.0)
                .color(RED)
                .color(BLUE)
                .family("A")
                .family("B")
                .weight(300.0)
                .weight(800.0)
                .mount()
        };

        assert_eq!(
            text_parts(tree.paint(handle.id())),
            ("x", 22.0, BLUE, Some("B"), Some(800.0))
        );
    }

    #[test]
    fn builders_2b_text_bold_sets_700() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("x").bold().mount()
        };

        assert_eq!(text_parts(tree.paint(handle.id())).4, Some(700.0));
    }

    #[test]
    fn builders_2b_text_style_replaces_entire_style() {
        let replacement = Style {
            size: Size {
                width: Dimension::percent(0.5),
                height: Dimension::auto(),
            },
            padding: Rect::length(7.0),
            ..Style::default()
        };
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("x")
                .padding(1.0)
                .width(10.0)
                .style(replacement.clone())
                .mount()
        };

        assert_eq!(
            tree.style(handle.id()),
            &replacement,
            "style() descarta el layout previo"
        );
    }

    #[test]
    fn builders_2b_text_set_text_preserves_widget_id_and_typography() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.text("inicial")
                .font_size(19.0)
                .color(RED)
                .family("Mono")
                .weight(500.0)
                .mount()
        };
        let id = handle.id();

        handle.set_text(&mut tree, "nuevo");

        assert_eq!(handle.id(), id, "conserva WidgetId");
        assert!(tree.contains(id));
        assert_eq!(
            text_parts(tree.paint(id)),
            ("nuevo", 19.0, RED, Some("Mono"), Some(500.0))
        );
    }

    #[test]
    fn builders_2b_text_failed_mount_disposed_scope_is_dead() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let baseline = cx.tree().len();

        let mut doomed = scope.clone();
        doomed.dismount(cx.tree_mut());

        let registered = Rc::new(Cell::new(0_u32));
        let registered_c = Rc::clone(&registered);
        let handle = cx
            .text("x")
            .listen(move |tree, id| {
                registered_c.set(registered_c.get() + 1);
                tree.add_click_listener(id, Box::new(|_, _| {}))
            })
            .mount();

        assert_eq!(handle.id(), WidgetId::dangling(), "handle muerto");
        assert!(!handle.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline, "0 nodos nuevos");
        assert_eq!(registered.get(), 0, "0 listeners nuevos");
        assert!(cx.text("x").try_mount().is_err());
    }

    #[test]
    fn builders_2b_text_failed_mount_parent_destroyed_is_dead() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let parent = tree.create_widget(Some(root), Style::default(), Paint::None);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, parent).expect("contexto válido");

        cx.tree_mut().remove(parent);
        let baseline = cx.tree().len();

        let registered = Rc::new(Cell::new(0_u32));
        let registered_c = Rc::clone(&registered);
        let handle = cx
            .text("x")
            .listen(move |tree, id| {
                registered_c.set(registered_c.get() + 1);
                tree.add_click_listener(id, Box::new(|_, _| {}))
            })
            .mount();

        assert_eq!(handle.id(), WidgetId::dangling());
        assert!(!handle.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline, "0 nodos nuevos");
        assert_eq!(registered.get(), 0, "0 listeners nuevos");
        assert!(cx.text("x").try_mount().is_err());
    }

    #[test]
    fn builders_2b_text_on_click_accumulates_in_order() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let order = Rc::new(RefCell::new(Vec::new()));

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            let first = Rc::clone(&order);
            let second = Rc::clone(&order);
            cx.text("click")
                .on_click(Box::new(move |_, _| first.borrow_mut().push(1_u8)))
                .on_click(Box::new(move |_, _| second.borrow_mut().push(2_u8)))
                .mount()
        };

        assert!(tree.try_invoke_on_click(handle.id()));
        assert_eq!(*order.borrow(), vec![1_u8, 2_u8]);
    }
}
