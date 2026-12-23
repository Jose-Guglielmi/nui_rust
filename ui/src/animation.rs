//! Animaciones declarativas desde los handles montables de `ui`.
//!
//! El motor ya ejecuta las animaciones solo, frame a frame: esta capa solo
//! ofrece el puente entre los handles que devuelven los builders/controles y
//! [`WidgetTree`]. Una animación sigue siendo un **valor** definido por la app;
//! el handle solo la aplica a SU nodo.
//!
//! # Handles muertos
//!
//! Todos los métodos comprueban identidad de árbol y liveness antes de tocar el
//! árbol. Un handle desmontado (o de otro árbol) no paniquea:
//!
//! * [`Animatable::animate`] devuelve `None` (no hay [`AnimationId`] aplicado).
//! * `cancel`/`pause`/`resume` devuelven `false`.
//! * [`Animatable::set_transition`] y [`Animatable::clear_transition`] devuelven
//!   `false`.
//! * [`Animatable::set_box_shadows`], [`Animatable::set_filters`],
//!   [`Animatable::set_clip_path`], [`Animatable::set_rotate_x`],
//!   [`Animatable::set_rotate_y`], [`Animatable::set_translate_z`],
//!   [`Animatable::set_perspective`] y
//!   [`Animatable::set_backface_visibility`] devuelven `false` (no tocan el
//!   árbol).
//! * [`Animatable::on_animation_event`] y [`Animatable::on_transition_event`]
//!   devuelven `false` (no registran nada).
//! * [`Animatable::is_animating`] devuelve `false`.
//! * [`Scrollable::scroll_to`] y [`Scrollable::scroll_by`] devuelven
//!   [`engine::tree::ScrollResult::default`]; el resto de métodos de scroll
//!   devuelven `false`/`None`.
//!
//! # Timelines de scroll/vista
//!
//! [`view_timeline`] y [`scroll_timeline`] construyen los valores
//! [`AnimationTimeline`] de fase 4 a partir de un handle (el sujeto observado o
//! el scroller fuente), sin pedir ids crudos al consumidor.
//!
//! # Ejemplo
//!
//! ```
//! use engine::taffy::Style;
//! use engine::tree::{Paint, WidgetTree};
//! use ui::animation::Animatable;
//! use ui::{Animation, Scope, UiContext};
//!
//! let mut tree = WidgetTree::new();
//! let root = tree.create_widget(None, Style::default(), Paint::None);
//! let scope = Scope::new();
//! let handle = {
//!     let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
//!     cx.container().width(100.0).mount()
//! };
//! let id = handle
//!     .animate(&mut tree, &Animation::to(400.0).width(200.0))
//!     .expect("handle vivo");
//! assert!(handle.is_animating(&tree));
//! assert!(handle.cancel_animation(&mut tree, id));
//! assert!(!handle.is_animating(&tree));
//! ```

use engine::tree::{BackfaceVisibility, ScrollBehavior, ScrollResult, WidgetTree};
use engine::{
    AnimValue, Animation, AnimationEvent, AnimationId, AnimationTimeline, BoxShadow, Choreography,
    ClipPath, FilterFn, ScrollAxis, Transition, TransitionEvent, ViewTransitionId,
    ViewTransitionOptions,
};

use crate::compose::{ContainerHandle, TextHandle, TreeHandle};
use crate::controls::button::ButtonHandle;
use crate::theme::Color;

/// Handle montable al que se le puede aplicar una animación declarativa o una
/// transición implícita.
///
/// Lo implementan [`ContainerHandle`], [`TextHandle`] y [`ButtonHandle`].
/// Extiende [`TreeHandle`], así que el nodo destino es el `widget_id` del
/// handle. Importá el trait para usar sus métodos (`use ui::Animatable;`).
///
/// La animación se aplica con [`WidgetTree::animate`]; el avance temporal lo
/// hace el motor (no hace falta un hook `on_frame` propio en `ui`).
pub trait Animatable: TreeHandle {
    /// Aplica `animation` al nodo del handle.
    ///
    /// Devuelve el [`AnimationId`] recién creado, o `None` si el handle ya no
    /// vive en `tree` (desmontado o de otro árbol). No paniquea.
    #[must_use]
    fn animate(&self, tree: &mut WidgetTree, animation: &Animation) -> Option<AnimationId> {
        if !live(self, tree) {
            return None;
        }
        Some(tree.animate(self.widget_id(), animation))
    }

    /// Cancela `id` y restaura el valor base de sus propiedades.
    ///
    /// `false` si el handle no vive o si `id` no corresponde a una animación
    /// activa.
    #[must_use]
    fn cancel_animation(&self, tree: &mut WidgetTree, id: AnimationId) -> bool {
        live(self, tree) && tree.cancel_animation(id)
    }

    /// Pausa `id` conservando el progreso.
    ///
    /// `false` si el handle no vive, si `id` no existe o si ya estaba pausada.
    #[must_use]
    fn pause_animation(&self, tree: &mut WidgetTree, id: AnimationId) -> bool {
        live(self, tree) && tree.pause_animation(id)
    }

    /// Reanuda `id` desde el progreso conservado.
    ///
    /// `false` si el handle no vive, si `id` no existe o si no estaba pausada.
    #[must_use]
    fn resume_animation(&self, tree: &mut WidgetTree, id: AnimationId) -> bool {
        live(self, tree) && tree.resume_animation(id)
    }

    /// Instala/reemplaza la transición implícita del nodo del handle.
    ///
    /// Con una transición activa, los setters públicos del árbol (por ejemplo
    /// `set_style` para width/height, `set_paint` para fondo/color de texto y
    /// `set_border_color`) animan solos hacia el nuevo valor.
    ///
    /// Devuelve `false` si el handle ya no vive en `tree` (desmontado o de otro
    /// árbol). No paniquea.
    #[must_use]
    fn set_transition(&self, tree: &mut WidgetTree, transition: Transition) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_transition(self.widget_id(), transition);
        true
    }

    /// Retira la transición declarada del nodo y salta al destino sin evento.
    ///
    /// Devuelve `false` si el handle ya no vive en `tree` (desmontado o de otro
    /// árbol). No paniquea.
    #[must_use]
    fn clear_transition(&self, tree: &mut WidgetTree) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.clear_transition(self.widget_id());
        true
    }

    /// Fija la opacidad de GRUPO del nodo del handle (`0.0..=1.0`).
    ///
    /// Delega en [`WidgetTree::set_opacity`], así que respeta la transición
    /// declarada para [`engine::AnimProp::Opacity`]. `false` si el handle ya no vive en
    /// `tree` (desmontado o de otro árbol); no paniquea.
    #[must_use]
    fn set_opacity(&self, tree: &mut WidgetTree, opacity: f32) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_opacity(self.widget_id(), opacity);
        true
    }

    /// Fija la traslación visual 2D del nodo del handle (`transform`).
    ///
    /// Delegada en [`WidgetTree::set_translate`]; respeta las transiciones de
    /// [`engine::AnimProp::TranslateX`]/[`engine::AnimProp::TranslateY`].
    /// `false` si el handle ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_translate(&self, tree: &mut WidgetTree, translate: [f32; 2]) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_translate(self.widget_id(), translate);
        true
    }

    /// Fija la escala visual 2D del nodo del handle (`transform`).
    ///
    /// Delegada en [`WidgetTree::set_scale`]; respeta las transiciones de
    /// [`engine::AnimProp::ScaleX`]/[`engine::AnimProp::ScaleY`]. `false` si el
    /// handle ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_scale(&self, tree: &mut WidgetTree, scale: [f32; 2]) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_scale(self.widget_id(), scale);
        true
    }

    /// Fija la rotación visual en grados (`transform: rotate`, sentido CSS).
    ///
    /// Delegada en [`WidgetTree::set_rotate`]; respeta las transiciones de
    /// [`engine::AnimProp::Rotate`]. `false` si el handle ya no vive en `tree`;
    /// no paniquea.
    #[must_use]
    fn set_rotate(&self, tree: &mut WidgetTree, degrees: f32) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_rotate(self.widget_id(), degrees);
        true
    }

    /// Fija el origen de la transformación como fracción de la caja.
    ///
    /// Delegada en [`WidgetTree::set_transform_origin`]. `false` si el handle
    /// ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_transform_origin(&self, tree: &mut WidgetTree, origin: [f32; 2]) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_transform_origin(self.widget_id(), origin);
        true
    }

    /// Fija el skew visual 2D en grados (`transform: skew/skewX/skewY`).
    ///
    /// Delegada en [`WidgetTree::set_skew`]; respeta las transiciones de
    /// [`engine::AnimProp::SkewX`]/[`engine::AnimProp::SkewY`]. `false` si el
    /// handle ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_skew(&self, tree: &mut WidgetTree, skew: [f32; 2]) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_skew(self.widget_id(), skew);
        true
    }

    /// Fija la rotación 3D en X del nodo del handle (`transform: rotateX`).
    ///
    /// Delegada en [`WidgetTree::set_rotate_x`]; una componente 3D no nula
    /// promueve el nodo a capa con homografía. `false` si el handle ya no vive
    /// en `tree`; no paniquea.
    #[must_use]
    fn set_rotate_x(&self, tree: &mut WidgetTree, degrees: f32) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_rotate_x(self.widget_id(), degrees);
        true
    }

    /// Fija la rotación 3D en Y del nodo del handle (`transform: rotateY`).
    ///
    /// Delegada en [`WidgetTree::set_rotate_y`]. `false` si el handle ya no
    /// vive en `tree`; no paniquea.
    #[must_use]
    fn set_rotate_y(&self, tree: &mut WidgetTree, degrees: f32) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_rotate_y(self.widget_id(), degrees);
        true
    }

    /// Fija la traslación 3D en Z del nodo del handle (`translateZ`, px).
    ///
    /// Delegada en [`WidgetTree::set_translate_z`]. `false` si el handle ya no
    /// vive en `tree`; no paniquea.
    #[must_use]
    fn set_translate_z(&self, tree: &mut WidgetTree, px: f32) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_translate_z(self.widget_id(), px);
        true
    }

    /// Fija la `perspective` del nodo del handle como contenedor de sus hijos.
    ///
    /// Delegada en [`WidgetTree::set_perspective`] (`None` la retira). `false`
    /// si el handle ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_perspective(&self, tree: &mut WidgetTree, distance: Option<f32>) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_perspective(self.widget_id(), distance);
        true
    }

    /// Fija la `backface-visibility` del nodo del handle.
    ///
    /// Delegada en [`WidgetTree::set_backface_visibility`]. `false` si el
    /// handle ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_backface_visibility(
        &self,
        tree: &mut WidgetTree,
        visibility: BackfaceVisibility,
    ) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_backface_visibility(self.widget_id(), visibility);
        true
    }

    /// Fija el modo de composición 3D del nodo (`transform-style`).
    ///
    /// Delegada en [`WidgetTree::set_transform_style`]. `false` si el handle
    /// ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_transform_style(&self, tree: &mut WidgetTree, style: engine::TransformStyle) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_transform_style(self.widget_id(), style);
        true
    }

    /// Fija el espaciado extra por glifo en px lógicos (`letter-spacing`).
    ///
    /// Delegada en [`WidgetTree::set_letter_spacing`]; respeta la transición de
    /// [`engine::AnimProp::LetterSpacing`]. Cambia el shaping y el measure del
    /// texto. `false` si el handle ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_letter_spacing(&self, tree: &mut WidgetTree, px: f32) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_letter_spacing(self.widget_id(), px);
        true
    }

    /// Fija la lista `box-shadow` del nodo del handle (px lógicos, orden CSS).
    ///
    /// Delega en [`WidgetTree::set_box_shadows`], así que respeta la transición
    /// declarada para [`engine::AnimProp::BoxShadow`] y una animación activa
    /// manda. `false` si el handle ya no vive en `tree`; no paniquea.
    #[must_use]
    fn set_box_shadows(&self, tree: &mut WidgetTree, shadows: Vec<BoxShadow>) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_box_shadows(self.widget_id(), shadows);
        true
    }

    /// Fija la lista de filtros CSS (`filter`) del nodo del handle.
    ///
    /// Delega en [`WidgetTree::set_filters`], así que respeta la transición de
    /// [`engine::AnimProp::Filter`]. `false` si el handle ya no vive en `tree`;
    /// no paniquea.
    #[must_use]
    fn set_filters(&self, tree: &mut WidgetTree, filters: Vec<FilterFn>) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_filters(self.widget_id(), filters);
        true
    }

    /// Fija la forma `clip-path` del nodo del handle (`None` = sin recorte).
    ///
    /// Delega en [`WidgetTree::set_clip_path`], así que respeta la transición de
    /// [`engine::AnimProp::ClipPath`]. `false` si el handle ya no vive en
    /// `tree`; no paniquea.
    #[must_use]
    fn set_clip_path(&self, tree: &mut WidgetTree, clip_path: Option<ClipPath>) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_clip_path(self.widget_id(), clip_path);
        true
    }

    /// ¿El nodo del handle tiene alguna animación activa (incluidas pausadas)?
    ///
    /// `false` para un handle desmontado o de otro árbol.
    #[must_use]
    fn is_animating(&self, tree: &WidgetTree) -> bool {
        live(self, tree) && tree.is_animating(self.widget_id())
    }

    /// Instala el handler de eventos `animation*` del nodo del handle.
    ///
    /// El callback corre después de integrar el frame, fuera de los préstamos
    /// internos, y puede animar/cancelar/eliminar widgets. Reemplaza el handler
    /// anterior. Devuelve `false` si el handle ya no vive en `tree`
    /// (desmontado o de otro árbol); no paniquea.
    #[must_use]
    fn on_animation_event<F>(&self, tree: &mut WidgetTree, handler: F) -> bool
    where
        F: FnMut(&mut WidgetTree, &AnimationEvent) + 'static,
    {
        if !live(self, tree) {
            return false;
        }
        tree.set_on_animation_event(self.widget_id(), Box::new(handler));
        true
    }

    /// Instala el handler de eventos `transition*` del nodo del handle.
    ///
    /// Mismo contrato que [`Self::on_animation_event`]: reemplaza el handler
    /// anterior y devuelve `false` para un handle muerto, sin paniquear.
    #[must_use]
    fn on_transition_event<F>(&self, tree: &mut WidgetTree, handler: F) -> bool
    where
        F: FnMut(&mut WidgetTree, &TransitionEvent) + 'static,
    {
        if !live(self, tree) {
            return false;
        }
        tree.set_on_transition_event(self.widget_id(), Box::new(handler));
        true
    }

    /// Arranca una View Transition con la RAÍZ en el nodo del handle.
    ///
    /// Atajo de [`WidgetTree::start_view_transition`] que evita pedir el
    /// [`WidgetId`] a mano. `update` corre con el árbol mutable después de
    /// capturar el estado viejo (ahí se cambian los nombres, se reordena o se
    /// reemplaza el contenido). Devuelve el [`ViewTransitionId`] o `None` si el
    /// handle ya no vive en `tree`; no paniquea.
    ///
    /// ```ignore
    /// use ui::Animatable;
    /// let id = panel.start_view_transition(
    ///     tree,
    ///     |tree| panel.mover_item(tree, 1, 0),
    ///     ViewTransitionOptions::default().duration(220.0),
    /// );
    /// ```
    #[must_use]
    fn start_view_transition<F>(
        &self,
        tree: &mut WidgetTree,
        update: F,
        options: ViewTransitionOptions,
    ) -> Option<ViewTransitionId>
    where
        F: FnOnce(&mut WidgetTree),
    {
        if !live(self, tree) {
            return None;
        }
        Some(tree.start_view_transition(self.widget_id(), update, options))
    }
}

impl Animatable for ContainerHandle {}
impl Animatable for TextHandle {}
impl Animatable for ButtonHandle {}

/// Coreografía vacía, punto de entrada para encadenar pasos con handles.
///
/// Atajo de [`Choreography::new`] para que la app no tenga que importar el
/// tipo del motor solo para empezar:
///
/// ```ignore
/// use ui::{Animation, ChoreographyHandles, choreo};
/// let secuencia = choreo().then_handle(&caja, Animation::to(300.0).opacity(1.0));
/// ```
#[must_use]
pub fn choreo() -> Choreography {
    Choreography::new()
}

/// Azúcar para construir [`Choreography`] a partir de handles montables.
///
/// Evita pedir `WidgetId` crudos al consumidor: cada método toma cualquier
/// [`TreeHandle`] y usa su [`TreeHandle::widget_id`]. Importá el trait para
/// usar los métodos (`use ui::ChoreographyHandles;`). No comprueba liveness ni
/// identidad de árbol: el motor descarta una animación de un widget muerto sin
/// paniquear, igual que [`WidgetTree::play`].
pub trait ChoreographyHandles {
    /// Abre un paso secuencial con el nodo de `handle`.
    #[must_use]
    fn then_handle<H: TreeHandle + ?Sized>(self, handle: &H, animation: Animation) -> Self;

    /// Añade el nodo de `handle` en paralelo al paso actual.
    #[must_use]
    fn with_handle<H: TreeHandle + ?Sized>(self, handle: &H, animation: Animation) -> Self;

    /// Abre un paso con la misma animación para cada handle y `step_ms` entre
    /// uno y otro.
    #[must_use]
    fn stagger_handles<H: TreeHandle>(
        self,
        handles: &[H],
        animation: Animation,
        step_ms: f32,
    ) -> Self;
}

impl ChoreographyHandles for Choreography {
    fn then_handle<H: TreeHandle + ?Sized>(self, handle: &H, animation: Animation) -> Self {
        self.then(handle.widget_id(), animation)
    }

    fn with_handle<H: TreeHandle + ?Sized>(self, handle: &H, animation: Animation) -> Self {
        self.with(handle.widget_id(), animation)
    }

    fn stagger_handles<H: TreeHandle>(
        self,
        handles: &[H],
        animation: Animation,
        step_ms: f32,
    ) -> Self {
        let ids: Vec<_> = handles.iter().map(|handle| handle.widget_id()).collect();
        self.stagger(&ids, animation, step_ms)
    }
}

/// Handle montable que puede operar sobre SU nodo como scroller.
///
/// Lo implementa [`ContainerHandle`]. Las operaciones de scroll programático
/// reciben un [`ScrollBehavior`] explícito y delegan en
/// [`WidgetTree::scroll_to_with_behavior`]/[`WidgetTree::scroll_by_with_behavior`].
/// Un handle muerto (desmontado o de otro árbol) no paniquea: los desplazamientos
/// devuelven [`ScrollResult::default`] y los demás métodos `false`/`None`.
///
/// Importá el trait para usar sus métodos (`use ui::Scrollable;`).
pub trait Scrollable: TreeHandle {
    /// Fija el offset absoluto `target` de `[x, y]` con `behavior` explícito.
    ///
    /// Devuelve lo aplicado/remanente del motor. Handle muerto ⇒
    /// [`ScrollResult::default`] sin tocar el árbol.
    fn scroll_to(
        &self,
        tree: &mut WidgetTree,
        target: [f32; 2],
        behavior: ScrollBehavior,
    ) -> ScrollResult {
        if !live(self, tree) {
            return ScrollResult::default();
        }
        tree.scroll_to_with_behavior(self.widget_id(), target, behavior)
    }

    /// Desplaza el offset por el delta `[dx, dy]` con `behavior` explícito.
    ///
    /// Devuelve lo aplicado/remanente del motor. Handle muerto ⇒
    /// [`ScrollResult::default`] sin tocar el árbol.
    fn scroll_by(
        &self,
        tree: &mut WidgetTree,
        delta: [f32; 2],
        behavior: ScrollBehavior,
    ) -> ScrollResult {
        if !live(self, tree) {
            return ScrollResult::default();
        }
        tree.scroll_by_with_behavior(self.widget_id(), delta, behavior)
    }

    /// Fija el comportamiento de los scrolls programáticos del scroller.
    ///
    /// `false` si el handle ya no vive en `tree`; no paniquea.
    fn set_scroll_behavior(&self, tree: &mut WidgetTree, behavior: ScrollBehavior) -> bool {
        if !live(self, tree) {
            return false;
        }
        tree.set_scroll_behavior(self.widget_id(), behavior);
        true
    }

    /// Comportamiento vigente del scroller, o `None` si el handle no vive.
    #[must_use]
    fn scroll_behavior(&self, tree: &WidgetTree) -> Option<ScrollBehavior> {
        if !live(self, tree) {
            return None;
        }
        Some(tree.scroll_behavior(self.widget_id()))
    }

    /// Cancela un scroll suave en curso sin saltar al destino.
    ///
    /// `false` si el handle no vive o no había scroll suave activo.
    #[must_use]
    fn cancel_smooth_scroll(&self, tree: &mut WidgetTree) -> bool {
        live(self, tree) && tree.cancel_smooth_scroll(self.widget_id())
    }
}

impl Scrollable for ContainerHandle {}

/// `AnimationTimeline::View` con `subject` = nodo del handle, eje de bloque y
/// scroller ancestro más cercano.
///
/// Atajo para `view-timeline` sobre una tarjeta ya montada:
///
/// ```
/// use engine::taffy::Style;
/// use engine::tree::{Paint, WidgetTree};
/// use ui::{Scope, UiContext, view_timeline};
///
/// let mut tree = WidgetTree::new();
/// let root = tree.create_widget(None, Style::default(), Paint::None);
/// let scope = Scope::new();
/// let card = {
///     let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
///     cx.container().mount()
/// };
/// assert_eq!(view_timeline(&card), ui::AnimationTimeline::View {
///     subject: card.id(),
///     axis: ui::ScrollAxis::Block,
///     source: None,
/// });
/// ```
#[must_use]
pub fn view_timeline<H: TreeHandle + ?Sized>(subject: &H) -> AnimationTimeline {
    AnimationTimeline::View {
        subject: subject.widget_id(),
        axis: ScrollAxis::Block,
        source: None,
    }
}

/// `AnimationTimeline::Scroll` con `source` = scroller del handle y el eje dado.
#[must_use]
pub fn scroll_timeline<H: TreeHandle + ?Sized>(source: &H, axis: ScrollAxis) -> AnimationTimeline {
    AnimationTimeline::Scroll {
        source: source.widget_id(),
        axis,
    }
}

/// El handle vive en `tree` (identidad + nodo presente).
///
/// Compara los ids directamente en vez de usar `same_tree`: un handle de otro
/// árbol se trata como no-vivo SIN el `debug_assert` de diagnóstico de los
/// setters heredados, porque estos métodos prometen no paniquear.
fn live<H: TreeHandle + ?Sized>(handle: &H, tree: &WidgetTree) -> bool {
    tree.id() == handle.tree_id() && tree.contains(handle.widget_id())
}

/// Convierte un [`Color`] del tema en el valor animable del motor.
///
/// Permite `k.background(theme.primary)` en una hoja de animaciones sin pasar
/// por [`Color::to_array`].
impl From<Color> for AnimValue {
    fn from(color: Color) -> Self {
        Self::Color(color.to_array())
    }
}

#[cfg(test)]
mod tests {
    use super::{Animatable, ChoreographyHandles, Scrollable, choreo, view_timeline};
    use crate::{
        Animation, AnimationEventKind, AnimationTimeline, Scope, ScrollAxis, Transition,
        TransitionEventKind, UiContext,
    };
    use engine::Choreography;
    use engine::taffy::prelude::Size;
    use engine::taffy::{Dimension, Style};
    use engine::tree::{Paint, ScrollBehavior, ScrollResult, WidgetTree};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn mounted_container() -> (WidgetTree, Scope, crate::compose::ContainerHandle) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("host válido");
            cx.container().width(100.0).height(50.0).mount()
        };
        (tree, scope, handle)
    }

    /// Scroller con contenido más alto que su caja, ya layoutado.
    fn mounted_scroller() -> (WidgetTree, Scope, crate::compose::ContainerHandle) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let scroller = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("host válido");
            cx.column()
                .width(200.0)
                .height(100.0)
                .scroll_y(engine::tree::ScrollMode::Auto)
                .mount()
        };
        let child = {
            let mut cx = UiContext::new(&mut tree, &scope, scroller.id()).expect("host válido");
            cx.container()
                .width(200.0)
                .height(500.0)
                .shrink(0.0)
                .mount()
        };
        assert!(child.alive(&tree));
        assert!(tree.compute_layout(
            root,
            Size {
                width: 200.0,
                height: 300.0,
            }
        ));
        (tree, scope, scroller)
    }

    #[test]
    fn mounted_handle_animates_and_cancel_restores_the_base_size() {
        let (mut tree, _scope, handle) = mounted_container();
        let animation = Animation::to(1000.0).width(200.0);
        let id = handle
            .animate(&mut tree, &animation)
            .expect("handle vivo devuelve id");
        assert!(handle.is_animating(&tree));
        assert!(tree.is_animating(handle.id()));

        // El avance del reloj es `pub(crate)` del engine; desde `ui` solo se
        // puede comprobar la aplicación y la restauración pública del baseline.
        assert!(handle.cancel_animation(&mut tree, id));
        assert!(!handle.is_animating(&tree));
        assert_eq!(tree.style(handle.id()).size.width, Dimension::length(100.0));
    }

    #[test]
    fn pause_and_resume_are_reported_through_the_handle() {
        let (mut tree, _scope, handle) = mounted_container();
        let id = handle
            .animate(&mut tree, &Animation::to(500.0).height(120.0))
            .expect("handle vivo");
        assert!(handle.pause_animation(&mut tree, id));
        assert!(!handle.pause_animation(&mut tree, id), "ya pausada");
        assert!(handle.resume_animation(&mut tree, id));
        assert!(!handle.resume_animation(&mut tree, id), "ya corriendo");
    }

    #[test]
    fn mounted_handle_sets_and_clears_the_transition() {
        let (mut tree, _scope, handle) = mounted_container();
        let transition = engine::Transition::all(200.0);
        assert!(handle.set_transition(&mut tree, transition.clone()));
        assert_eq!(tree.transition(handle.id()), Some(&transition));
        assert!(handle.clear_transition(&mut tree));
        assert!(tree.transition(handle.id()).is_none());
    }

    #[test]
    fn mounted_handle_starts_a_view_transition_rooted_at_its_node() {
        let (mut tree, _scope, handle) = mounted_container();
        let id = handle
            .start_view_transition(
                &mut tree,
                |_tree| {},
                crate::ViewTransitionOptions::default().duration(200.0),
            )
            .expect("handle vivo devuelve id");
        assert_eq!(tree.active_view_transition(), Some(id));
        tree.skip_view_transition(id);
        assert_eq!(tree.take_finished_view_transitions(), vec![(id, true)]);
    }

    #[test]
    fn mounted_handle_sets_visual_properties_through_the_trait() {
        let (mut tree, _scope, handle) = mounted_container();
        assert!(handle.set_opacity(&mut tree, 0.5));
        assert!(handle.set_translate(&mut tree, [12.0, -4.0]));
        assert!(handle.set_scale(&mut tree, [1.5, 2.0]));
        assert!(handle.set_rotate(&mut tree, 45.0));
        assert!(handle.set_transform_origin(&mut tree, [0.0, 0.25]));
        assert!(handle.set_skew(&mut tree, [12.0, -6.0]));

        assert_eq!(tree.opacity(handle.id()), Some(0.5));
        assert_eq!(tree.translate(handle.id()), Some([12.0, -4.0]));
        assert_eq!(tree.scale(handle.id()), Some([1.5, 2.0]));
        assert_eq!(tree.rotate(handle.id()), Some(45.0));
        assert_eq!(tree.skew(handle.id()), Some([12.0, -6.0]));
    }

    #[test]
    fn mounted_handle_sets_3d_properties_through_the_trait() {
        use engine::TransformStyle;
        use engine::tree::BackfaceVisibility;

        let (mut tree, _scope, handle) = mounted_container();
        assert!(handle.set_rotate_x(&mut tree, 20.0));
        assert!(handle.set_rotate_y(&mut tree, -35.0));
        assert!(handle.set_translate_z(&mut tree, 60.0));
        assert!(handle.set_perspective(&mut tree, Some(800.0)));
        assert!(handle.set_backface_visibility(&mut tree, BackfaceVisibility::Hidden));
        assert!(handle.set_transform_style(&mut tree, TransformStyle::Preserve3d));

        assert_eq!(tree.rotate_x(handle.id()), Some(20.0));
        assert_eq!(tree.rotate_y(handle.id()), Some(-35.0));
        assert_eq!(tree.translate_z(handle.id()), Some(60.0));
        assert_eq!(tree.perspective(handle.id()), Some(800.0));
        assert_eq!(
            tree.backface_visibility(handle.id()),
            Some(BackfaceVisibility::Hidden)
        );
        assert_eq!(
            tree.transform_style(handle.id()),
            Some(TransformStyle::Preserve3d)
        );

        assert!(handle.set_perspective(&mut tree, None));
        assert_eq!(tree.perspective(handle.id()), None);
    }

    #[test]
    fn text_handle_sets_letter_spacing_through_the_trait() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("host válido");
            cx.text("hola").mount()
        };
        assert!(handle.set_letter_spacing(&mut tree, 2.5));
        assert_eq!(tree.letter_spacing(handle.id()), Some(2.5));
    }

    #[test]
    fn mounted_handle_sets_phase_7_effects() {
        use engine::{BoxShadow, ClipPath, FilterFn};

        let (mut tree, _scope, handle) = mounted_container();
        let shadow = BoxShadow::new([0.0, 4.0], 8.0, 0.0, [0.0, 0.0, 0.0, 0.4]);
        assert!(handle.set_box_shadows(&mut tree, vec![shadow]));
        assert_eq!(tree.box_shadows(handle.id()), &[shadow]);

        let filters = vec![FilterFn::Blur(3.0), FilterFn::Grayscale(1.0)];
        assert!(handle.set_filters(&mut tree, filters.clone()));
        assert_eq!(tree.filters(handle.id()), filters.as_slice());

        let clip = ClipPath::Circle {
            radius: 20.0,
            center: [50.0, 50.0],
        };
        assert!(handle.set_clip_path(&mut tree, Some(clip.clone())));
        assert_eq!(tree.clip_path(handle.id()), Some(&clip));
        assert!(handle.set_clip_path(&mut tree, None));
        assert_eq!(tree.clip_path(handle.id()), None);
    }

    #[test]
    fn synthetic_elapsed_time_advances_the_animated_width() {
        let animation = Animation::to(1000.0)
            .width(200.0)
            .easing(engine::Easing::Linear);
        let base = [(engine::AnimProp::Width, engine::AnimValue::Px(100.0))];
        let values = engine::sample(&animation, 500.0, &base).expect("fase activa");
        let (_, value) = values
            .iter()
            .find(|(prop, _)| *prop == engine::AnimProp::Width)
            .expect("width muestreada");
        assert_eq!(*value, engine::AnimValue::Px(150.0));
    }

    #[test]
    fn foreign_tree_handle_is_rejected_without_panic() {
        let (_tree_a, _scope, handle) = mounted_container();
        let mut other = WidgetTree::new();
        assert!(
            handle
                .animate(&mut other, &Animation::to(100.0).width(10.0))
                .is_none()
        );
        assert!(!handle.is_animating(&other));
    }

    #[test]
    fn view_timeline_uses_the_handle_subject_and_block_axis() {
        let (_tree, _scope, handle) = mounted_container();
        assert_eq!(
            view_timeline(&handle),
            AnimationTimeline::View {
                subject: handle.id(),
                axis: ScrollAxis::Block,
                source: None,
            }
        );
    }

    #[test]
    fn scrollable_trait_moves_the_scroller_and_manages_its_behavior() {
        let (mut tree, _scope, scroller) = mounted_scroller();
        assert_eq!(scroller.scroll_behavior(&tree), Some(ScrollBehavior::Auto));
        assert!(scroller.set_scroll_behavior(&mut tree, ScrollBehavior::Smooth));
        assert_eq!(
            scroller.scroll_behavior(&tree),
            Some(ScrollBehavior::Smooth)
        );

        let max = tree
            .scroll_metrics(scroller.id())
            .expect("scroller layoutado")
            .max_offset[1];
        assert!(max > 0.0, "fixture con overflow vertical");
        let to = scroller.scroll_to(&mut tree, [0.0, max], ScrollBehavior::Auto);
        assert!((to.applied[1] - max).abs() < 0.01);
        assert!((tree.scroll_offset(scroller.id())[1] - max).abs() < 0.01);

        let by = scroller.scroll_by(&mut tree, [0.0, -10.0], ScrollBehavior::Auto);
        assert!((by.applied[1] + 10.0).abs() < 0.01);

        let smooth = scroller.scroll_to(&mut tree, [0.0, 0.0], ScrollBehavior::Smooth);
        assert!(smooth.applied[1] < 0.0, "programa el suave sin saltar");
        assert!(scroller.cancel_smooth_scroll(&mut tree));
        assert!(!scroller.cancel_smooth_scroll(&mut tree), "ya cancelado");
    }

    #[test]
    fn dismounted_scrollable_handle_is_inert() {
        let (mut tree, mut scope, scroller) = mounted_scroller();
        let id = scroller.id();
        scope.dismount(&mut tree);
        assert!(!tree.contains(id));

        assert_eq!(
            scroller.scroll_to(&mut tree, [0.0, 10.0], ScrollBehavior::Auto),
            ScrollResult::default()
        );
        assert_eq!(
            scroller.scroll_by(&mut tree, [0.0, 10.0], ScrollBehavior::Auto),
            ScrollResult::default()
        );
        assert!(!scroller.set_scroll_behavior(&mut tree, ScrollBehavior::Smooth));
        assert_eq!(scroller.scroll_behavior(&tree), None);
        assert!(!scroller.cancel_smooth_scroll(&mut tree));
    }

    #[test]
    fn the_three_public_handles_implement_the_trait() {
        fn assert_animatable<T: Animatable>() {}
        assert_animatable::<crate::compose::ContainerHandle>();
        assert_animatable::<crate::compose::TextHandle>();
        assert_animatable::<crate::controls::button::ButtonHandle>();
    }

    #[test]
    fn dismounted_handle_does_not_panic_and_returns_none() {
        let (mut tree, mut scope, handle) = mounted_container();
        let id = handle
            .animate(&mut tree, &Animation::to(500.0).width(200.0))
            .expect("handle vivo");
        scope.dismount(&mut tree);
        assert!(!handle.alive(&tree));

        assert!(
            handle
                .animate(&mut tree, &Animation::to(500.0).width(200.0))
                .is_none()
        );
        assert!(!handle.is_animating(&tree));
        assert!(!handle.cancel_animation(&mut tree, id));
        assert!(!handle.set_transition(&mut tree, engine::Transition::all(200.0)));
        assert!(!handle.clear_transition(&mut tree));
        assert!(!handle.set_opacity(&mut tree, 0.5));
        assert!(!handle.set_translate(&mut tree, [10.0, 0.0]));
        assert!(!handle.set_scale(&mut tree, [1.5, 1.5]));
        assert!(!handle.set_rotate(&mut tree, 45.0));
        assert!(!handle.set_transform_origin(&mut tree, [0.0, 0.0]));
        assert!(!handle.set_skew(&mut tree, [12.0, 0.0]));
        assert!(!handle.set_rotate_x(&mut tree, 20.0));
        assert!(!handle.set_rotate_y(&mut tree, 20.0));
        assert!(!handle.set_translate_z(&mut tree, 20.0));
        assert!(!handle.set_perspective(&mut tree, Some(800.0)));
        assert!(
            !handle.set_backface_visibility(&mut tree, engine::tree::BackfaceVisibility::Hidden)
        );
        assert!(!handle.set_letter_spacing(&mut tree, 2.0));
        assert!(!handle.set_box_shadows(&mut tree, Vec::new()));
        assert!(!handle.set_filters(&mut tree, Vec::new()));
        assert!(!handle.set_clip_path(&mut tree, None));
        assert!(
            handle
                .start_view_transition(
                    &mut tree,
                    |_tree| {},
                    crate::ViewTransitionOptions::default()
                )
                .is_none()
        );
        assert!(tree.active_view_transition().is_none());
    }

    #[test]
    fn animation_event_handler_receives_cancel_from_a_live_handle() {
        let (mut tree, _scope, handle) = mounted_container();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_in_handler = Rc::clone(&seen);
        assert!(handle.on_animation_event(&mut tree, move |_tree, event| {
            seen_in_handler.borrow_mut().push(event.kind);
        }));

        let id = handle
            .animate(&mut tree, &Animation::to(500.0).width(200.0))
            .expect("handle vivo");
        assert!(handle.cancel_animation(&mut tree, id));
        tree.dispatch_animation_events();

        assert_eq!(*seen.borrow(), vec![AnimationEventKind::Cancel]);
    }

    #[test]
    fn transition_event_handler_receives_run_from_a_live_handle() {
        let (mut tree, _scope, handle) = mounted_container();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_in_handler = Rc::clone(&seen);
        assert!(handle.on_transition_event(&mut tree, move |_tree, event| {
            seen_in_handler.borrow_mut().push(event.kind);
        }));
        assert!(handle.set_transition(&mut tree, Transition::all(1000.0)));

        handle.set_style(
            &mut tree,
            Style {
                size: Size {
                    width: Dimension::length(200.0),
                    height: Dimension::length(50.0),
                },
                ..Style::default()
            },
        );
        tree.dispatch_transition_events();

        assert!(seen.borrow().contains(&TransitionEventKind::Run));
    }

    #[test]
    fn dead_handle_event_registration_is_rejected() {
        let (mut tree, mut scope, handle) = mounted_container();
        scope.dismount(&mut tree);

        assert!(!handle.on_animation_event(&mut tree, |_, _| {}));
        assert!(!handle.on_transition_event(&mut tree, |_, _| {}));
    }

    #[test]
    fn choreography_handle_helpers_match_raw_widget_ids() {
        let (_tree, _scope, handle) = mounted_container();
        let animation = Animation::to(500.0).width(200.0);

        let by_handles = choreo()
            .then_handle(&handle, animation.clone())
            .with_handle(&handle, animation.clone())
            .stagger_handles(std::slice::from_ref(&handle), animation.clone(), 120.0);
        let by_ids = Choreography::new()
            .then(handle.id(), animation.clone())
            .with(handle.id(), animation.clone())
            .stagger(&[handle.id()], animation, 120.0);

        assert_eq!(by_handles, by_ids);
        assert_eq!(by_handles.total_duration_ms(), by_ids.total_duration_ms());
    }
}
