//! `SelectableText`: envoltura delgada y honesta sobre el texto estático
//! seleccionable del engine ([`engine::SelectableText`]).
//!
//! El control NO reimplementa la selección: el subárbol (contenedor enfocable,
//! nodo de texto con wrap y pool de rectángulos), el shaping por línea visual,
//! los gestos (click, drag de ratón, long press táctil, tiradores), el menú
//! contextual (`Copiar`/`Seleccionar todo`), los atajos de teclado y el hook
//! post-layout viven en [`engine::SelectableText`]. Esta capa añade solo:
//!
//! * **Props tipadas** ([`SelectableTextProps`]): texto, tipografía, padding,
//!   política de wrap y overrides de color; los colores base salen del
//!   [`Theme`] resuelto por contexto.
//! * **Ownership de `Scope`**: el contenedor se registra con
//!   [`Scope::own`], y `mount_selectable_text` crea un contenedor raíz
//!   transparente cuando no se pasa `parent`.
//! * **Handle** ([`SelectableTextHandle`]): lectura/escritura del texto,
//!   selección, limpieza y semántica, guardados por liveness.
//! * **Portapapeles opt-in/opt-out** ([`SelectableClipboard`]): `Copiar` real
//!   en desktop mediante [`engine::Clipboard::new`] (fallando cerrado), el
//!   default del engine en Android y un handle compartido explícito cuando la
//!   app ya tiene uno.
//!
//! # API
//!
//! ```text
//! mount_selectable_text(tree, scope, ctx, parent, props) -> SelectableTextHandle
//!     .id()                 WidgetId del contenedor enfocable
//!     .alive(tree)          scope montado + nodo vivo
//!     .text()               texto actual (copia)
//!     .set_text(tree, s)    reemplazo programático (conserva subárbol/pool)
//!     .selection()          Option<(inicio, fin)> ordenado de chars
//!     .selected_text()      texto seleccionado (copia)
//!     .clear_selection(t)   limpia selección, menú y tiradores
//!     .describe_semantics(tree, store)  publica SemanticRole::Text opt-in
//! ```
//!
//! Todos los métodos toman `&self`: el componente del engine es `Clone` barato
//! y comparte texto/selección/pool por `Rc`; el handle no necesita `RefCell`.
//!
//! # Tema
//!
//! [`mount_selectable_text`] resuelve [`Theme`] desde el [`ContextStore`]
//! (fallback [`Theme::light`]). [`Theme::on_surface`] es el token de texto
//! normal y [`Theme::primary`] con alpha `0.30` el color de selección, así que
//! el bloque es legible en light y dark. [`SelectableTextProps::color`] y
//! [`SelectableTextProps::selection_color`] (`Some(..)`) son overrides
//! explícitos sobre esos tokens.
//!
//! # Layout
//!
//! Montar no computa layout. Un consumidor CPU directo del árbol debe llamar a
//! [`WidgetTree::compute_layout`] y después a
//! [`WidgetTree::run_post_layout_hooks`] (el runtime `App` ya lo hace) para
//! recolocar selección y tiradores tras un resize o un `set_text`.
//!
//! # Handlers del engine
//!
//! Montar NO instala ni reemplaza `on_click`, `on_drag`, `on_long_press`,
//! `on_key`, `on_blur`, `on_context_menu` ni el hook post-layout: todos son
//! propiedad de [`engine::SelectableText`]. Reemplazarlos desde fuera (con el
//! [`WidgetId`] de [`SelectableTextHandle::id`]) desactiva la selección o su
//! sincronización sin que el componente pueda detectarlo. Este control no
//! expone ninguna ruta para hacerlo.
//!
//! # Portapapeles y `Copiar`
//!
//! El texto es de solo lectura, así que la única acción del menú que escribe es
//! `Copiar`. La elección se hace al montar con [`SelectableClipboard`]:
//!
//! * [`SelectableClipboard::Platform`] (default): en Android hereda el handle
//!   perezoso del engine (equivalente interno a `platform_default`, sin JNI en
//!   construcción); en desktop intenta [`engine::Clipboard::new`]. Si el
//!   backend no está disponible se falla cerrado (`None`): el menú del engine
//!   sigue ofreciendo `Copiar` cuando hay rango (la máscara de solo lectura no
//!   consulta el backend), pero la acción no escribe y no entra en pánico.
//!   Nunca se finge una copia.
//! * [`SelectableClipboard::Disabled`]: sin portapapeles; pulsar `Copiar` no
//!   escribe. Útil en tests y en entornos sin backend.
//! * [`SelectableClipboard::Shared`]: handle de la app, compartible entre
//!   varios controles. Para muchos bloques comparte UN `Shared`: cada montaje
//!   con `Platform` en desktop abre su propio backend `arboard`. Es la forma
//!   recomendada de tener un único backend.
//!
//! Construir el handle del engine no lee el portapapeles.
//!
//! # Semántica
//!
//! [`SelectableTextHandle::describe_semantics`] publica
//! [`SemanticRole::Text`](engine::semantics::SemanticRole::Text) con el texto en
//! `label` (nunca duplicado en `value`) en el [`SemanticStore`] del LLAMADOR. El store
//! no se instala automáticamente (misma limitación conocida que el resto del
//! framework): publicar/limpiar entradas es decisión del dueño del store, y
//! `retain_live` es su poda. Sin árbol, el método no puede detectar un nodo
//! removido, por eso recibe `tree` y no publica nada si el widget ya murió.
//!
//! # Límites v1
//!
//! Sin edición, caret, IME, placeholder, autoscroll al arrastrar fuera del
//! viewport, `on_change` ni selección programática: la única mutación de
//! selección es la de los gestos/atajos/menú del engine y
//! [`SelectableTextHandle::clear_selection`]. El texto solo cambia por
//! [`SelectableTextHandle::set_text`]. La selección no notifica eventos.

use std::cell::RefCell;
use std::rc::Rc;

use engine::clipboard::Clipboard;
use engine::selectable_text::{SelectableText, SelectableTextOpts};

use crate::controls::editor_style::EditorTextStyle;
use engine::semantics::SemanticStore;
use engine::taffy::Style;
use engine::tree::{Paint, TreeId, WidgetId, WidgetTree};

use crate::compose::TreeHandle;
use crate::context::ContextStore;
use crate::scope::Scope;
use crate::theme::Theme;
use crate::tree_identity::same_tree;

/// Alpha del rectángulo de selección derivado de [`Theme::primary`].
///
/// Coincide con el default del engine y mantiene legible la selección sobre
/// superficies claras y oscuras sin inventar un token nuevo.
const SELECTION_ALPHA: f32 = 0.30;

/// Origen del portapapeles de un [`SelectableTextHandle`].
///
/// Se elige al montar y no cambia en runtime (el engine guarda el handle en sus
/// `Visuals`). No implementa `Debug` porque el handle de clipboard no es
/// formateable.
#[derive(Default)]
pub enum SelectableClipboard {
    /// Backend de plataforma: hereda el default del engine en Android
    /// (perezoso, sin tocar JNI) e intenta [`Clipboard::new`] en el resto.
    /// Si la construcción falla, el control queda SIN portapapeles.
    #[default]
    Platform,
    /// Sin portapapeles: `Copiar` no puede escribir. Es el modo hermético para
    /// tests y para apps que no quieren abrir el backend del sistema. El menú
    /// del engine no oculta el ítem `Copiar` (su máscara de solo lectura no
    /// consulta el backend), así que pulsarlo no copia.
    Disabled,
    /// Handle explícito compartido con otros controles de la app.
    ///
    /// El llamador es el dueño: crear el [`Clipboard`] una vez y clonar el
    /// `Rc` es el patrón recomendado. Con muchos bloques de texto comparte UN
    /// handle para no abrir un backend por montaje. Las operaciones pueden
    /// fallar cerradas (Android sin puente o sin primer plano), pero nunca
    /// paniquean.
    Shared(Rc<RefCell<Clipboard>>),
}

/// Props de montaje de un [`SelectableTextHandle`].
///
/// El color de texto y el de selección se resuelven del [`Theme`] del
/// [`ContextStore`] (fallback [`Theme::light`]) salvo override explícito. Los
/// defaults restantes replican [`SelectableTextOpts`] del engine (tamaño
/// `14.0`, padding `6.0`). Los colores son RGBA **sRGB** `0.0..=1.0`, igual
/// que [`Paint`].
pub struct SelectableTextProps {
    /// Contenido inicial (puede ser multilínea; los saltos CRLF/CR se
    /// normalizan a LF como en cualquier edición del engine).
    pub text: String,
    /// Tamaño de fuente en px lógicos. Valores no finitos o `< 1.0` se sanean
    /// a `1.0` en el engine. Default `14.0`.
    pub font_size: f32,
    /// Override del color de texto. `None` usa [`Theme::on_surface`], el token
    /// de texto normal del tema vigente.
    pub color: Option<[f32; 4]>,
    /// Padding interior en px lógicos, aplicado en los cuatro lados. Valores
    /// negativos o no finitos se sanean a `0.0`. Default `6.0`.
    pub padding: f32,
    /// Override del color del rectángulo de selección (RGBA, normalmente con
    /// alpha). `None` usa [`Theme::primary`] con alpha `0.30`, el mismo alpha
    /// del default del engine.
    pub selection_color: Option<[f32; 4]>,
    /// `true` activa `overflow-wrap: anywhere` en el nodo de texto: palabras
    /// largas/URLs sin espacios envuelven por grafema.
    pub wrap_anywhere: bool,
    /// Origen del portapapeles para `Copiar`.
    pub clipboard: SelectableClipboard,
}

impl Default for SelectableTextProps {
    fn default() -> Self {
        let opts = SelectableTextOpts::default();
        Self {
            text: opts.text,
            font_size: opts.font_size,
            color: None,
            padding: opts.padding,
            selection_color: None,
            wrap_anywhere: opts.wrap_anywhere,
            clipboard: SelectableClipboard::default(),
        }
    }
}

impl SelectableTextProps {
    /// Props con `text` y todos los demás valores por defecto.
    ///
    /// Los colores quedan en `None` (los resuelve el [`Theme`] al montar); para
    /// un override explícito asigna [`Self::color`]/[`Self::selection_color`].
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// Handle de un texto seleccionable montado.
///
/// ⚠️ No es RAII: el dueño es el [`Scope`]. Tras `scope.dismount` el nodo ya no
/// existe, [`Self::alive`] devuelve `false` y los mutadores con árbol son
/// no-op silenciosos. [`Self::text`]/[`Self::selection`]/[`Self::selected_text`]
/// siguen leyendo el estado huérfano (copia), que ya no se pinta.
pub struct SelectableTextHandle {
    /// Contenedor enfocable creado por el engine (o descendiente del wrapper
    /// raíz si se montó sin `parent`).
    id: WidgetId,
    /// Árbol donde se montó el contenido (contrato 2D.0 §5.5).
    tree: TreeId,
    /// Scope dueño, para invalidar el handle tras el desmonte.
    scope: Scope,
    /// Componente del engine: comparte texto, selección y pool por `Rc`.
    /// `None` en un handle muerto: un montaje rechazado por `TreeMismatch` no
    /// crea árbol, nodos, listeners ni componente.
    selectable: Option<SelectableText>,
}

impl TreeHandle for SelectableTextHandle {
    fn widget_id(&self) -> WidgetId {
        self.id
    }

    fn tree_id(&self) -> TreeId {
        self.tree
    }
}

impl SelectableTextHandle {
    /// Handle muerto para un montaje rechazado por `TreeMismatch` o por un
    /// scope ya desmontado (2D.0 §5.4/§5.7).
    ///
    /// No crea `WidgetTree`, nodos, listeners ni componente: el id es
    /// [`WidgetId::dangling`] y el scope no está vinculado a ningún árbol, así
    /// que todos los métodos son no-op sin paniqueo. Conserva el `TreeId`
    /// recibido para que `alive(&ese)` sea `false` por id colgante.
    fn dead(tree: TreeId) -> Self {
        Self {
            id: WidgetId::dangling(),
            tree,
            scope: Scope::new(),
            selectable: None,
        }
    }

    /// Componente del engine, si este handle nació de un montaje real.
    fn selectable(&self) -> Option<&SelectableText> {
        self.selectable.as_ref()
    }

    /// Identidad de árbol que además trata un handle muerto como no-op sin
    /// diagnóstico: un handle muerto debe aceptar cualquier árbol en silencio.
    fn tree_matches(&self, tree: &WidgetTree) -> bool {
        if self.selectable.is_none() || self.scope.disposed() {
            return false;
        }
        same_tree(self.tree, tree)
    }

    /// Id del contenedor enfocable del componente.
    ///
    /// Es el widget que recibe foco, click, drag y teclas. Sus handlers y su
    /// hook post-layout son propiedad del engine: no los reemplaces desde
    /// fuera o la selección/geometría dejan de funcionar.
    #[must_use]
    pub fn id(&self) -> WidgetId {
        self.id
    }

    /// `true` si el scope sigue montado y el contenedor sigue vivo en `tree`.
    ///
    /// Un nodo removido manualmente (o desmontado) devuelve `false`; tras el
    /// desmonte los métodos con árbol son no-op y no paniquean.
    #[must_use]
    pub fn alive(&self, tree: &WidgetTree) -> bool {
        tree.id() == self.tree && !self.scope.disposed() && tree.contains(self.id)
    }

    /// Texto actual (copia, ya normalizado a LF).
    #[must_use]
    pub fn text(&self) -> String {
        self.selectable
            .as_ref()
            .map_or_else(String::new, SelectableText::text)
    }

    /// Reemplaza el texto sin recrear el subárbol ni el pool de selección.
    ///
    /// Delega en el engine: la selección vigente se clampa y se ajusta a
    /// frontera de grafema (un rango colapsado se descarta) y el gesto táctil
    /// y el menú abiertos se cierran. No hay `on_change`. No-op si el
    /// contenedor ya no está vivo. La geometría nueva se aplica en el hook
    /// post-layout (ver `run_post_layout_hooks` en la doc del módulo).
    pub fn set_text(&self, tree: &mut WidgetTree, text: impl Into<String>) {
        if !self.tree_matches(tree) {
            return;
        }
        let Some(selectable) = self.selectable() else {
            return;
        };
        selectable.set_text(tree, text);
    }

    /// Selección actual como rango ORDENADO `(inicio, fin)` de índices de
    /// **char**. `None` sin selección o con rango colapsado.
    #[must_use]
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.selectable.as_ref().and_then(SelectableText::selection)
    }

    /// Texto seleccionado (copia). Cadena vacía si no hay selección.
    #[must_use]
    pub fn selected_text(&self) -> String {
        self.selectable
            .as_ref()
            .map_or_else(String::new, SelectableText::selected_text)
    }

    /// Limpia selección, menú y tiradores. Idempotente y seguro aunque el
    /// contenedor ya haya muerto (el engine retira los ids del gesto con
    /// guards de liveness).
    pub fn clear_selection(&self, tree: &mut WidgetTree) {
        if !self.tree_matches(tree) {
            return;
        }
        let Some(selectable) = self.selectable() else {
            return;
        };
        selectable.clear_selection(tree);
    }

    /// Publica la metadata accesible en el [`SemanticStore`] del llamador.
    ///
    /// Rol [`SemanticRole::Text`](engine::semantics::SemanticRole::Text) con el
    /// texto en `label`; no duplica el contenido en `value`. No-op si el scope
    /// está desmontado o si el contenedor ya no está vivo en `tree`; el store
    /// sigue siendo propiedad del llamador (no se instala ni se poda aquí).
    pub fn describe_semantics(&self, tree: &WidgetTree, store: &mut SemanticStore) {
        if !self.alive(tree) {
            return;
        }
        let Some(selectable) = self.selectable() else {
            return;
        };
        store.set_semantic(self.id, selectable.describe_semantics());
    }
}

/// Monta un texto seleccionable bajo `parent` (o como raíz si `parent == None`),
/// registra su nodo en `scope` y devuelve su handle.
///
/// El tema se resuelve de `ctx` (fallback [`Theme::light`], igual que el resto
/// de controles): [`Theme::on_surface`] aporta el color de texto y
/// [`Theme::primary`] con alpha `0.30` el color de selección, salvo override
/// explícito en [`SelectableTextProps`].
///
/// Con `parent == None` se crea un contenedor raíz transparente y NO enfocable
/// (`create_widget(None, …)` reemplaza la raíz anterior); tanto ese wrapper
/// como el contenedor del engine quedan registrados en `scope`, así que el
/// dismount destruye el subárbol completo. Con `Some(parent)` solo se registra
/// el contenedor del componente: el padre pertenece al llamador.
///
/// El portapapeles se resuelve una sola vez con [`SelectableClipboard`] y no se
/// lee: montar nunca toca el contenido del clipboard.
///
/// Montar NO computa layout. Un consumidor CPU directo del árbol debe llamar a
/// [`WidgetTree::compute_layout`] y después a
/// [`WidgetTree::run_post_layout_hooks`] (el runtime `App` ya lo hace) para
/// recolocar selección y tiradores tras un resize o [`SelectableTextHandle::set_text`].
///
/// # Panics
///
/// Si `parent` es un id obsoleto (contrato de [`WidgetTree::create_widget`]):
/// pasa siempre un `WidgetId` vivo, o `None` para montar como raíz.
#[must_use]
pub fn mount_selectable_text(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    props: SelectableTextProps,
) -> SelectableTextHandle {
    mount_selectable_text_styled(tree, scope, ctx, parent, props, &EditorTextStyle::default())
}

/// Igual que [`mount_selectable_text`] pero aplica los overrides de
/// [`EditorTextStyle`] tras resolver props y tema.
///
/// Solo aplica `font_size`, `text_color` (como `color`) y `selection_color`;
/// `placeholder_color`, `caret_color` y `caret_width` se ignoran porque este
/// editor no tiene placeholder ni caret.
#[must_use]
pub fn mount_selectable_text_styled(
    tree: &mut WidgetTree,
    scope: &Scope,
    ctx: &ContextStore,
    parent: Option<WidgetId>,
    props: SelectableTextProps,
    style: &EditorTextStyle,
) -> SelectableTextHandle {
    match scope.bind(tree) {
        Ok(()) => {}
        Err(crate::scope::ScopeBindError::Disposed) => {
            // Caso legítimo 2A/2B: scope terminal; handle muerto sin nodos.
            return SelectableTextHandle::dead(tree.id());
        }
        Err(crate::scope::ScopeBindError::TreeMismatch { .. }) => {
            debug_assert!(
                false,
                "mount_selectable_text: el scope pertenece a otro árbol"
            );
            return SelectableTextHandle::dead(tree.id());
        }
    }
    let SelectableTextProps {
        text,
        font_size,
        color,
        padding,
        selection_color,
        wrap_anywhere,
        clipboard,
    } = props;

    let theme = ctx.resolve::<Theme>().unwrap_or_else(|_| Theme::light());
    let color = color.unwrap_or_else(|| theme.on_surface.to_array());
    let selection_color = selection_color.unwrap_or_else(|| selection_color_for(&theme));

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
                        "mount_selectable_text: own_in(wrapper) falló tras validar procedencia ({error})"
                    );
                    if tree.contains(wrapper) {
                        tree.remove(wrapper);
                    }
                    return SelectableTextHandle::dead(tree.id());
                }
            }
            wrapper
        }
    };

    // El default del engine aporta el handle perezoso de Android; en desktop
    // es `None` y `Platform` intenta `Clipboard::new` (falla cerrado).
    let engine_default = SelectableTextOpts::default().clipboard;
    let mut opts = SelectableTextOpts {
        text,
        font_size,
        color,
        padding,
        selection_color,
        clipboard: resolve_clipboard(clipboard, engine_default),
        wrap_anywhere,
    };
    style.apply_to_selectable_text(&mut opts);

    let selectable = SelectableText::new(tree, wrapper, opts);
    let id = selectable.widget();
    // El wrapper raíz ya cubre este nodo; registrar también el contenedor
    // sigue el mismo patrón que `mount_text_area` (el guard `contains` del
    // dismount ignora el segundo si el primero ya lo destruyó). La procedencia
    // ya se validó: un error aquí es una invariante rota.
    match scope.own_in(tree, id) {
        Ok(owned) => {
            debug_assert_eq!(owned, id, "Scope::own_in devuelve el mismo id");
        }
        Err(error) => {
            debug_assert!(
                false,
                "mount_selectable_text: own_in(id) falló tras validar procedencia ({error})"
            );
            if tree.contains(id) {
                tree.remove(id);
            }
            return SelectableTextHandle::dead(tree.id());
        }
    }

    SelectableTextHandle {
        id,
        tree: tree.id(),
        scope: scope.clone(),
        selectable: Some(selectable),
    }
}

/// Resuelve el portapapeles de `choice`; `engine_default` es el que aporta
/// [`SelectableTextOpts::default`] (Android).
fn resolve_clipboard(
    choice: SelectableClipboard,
    engine_default: Option<Rc<RefCell<Clipboard>>>,
) -> Option<Rc<RefCell<Clipboard>>> {
    resolve_clipboard_with(choice, engine_default, || {
        Clipboard::new()
            .ok()
            .map(|clipboard| Rc::new(RefCell::new(clipboard)))
    })
}

/// Lógica pura de [`resolve_clipboard`] con el constructor inyectable: permite
/// probar el opt-out y el fallo cerrado sin abrir un backend real del SO.
fn resolve_clipboard_with(
    choice: SelectableClipboard,
    engine_default: Option<Rc<RefCell<Clipboard>>>,
    make_platform: impl FnOnce() -> Option<Rc<RefCell<Clipboard>>>,
) -> Option<Rc<RefCell<Clipboard>>> {
    match choice {
        SelectableClipboard::Disabled => None,
        SelectableClipboard::Shared(clipboard) => Some(clipboard),
        SelectableClipboard::Platform => engine_default.or_else(make_platform),
    }
}

/// Color de selección coherente con el tema: acento primario al
/// [`SELECTION_ALPHA`] (mismo alpha que el default del engine).
fn selection_color_for(theme: &Theme) -> [f32; 4] {
    let mut color = theme.primary.to_array();
    color[3] = SELECTION_ALPHA;
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
    use engine::long_press::{LongPressInfo, LongPressPhase};
    use engine::semantics::SemanticRole;
    use engine::taffy::prelude::{Size, length};

    fn root(tree: &mut WidgetTree) -> WidgetId {
        tree.create_widget(None, Style::default(), Paint::None)
    }

    fn viewport() -> Size<f32> {
        Size {
            width: 180.0,
            height: 300.0,
        }
    }

    fn props(text: &str) -> SelectableTextProps {
        SelectableTextProps {
            text: text.to_owned(),
            clipboard: SelectableClipboard::Disabled,
            ..SelectableTextProps::default()
        }
    }

    fn select_all_key() -> KeyInfo {
        let modifiers = KeyModifiers {
            cmd: cfg!(target_os = "macos"),
            ctrl: cfg!(not(target_os = "macos")),
            ..KeyModifiers::default()
        };
        KeyInfo {
            key: EngineKey::Character('a'),
            text: Some('a'),
            modifiers,
        }
    }

    fn long_press(position: [f32; 2], target: WidgetId) -> LongPressInfo {
        LongPressInfo {
            phase: LongPressPhase::Started,
            position,
            target,
        }
    }

    /// Origen absoluto (px de ventana) del widget: suma `location` de la
    /// cadena y descuenta el scroll de cada ancestro scrolleable, la misma
    /// geometría que usa el hit-test del engine.
    fn absolute_origin(tree: &WidgetTree, id: WidgetId) -> [f32; 2] {
        let mut origin = [0.0, 0.0];
        let mut current = Some(id);
        while let Some(widget) = current {
            if let Some(layout) = tree.layout(widget) {
                origin[0] += layout.location.x;
                origin[1] += layout.location.y;
            }
            let parent = tree.parent(widget);
            if let Some(parent) = parent.filter(|parent| tree.scrollable(*parent)) {
                let offset = tree.scroll_offset(parent);
                origin[0] -= offset[0];
                origin[1] -= offset[1];
            }
            current = parent;
        }
        origin
    }

    fn is_paint_text(paint: &Paint, needle: &str) -> bool {
        match paint {
            Paint::Text { content, .. } => content.as_str() == needle,
            _ => false,
        }
    }

    /// Primer widget (DFS) cuyo `Paint::Text` coincide con `needle`.
    fn find_paint_text(tree: &WidgetTree, parent: WidgetId, needle: &str) -> Option<WidgetId> {
        if is_paint_text(tree.paint(parent), needle) {
            return Some(parent);
        }
        for child in tree.children(parent) {
            if let Some(found) = find_paint_text(tree, *child, needle) {
                return Some(found);
            }
        }
        None
    }

    /// ¿Algún hijo directo de `parent` pinta `color` como `Paint::Solid`?
    fn painted_solid(tree: &WidgetTree, parent: WidgetId, color: [f32; 4]) -> bool {
        tree.children(parent).iter().any(|child| {
            matches!(
                tree.paint(*child),
                Paint::Solid { color: painted, .. } if *painted == color
            )
        })
    }

    /// 1. Montaje: el contenedor cuelga del padre, es el único enfocable de su
    ///    subárbol, el scope lo posee y el dismount lo destruye (idempotente).
    #[test]
    fn mount_creates_owned_subtree_and_dismount_is_idempotent() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let mut scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_selectable_text(&mut tree, &scope, &ctx, Some(root), props("hola"));

        let id = handle.id();
        assert!(tree.contains(id));
        assert_eq!(tree.parent(id), Some(root));
        assert!(
            tree.widget_data(id).focusable(),
            "el contenedor es enfocable"
        );
        let children = tree.children(id).to_vec();
        assert_eq!(children.len(), 1, "contenedor + un nodo de texto");
        assert!(
            !tree.widget_data(children[0]).focusable(),
            "el texto es decorativo"
        );
        assert_eq!(tree.focused(), None, "montar no roba el foco");
        assert!(handle.alive(&tree));

        scope.dismount(&mut tree);
        assert!(!handle.alive(&tree));
        assert!(!tree.contains(id));
        assert!(tree.contains(root), "el padre es del llamador y sigue vivo");

        // Segunda llamada: no-op, no paniquea.
        scope.dismount(&mut tree);
        assert!(!handle.alive(&tree));
    }

    /// 2. Sin `parent`, la capa `ui` crea y posee un wrapper transparente no
    ///    enfocable para no reemplazar la raíz del componente directamente.
    #[test]
    fn mount_as_root_creates_owned_wrapper() {
        let mut tree = WidgetTree::new();
        let mut scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_selectable_text(&mut tree, &scope, &ctx, None, props("raíz"));

        let id = handle.id();
        let wrapper = tree.parent(id).expect("wrapper raíz");
        assert!(!tree.widget_data(wrapper).focusable());
        assert!(tree.widget_data(id).focusable());

        scope.dismount(&mut tree);
        assert!(!tree.contains(wrapper));
        assert!(!tree.contains(id));
    }

    /// 3. Props: texto normalizado, tipografía/color en el `Paint::Text`,
    ///    padding en el estilo y color de selección en el pool.
    #[test]
    fn props_are_forwarded_to_engine() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_selectable_text(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            SelectableTextProps {
                text: String::from("uno\r\ndos"),
                font_size: 21.0,
                color: Some([1.0, 0.25, 0.5, 1.0]),
                padding: 9.0,
                selection_color: Some([0.1, 0.2, 0.3, 0.4]),
                wrap_anywhere: false,
                clipboard: SelectableClipboard::Disabled,
            },
        );
        let id = handle.id();

        let text_id = tree.children(id)[0];
        match tree.paint(text_id) {
            Paint::Text {
                content,
                font_size,
                color,
                ..
            } => {
                assert_eq!(content, "uno\ndos", "CRLF normalizado a LF");
                assert_eq!(*font_size, 21.0);
                assert_eq!(*color, [1.0, 0.25, 0.5, 1.0]);
            }
            other => panic!("el texto debe ser Paint::Text, obtuve {other:?}"),
        }
        assert_eq!(tree.style(id).padding.left, length(9.0));
        assert_eq!(tree.style(id).padding.right, length(9.0));
        assert_eq!(tree.style(id).padding.top, length(9.0));
        assert_eq!(tree.style(id).padding.bottom, length(9.0));
        assert_eq!(handle.text(), "uno\ndos");

        // Selección completa (atajo del engine) para materializar el pool.
        tree.set_focus(Some(id));
        assert!(tree.invoke_on_key(id, &select_all_key()));
        assert!(handle.selection().is_some());
        assert!(
            painted_solid(&tree, id, [0.1, 0.2, 0.3, 0.4]),
            "el pool de selección usa el override de selection_color"
        );
    }

    /// 4. Tema: el color de texto sale de `Theme::on_surface` y el de selección
    ///    de `Theme::primary` al alpha del engine, en light y en dark; los
    ///    overrides de props ganan (cubierto en el test 3).
    #[test]
    fn theme_resolves_text_and_selection_defaults() {
        let light = Theme::light();
        let mut tree = WidgetTree::new();
        let light_root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle =
            mount_selectable_text(&mut tree, &scope, &ctx, Some(light_root), props("tema"));
        let id = handle.id();
        let text_id = tree.children(id)[0];
        match tree.paint(text_id) {
            Paint::Text { color, .. } => {
                assert_eq!(*color, light.on_surface.to_array(), "token de texto normal");
            }
            other => panic!("el texto debe ser Paint::Text, obtuve {other:?}"),
        }
        tree.set_focus(Some(id));
        assert!(tree.invoke_on_key(id, &select_all_key()));
        assert!(painted_solid(&tree, id, selection_color_for(&light)));

        // El contexto dark gana sobre el fallback light.
        let dark = Theme::dark();
        let mut tree = WidgetTree::new();
        let dark_root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        ctx.provide(dark.clone());
        let handle = mount_selectable_text(&mut tree, &scope, &ctx, Some(dark_root), props("tema"));
        let id = handle.id();
        let text_id = tree.children(id)[0];
        match tree.paint(text_id) {
            Paint::Text { color, .. } => {
                assert_eq!(*color, dark.on_surface.to_array(), "tema dark desde ctx");
            }
            other => panic!("el texto debe ser Paint::Text, obtuve {other:?}"),
        }
        tree.set_focus(Some(id));
        assert!(tree.invoke_on_key(id, &select_all_key()));
        assert!(painted_solid(&tree, id, selection_color_for(&dark)));
    }

    /// 5. `set_text`/`selection`/`selected_text`/`clear_selection` delegan en
    ///    el engine y sus handlers de teclado/click siguen instalados.
    #[test]
    fn text_and_selection_api_delegate_without_replacing_handlers() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_selectable_text(&mut tree, &scope, &ctx, Some(root), props("hola"));
        let id = handle.id();

        handle.set_text(&mut tree, "mundo");
        assert_eq!(handle.text(), "mundo");

        // Select all: prueba que `on_key` sigue siendo el handler del engine.
        tree.set_focus(Some(id));
        assert!(tree.invoke_on_key(id, &select_all_key()));
        assert_eq!(handle.selection(), Some((0, 5)));
        assert_eq!(handle.selected_text(), "mundo");

        handle.clear_selection(&mut tree);
        assert_eq!(handle.selection(), None);
        assert_eq!(handle.selected_text(), "");

        // Click del engine: limpia la selección y enfoca (no lo reemplazamos).
        // El componente registra `on_click_at`; la ruta real es la variante con
        // posición (el handler la ignora).
        assert!(tree.invoke_on_key(id, &select_all_key()));
        assert!(handle.selection().is_some());
        tree.invoke_on_click_at(id, [0.0, 0.0]);
        assert_eq!(handle.selection(), None);
        assert_eq!(tree.focused(), Some(id));
    }

    /// 6. `wrap_anywhere` llega al layout real: una URL sin espacios ocupa
    ///    más alto cuando el wrap por grafema está activo.
    #[test]
    fn wrap_anywhere_changes_real_wrapped_height() {
        let url = "https://example.invalid/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let text_height = |wrap_anywhere: bool| {
            let mut tree = WidgetTree::new();
            // La raíz siempre llena la viewport (180 px): el ancho efectivo del
            // wrap es el de la viewport, no el del `Style` de la raíz.
            let root = tree.create_widget(None, Style::default(), Paint::None);
            let scope = Scope::new();
            let ctx = ContextStore::new();
            let handle = mount_selectable_text(
                &mut tree,
                &scope,
                &ctx,
                Some(root),
                SelectableTextProps {
                    text: url.to_owned(),
                    padding: 0.0,
                    wrap_anywhere,
                    ..props("")
                },
            );
            assert!(tree.compute_layout(root, viewport()));
            let text_id = tree.children(handle.id())[0];
            let layout = tree.layout(text_id).expect("layout del nodo de texto");
            layout.size.height
        };

        let one_line = text_height(false);
        let wrapped = text_height(true);
        assert!(
            wrapped > one_line,
            "wrap anywhere debe producir más líneas ({wrapped} > {one_line})"
        );
    }

    /// 7. Liveness: un nodo removido deja de estar vivo y los mutadores son
    ///    no-op; la semántica no publica entradas huérfanas.
    #[test]
    fn removed_node_is_not_alive_and_apis_do_not_panic() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_selectable_text(&mut tree, &scope, &ctx, Some(root), props("estable"));
        let id = handle.id();

        tree.remove(id);
        assert!(!handle.alive(&tree));

        handle.set_text(&mut tree, "noop");
        handle.clear_selection(&mut tree);
        assert_eq!(handle.text(), "estable", "set_text falla cerrado sin nodo");
        assert_eq!(handle.selection(), None);

        let mut store = SemanticStore::default();
        handle.describe_semantics(&tree, &mut store);
        assert!(
            store.semantic(id).is_none(),
            "sin nodo vivo no se publica semántica huérfana"
        );
    }

    /// 8. Semántica: se publica solo con el nodo vivo, con rol `Text` y el
    ///    texto vigente en `label` (sin `value` duplicado).
    #[test]
    fn describe_semantics_publishes_text_role_while_alive() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let handle = mount_selectable_text(&mut tree, &scope, &ctx, Some(root), props("leíble"));
        let id = handle.id();

        let mut store = SemanticStore::default();
        handle.describe_semantics(&tree, &mut store);
        let info = store.semantic(id).expect("entrada semántica");
        assert!(matches!(info.role, SemanticRole::Text));
        assert_eq!(info.label, "leíble");
        assert!(info.value.is_none(), "el texto no se duplica en value");
    }

    /// 9. `Disabled` nunca construye backend (modo hermético): ni siquiera
    ///    consulta el default del engine.
    #[test]
    fn clipboard_disabled_never_builds_a_backend() {
        let mut built = 0;
        let resolved = resolve_clipboard_with(SelectableClipboard::Disabled, None, || {
            built += 1;
            None
        });
        assert!(resolved.is_none());
        assert_eq!(built, 0, "Disabled no debe abrir el portapapeles");
    }

    /// 10. `Platform` sin default del engine cae al constructor inyectado; si
    ///     falla, se falla cerrado sin pánico (no exige un SO real en tests).
    #[test]
    fn clipboard_platform_falls_back_and_fails_closed() {
        let mut built = 0;
        let resolved = resolve_clipboard_with(SelectableClipboard::Platform, None, || {
            built += 1;
            None
        });
        assert!(resolved.is_none(), "sin backend no hay clipboard");
        assert_eq!(built, 1, "Platform intenta el constructor una vez");
    }

    /// 11. Acción `Seleccionar todo` del menú del engine por rutas públicas:
    ///     el long press abre el menú y el click del ítem real despacha la
    ///     selección completa. No accede a `text_selection` (privado): localiza
    ///     el label pintado y usa `invoke_on_click` del `set_on_click` que el
    ///     engine registró en el ítem.
    #[test]
    fn menu_select_all_action_selects_whole_text() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let text_props = props("hola mundo");
        let handle = mount_selectable_text(&mut tree, &scope, &ctx, Some(root), text_props);
        let id = handle.id();
        let text_id = tree.children(id)[0];
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();

        let origin = absolute_origin(&tree, text_id);
        let position = [origin[0] + 2.0, origin[1] + 7.0];
        tree.invoke_on_long_press(id, &long_press(position, text_id));
        assert_eq!(handle.selection(), Some((0, 4)), "selecciona la palabra");

        let label = find_paint_text(&tree, root, "Seleccionar todo")
            .expect("el menú ofrece Seleccionar todo");
        let item = tree.parent(label).expect("item del menú");
        tree.invoke_on_click(item);

        assert_eq!(handle.selection(), Some((0, 10)));
        assert_eq!(handle.selected_text(), "hola mundo");
        assert!(!tree.contains(item), "la acción cierra el menú");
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

    #[test]
    fn controls_2b_style_selectable_text_default_matches_classic() {
        let mut classic_tree = WidgetTree::new();
        let classic_root = root(&mut classic_tree);
        let classic_scope = Scope::new();
        let ctx = ContextStore::new();
        let classic = mount_selectable_text(
            &mut classic_tree,
            &classic_scope,
            &ctx,
            Some(classic_root),
            props("hola"),
        );

        let mut styled_tree = WidgetTree::new();
        let styled_root = root(&mut styled_tree);
        let styled_scope = Scope::new();
        let styled = mount_selectable_text_styled(
            &mut styled_tree,
            &styled_scope,
            &ctx,
            Some(styled_root),
            props("hola"),
            &EditorTextStyle::default(),
        );

        assert_eq!(
            subtree_snapshot_2b(&classic_tree, classic.id()),
            subtree_snapshot_2b(&styled_tree, styled.id()),
            "el estilo por defecto no cambia Paint/Style del subárbol"
        );
    }

    #[test]
    fn controls_2b_style_selectable_text_applies_font_and_colors() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let ctx = ContextStore::new();
        let text = [0.1, 0.2, 0.3, 1.0];
        let selection = [0.2, 0.3, 0.4, 0.5];
        let handle = mount_selectable_text_styled(
            &mut tree,
            &scope,
            &ctx,
            Some(root),
            props("hola"),
            &EditorTextStyle {
                font_size: Some(21.0),
                text_color: Some(text),
                placeholder_color: Some([1.0; 4]),
                caret_color: Some([1.0; 4]),
                caret_width: Some(7.0),
                selection_color: Some(selection),
            },
        );
        let id = handle.id();
        let text_id = tree.children(id)[0];
        match tree.paint(text_id) {
            Paint::Text {
                font_size, color, ..
            } => {
                assert_eq!(*font_size, 21.0, "font_size aplicado");
                assert_eq!(*color, text, "text_color aplicado como color");
            }
            other => panic!("el texto debe ser Paint::Text, obtuve {other:?}"),
        }

        tree.set_focus(Some(id));
        assert!(tree.invoke_on_key(id, &select_all_key()));
        assert!(
            painted_solid(&tree, id, selection),
            "selection_color aplicado (placeholder/caret ignorados)"
        );
    }
}
