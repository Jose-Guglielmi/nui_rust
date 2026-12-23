//! F-02 — Composición: funciones constructoras + handles explícitos.
//!
//! # El patrón (spec F-02)
//!
//! ```text
//! montar UNA VEZ (mount_*) ──► conectar bindings (handle.bind) ──► actualizar
//! props EN EL MISMO NODO (handle.update_*) ──► desmontar desde el scope
//! (scope.dismount)
//! ```
//!
//! * **Montar una vez**: `mount_container` / `mount_text` crean el nodo con
//!   [`WidgetTree::create_widget`], lo registran en el [`Scope`]
//!   (`scope.own(id)`) y devuelven un handle ligero (id + clon del scope).
//! * **Bindings**: `TextHandle::bind` conecta un [`Signal`] al texto del
//!   widget vía [`bind_text`] del engine. La API real de bindings NO devuelve
//!   una [`Subscription`] suelta: devuelve un `BindingHandle` (la suscripción
//!   queda registrada POR WIDGET en el hub). Por eso la cancelación se ruta
//!   por el scope con `scope.on_cleanup(move || binding.cancel())`: al
//!   `dismount`, la suscripción muere por el mismo canal de limpieza que el
//!   resto de recursos del scope.
//! * **Actualizar sin reconstruir**: `update_props` aplica el estilo/paint/
//!   hijos SOBRE el mismo [`WidgetId`] con `set_style`/`set_paint`/
//!   `set_children`. NUNCA se re-ejecuta el constructor ante un cambio de
//!   señal o de props: re-crear el subárbol tiraría caches de layout de
//!   taffy, perdería handlers y foco, y obligaría a re-bindear. El motor ya
//!   es incremental (contadores `layout_dirty`/`paint_dirty`); la capa de
//!   composición solo tiene que mutar el nodo vivo.
//! * **Desmontar desde el scope**: el DUEÑO del nodo es el [`Scope`], no el
//!   handle. Los handles NO son RAII del widget: soltar un handle no borra
//!   nada; borra `scope.dismount(&mut tree)`. Tras el dismount el handle
//!   queda huérfano y todos sus métodos son NO-OP SILENCIOSOS (guard
//!   `tree.contains`), porque el árbol paniquea con ids obsoletos y un
//!   handle suelto no debe poder tumbar la app.
//! * **Montar sobre un scope desmontado**: `mount_container`/`mount_text`
//!   consultan [`Scope::disposed`] ANTES de crear nada y devuelven un handle
//!   MUERTO (`alive() == false`, operaciones no-op sin panic). No dejan ningún
//!   nodo en el árbol: un scope desmontado no admite contenido nuevo.
//!
//! # Por qué NO hay macros ni re-render del constructor
//!
//! La spec prohíbe macros constructoras y la re-ejecución del constructor
//! ante cada cambio de señal (estilo React re-render): aquí la composición
//! es imperative-but-structured — funciones constructoras planas que devuelven
//! handles tipados, y las mutaciones posteriores van por métodos
//! (`update_props`, `set_text`) que el motor aplica de forma incremental.
//! Una señal que cambia NUNCA re-monta nada: solo el binding escribe el nodo
//! durante el `drain_ui` del engine.

use std::fmt;

use engine::state::{Signal, bind_text};
use engine::taffy::Style;
use engine::tree::{Border, Paint, ScrollPolicy, TreeId, WidgetId, WidgetTree};

use crate::scope::{Scope, ScopeBindError};
use crate::tree_identity::same_tree;

/// Tipografía por defecto (px lógicos) cuando el paint vigente del widget NO
/// es [`Paint::Text`] al momento de escribir texto (misma convención que
/// `bind_text` del engine).
pub(crate) const DEFAULT_TEXT_FONT_SIZE: f32 = 14.0;

/// Color por defecto (RGBA sRGB) cuando el paint vigente NO es
/// [`Paint::Text`] (misma convención que `bind_text` del engine).
pub(crate) const DEFAULT_TEXT_COLOR: [f32; 4] = [0.1, 0.1, 0.12, 1.0];

/// Azúcar para construir un [`Paint::Text`] con la sans-serif del sistema y
/// peso regular: la forma corta habitual de los paints de texto de la capa
/// `ui`.
#[must_use]
pub fn text_paint(content: impl Into<String>, font_size: f32, color: [f32; 4]) -> Paint {
    Paint::Text {
        content: content.into(),
        font_size,
        color,
        family: None,
        weight: None,
    }
}

/// Extrae la tipografía preservable de un paint (o los defectos si el paint
/// no es texto). Compartida por `TextHandle::set_text`.
fn text_typography(paint: &Paint) -> (f32, [f32; 4], Option<String>, Option<f32>) {
    match paint {
        Paint::Text {
            font_size,
            color,
            family,
            weight,
            ..
        } => (*font_size, *color, family.clone(), *weight),
        _ => (DEFAULT_TEXT_FONT_SIZE, DEFAULT_TEXT_COLOR, None, None),
    }
}

/// Handle ligero que conoce la identidad del árbol donde se montó.
///
/// La identidad de un [`WidgetId`] es LOCAL a su árbol (contrato 2D.0 §5.8),
/// así que un id crudo no basta para validar que un handle puede usarse como
/// hijo de otro árbol. Este trait expone el par `(WidgetId, TreeId)` que ya
/// guardan los handles con estado, sin cambiar sus campos públicos ni su
/// representación. Lo consumen
/// [`ContainerConfig::children_handles`](crate::ContainerConfig::children_handles)
/// y su terminal `try_mount_checked`, que rechazan un hijo ajeno ANTES de
/// crear el contenedor.
///
/// Es público (no sellado) para que capas externas puedan envolver sus propios
/// handles, pero solo los handles del crate se benefician de la validación
/// previa. `widget_id`/`tree_id` de un handle muerto siguen informando la
/// identidad con la que nació; la liveness se comprueba contra el árbol en el
/// montaje.
pub trait TreeHandle {
    /// Id del nodo que el handle representa.
    #[must_use]
    fn widget_id(&self) -> WidgetId;

    /// Árbol donde el handle fue montado.
    #[must_use]
    fn tree_id(&self) -> TreeId;
}

/// Props de un contenedor: estilo FlexBox, qué dibuja y su lista de hijos.
///
/// Los `children` son ids YA montados (por otras `mount_*` o creados a mano):
/// la composición no roba propiedad de los hijos, solo los cuelga con
/// [`WidgetTree::set_children`].
#[derive(Debug, Clone)]
pub struct ContainerProps {
    /// Estilo FlexBox del nodo (`taffy::Style` completo).
    pub style: Style,
    /// Qué dibuja el nodo ([`Paint::None`] = contenedor invisible que solo
    /// posiciona hijos).
    pub paint: Paint,
    /// Radio de esquinas SOLICITADO (px lógicos; `0.0` = esquinas rectas).
    ///
    /// No vive en [`Paint`]: el motor lo guarda en el nodo
    /// ([`WidgetTree::set_corner_radius`]) y solo invalida paint. Al montar se
    /// aplica si es distinto de `0.0`.
    pub corner_radius: f32,
    /// Borde uniforme opcional (grosor + color).
    ///
    /// `Some` aplica [`WidgetTree::set_border`] en montaje/update (sobrescribe
    /// también el grosor de `style.border`). `None` NO toca el grosor: el
    /// grosor es siempre el de [`ContainerProps::style`] (`Style.border`); en
    /// update, `None` solo deja el color del borde transparente.
    pub border: Option<Border>,
    /// Hijos en orden (ids vivos de este árbol).
    pub children: Vec<WidgetId>,
    /// Política de scroll opcional por eje (vista/escritura sobre
    /// [`Style::overflow`]).
    ///
    /// Al MONTAR, `None` NO toca el overflow de [`ContainerProps::style`];
    /// `Some(policy)` aplica [`WidgetTree::set_scroll_policy`] tras crear el
    /// nodo. Al ACTUALIZAR, se aplica siempre `props.style` (fuente única) y
    /// luego `Some(policy)` sobrescribe el overflow; `Some → None` deja el
    /// overflow de `props.style`, sin estado de scroll residual (el clamp
    /// post-layout reconcilia el offset).
    pub scroll: Option<ScrollPolicy>,
}

impl ContainerProps {
    /// Props de un contenedor invisible sin hijos (el caso más común: un
    /// grupo FlexBox que solo posiciona).
    #[must_use]
    pub fn new(style: Style) -> Self {
        Self {
            style,
            paint: Paint::None,
            corner_radius: 0.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        }
    }
}

/// Eje de interpolación de [`mount_linear_gradient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientDirection {
    /// Interpola de arriba hacia abajo.
    Vertical,
    /// Interpola de izquierda a derecha.
    Horizontal,
}

/// Monta un gradiente lineal retained como una sola primitiva GPU.
///
/// `props.style` determina los bounds y `props.corner_radius` / `props.border`
/// conservan el comportamiento normal del contenedor. El gradiente interpola
/// en forma continua entre dos stops sRGB, en RGBA lineal premultiplicado; no
/// crea bandas ni nodos auxiliares. Los hijos de contenido quedan encima.
#[must_use]
pub fn mount_linear_gradient(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    mut props: ContainerProps,
    from: [f32; 4],
    to: [f32; 4],
    direction: GradientDirection,
) -> ContainerHandle {
    let radius = props.corner_radius;
    let content_children = std::mem::take(&mut props.children);
    props.paint = Paint::LinearGradient {
        from,
        to,
        vertical: direction == GradientDirection::Vertical,
    };
    let root = mount_container(tree, scope, parent, props);
    if !root.alive(tree) {
        return root;
    }
    if radius > 0.0 {
        tree.set_clip_path(
            root.id(),
            Some(engine::scene::ClipPath::Inset {
                insets: [0.0; 4],
                radius,
            }),
        );
    }
    let children = content_children
        .into_iter()
        .filter(|child| tree.contains(*child))
        .collect::<Vec<_>>();
    tree.set_children(root.id(), &children);
    root
}

/// Handle explícito de un contenedor montado.
///
/// ⚠️ NO es RAII del nodo: el dueño es el [`Scope`]. Soltar el handle no
/// desmonta nada; `scope.dismount(&mut tree)` sí. Tras un dismount el handle
/// queda huérfano y sus métodos son no-op silenciosos (guard
/// [`WidgetTree::contains`]); [`ContainerHandle::alive`] lo consulta.
///
/// El indicador NATIVO de scroll del motor está ACTIVO POR DEFECTO en todo
/// nodo (el motor arranca con `scroll_indicator = true`). [`ContainerProps`]
/// no tiene campo para él: se conserva el default al montar/actualizar y se
/// controla con [`ContainerHandle::set_scroll_indicator`].
#[derive(Debug, Clone)]
pub struct ContainerHandle {
    /// Id del nodo en el árbol (estable mientras el scope no lo desmonte).
    id: WidgetId,
    /// Árbol donde se montó el nodo (contrato 2D.0 §5.5).
    tree: TreeId,
}

impl TreeHandle for ContainerHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl ContainerHandle {
    /// Handle muerto para un montaje rechazado: no crea nodos.
    pub(crate) fn dead(tree: TreeId) -> Self {
        Self {
            id: WidgetId::dangling(),
            tree,
        }
    }

    /// Id del nodo vivo (mientras `alive(tree)`).
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// ¿El nodo sigue en el árbol? `false` tras `scope.dismount` o si el
    /// handle pertenece a otro árbol. Nunca paniquea.
    #[must_use]
    pub fn alive(&self, tree: &WidgetTree) -> bool {
        tree.id() == self.tree && tree.contains(self.id)
    }

    /// Reemplaza el estilo del nodo SIN recrearlo (`set_style` del engine:
    /// idempotente por igualdad, contadores de suciedad decididos por él).
    /// No-op si el scope ya desmontó el nodo o si `tree` es otro árbol.
    pub fn set_style(&self, tree: &mut WidgetTree, style: Style) {
        if !same_tree(self.tree, tree) || !tree.contains(self.id) {
            return;
        }
        tree.set_style(self.id, style);
    }

    /// Reemplaza qué dibuja el nodo sin recrearlo. No-op si el scope ya
    /// desmontó el nodo o si `tree` es otro árbol.
    pub fn set_paint(&self, tree: &mut WidgetTree, paint: Paint) {
        if !same_tree(self.tree, tree) || !tree.contains(self.id) {
            return;
        }
        tree.set_paint(self.id, paint);
    }

    /// Reemplaza la lista de hijos en el orden dado (diff de listas
    /// dinámicas del engine). No-op si el scope ya desmontó el nodo o si
    /// `tree` es otro árbol.
    pub fn set_children(&self, tree: &mut WidgetTree, children: &[WidgetId]) {
        if !same_tree(self.tree, tree) || !tree.contains(self.id) {
            return;
        }
        tree.set_children(self.id, children);
    }

    /// Activa/desactiva el indicador NATIVO de scroll del motor en el nodo
    /// (delegado en [`WidgetTree::set_scroll_indicator`], idempotente por
    /// igualdad).
    ///
    /// El indicador está ACTIVO POR DEFECTO: [`ContainerProps`] no expone este
    /// estado (no se añaden campos incompatibles), así que montar/actualizar
    /// props lo conserva y este método es la vía del handle para cambiarlo.
    /// No-op si el scope ya desmontó el nodo.
    pub fn set_scroll_indicator(&self, tree: &mut WidgetTree, enabled: bool) {
        if !same_tree(self.tree, tree) || !tree.contains(self.id) {
            return;
        }
        tree.set_scroll_indicator(self.id, enabled);
    }

    /// Estado del indicador NATIVO de scroll del nodo, o `None` si el scope ya
    /// desmontó el nodo. Un nodo vivo recién montado devuelve `Some(true)`
    /// (activo por defecto; ver [`Self::set_scroll_indicator`]).
    #[must_use]
    pub fn scroll_indicator(&self, tree: &WidgetTree) -> Option<bool> {
        if tree.id() != self.tree || !tree.contains(self.id) {
            return None;
        }
        tree.scroll_indicator(self.id)
    }

    /// Aplica unas [`ContainerProps`] COMPLETAS sobre el nodo vivo SIN
    /// recrearlo: mismo [`WidgetId`], mismos handlers, mismo foco, misma
    /// identidad para los bindings ya conectados. Este es el patrón de la
    /// spec ("actualizar props sin reconstruir el subárbol"). El radio se
    /// aplica SIEMPRE (así `8→0` vuelve a esquinas rectas). El grosor del
    /// borde sale de `props.style.border` (igual que un montaje fresco);
    /// `border: Some` lo sobrescribe con `set_border`, y `border: None` solo
    /// deja transparente el color (no toca el grosor). El scroll se aplica
    /// después del estilo: `Some(policy)` sobrescribe el overflow con
    /// [`WidgetTree::set_scroll_policy`]; `None` deja el overflow de
    /// `props.style`. No-op si el scope ya desmontó el nodo.
    pub fn update_props(&self, tree: &mut WidgetTree, props: &ContainerProps) {
        if !same_tree(self.tree, tree) || !tree.contains(self.id) {
            return;
        }
        self.set_style(tree, props.style.clone());
        if let Some(policy) = props.scroll {
            tree.set_scroll_policy(self.id, policy);
        }
        self.set_paint(tree, props.paint.clone());
        tree.set_corner_radius(self.id, props.corner_radius);
        match props.border {
            Some(border) => tree.set_border(self.id, border),
            None => tree.set_border_color(self.id, [0.0; 4]),
        }
        self.set_children(tree, &props.children);
    }
}

/// Handle explícito de un widget de texto montado.
///
/// ⚠️ NO es RAII del nodo (dueño: el [`Scope`]); huérfano tras `dismount`
/// con métodos no-op silenciosos, igual que [`ContainerHandle`].
#[derive(Debug, Clone)]
pub struct TextHandle {
    /// Id del nodo de texto en el árbol.
    id: WidgetId,
    /// Árbol donde se montó el nodo (contrato 2D.0 §5.5).
    tree: TreeId,
    /// Scope dueño del nodo.
    scope: Scope,
}

impl TreeHandle for TextHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl TextHandle {
    /// Id del nodo vivo (mientras `alive(tree)`).
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// ¿El nodo sigue en el árbol? `false` tras `scope.dismount` o si el
    /// handle pertenece a otro árbol. Nunca paniquea.
    #[must_use]
    pub fn alive(&self, tree: &WidgetTree) -> bool {
        tree.id() == self.tree && tree.contains(self.id)
    }

    /// Reemplaza el contenido del texto SIN recrear el nodo: preserva la
    /// tipografía (`font_size`, `color`, `family`, `weight`) del paint
    /// vigente (o los defectos del engine si el paint no era texto). No-op
    /// si el scope ya desmontó el nodo o si `tree` es otro árbol.
    pub fn set_text(&self, tree: &mut WidgetTree, content: impl Into<String>) {
        if !same_tree(self.tree, tree) || !tree.contains(self.id) {
            return;
        }
        let (font_size, color, family, weight) = text_typography(tree.paint(self.id));
        tree.set_paint(
            self.id,
            Paint::Text {
                content: content.into(),
                font_size,
                color,
                family,
                weight,
            },
        );
    }

    /// Conecta un [`Signal<T>`] al texto del widget vía [`bind_text`] del
    /// engine: aplica el valor actual de la señal AL INSTANTE (sin drenar) y
    /// en cada cambio posterior durante el `drain_ui` del runtime.
    ///
    /// La API real de bindings NO retorna una [`Subscription`] suelta (la
    /// suscripción queda registrada por widget en el hub y el engine
    /// retorna un `BindingHandle`): la cancelación se ruta por el scope —
    /// `scope.on_cleanup(move || binding.cancel())` — de modo que
    /// `scope.dismount` mata también la suscripción, no solo el nodo. Llamar
    /// dos veces reemplaza el binding anterior (el último escritor gana, la
    /// cancelación previa es idempotente).
    ///
    /// Es **no-op** si el scope ya está `disposed` o el nodo ya no está en el
    /// árbol: no crea el binding ni registra un cleanup tardío (limpieza
    /// inmediata del scope; un callback posterior no debe escribir nada).
    pub fn bind<T>(&self, tree: &mut WidgetTree, signal: &Signal<T>)
    where
        T: fmt::Display + Clone + PartialEq + Send + Sync + 'static,
    {
        if !same_tree(self.tree, tree) || self.scope.disposed() || !tree.contains(self.id) {
            return;
        }
        let binding = bind_text(tree, self.id, signal);
        self.scope.on_cleanup(move || {
            binding.cancel();
        });
    }
}

/// Monta un contenedor bajo `parent` (o como raíz), lo registra en el
/// [`Scope`] (`scope.own`) y cuelga sus [`ContainerProps::children`] en el
/// orden dado. El nodo se crea UNA vez; todo cambio posterior va por
/// [`ContainerHandle::update_props`] o los setters. `scroll: None` no toca el
/// overflow de [`ContainerProps::style`]; `scroll: Some(policy)` lo aplica con
/// [`WidgetTree::set_scroll_policy`] tras crear el nodo.
///
/// Si `scope` ya está desmontado, NO deja ningún nodo en el árbol y devuelve
/// un [`ContainerHandle`] muerto (`alive() == false`); sus operaciones son
/// no-op sin panic (limpieza inmediata, ver [`Scope`]).
#[must_use]
pub fn mount_container(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    props: ContainerProps,
) -> ContainerHandle {
    if scope.disposed() {
        // `dangling` es una clave nula que NINGÚN árbol contiene: el handle
        // nace muerto sin crear ni remover ningún nodo.
        return ContainerHandle {
            id: WidgetId::dangling(),
            tree: tree.id(),
        };
    }
    if let Err(error) = scope.bind(tree) {
        if matches!(error, ScopeBindError::TreeMismatch { .. }) {
            debug_assert!(
                false,
                "mount_container: el scope pertenece a otro árbol ({error})"
            );
        }
        return ContainerHandle {
            id: WidgetId::dangling(),
            tree: tree.id(),
        };
    }
    let id = tree.create_widget(parent, props.style.clone(), props.paint.clone());
    if let Some(policy) = props.scroll {
        tree.set_scroll_policy(id, policy);
    }
    if props.corner_radius != 0.0 {
        tree.set_corner_radius(id, props.corner_radius);
    }
    if let Some(border) = props.border {
        tree.set_border(id, border);
    }
    tree.set_children(id, &props.children);
    // La procedencia ya se validó: un error de `own_in` es una invariante
    // rota. Se deshace el nodo recién creado y el handle queda muerto.
    match scope.own_in(tree, id) {
        Ok(owned) => {
            debug_assert_eq!(owned, id, "Scope::own_in devuelve el mismo id");
            ContainerHandle {
                id: owned,
                tree: tree.id(),
            }
        }
        Err(error) => {
            debug_assert!(
                false,
                "mount_container: own_in falló tras validar procedencia ({error})"
            );
            if tree.contains(id) {
                tree.remove(id);
            }
            ContainerHandle::dead(tree.id())
        }
    }
}

/// Monta un widget de TEXTO bajo `parent`, lo registra en el [`Scope`] y
/// devuelve su handle. El `paint` debería ser un [`Paint::Text`] (ver
/// [`text_paint`]): si no lo es, el primer `set_text`/bind adopta la
/// tipografía por defecto del engine. El texto inicial viaja en `paint`; el
/// contenido dinámico posterior va por [`TextHandle::set_text`] o
/// [`TextHandle::bind`].
///
/// Si `scope` ya está desmontado, NO deja ningún nodo en el árbol y devuelve
/// un [`TextHandle`] muerto (`alive() == false`); `set_text`/`bind` son no-op
/// sin panic y `bind` no registra ninguna suscripción (limpieza inmediata).
#[must_use]
pub fn mount_text(
    tree: &mut WidgetTree,
    scope: &Scope,
    parent: Option<WidgetId>,
    text: impl Into<String>,
    style: Style,
    paint: Paint,
) -> TextHandle {
    if scope.disposed() {
        return TextHandle {
            id: WidgetId::dangling(),
            tree: tree.id(),
            scope: scope.clone(),
        };
    }
    if let Err(error) = scope.bind(tree) {
        if matches!(error, ScopeBindError::TreeMismatch { .. }) {
            debug_assert!(
                false,
                "mount_text: el scope pertenece a otro árbol ({error})"
            );
        }
        return TextHandle {
            id: WidgetId::dangling(),
            tree: tree.id(),
            scope: scope.clone(),
        };
    }
    let content = text.into();
    let paint = match paint {
        // El contenido pedico-por-parámetro manda sobre el del paint dado:
        // un solo camino de verdad para el texto inicial.
        Paint::Text {
            font_size,
            color,
            family,
            weight,
            ..
        } => Paint::Text {
            content,
            font_size,
            color,
            family,
            weight,
        },
        other => other,
    };
    let id = tree.create_widget(parent, style, paint);
    // La procedencia ya se validó: un error de `own_in` es una invariante
    // rota. Se deshace el nodo recién creado y el handle queda muerto.
    match scope.own_in(tree, id) {
        Ok(owned) => {
            debug_assert_eq!(owned, id, "Scope::own_in devuelve el mismo id");
            TextHandle {
                id: owned,
                tree: tree.id(),
                scope: scope.clone(),
            }
        }
        Err(error) => {
            debug_assert!(
                false,
                "mount_text: own_in falló tras validar procedencia ({error})"
            );
            if tree.contains(id) {
                tree.remove(id);
            }
            TextHandle {
                id: WidgetId::dangling(),
                tree: tree.id(),
                scope: scope.clone(),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests (100 % CPU: WidgetTree headless + runtime del hub default, patrón
// de los tests del engine y de las demos — los `Signal::new` comparten el
// hub default del proceso, así que los tests con señales se serializan con
// `TEST_LOCK`).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::ContextStore;
    use engine::state::{StateRuntime, drain_ui};
    use engine::taffy::prelude::{Rect, Size, length};
    use engine::taffy::{Overflow, Point};

    /// Serialización de los tests que usan señales: el hub default del
    /// proceso es compartido y el `drain_ui` de un test consumiría las
    /// notificaciones de otro. El lock es GLOBAL del crate (ver
    /// [`crate::test_support`]) para cubrir también a `scope` y `context`,
    /// que drenan el mismo hub.
    fn lock() -> std::sync::MutexGuard<'static, ()> {
        crate::test_support::lock_hub()
    }

    /// Rojo sRGB opaco para los paints de los tests.
    const RED: [f32; 4] = [1.0, 0.2, 0.1, 1.0];
    /// Azul sRGB opaco (el color "nuevo" del test de props).
    const BLUE: [f32; 4] = [0.1, 0.3, 1.0, 1.0];

    /// Props de tarjeta reutilizables: fondo rojo, radio 4, sin hijos.
    fn card_props() -> ContainerProps {
        ContainerProps {
            style: Style::default(),
            paint: Paint::Solid { color: RED },
            corner_radius: 4.0,
            border: None,
            children: Vec::new(),
            scroll: None,
        }
    }

    /// Color de un `Paint::Solid`; entra en pánico si el paint es de otra
    /// variante (aserción de los tests).
    fn solid_color(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
        match tree.paint(id) {
            Paint::Solid { color } => *color,
            other => panic!("se esperaba Paint::Solid, obtuve {other:?}"),
        }
    }

    /// Contenido de un `Paint::Text`; entra en pánico si el paint es de otra
    /// variante (aserción de los tests).
    fn text_content(tree: &WidgetTree, id: WidgetId) -> String {
        match tree.paint(id) {
            Paint::Text { content, .. } => content.clone(),
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }
    }

    /// 1. `update_props` cambia estilo y paint SIN recrear el nodo: mismo
    ///    `WidgetId`, estilo y paint nuevos aplicados.
    #[test]
    fn mount_and_update_props_without_recreating() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();

        let handle = mount_container(&mut tree, &scope, Some(root), card_props());
        let id_original = handle.id();
        assert!(handle.alive(&tree));
        // El radio viaja en el NODO, no en el paint (se aplicó al montar).
        assert_eq!(tree.corner_radius(id_original), Some(4.0));

        let props_nuevos = ContainerProps {
            style: Style {
                size: Size {
                    width: length(200.0),
                    height: length(80.0),
                },
                ..Style::default()
            },
            paint: Paint::Solid { color: BLUE },
            corner_radius: 12.0,
            border: Some(Border {
                width: 2.0,
                color: BLUE,
            }),
            children: Vec::new(),
            scroll: None,
        };
        handle.update_props(&mut tree, &props_nuevos);

        // MISMO WidgetId (el nodo nunca se recreó).
        assert_eq!(handle.id(), id_original);
        assert!(handle.alive(&tree));
        // Estilo nuevo aplicado sobre el mismo nodo.
        assert_eq!(tree.style(id_original).size.width, length(200.0));
        assert_eq!(tree.style(id_original).size.height, length(80.0));
        // Paint nuevo aplicado (solo color) y radio/borde en el nodo.
        assert_eq!(solid_color(&tree, id_original), BLUE);
        assert_eq!(tree.corner_radius(id_original), Some(12.0));
        assert_eq!(
            tree.border(id_original),
            Some(Border {
                width: 2.0,
                color: BLUE,
            })
        );
    }

    /// 2. Tras `scope.dismount` el handle queda huérfano: `alive` false y
    ///    TODOS los métodos son no-op sin panic (guard `tree.contains`).
    #[test]
    fn dismount_via_scope_invalidates_handles() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();

        let container = mount_container(&mut tree, &scope, Some(root), card_props());
        let text = mount_text(
            &mut tree,
            &scope,
            Some(container.id()),
            "vivo",
            Style::default(),
            text_paint("vivo", 14.0, DEFAULT_TEXT_COLOR),
        );
        assert!(container.alive(&tree));
        assert!(text.alive(&tree));

        // El dueño desmonta: el nodo del contenedor (y sus hijos colgantes)
        // salen del árbol.
        let mut scope_mut = scope.clone();
        scope_mut.dismount(&mut tree);

        assert!(!container.alive(&tree), "contenedor desmontado");
        assert!(!text.alive(&tree), "texto desmontado con su scope");
        assert!(!tree.contains(container.id()));

        // Métodos de ambos handles: no-ops SILENCIOSOS (si el guard
        // faltara, el árbol paniquearía por id obsoleto).
        container.set_style(&mut tree, Style::default());
        container.set_paint(&mut tree, Paint::Solid { color: BLUE });
        container.set_children(&mut tree, &[]);
        container.update_props(&mut tree, &card_props());
        text.set_text(&mut tree, "fantasma");
    }

    /// 3. `TextHandle::bind` conecta el circuito completo del engine: el
    ///    valor inicial se pinta al momento del bind (sin drenar) y un
    ///    `set` + `drain_ui` refleja el texto nuevo en el árbol.
    #[test]
    fn text_binding_receives_updates() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let runtime = StateRuntime::new();

        let handle = mount_text(
            &mut tree,
            &scope,
            Some(root),
            "",
            Style::default(),
            text_paint("", 16.0, DEFAULT_TEXT_COLOR),
        );
        let signal = Signal::new(String::from("hola"));
        handle.bind(&mut tree, &signal);

        // Valor inicial aplicado SIN drenar, preservando la tipografía del
        // paint vigente (16 px).
        match tree.paint(handle.id()) {
            Paint::Text {
                content, font_size, ..
            } => {
                assert_eq!(content, "hola");
                assert_eq!(*font_size, 16.0, "tipografía preservada al bindear");
            }
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }

        // Set + drain (patrón engine): el texto nuevo llega al árbol.
        assert!(signal.set(String::from("mundo")));
        assert!(drain_ui(&runtime, &mut tree), "había entrega pendiente");
        assert_eq!(text_content(&tree, handle.id()), "mundo");
    }

    /// 4. EL test de la spec F-01: 25 ciclos de montar (container + text +
    ///    binding) y desmontar desde el scope. Al final NO queda nada en el
    ///    árbol, ninguna suscripción vieja sobrevive (subscriber_count == 0)
    ///    y un set post-dismount no produce NINGÚN efecto observable: el
    ///    callback viejo no corre y el árbol sigue exactamente en su baseline.
    ///    El retorno de `drain_ui` NO se assertea: puede ser `true` aunque no
    ///    itere ningún suscriptor (ver comentario en el cuerpo).
    #[test]
    fn mount_dismount_repeat_returns_to_baseline() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let runtime = StateRuntime::new();
        let signal = Signal::new(0_i32);

        let mut ids_creados: Vec<WidgetId> = Vec::new();
        for _ in 0..25 {
            let scope = Scope::new();
            let container = mount_container(&mut tree, &scope, Some(root), card_props());
            let text = mount_text(
                &mut tree,
                &scope,
                Some(container.id()),
                "iteración",
                Style::default(),
                text_paint("iteración", 14.0, DEFAULT_TEXT_COLOR),
            );
            text.bind(&mut tree, &signal);
            ids_creados.push(container.id());
            ids_creados.push(text.id());

            let mut scope_mut = scope.clone();
            scope_mut.dismount(&mut tree);
        }

        // Baseline de árbol: ningún id creado sobrevive y la raíz conserva
        // su estilo/paint originales.
        assert_eq!(tree.len(), 1, "solo la raíz queda en el árbol");
        for id in &ids_creados {
            assert!(!tree.contains(*id), "id {id:?} debió desmontarse");
        }
        assert!(
            matches!(tree.paint(root), Paint::None),
            "la raíz conserva su paint base"
        );

        // Baseline de suscripciones: cada bind se canceló con el dismount
        // vía `on_cleanup` — el callback viejo ya no está suscrito.
        assert_eq!(
            signal.subscriber_count(),
            0,
            "ninguna suscripción de binding sobrevive al dismount"
        );

        // Un set post-dismount no invoca ningún callback viejo: cero efectos
        // observables. `drain_ui` PUEDE retornar `true` aquí aunque no itere
        // ningún suscriptor: el fan-out de la señal sigue registrado mientras
        // el `Signal` vive, y `drain` reporta la entrega a ese receptor del
        // fan-out (contrato: `true` si se entregó a un receptor vivo). Por eso
        // el baseline real se mide en observables —árbol intacto, contador de
        // suscriptores/callbacks en 0— y NO en el booleano de retorno.
        assert!(signal.set(1));
        let _ = drain_ui(&runtime, &mut tree);
        assert_eq!(
            signal.subscriber_count(),
            0,
            "ningún callback viejo volvió a suscribirse tras el set"
        );
        assert_eq!(
            tree.len(),
            1,
            "el set post-dismount no añadió nodos al árbol"
        );
        for id in &ids_creados {
            assert!(
                !tree.contains(*id),
                "id {id:?} no debe reaparecer tras el set + drain"
            );
        }
        assert!(
            matches!(tree.paint(root), Paint::None),
            "la raíz sigue intacta tras el set post-dismount"
        );

        // El signal sigue plenamente usable para una nueva montura.
        let scope_fresco = Scope::new();
        let fresco = mount_text(
            &mut tree,
            &scope_fresco,
            Some(root),
            "",
            Style::default(),
            text_paint("", 14.0, DEFAULT_TEXT_COLOR),
        );
        fresco.bind(&mut tree, &signal);
        assert!(signal.set(2));
        assert!(drain_ui(&runtime, &mut tree));
        assert_eq!(text_content(&tree, fresco.id()), "2");
    }

    /// 5. Dos instancias (scopes hijos independientes, cada una con su
    ///    `ContextStore` con un valor distinto) NO interfieren: cada handle
    ///    escribió en SU nodo y un cambio en uno deja el otro intacto.
    #[test]
    fn two_instances_isolated() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);

        let parent_scope = Scope::new();
        let scope_a = parent_scope.child();
        let scope_b = parent_scope.child();

        // Contextos independientes con valores distintos.
        let ctx_a = ContextStore::new();
        ctx_a.provide(String::from("etiqueta A"));
        let ctx_b = ContextStore::new();
        ctx_b.provide(String::from("etiqueta B"));

        let texto_a: String = match ctx_a.resolve::<String>() {
            Ok(v) => v,
            Err(_) => panic!("el contexto A debía proveer String"),
        };
        let texto_b: String = match ctx_b.resolve::<String>() {
            Ok(v) => v,
            Err(_) => panic!("el contexto B debía proveer String"),
        };

        let handle_a = mount_text(
            &mut tree,
            &scope_a,
            Some(root),
            "",
            Style::default(),
            text_paint("", 14.0, DEFAULT_TEXT_COLOR),
        );
        let handle_b = mount_text(
            &mut tree,
            &scope_b,
            Some(root),
            "",
            Style::default(),
            text_paint("", 14.0, DEFAULT_TEXT_COLOR),
        );

        // Cada handle escribió en su PROPIO nodo (ids distintos).
        assert_ne!(handle_a.id(), handle_b.id());
        handle_a.set_text(&mut tree, texto_a.clone());
        handle_b.set_text(&mut tree, texto_b.clone());
        assert_eq!(text_content(&tree, handle_a.id()), "etiqueta A");
        assert_eq!(text_content(&tree, handle_b.id()), "etiqueta B");

        // Escribir en A no toca B (sin interferencia).
        handle_a.set_text(&mut tree, "A cambió");
        assert_eq!(text_content(&tree, handle_a.id()), "A cambió");
        assert_eq!(
            text_content(&tree, handle_b.id()),
            "etiqueta B",
            "B intacto tras el cambio en A"
        );

        // Y desmontar un scope no afecta al otro.
        let mut scope_a_mut = scope_a.clone();
        scope_a_mut.dismount(&mut tree);
        assert!(!handle_a.alive(&tree));
        assert!(handle_b.alive(&tree), "B sigue vivo tras desmontar A");
    }

    /// 6. `update_props` con `border: None` NO limpia el grosor: el grosor
    ///    sale de `props.style.border` (como un montaje fresco) y `None` solo
    ///    deja el color transparente.
    #[test]
    fn update_props_border_some_to_none_clears_border() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();

        let mut props = ContainerProps::new(Style::default());
        props.border = Some(Border {
            width: 2.0,
            color: RED,
        });
        let handle = mount_container(&mut tree, &scope, Some(root), props);

        assert_eq!(tree.border_width(handle.id()), Some(2.0));
        assert_eq!(tree.border_color(handle.id()), Some(RED));

        // style.border por defecto = 0: el grosor vuelve a 0 por el ESTILO,
        // no porque `None` lo limpie.
        handle.update_props(&mut tree, &ContainerProps::new(Style::default()));
        assert_eq!(
            tree.border_width(handle.id()),
            Some(0.0),
            "grosor = style.border (0)"
        );
        assert_eq!(
            tree.border_color(handle.id()),
            Some([0.0; 4]),
            "color transparente"
        );

        // Caso con grosor en el estilo: `None` lo CONSERVA (solo color).
        let style_con_borde = Style {
            border: Rect::length(3.0),
            ..Style::default()
        };
        handle.update_props(&mut tree, &ContainerProps::new(style_con_borde));
        assert_eq!(
            tree.border_width(handle.id()),
            Some(3.0),
            "grosor 3 de props.style conservado"
        );
        assert_eq!(
            tree.border_color(handle.id()),
            Some([0.0; 4]),
            "sigue transparente"
        );
    }

    /// 7. `update_props` aplica SIEMPRE el radio: `8 → 0` vuelve a esquinas
    ///    rectas (no se queda con el radio anterior).
    #[test]
    fn update_props_radius_to_zero_applies() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();

        let mut props = ContainerProps::new(Style::default());
        props.corner_radius = 8.0;
        let handle = mount_container(&mut tree, &scope, Some(root), props.clone());
        assert_eq!(tree.corner_radius(handle.id()), Some(8.0));

        let mut sin_radio = props;
        sin_radio.corner_radius = 0.0;
        handle.update_props(&mut tree, &sin_radio);

        assert_eq!(
            tree.corner_radius(handle.id()),
            Some(0.0),
            "8 → 0 se aplica sobre el nodo"
        );
    }

    /// 8. Reaplicar las MISMAS props (incluido el mismo borde y radio) no
    ///    invalida layout: el árbol sigue “fresco” para el viewport dado.
    #[test]
    fn update_props_same_border_does_not_bump_layout() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();

        let mut props = ContainerProps::new(Style {
            size: Size {
                width: length(120.0),
                height: length(40.0),
            },
            // El borde geométrico también viaja en el estilo (fuente del
            // layout): así reaplicar props no produce un diff espurio.
            border: Rect::length(2.0),
            ..Style::default()
        });
        props.corner_radius = 4.0;
        props.border = Some(Border {
            width: 2.0,
            color: RED,
        });
        let handle = mount_container(&mut tree, &scope, Some(root), props.clone());

        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        assert!(tree.compute_layout(root, viewport));
        assert!(!tree.needs_layout(viewport), "layout fresco tras compute");

        handle.update_props(&mut tree, &props);

        assert!(
            !tree.needs_layout(viewport),
            "mismos props (style/paint/radio/borde/hijos) no relayoutan"
        );
    }

    /// 9. Montaje 1E: `scroll: Some(policy)` aplica la política sobre el nodo
    ///    recién creado y lo deja registrado como scroller.
    #[test]
    fn container_scroll_1e_mount_some_vertical_sets_policy_and_registers() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();

        let mut props = ContainerProps::new(Style::default());
        props.scroll = Some(ScrollPolicy::VERTICAL);
        let handle = mount_container(&mut tree, &scope, Some(root), props);

        assert_eq!(
            tree.scroll_policy(handle.id()),
            Some(ScrollPolicy::VERTICAL),
            "Some(policy) se aplica tras crear el nodo"
        );
        assert!(
            tree.scrollable(handle.id()),
            "el nodo queda registrado como scroller"
        );
    }

    /// 10. Montaje 1E: `scroll: None` NO toca el overflow del style.
    #[test]
    fn container_scroll_1e_mount_none_keeps_style_overflow() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();

        let style = Style {
            overflow: Point {
                x: Overflow::Scroll,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };
        let handle = mount_container(
            &mut tree,
            &scope,
            Some(root),
            ContainerProps::new(style.clone()),
        );

        assert_eq!(tree.style(handle.id()).overflow, style.overflow);
        assert_eq!(
            tree.scroll_policy(handle.id()),
            Some(ScrollPolicy::HORIZONTAL),
            "None conserva el overflow de props.style"
        );
        assert!(tree.scrollable(handle.id()));
    }

    /// 11. Update 1E `Some → None`: vuelve al overflow de `props.style` y el
    ///     clamp post-layout reconcilia el offset del eje que dejó de ser
    ///     desplazable.
    #[test]
    fn container_scroll_1e_update_some_to_none_restores_style_and_reconciles_offset() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        let container_style = Style {
            size: Size {
                width: length(100.0),
                height: length(100.0),
            },
            ..Style::default()
        };

        let mut props = ContainerProps::new(container_style.clone());
        props.scroll = Some(ScrollPolicy::BOTH);
        let handle = mount_container(&mut tree, &scope, Some(root), props);

        let child = tree.create_widget(
            Some(handle.id()),
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(300.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        handle.set_children(&mut tree, &[child]);
        assert!(tree.compute_layout(root, viewport));
        assert_eq!(
            tree.set_scroll_offset(handle.id(), [0.0, 40.0]),
            [0.0, 40.0]
        );

        // `scroll: None` + overflow del style solo X desplazable.
        let mut sin_scroll = ContainerProps::new(Style {
            overflow: Point {
                x: Overflow::Scroll,
                y: Overflow::Hidden,
            },
            ..container_style
        });
        sin_scroll.children = vec![child];
        handle.update_props(&mut tree, &sin_scroll);

        assert_eq!(tree.style(handle.id()).overflow, sin_scroll.style.overflow);
        assert_eq!(
            tree.scroll_policy(handle.id()),
            Some(ScrollPolicy::HORIZONTAL)
        );

        // El Y residual se clampa con la geometría fresca.
        assert!(tree.compute_layout(root, viewport));
        tree.run_post_layout_hooks();
        assert_eq!(
            tree.scroll_offset(handle.id())[1],
            0.0,
            "el eje Y deja de ser desplazable y su offset se reconcilia"
        );
    }

    /// 12. Update 1E `Some(BOTH) → Some(HORIZONTAL)`: el eje Y queda en 0.
    #[test]
    fn container_scroll_1e_update_both_to_horizontal_resets_y_offset() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };

        let mut props = ContainerProps::new(Style {
            size: Size {
                width: length(100.0),
                height: length(100.0),
            },
            ..Style::default()
        });
        props.scroll = Some(ScrollPolicy::BOTH);
        let handle = mount_container(&mut tree, &scope, Some(root), props.clone());

        let child = tree.create_widget(
            Some(handle.id()),
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(300.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        props.children = vec![child];
        handle.set_children(&mut tree, &[child]);
        assert!(tree.compute_layout(root, viewport));
        assert_eq!(
            tree.set_scroll_offset(handle.id(), [0.0, 40.0]),
            [0.0, 40.0]
        );

        let mut horizontal = props;
        horizontal.scroll = Some(ScrollPolicy::HORIZONTAL);
        handle.update_props(&mut tree, &horizontal);

        assert_eq!(
            tree.scroll_policy(handle.id()),
            Some(ScrollPolicy::HORIZONTAL)
        );
        assert_eq!(
            tree.scroll_offset(handle.id())[1],
            0.0,
            "HORIZONTAL deshabilita el eje Y en la misma actualización"
        );
    }

    /// 13. El indicador NATIVO está activo por defecto (sin campo en
    ///     `ContainerProps`), el handle lo apaga/enciende y tras el dismount
    ///     la lectura devuelve `None` y el setter es no-op.
    #[test]
    fn container_scroll_indicator_handle_defaults_on_and_guards_dead_id() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();

        let handle = mount_container(&mut tree, &scope, Some(root), card_props());
        assert_eq!(
            handle.scroll_indicator(&tree),
            Some(true),
            "indicador nativo activo por defecto"
        );

        handle.set_scroll_indicator(&mut tree, false);
        assert_eq!(handle.scroll_indicator(&tree), Some(false));
        handle.set_scroll_indicator(&mut tree, true);
        assert_eq!(handle.scroll_indicator(&tree), Some(true));

        let mut scope_mut = scope.clone();
        scope_mut.dismount(&mut tree);
        assert_eq!(
            handle.scroll_indicator(&tree),
            None,
            "id muerto: lectura None"
        );
        // Setter con id muerto: no-op silencioso (sin pánico).
        handle.set_scroll_indicator(&mut tree, false);
        assert_eq!(handle.scroll_indicator(&tree), None);
    }

    /// 14. H2: `mount_container` sobre un scope desmontado no crea nodo y
    ///     devuelve un handle muerto cuyas operaciones son no-op sin panic.
    #[test]
    fn lifecycle_1f_mount_container_on_disposed_scope_returns_dead_handle() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let mut scope = Scope::new();
        scope.bind(&tree).expect("bind de test");
        scope.dismount(&mut tree);
        let baseline = tree.len();

        let handle = mount_container(&mut tree, &scope, Some(root), card_props());

        assert_eq!(tree.len(), baseline, "no deja ningún nodo en el árbol");
        assert!(!handle.alive(&tree), "el handle nace muerto");
        assert!(!tree.contains(handle.id()));

        // Operaciones sobre el handle muerto: no-op silenciosos, sin panic.
        handle.set_style(&mut tree, Style::default());
        handle.set_paint(&mut tree, Paint::Solid { color: BLUE });
        handle.set_children(&mut tree, &[]);
        handle.set_scroll_indicator(&mut tree, false);
        handle.update_props(&mut tree, &card_props());
        assert_eq!(handle.scroll_indicator(&tree), None);
        assert_eq!(tree.len(), baseline);
    }

    /// 15. H2: `mount_text` sobre un scope desmontado no crea nodo y devuelve
    ///     un `TextHandle` muerto (`set_text`/`bind` no-op sin panic).
    #[test]
    fn lifecycle_1f_mount_text_on_disposed_scope_returns_dead_handle() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let mut scope = Scope::new();
        scope.bind(&tree).expect("bind de test");
        scope.dismount(&mut tree);
        let baseline = tree.len();

        let handle = mount_text(
            &mut tree,
            &scope,
            Some(root),
            "fantasma",
            Style::default(),
            text_paint("fantasma", 14.0, DEFAULT_TEXT_COLOR),
        );

        assert_eq!(tree.len(), baseline, "no deja ningún nodo en el árbol");
        assert!(!handle.alive(&tree), "el handle nace muerto");
        assert!(!tree.contains(handle.id()));

        handle.set_text(&mut tree, "tarde");
        let signal = Signal::new(String::from("tarde"));
        handle.bind(&mut tree, &signal);
        assert_eq!(
            signal.subscriber_count(),
            0,
            "bind sobre handle muerto no se suscribe"
        );
        assert_eq!(scope.stats().cleanups, 0, "no registra cleanup tardío");
        assert_eq!(tree.len(), baseline);
    }

    /// 16. H3: `TextHandle::bind` tras el dismount no crea binding ni registra
    ///     `on_cleanup` sobre el scope muerto; un set posterior no escribe.
    #[test]
    fn lifecycle_1f_bind_after_dismount_does_not_subscribe() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let runtime = StateRuntime::new();

        let handle = mount_text(
            &mut tree,
            &scope,
            Some(root),
            "vivo",
            Style::default(),
            text_paint("vivo", 14.0, DEFAULT_TEXT_COLOR),
        );
        let mut scope_mut = scope.clone();
        scope_mut.dismount(&mut tree);

        let signal = Signal::new(String::from("tarde"));
        handle.bind(&mut tree, &signal);

        assert_eq!(
            signal.subscriber_count(),
            0,
            "el binding tardío no se registró"
        );
        assert_eq!(
            scope.stats().cleanups,
            0,
            "no se encoló un cleanup en un scope muerto"
        );
        assert!(!handle.alive(&tree));

        // Un set + drain posterior no encuentra receptor ni nodo que escribir.
        assert!(signal.set(String::from("más tarde")));
        let _ = drain_ui(&runtime, &mut tree);
        assert_eq!(signal.subscriber_count(), 0);
        assert_eq!(
            tree.len(),
            1,
            "solo la raíz: el callback tardío no creó ni revivió nodos"
        );
    }

    /// 17. Callback tardío: un binding cancelado por el dismount no escribe
    ///     aunque la señal cambie y el runtime drene después.
    #[test]
    fn lifecycle_1f_late_binding_after_dismount_does_not_write() {
        let _guard = lock();
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let runtime = StateRuntime::new();

        let handle = mount_text(
            &mut tree,
            &scope,
            Some(root),
            "inicial",
            Style::default(),
            text_paint("inicial", 14.0, DEFAULT_TEXT_COLOR),
        );
        let signal = Signal::new(String::from("inicial"));
        handle.bind(&mut tree, &signal);
        assert_eq!(signal.subscriber_count(), 1);

        let mut scope_mut = scope.clone();
        scope_mut.dismount(&mut tree);
        let baseline_len = tree.len();
        assert_eq!(
            signal.subscriber_count(),
            0,
            "el dismount canceló el binding"
        );

        signal.set(String::from("tarde"));
        let _ = drain_ui(&runtime, &mut tree);

        assert_eq!(signal.subscriber_count(), 0);
        assert_eq!(tree.len(), baseline_len, "no reaparecen nodos");
        assert!(!handle.alive(&tree));
        assert!(
            matches!(tree.paint(root), Paint::None),
            "el callback tardío no escribió en la raíz ni revivió el texto"
        );
    }

    /// 18. Keep-alive: `set_children` descolgando un hijo NO lo destruye (el
    ///     nodo queda detached VIVO); la capa `ui` no introduce Drop.
    #[test]
    fn lifecycle_1f_set_children_keeps_omitted_nodes_alive() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let handle = mount_container(&mut tree, &scope, Some(root), card_props());
        let child = tree.create_widget(Some(handle.id()), Style::default(), Paint::None);

        handle.set_children(&mut tree, &[child]);
        assert_eq!(tree.parent(child), Some(handle.id()));

        // Descolgar el hijo: keep-alive detached, sin `remove`.
        handle.set_children(&mut tree, &[]);
        assert!(tree.contains(child), "el nodo omitido sigue VIVO");
        assert_eq!(tree.parent(child), None, "quedó detached (sin padre)");
        assert!(handle.alive(&tree), "el contenedor sigue vivo");
    }
}
