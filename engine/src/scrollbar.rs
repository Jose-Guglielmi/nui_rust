//! ScrollBar (F10b): track + thumb acoplado a un scrollable del tree.
//!
//! El componente añade DOS widgets al árbol, hijos de `parent`:
//!
//! ```text
//! parent (dimensiona el área visible)
//! ├── target   (scrollable: `set_scrollable(true)`)
//! ├── track    (absoluto, pegado al borde según orientación)
//! │   └── thumb (absoluto, dentro del track)
//! ```
//!
//! # Docking
//!
//! El track se ancla con `Position::Absolute` al padding box del `parent`
//! usando SOLO insets nativos (desde 1F todo nodo es containing block de sus
//! hijos absolutos, sin exigir `Position::Relative`):
//!
//! * [`Orientation::Vertical`] → `top: 0`, `bottom: reserve`, `right: 0` y
//!   grosor [`ScrollBarOpts::thickness`] en X.
//! * [`Orientation::Horizontal`] → `left: 0`, `right: reserve`, `bottom: 0` y
//!   grosor en Y.
//!
//! `reserve` es `0` salvo que exista OTRA barra visible sobre el mismo
//! `target` en la orientación perpendicular: entonces la vertical cede el
//! grosor de la horizontal en su `bottom` y la horizontal cede el grosor de la
//! vertical en su `right`, de modo que los dos tracks no se solapan en la
//! esquina. La detección NO usa un registro global: recorre los hermanos del
//! track y solo considera los que el mecanismo `scroll_proxy` ya asocia al
//! mismo `target`; las barras muertas desaparecen del árbol y no dejan estado.
//!
//! Ya NO se compensa ningún bug de taffy con tamaños explícitos derivados del
//! layout del `parent`: el eje largo se resuelve con insets contra el padding
//! box del padre directo. Al ser absolutos, track y thumb quedan fuera del
//! flujo flexbox y no alteran el layout del contenido.
//!
//! # Tamaños
//!
//! El track solo fija explícitamente el eje corto (`thickness`); el largo lo
//! determinan los insets. El thumb sigue siendo dinámico: su largo y recorrido
//! se derivan del layout REAL del track (puede quedar un compute por detrás de
//! `sync`, por eso el settle post-layout vuelve a sincronizar).
//!
//! # Sincronización
//!
//! [`ScrollBar::sync`] es la ÚNICA fuente de verdad visual: lee
//! `scroll_offset`/`scroll_max` del target y el largo del track derivado de su
//! layout real, y escribe el largo/posición del thumb y la
//! visibilidad de ambos. Se engancha
//! en tres vías:
//!
//! 1. `attach` hace el primer sync.
//! 2. Un listener de scroll del target la invoca en CADA cambio de offset
//!    (rueda, pan táctil y arrastre del thumb pasan todos por
//!    `set_scroll_offset`, que dispara el evento). Es ADITIVO, así que varias
//!    barras sobre el mismo target conviven y no pisan el `on_scroll` de la
//!    app.
//! 3. Un listener `PostLayout` en el target la invoca tras cada layout, para
//!    cubrir cambios de contenido o de viewport SIN evento `Scroll`. Es
//!    idempotente (no reescribe estilos idénticos) y no crea ciclos.
//!
//! La visibilidad se controla con [`ScrollBarVisibility`] (`Hidden`/`Auto`/
//! `Always`) y es independiente de la política de scroll. Si `scroll_max` del
//! eje es `0` y la visibilidad es `Auto`, el track y el thumb se ocultan con
//! `Display::None`; `Always` los mantiene visibles y `Hidden` los oculta
//! siempre sin tocar la capacidad de desplazamiento del target.
//!
//! # Fórmula del thumb
//!
//! Con `L = track_len` y `max = scroll_max`:
//!
//! ```text
//! thumb_len = (L² / (L + max)).max(min_thumb).min(L)
//! thumb_pos = offset / max · (L − thumb_len)
//! ```
//!
//! Es la aproximación estándar de un scrollbar cuando el viewport del
//! contenido se toma igual al largo del track (`L`): el thumb representa la
//! fracción visible `L / (L + max)`, que con `viewport ≈ L` es
//! `L / (contenido)`. El `min_thumb` garantiza un blanco de agarre mínimo
//! aunque haya mucho contenido.
//!
//! # Arrastre del thumb
//!
//! El thumb registra `set_on_drag` (Fase 9). En [`DragPhase::Started`] se
//! guarda el offset actual del target y se marca el gesto como activo
//! (color [`ScrollBarOpts::thumb_active_color`]); en [`DragPhase::Moved`] el
//! delta acumulado se convierte a offset con la proporción inversa
//! `max / (L − thumb_len)` y se aplica con `set_scroll_offset`, cuyo hook
//! `on_scroll` vuelve a llamar a `sync` (NO se sincroniza a mano en `Moved`
//! para evitar doble trabajo); [`DragPhase::Ended`] y
//! [`DragPhase::Cancelled`] restauran el color normal. Si durante el gesto
//! `max == 0` (el contenido dejó de desbordar), el `Moved` es un no-op
//! defensivo. Si los ids del subárbol mueren a mitad de gesto, `Started` y
//! `Moved` son no-op; `Ended`/`Cancelled` limpian el estado interno del gesto
//! y, si el thumb sigue vivo, restauran su color normal sin leer geometría del
//! target muerto.
//!
//! # Ciclo de vida de los ids
//!
//! [`ScrollBar`] NO posee el ciclo de vida de sus widgets: `attach` crea
//! track/thumb y engancha handlers, pero no hay `Drop` ni hook de eliminación
//! que los borre o que restaure los callbacks del target. Si la app elimina el
//! target, el track o el thumb (p. ej. con [`WidgetTree::remove`]), el handle
//! y los closures que sobrevivan detectan los ids muertos con
//! [`WidgetTree::contains`] y pasan a ser NO-OP:
//!
//! * [`ScrollBar::sync`] no toca estilos ni geometría (y no entra en pánico
//!   por ids obsoletos).
//! * Un drag [`DragPhase::Started`]/[`DragPhase::Moved`] no lee offset ni
//!   layout, y no repinta. [`DragPhase::Ended`]/[`DragPhase::Cancelled`]
//!   limpian el flag privado de gesto y, si el thumb sigue vivo, restauran su
//!   paint normal sin leer la geometría del target muerto.
//! * Hover-enter/leave no repintan.
//! * Si el target sigue VIVO, su listener de scroll y su hook post-layout
//!   detectan `!alive` en el siguiente evento/dispatch y se desregistran
//!   ([`WidgetTree::remove_listener`]); no se acumulan al re-adjuntar barras ni
//!   pisan un `set_on_scroll` de la app (mecanismos aditivos distintos). La
//!   ruta programática `set_scroll_offset` sigue moviendo el offset igual.
//!
//! Los ids son locales al árbol que los creó (contrato de [`WidgetId`]): esta
//! comprobación no compara etiquetas de usuario ni pretende resolver
//! colisiones entre árboles distintos. Tampoco revive una generación anterior
//! ni reutiliza widgets nuevos.
//!
//! # Indicador nativo del target
//!
//! [`ScrollBar::attach`] apaga el indicador NATIVO de scroll del motor en el
//! `target` ([`WidgetTree::set_scroll_indicator`]`(target, false)`) para no
//! duplicar barras. Ese apagado pertenece al TARGET y NO se revierte solo: ni
//! al destruir la barra, ni al eliminar track/thumb, ni al desmontar el
//! `parent`. El componente no es dueño del ciclo de vida; si la app retira la
//! barra y quiere volver al indicador del motor, debe reactivarlo
//! explícitamente con `set_scroll_indicator(target, true)`.
//!
//! # Coste
//!
//! `sync` solo escribe `style` del track/thumb y (cuando toca) el `paint` del
//! thumb, y EVITA el `set_style` si la geometría no cambió. Aun así,
//! `set_style` sube `layout_dirty` (taffy puede cambiar el tamaño de la
//! cadena), así que un cambio real de thumb pide re-layout del subárbol del
//! track en el siguiente frame. Es aceptable: el track es un subárbol de dos
//! nodos y el resto del árbol conserva su cache.

use std::cell::Cell;
use std::rc::Rc;

use taffy::prelude::{Position, Rect, Size, auto, length};
use taffy::{
    Dimension, Display, ExpandedDimension, ExpandedLengthPercentageAuto, LengthPercentageAuto,
    Style,
};

use crate::ListenerId;
use crate::color::srgb_rgba_from_hex;
use crate::drag::{DragInfo, DragPhase};
use crate::tree::{OverflowContribution, Paint, WidgetId, WidgetTree};

/// Orientación de la barra y, por tanto, el eje del scroll que controla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    /// Barra vertical (eje Y, dock derecha).
    Vertical,
    /// Barra horizontal (eje X, dock abajo).
    Horizontal,
}

impl Orientation {
    /// Eje del offset que gobierna la barra: `0` = X, `1` = Y.
    const fn axis(self) -> usize {
        match self {
            Self::Vertical => 1,
            Self::Horizontal => 0,
        }
    }
}

/// Visibilidad de la barra, INDEPENDIENTE de la política de scroll.
///
/// `Auto` es el comportamiento histórico: la barra se oculta cuando el eje no
/// desborda (`scroll_max <= 0`). `Always` la mantiene visible aunque no haya
/// overflow; `Hidden` la oculta siempre sin tocar la capacidad de scroll del
/// target (el nodo sigue desplazable).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollBarVisibility {
    /// Nunca visible (el target sigue siendo desplazable).
    Hidden,
    /// Visible solo con overflow (comportamiento actual).
    #[default]
    Auto,
    /// Visible siempre, haya overflow o no.
    Always,
}

/// Opciones de construcción de un [`ScrollBar`].
///
/// Los colores se expresan en hex `0xRRGGBB` (opacos) y se convierten a RGBA
/// sRGB con [`srgb_rgba_from_hex`], igual que el resto de componentes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollBarOpts {
    /// Grosor de la barra (px, perpendicular al eje). Default `10.0`.
    pub thickness: f32,
    /// Largo mínimo del thumb (px) para que sea agarrable con poco contenido.
    /// Default `24.0`.
    pub min_thumb: f32,
    /// Radio de track y thumb (px). Default `5.0`.
    pub radius: f32,
    /// Color del track (hex `0xRRGGBB`). Default `0x121A30`.
    pub track_color: u32,
    /// Color del thumb en reposo (hex `0xRRGGBB`). Default `0x9AA0B5`.
    pub thumb_color: u32,
    /// Color del thumb con hover o durante el arrastre (hex `0xRRGGBB`).
    /// Default `0x4EA8DE`.
    pub thumb_active_color: u32,
}

impl Default for ScrollBarOpts {
    fn default() -> Self {
        Self {
            thickness: 10.0,
            min_thumb: 24.0,
            radius: 5.0,
            track_color: 0x12_1A_30,
            thumb_color: 0x9A_A0_B5,
            thumb_active_color: 0x4E_A8_DE,
        }
    }
}

/// Handle vivo de una barra creada con [`ScrollBar::attach`].
///
/// Guarda los ids del track/thumb y la configuración para poder
/// resincronizar con [`ScrollBar::sync`]. El estado EFÍMERO del arrastre
/// (offset al `Started` y flag de gesto activo) vive dentro de los closures
/// registrados en el árbol, no aquí: el handle solo guarda ids y opciones
/// (todo barato de copiar internamente). NO mantiene vivos los widgets: si la
/// app elimina target/track/thumb, [`ScrollBar::sync`] pasa a no-op (ver la
/// documentación del módulo).
pub struct ScrollBar {
    /// Geometría e ids del subárbol (tipo privado interno).
    state: BarState,
    /// Visibilidad compartida con los closures (scroll y post-layout).
    visibility: Rc<Cell<ScrollBarVisibility>>,
    /// Ids de los listeners del target, para desregistrarlos al morir la barra.
    subscriptions: Rc<Subscriptions>,
}

impl ScrollBar {
    /// Crea track+thumb como hijos de `parent` (docked al borde según
    /// `orientation`), engancha `set_on_drag` en el thumb, un listener de
    /// scroll aditivo en el target, los handlers de hover del thumb y hace el
    /// primer sync.
    ///
    /// El `target` DEBE ser scrollable (`set_scrollable(target, true)`) y el
    /// `parent` debe dimensionar el área visible (no necesita
    /// `Position::Relative`: en este motor todo nodo es containing block de
    /// sus hijos absolutos).
    /// Si el target aún no tiene layout, la barra queda visible: el primer
    /// `compute_layout` le da geometría al track y el siguiente
    /// [`Self::sync`] decide visibilidad/posición definitivas.
    ///
    /// No hay `Drop` ni eliminación automática: si la app borra el target, el
    /// track o el thumb, las llamadas posteriores pasan a no-op (ver
    /// [`Self::sync`] y el contrato de ids en la documentación del módulo).
    ///
    /// Apaga el indicador NATIVO de scroll del motor en `target`
    /// ([`WidgetTree::set_scroll_indicator`]`(target, false)`) para que la
    /// barra del componente no duplique la nativa. Ese apagado NO se revierte
    /// al destruir la barra ni sus widgets: la app decide reactivarlo.
    ///
    /// # Panics
    /// En builds con `debug_assertions`, si `target` no es scrollable.
    /// También entra por el contrato general de [`WidgetId`]: ids obsoletos
    /// de `parent`/`target` hacen panic.
    pub fn attach(
        tree: &mut WidgetTree,
        parent: WidgetId,
        target: WidgetId,
        orientation: Orientation,
        opts: ScrollBarOpts,
    ) -> ScrollBar {
        debug_assert!(
            tree.scrollable(target),
            "ScrollBar::attach: el target debe ser scrollable (set_scrollable(true))"
        );

        // La barra del componente sustituye al indicador NATIVO del motor:
        // ambos representan el MISMO scroll y duplicarlos pinta dos thumbs.
        // El apagado es del target y no se revierte al destruir la barra.
        tree.set_scroll_indicator(target, false);

        let track = tree.create_widget(
            Some(parent),
            Style::default(),
            Paint::Solid {
                color: srgb_rgba_from_hex(opts.track_color, 1.0),
            },
        );
        tree.set_corner_radius(track, opts.radius);
        tree.set_overflow_contribution(track, OverflowContribution::Exclude);
        let thumb = tree.create_widget(
            Some(track),
            Style::default(),
            Paint::Solid {
                color: srgb_rgba_from_hex(opts.thumb_color, 1.0),
            },
        );
        tree.set_corner_radius(thumb, opts.radius);
        tree.set_overflow_contribution(thumb, OverflowContribution::Exclude);

        let state = BarState {
            track,
            thumb,
            target,
            orientation,
            opts,
        };
        let visibility = Rc::new(Cell::new(ScrollBarVisibility::Auto));
        // La barra es una superficie de entrada del TARGET: rueda/pan sobre
        // track/thumb deben gobernar el scroller, no un ancestro del `parent`.
        tree.set_scroll_proxy(track, target);
        tree.set_scroll_proxy(thumb, target);
        // Primer sync: con el target ya layoutado decide visibilidad; sin
        // layout deja la barra visible para que el primer compute la mida.
        state.sync(tree, visibility.get());

        // Estado compartido del arrastre: el offset al `Started` solo lo usa
        // el closure de drag (Cell propio); el flag `active` lo comparten
        // drag y hover-leave (Rc<Cell>).
        let drag_start = Cell::new([0.0_f32; 2]);
        let dragging = Rc::new(Cell::new(false));

        let drag_state = state;
        let drag_active = Rc::clone(&dragging);
        tree.set_on_drag(
            thumb,
            Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                drag_state.handle_drag(tree, info, &drag_start, &drag_active);
            }),
        );

        let hover_state = state;
        tree.set_on_hover_enter(
            thumb,
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                // Si el target/track/thumb murieron, el hover huérfano no
                // repinta: la barra ya no representa ningún scroll vivo.
                if hover_state.alive(tree) {
                    hover_state.set_thumb_paint(tree, true);
                }
            }),
        );

        let leave_state = state;
        let leave_active = Rc::clone(&dragging);
        tree.set_on_hover_leave(
            thumb,
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                // Durante un drag el hover puede ir y venir sin tocar el
                // color: el gesto manda. Con ids muertos tampoco se repinta.
                if leave_state.alive(tree) && !leave_active.get() {
                    leave_state.set_thumb_paint(tree, false);
                }
            }),
        );

        // Registro de suscripciones: ambos closures comparten los ids para
        // poder desregistrarse en cuanto detectan que la barra murió (la app
        // eliminó target/track/thumb). Sin esto, sucesivos attach sobre el
        // mismo target acumularían listeners no-op y trabajo O(n) por evento.
        let subscriptions = Rc::new(Subscriptions::default());

        // Rueda, pan táctil y arrastre del thumb llegan por
        // `set_scroll_offset`, que dispara este listener: una sola vía de
        // sync. Es ADITIVO (no el slot único `set_on_scroll`) para que una V y
        // una H sobre el MISMO target puedan coexistir sin que la segunda
        // `attach` desplace el listener de la primera, y para no pisar el
        // `on_scroll` que instale la app.
        let scroll_state = state;
        let scroll_visibility = Rc::clone(&visibility);
        let scroll_subs = Rc::clone(&subscriptions);
        let scroll_id = tree.add_scroll_listener(
            target,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                if !scroll_state.alive(tree) {
                    unsubscribe(tree, &scroll_subs);
                    return;
                }
                scroll_state.sync(tree, scroll_visibility.get());
            }),
        );
        subscriptions.scroll.set(Some(scroll_id));

        // Cambios de contenido o de viewport SIN evento `Scroll`: el listener
        // post-layout resincroniza tras cada layout. Es idempotente (las
        // escrituras de estilo se evitan si nada cambió) y se desregistra en
        // cuanto la barra muere.
        let post_state = state;
        let post_visibility = Rc::clone(&visibility);
        let post_subs = Rc::clone(&subscriptions);
        let post_id = tree.add_post_layout_hook(
            target,
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                if !post_state.alive(tree) {
                    unsubscribe(tree, &post_subs);
                    return;
                }
                post_state.sync(tree, post_visibility.get());
            }),
        );
        subscriptions.post_layout.set(Some(post_id));

        ScrollBar {
            state,
            visibility,
            subscriptions,
        }
    }

    /// Ids `(track, thumb)` del subárbol, para tests y ajustes de la app.
    #[must_use]
    pub fn widgets(&self) -> (WidgetId, WidgetId) {
        (self.state.track, self.state.thumb)
    }

    /// Visibilidad vigente de la barra.
    #[must_use]
    pub fn visibility(&self) -> ScrollBarVisibility {
        self.visibility.get()
    }

    /// Fija [`ScrollBarVisibility`] (`Hidden`/`Auto`/`Always`).
    ///
    /// El cambio se aplica en el siguiente [`Self::sync`] (o en el próximo
    /// pase post-layout, que ya resincroniza el target). No toca el offset ni
    /// la capacidad de scroll del target.
    pub fn set_visibility(&self, visibility: ScrollBarVisibility) {
        self.visibility.set(visibility);
    }

    /// Recalcula largo/posición del thumb y la visibilidad de track y thumb a
    /// partir de `scroll_offset`/`scroll_max` del target y del largo del track
    /// derivado de su layout real.
    ///
    /// Se llama sola en cada cambio de offset y en cada pase post-layout. Es
    /// pública para que la app pueda forzarla (p. ej. tras mover el `parent`).
    /// Es idempotente y barata si nada cambió: no reescribe estilos idénticos.
    /// `Auto` oculta la barra sin overflow (`Display::None`) y la muestra con
    /// `Display::Flex`; `Always` la mantiene visible y `Hidden` la oculta
    /// siempre, en ambos casos sin alterar el scroll del target.
    ///
    /// # Ids eliminados
    ///
    /// Si el `target`, el `track` o el `thumb` ya no existen en `tree`
    /// (eliminados por la app), esta llamada es un NO-OP: no entra en pánico,
    /// no recrea widgets ni re-engancha callbacks. La barra no es dueña del
    /// ciclo de vida de sus widgets; al desmontar el componente, la app debe
    /// eliminar track/thumb (y el target si corresponde) y decidir qué hacer
    /// con los handlers.
    pub fn sync(&self, tree: &mut WidgetTree) {
        if !self.state.alive(tree) {
            // La app destruyó target/track/thumb: retira las suscripciones que
            // ya no representan ningún scroll vivo.
            unsubscribe(tree, &self.subscriptions);
            return;
        }
        self.state.sync(tree, self.visibility.get());
    }
}

/// Ids de los listeners registrados en el target por una barra, compartidos
/// entre el handle y sus closures.
#[derive(Default)]
struct Subscriptions {
    /// Listener aditivo de scroll.
    scroll: Cell<Option<ListenerId>>,
    /// Listener post-layout.
    post_layout: Cell<Option<ListenerId>>,
}

/// Desregistra (idempotente) ambos listeners de la barra.
fn unsubscribe(tree: &mut WidgetTree, subscriptions: &Subscriptions) {
    if let Some(id) = subscriptions.scroll.take() {
        let _ = tree.remove_listener(id);
    }
    if let Some(id) = subscriptions.post_layout.take() {
        let _ = tree.remove_listener(id);
    }
}

/// Ids + configuración de una barra (todo `Copy`), compartido por el handle
/// y por los closures registrados en el árbol.
#[derive(Clone, Copy)]
struct BarState {
    /// Track (hijo del `parent`).
    track: WidgetId,
    /// Thumb (hijo del track).
    thumb: WidgetId,
    /// Widget scrolleable gobernado.
    target: WidgetId,
    /// Orientación/eje.
    orientation: Orientation,
    /// Opciones visuales.
    opts: ScrollBarOpts,
}

/// Medidas derivadas del target y del track para posicionar el thumb.
#[derive(Clone, Copy)]
struct Metrics {
    /// `scroll_max` del eje (siempre `> 0`).
    max: f32,
    /// Largo del thumb ya clampeado a `min_thumb` y al track.
    thumb_len: f32,
    /// Recorrido disponible del thumb (`track_len − thumb_len`, `>= 0`).
    travel: f32,
    /// Offset actual del target en el eje.
    offset: f32,
}

impl BarState {
    /// ¿Siguen vivos en `tree` el track, el thumb y el target de esta barra?
    ///
    /// Los ids son locales al árbol que los creó (contrato de [`WidgetId`]):
    /// no se comparan etiquetas de usuario ni se resuelven colisiones entre
    /// árboles distintos. Es la guarda única de las rutas que leen/escriben
    /// geometría, estilos o callbacks de los tres widgets.
    fn alive(&self, tree: &WidgetTree) -> bool {
        tree.contains(self.track) && tree.contains(self.thumb) && tree.contains(self.target)
    }

    /// Ver [`ScrollBar::sync`].
    fn sync(&self, tree: &mut WidgetTree, visibility: ScrollBarVisibility) {
        // Si la app eliminó cualquiera de los tres widgets, el handle y los
        // closures que sobrevivan no deben tocar estilos ni leer geometría de
        // ids obsoletos: no-op documentado.
        if !self.alive(tree) {
            return;
        }
        // `Hidden` nunca pinta, pero NO toca el target: el nodo sigue
        // desplazable aunque su barra no se vea.
        if visibility == ScrollBarVisibility::Hidden {
            apply_style(tree, self.track, self.track_style(false, 0.0));
            apply_style(tree, self.thumb, self.thumb_style(false, 0.0, 0.0));
            self.publish_corner(tree, false);
            return;
        }
        // Sin layout del target no se puede saber si hay overflow: se deja la
        // barra VISIBLE (con thumb de largo 0) para que el primer
        // `compute_layout` le dé geometría al track. El siguiente sync ya
        // decide con datos reales.
        if tree.layout(self.target).is_none() {
            let reserve = self.pair_reserve(tree);
            apply_style(tree, self.track, self.track_style(true, reserve));
            apply_style(tree, self.thumb, self.thumb_style(true, 0.0, 0.0));
            // Sin layout propio no se reclama/libera la esquina de la otra
            // barra: la visibilidad efectiva aún no está decidida.
            self.publish_corner(tree, false);
            return;
        }

        let Some(metrics) = self.metrics(tree) else {
            if visibility == ScrollBarVisibility::Always {
                // Sin overflow pero visible: el thumb ocupa todo el track en
                // el inicio. El settle post-layout corrige la geometría si el
                // track acababa de estar oculto (`layout` 0×0).
                let track_len = self.track_len(tree);
                let reserve = self.pair_reserve(tree);
                apply_style(tree, self.track, self.track_style(true, reserve));
                apply_style(tree, self.thumb, self.thumb_style(true, track_len, 0.0));
                self.publish_corner(tree, true);
            } else {
                // `Auto` sin overflow: track y thumb fuera de layout/pintado.
                apply_style(tree, self.track, self.track_style(false, 0.0));
                apply_style(tree, self.thumb, self.thumb_style(false, 0.0, 0.0));
                self.publish_corner(tree, false);
            }
            return;
        };

        let reserve = self.pair_reserve(tree);
        apply_style(tree, self.track, self.track_style(true, reserve));
        // `metrics` garantiza `max > 0` (finito): la razón es segura.
        let pos = (metrics.offset / metrics.max * metrics.travel)
            .max(0.0)
            .min(metrics.travel);
        apply_style(
            tree,
            self.thumb,
            self.thumb_style(true, metrics.thumb_len, pos),
        );
        self.publish_corner(tree, true);
    }

    /// Largo del track en el eje de la barra, derivado del layout REAL del
    /// track (`0` antes del primer compute). El thumb lo usa como `L`; puede
    /// quedar un compute por detrás de `sync`, por eso el settle post-layout
    /// vuelve a sincronizar.
    fn track_len(&self, tree: &WidgetTree) -> f32 {
        let axis = self.orientation.axis();
        tree.layout(self.track)
            .map_or(0.0, |layout| axis_size(layout.size, axis).max(0.0))
    }

    /// Aplica una fase del arrastre del thumb.
    ///
    /// `start` guarda el offset del target al `Started`; `active` comparte el
    /// flag de gesto con el handler de hover-leave.
    ///
    /// Si el target, el track o el thumb fueron eliminados, `Started`/`Moved`
    /// son no-op (no leen offset/layout ni repintan). `Ended`/`Cancelled`
    /// siempre limpian `active`; si el thumb sigue vivo restauran su paint
    /// normal sin leer la geometría del target muerto.
    fn handle_drag(
        &self,
        tree: &mut WidgetTree,
        info: &DragInfo,
        start: &Cell<[f32; 2]>,
        active: &Cell<bool>,
    ) {
        match info.phase {
            DragPhase::Started => {
                if !self.alive(tree) {
                    return; // subárbol/target muerto: no revive ni repinta.
                }
                start.set(tree.scroll_offset(self.target));
                active.set(true);
                self.set_thumb_paint(tree, true);
            }
            DragPhase::Moved => {
                if !active.get() {
                    return; // defensivo: Moved sin Started no mueve nada.
                }
                if !self.alive(tree) {
                    return; // murió a mitad de gesto: no toca offset ni layout.
                }
                // Si el contenido dejó de desbordar durante el gesto, no hay
                // proporción válida: no-op defensivo.
                let Some(metrics) = self.metrics(tree) else {
                    return;
                };
                if metrics.travel.is_nan() || metrics.travel <= 0.0 {
                    return; // thumb ocupa todo el track: no hay recorrido.
                }
                let axis = self.orientation.axis();
                let base = start.get();
                let mut next = base;
                next[axis] = base[axis] + info.total[axis] * metrics.max / metrics.travel;
                // El hook `on_scroll` del target llama a `sync` (y repinta el
                // thumb): NO se sincroniza aquí para no duplicar el trabajo.
                tree.set_scroll_offset(self.target, next);
            }
            DragPhase::Ended | DragPhase::Cancelled => {
                // Finaliza el estado privado SIEMPRE, aunque target/track hayan
                // muerto: el gesto no debe quedar "activo" para siempre.
                active.set(false);
                // set_thumb_paint comprueba `contains(thumb)`; no toca el
                // target (puede estar muerto) ni la geometría.
                self.set_thumb_paint(tree, false);
            }
        }
    }

    /// Pinta el thumb con el color normal o el activo (hover/drag). No-op si
    /// el thumb ya no existe o si ya tiene ese paint (evita bumps de escena
    /// innecesarios). Nunca lee target/track: es seguro durante la limpieza de
    /// un gesto cuyo target murió.
    fn set_thumb_paint(&self, tree: &mut WidgetTree, active: bool) {
        if !tree.contains(self.thumb) {
            return;
        }
        let rgb = if active {
            self.opts.thumb_active_color
        } else {
            self.opts.thumb_color
        };
        let paint = Paint::Solid {
            color: srgb_rgba_from_hex(rgb, 1.0),
        };
        if tree.paint(self.thumb) != &paint {
            tree.set_paint(self.thumb, paint);
        }
    }

    /// Lee `max`, largo del thumb, recorrido y offset del eje. `None` si el
    /// eje no desborda (`scroll_max <= 0`, incluido NaN).
    fn metrics(&self, tree: &WidgetTree) -> Option<Metrics> {
        let axis = self.orientation.axis();
        let max = tree.scroll_max(self.target)[axis];
        if max.is_nan() || max <= 0.0 {
            return None;
        }
        let track_len = self.track_len(tree);
        let thumb_len = thumb_length(track_len, max, self.opts.min_thumb);
        Some(Metrics {
            max,
            thumb_len,
            travel: (track_len - thumb_len).max(0.0),
            offset: tree.scroll_offset(self.target)[axis],
        })
    }

    /// Estilo del track: absoluto, anclado al padding box del `parent` con
    /// insets nativos (sin leer su layout).
    ///
    /// * VERTICAL: `top: 0`, `bottom: reserve`, `right: 0` y
    ///   `width = thickness`.
    /// * HORIZONTAL: `left: 0`, `right: reserve`, `bottom: 0` y
    ///   `height = thickness`.
    ///
    /// `reserve` es el grosor de la barra perpendicular visible sobre el
    /// mismo target (`0` si no hay par). El eje largo lo resuelve taffy contra
    /// el containing block (el `parent`), no contra el viewport.
    fn track_style(&self, visible: bool, reserve: f32) -> Style {
        track_style_for(self.orientation, self.opts.thickness, visible, reserve)
    }

    /// Estilo del thumb: absoluto dentro del track, con `len` en el eje y
    /// `thickness` en el perpendicular, desplazado `pos` a lo largo del track.
    fn thumb_style(&self, visible: bool, len: f32, pos: f32) -> Style {
        thumb_style_for(self.orientation, self.opts.thickness, visible, len, pos)
    }

    /// Grosor de la barra perpendicular visible que comparte `target` y
    /// `parent` (0 si no existe).
    ///
    /// No hay registro global: se recorre el árbol real. Un track se
    /// identifica porque `scroll_proxy(track) == target` (lo engancha
    /// [`ScrollBar::attach`]); su orientación se deduce de qué eje tiene
    /// tamaño explícito. `Display::None` ya refleja `Hidden` o `Auto` sin
    /// overflow, así que solo se reserva para una barra efectivamente
    /// visible. Una barra destruida deja de ser hijo del `parent`, de modo
    /// que este cálculo no conserva estado que limpiar.
    fn pair_reserve(&self, tree: &WidgetTree) -> f32 {
        let Some(parent) = tree.parent(self.track) else {
            return 0.0;
        };
        let other = match self.orientation {
            Orientation::Vertical => Orientation::Horizontal,
            Orientation::Horizontal => Orientation::Vertical,
        };
        let mut reserve = 0.0_f32;
        for &candidate in tree.children(parent) {
            if candidate == self.track
                || tree.scroll_proxy(candidate) != Some(self.target)
                || track_orientation(tree, candidate) != Some(other)
                || tree.style(candidate).display != Display::Flex
            {
                continue;
            }
            if let Some(layout) = tree.layout(candidate) {
                let thickness = match other {
                    Orientation::Vertical => layout.size.width,
                    Orientation::Horizontal => layout.size.height,
                };
                if thickness.is_finite() && thickness > reserve {
                    reserve = thickness;
                }
            }
        }
        reserve
    }

    /// Publica la visibilidad efectiva de ESTA barra en el track de la barra
    /// perpendicular del mismo target: lo reserva con nuestro grosor o lo
    /// libera. Se llama en cada `sync` para que un cambio de visibilidad de una
    /// barra reacomode la otra en el mismo pase (sin esperar a que la otra
    /// barra vuelva a sincronizarse). También ajusta el thumb de la otra barra
    /// a la nueva longitud del track.
    fn publish_corner(&self, tree: &mut WidgetTree, visible: bool) {
        let Some(parent) = tree.parent(self.track) else {
            return;
        };
        let other = match self.orientation {
            Orientation::Vertical => Orientation::Horizontal,
            Orientation::Horizontal => Orientation::Vertical,
        };
        let siblings = tree.children(parent).to_vec();
        for track in siblings {
            if track == self.track
                || !tree.contains(track)
                || tree.scroll_proxy(track) != Some(self.target)
                || track_orientation(tree, track) != Some(other)
            {
                continue;
            }
            let reserve = if visible { self.opts.thickness } else { 0.0 };
            self.apply_corner(tree, track, other, reserve);
        }
    }

    /// Escribe `reserve` en el inset del track perpendicular y, si cambió su
    /// largo, recoloca el thumb de esa barra con la fórmula estándar.
    fn apply_corner(
        &self,
        tree: &mut WidgetTree,
        track: WidgetId,
        orientation: Orientation,
        reserve: f32,
    ) {
        let current = tree.style(track).clone();
        let old_reserve = match orientation {
            Orientation::Vertical => inset_length_px(current.inset.bottom),
            Orientation::Horizontal => inset_length_px(current.inset.right),
        };
        if (old_reserve - reserve).abs() <= 1e-4 {
            return;
        }
        let mut style = current;
        match orientation {
            Orientation::Vertical => style.inset.bottom = length(reserve),
            Orientation::Horizontal => style.inset.right = length(reserve),
        }
        tree.set_style(track, style);
        settle_thumb_for_track(tree, track, orientation, self.target, old_reserve - reserve);
    }
}

/// Estilo de track para una orientación/grosor (compartido por `BarState` y
/// por el ajuste de la barra perpendicular).
fn track_style_for(orientation: Orientation, thickness: f32, visible: bool, reserve: f32) -> Style {
    let display = if visible {
        Display::Flex
    } else {
        Display::None
    };
    let (inset, size) = match orientation {
        Orientation::Vertical => (
            Rect {
                left: auto(),
                right: length(0.0),
                top: length(0.0),
                bottom: length(reserve),
            },
            Size {
                width: length(thickness),
                height: auto(),
            },
        ),
        Orientation::Horizontal => (
            Rect {
                left: length(0.0),
                right: length(reserve),
                top: auto(),
                bottom: length(0.0),
            },
            Size {
                width: auto(),
                height: length(thickness),
            },
        ),
    };
    Style {
        display,
        position: Position::Absolute,
        inset,
        size,
        ..Style::default()
    }
}

/// Estilo de thumb para una orientación/grosor.
fn thumb_style_for(
    orientation: Orientation,
    thickness: f32,
    visible: bool,
    len: f32,
    pos: f32,
) -> Style {
    let display = if visible {
        Display::Flex
    } else {
        Display::None
    };
    let (inset, size) = match orientation {
        Orientation::Vertical => (
            Rect {
                left: length(0.0),
                right: auto(),
                top: length(pos),
                bottom: auto(),
            },
            Size {
                width: length(thickness),
                height: length(len),
            },
        ),
        Orientation::Horizontal => (
            Rect {
                left: length(pos),
                right: auto(),
                top: length(0.0),
                bottom: auto(),
            },
            Size {
                width: length(len),
                height: length(thickness),
            },
        ),
    };
    Style {
        display,
        position: Position::Absolute,
        inset,
        size,
        ..Style::default()
    }
}

/// Orientación de un track según el eje que tiene tamaño explícito.
fn track_orientation(tree: &WidgetTree, track: WidgetId) -> Option<Orientation> {
    let style = tree.style(track);
    match (style.size.width == auto(), style.size.height == auto()) {
        (false, true) => Some(Orientation::Vertical),
        (true, false) => Some(Orientation::Horizontal),
        _ => None,
    }
}

/// Px de un inset absoluto (los tracks usan `length(...)`).
fn inset_length_px(value: LengthPercentageAuto) -> f32 {
    match value.expand() {
        ExpandedLengthPercentageAuto::Length(px) => px,
        _ => 0.0,
    }
}

/// Componente de tamaño absoluto de un `Dimension` (`None` si no es `length`).
fn dimension_px(value: Dimension) -> Option<f32> {
    match value.expand() {
        ExpandedDimension::Length(px) => Some(px),
        _ => None,
    }
}

/// Ajusta el thumb de `track` a la variación `track_len_delta` de su largo
/// (negativa si la barra perpendicular empezó a reservar esquina). Conserva el
/// `min_thumb` observable del thumb actual (si estaba clampeado) para no
/// romper la proporción.
fn settle_thumb_for_track(
    tree: &mut WidgetTree,
    track: WidgetId,
    orientation: Orientation,
    target: WidgetId,
    track_len_delta: f32,
) {
    let axis = orientation.axis();
    let Some(old_track_len) = tree
        .layout(track)
        .map(|layout| axis_size(layout.size, axis).max(0.0))
    else {
        return;
    };
    let max = tree.scroll_max(target)[axis];
    if max.is_nan() || max <= 0.0 {
        return;
    }
    let Some(thumb) = tree
        .children(track)
        .iter()
        .copied()
        .find(|id| tree.scroll_proxy(*id) == Some(target))
    else {
        return;
    };
    let new_track_len = (old_track_len + track_len_delta).max(0.0);
    let old_raw = thumb_raw_length(old_track_len, max);
    let current_len = dimension_size(tree.style(thumb).size, axis).unwrap_or(old_raw);
    let min_thumb = if current_len > old_raw + 0.5 {
        current_len
    } else {
        0.0
    };
    let new_len = thumb_length_from_raw(new_track_len, max, min_thumb);
    let travel = (new_track_len - new_len).max(0.0);
    let offset = tree.scroll_offset(target)[axis];
    let pos = (offset / max * travel).max(0.0).min(travel);
    let thumb_style = tree.style(thumb).clone();
    let visible = thumb_style.display == Display::Flex;
    let thickness = dimension_size(thumb_style.size, 1 - axis).unwrap_or(0.0);
    apply_style(
        tree,
        thumb,
        thumb_style_for(orientation, thickness, visible, new_len, pos),
    );
}

/// `L² / (L + max)` sin clamps (0 si no hay track).
fn thumb_raw_length(track_len: f32, max: f32) -> f32 {
    if track_len.is_nan() || track_len <= 0.0 {
        0.0
    } else {
        track_len * track_len / (track_len + max)
    }
}

/// Aplica `min_thumb` y el tope del track al largo crudo.
fn thumb_length_from_raw(track_len: f32, max: f32, min_thumb: f32) -> f32 {
    if track_len.is_nan() || track_len <= 0.0 {
        0.0
    } else {
        thumb_raw_length(track_len, max)
            .max(min_thumb)
            .min(track_len)
    }
}

/// Componente de un `Dimension` si es un largo absoluto.
fn dimension_size(size: Size<Dimension>, axis: usize) -> Option<f32> {
    dimension_px(if axis == 0 { size.width } else { size.height })
}

/// Escribe `style` en `id` solo si cambió algo relevante (display, posición,
/// inset o tamaño). Evita bumps de `layout_dirty` cuando el thumb no se mueve.
fn apply_style(tree: &mut WidgetTree, id: WidgetId, style: Style) {
    let unchanged = {
        let current = tree.style(id);
        current.display == style.display
            && current.position == style.position
            && current.inset == style.inset
            && current.size == style.size
    };
    if !unchanged {
        tree.set_style(id, style);
    }
}

/// Largo del thumb según la aproximación estándar (viewport ≈ track):
/// `(L² / (L + max)).max(min_thumb).min(L)`. Con `L <= 0` (sin layout) → 0.
///
/// `L` procede del layout YA redondeado a px enteros (`round_layout`), pero el
/// largo/posición del thumb se guardan fraccionarios en `style`: son la fuente
/// de la fórmula y el render vuelve a redondear por tramos
/// (`round(acumulado + tamaño) − round(acumulado)`), de modo que en el offset
/// máximo el extremo redondeado del thumb coincide exactamente con el del
/// track. Tests y código deben comparar el mismo lado de ese redondeo.
fn thumb_length(track_len: f32, max: f32, min_thumb: f32) -> f32 {
    if track_len.is_nan() || track_len <= 0.0 {
        return 0.0;
    }
    (track_len * track_len / (track_len + max))
        .max(min_thumb)
        .min(track_len)
}

/// Componente del tamaño en `axis` (`0` = ancho, `1` = alto).
fn axis_size(size: Size<f32>, axis: usize) -> f32 {
    if axis == 0 { size.width } else { size.height }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::EventKind;
    use crate::keyboard::KeyModifiers;
    use crate::taffy::prelude::FlexDirection;
    use crate::taffy::style_helpers::percent;
    use crate::taffy::{ExpandedLengthPercentageAuto, LengthPercentageAuto};

    /// Viewport de los fixtures: 400×200 lógicos.
    fn vp() -> Size<f32> {
        Size {
            width: 400.0,
            height: 200.0,
        }
    }

    /// Raíz + `parent` 400×200 + `target` scrollable que lo llena, con
    /// `items` hijos de 100 px de alto. Devuelve `(tree, root, parent, target)`.
    fn scroll_fixture(items: usize) -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(400.0),
                    height: length(200.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        let target = tree.create_widget(
            Some(parent),
            Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: percent(1.0),
                    height: percent(1.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(target, true);
        add_items(&mut tree, target, items);
        (tree, root, parent, target)
    }

    /// Añade `count` hijos de 100 px de alto (contenido desbordable).
    fn add_items(tree: &mut WidgetTree, target: WidgetId, count: usize) {
        for _ in 0..count {
            tree.create_widget(
                Some(target),
                Style {
                    size: Size {
                        width: percent(1.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
        }
    }

    /// Px de un `LengthPercentageAuto` absoluto (representación compacta →
    /// expandida), para comparar con tolerancia.
    fn length_px(value: LengthPercentageAuto) -> f32 {
        match value.expand() {
            ExpandedLengthPercentageAuto::Length(px) => px,
            _ => panic!("se esperaba un largo absoluto en px"),
        }
    }

    /// Info de drag mínimo para invocar el handler del thumb.
    fn drag_info(phase: DragPhase, total: [f32; 2]) -> DragInfo {
        DragInfo {
            phase,
            position: [0.0, 0.0],
            delta: total,
            total,
            modifiers: KeyModifiers::default(),
        }
    }

    #[test]
    fn overflow_1f_scrollbar_track_thumb_do_not_extend_scroller_max() {
        let (mut tree, root, parent, target) = scroll_fixture(4);
        assert!(tree.compute_layout(root, vp()));
        let baseline = tree.scroll_max(target);
        assert_eq!(baseline, [0.0, 200.0], "fixture: max Y = 200");

        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        let (track, thumb) = bar.widgets();
        for id in [track, thumb] {
            assert_eq!(
                tree.overflow_contribution(id),
                OverflowContribution::Exclude,
                "track/thumb no contribuyen al overflow del scroller"
            );
        }
        assert!(tree.compute_layout(root, vp()));
        assert_eq!(
            tree.scroll_max(target),
            baseline,
            "la barra no altera el max_offset del target"
        );

        // La barra sigue funcionando: offset = max → thumb al final.
        tree.set_scroll_offset(target, [0.0, 200.0]);
        bar.sync(&mut tree);
        assert_eq!(tree.style(thumb).inset.top, length(100.0));
        // El indicador nativo sigue apagado por la barra del componente.
        assert_eq!(tree.scroll_indicator(target), Some(false));
    }

    /// (a) Sin overflow la barra se oculta; con overflow vuelve a Flex.
    #[test]
    fn sync_hides_bar_when_no_overflow() {
        let (mut tree, root, parent, target) = scroll_fixture(1);
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        let (track, _thumb) = bar.widgets();

        assert!(tree.compute_layout(root, vp()));
        bar.sync(&mut tree);
        assert_eq!(
            tree.style(track).display,
            Display::None,
            "sin overflow (contenido 100 < viewport 200) la barra se oculta"
        );

        add_items(&mut tree, target, 3);
        assert!(tree.compute_layout(root, vp()));
        bar.sync(&mut tree);
        assert_eq!(
            tree.style(track).display,
            Display::Flex,
            "con overflow (contenido 400 > viewport 200) la barra vuelve"
        );
    }

    /// (b) El thumb se posiciona por la razón offset/max: inicio con offset
    /// 0 y final con offset = max.
    #[test]
    fn sync_positions_thumb_by_offset_ratio() {
        let (mut tree, root, parent, target) = scroll_fixture(4);
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        let (_track, thumb) = bar.widgets();

        assert!(tree.compute_layout(root, vp()));
        bar.sync(&mut tree);
        assert_eq!(
            tree.scroll_max(target),
            [0.0, 200.0],
            "fixture: max Y = 200"
        );
        // track 200, thumb 200²/(200+200) = 100, recorrido 100.
        assert_eq!(
            tree.style(thumb).inset.top,
            length(0.0),
            "offset 0 → thumb al inicio del track"
        );

        tree.set_scroll_offset(target, [0.0, 200.0]);
        bar.sync(&mut tree);
        assert_eq!(
            tree.style(thumb).inset.top,
            length(100.0),
            "offset = max → thumb al final (recorrido 200 − 100)"
        );
    }

    /// (c) Arrastrar el thumb mueve el offset del target con la proporción
    /// inversa `max / (track_len − thumb_len)`; Ended restaura el paint.
    #[test]
    fn thumb_drag_moves_target_offset() {
        let opts = ScrollBarOpts::default();
        let (mut tree, root, parent, target) = scroll_fixture(4);
        let bar = ScrollBar::attach(&mut tree, parent, target, Orientation::Vertical, opts);
        let (_track, thumb) = bar.widgets();
        assert!(tree.compute_layout(root, vp()));
        bar.sync(&mut tree);

        tree.invoke_on_drag(thumb, &drag_info(DragPhase::Started, [0.0, 0.0]));
        // travel = 100, max = 200 → 50 px de dedo = 50 · 200 / 100 = 100 px
        // de offset.
        tree.invoke_on_drag(thumb, &drag_info(DragPhase::Moved, [0.0, 50.0]));
        assert_eq!(
            tree.scroll_offset(target),
            [0.0, 100.0],
            "el arrastre mueve el offset proporcionalmente"
        );

        tree.invoke_on_drag(thumb, &drag_info(DragPhase::Ended, [0.0, 50.0]));
        assert_eq!(
            tree.paint(thumb),
            &Paint::Solid {
                color: srgb_rgba_from_hex(opts.thumb_color, 1.0),
            },
            "Ended devuelve el thumb al color normal"
        );
        assert_eq!(
            tree.corner_radius(thumb),
            Some(opts.radius),
            "el radio se conserva en el nodo, no en Paint"
        );
    }

    /// (d) El camino de la rueda/pan (`set_scroll_offset`) dispara
    /// `on_scroll` → `sync`, que reposiciona el thumb sin intervención extra.
    #[test]
    fn on_scroll_from_wheel_path_syncs_thumb() {
        let (mut tree, root, parent, target) = scroll_fixture(4);
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        let (_track, thumb) = bar.widgets();
        assert!(tree.compute_layout(root, vp()));
        bar.sync(&mut tree);
        assert_eq!(tree.style(thumb).inset.top, length(0.0));

        // 100 / 200 · 100 px de recorrido = 50.
        tree.set_scroll_offset(target, [0.0, 100.0]);
        assert_eq!(
            tree.style(thumb).inset.top,
            length(50.0),
            "el hook on_scroll del target llama a sync y mueve el thumb"
        );
    }

    /// (e) Con contenido enorme el thumb nunca baja de `min_thumb`.
    #[test]
    fn thumb_min_length_respected() {
        let (mut tree, root, parent, target) = scroll_fixture(1);
        // 100 items × 100 px = 10000; viewport 200 → max 9800.
        add_items(&mut tree, target, 99);
        let opts = ScrollBarOpts::default();
        let bar = ScrollBar::attach(&mut tree, parent, target, Orientation::Vertical, opts);
        let (_track, thumb) = bar.widgets();

        assert!(tree.compute_layout(root, vp()));
        bar.sync(&mut tree);
        assert_eq!(
            tree.scroll_max(target),
            [0.0, 9800.0],
            "fixture: max Y enorme"
        );
        assert_eq!(
            tree.style(thumb).size.height,
            length(opts.min_thumb),
            "200² / (200 + 9800) ≈ 4 px, pero el mínimo manda"
        );
    }

    // ------------------------------------------------------------------
    // 1E D6. Scrollbar: clamp + thumb, mínimo, visibilidad Hidden/Auto/
    // Always, resync post-layout sin evento Scroll y destrucción del target.
    // ------------------------------------------------------------------

    /// Posición y largo del thumb tras el clamp post-layout: al reducir el
    /// contenido (y por tanto el máximo) el clamp genérico mueve el offset y
    /// el listener post-layout reposiciona el thumb sin intervención manual.
    #[test]
    fn scrollbar_1e_position_and_thumb_after_clamp() {
        let (mut tree, root, parent, target) = scroll_fixture(4);
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        let (_track, thumb) = bar.widgets();
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        tree.set_scroll_offset(target, [0.0, 200.0]);
        assert_eq!(tree.scroll_offset(target), [0.0, 200.0]);

        // Quitar un item: contenido 300, viewport 200 → max 100. El offset
        // viejo (200) queda fuera y el clamp post-layout lo lleva a 100.
        let extra = tree.children(target)[3];
        tree.remove(extra);
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        assert_eq!(
            tree.scroll_offset(target),
            [0.0, 100.0],
            "el clamp post-layout lleva el offset al nuevo máximo"
        );
        // track 200, max 100 → thumb 200²/300, recorrido 200/3 y pos final.
        let thumb_len = 200.0 * 200.0 / (200.0 + 100.0);
        let travel = 200.0 - thumb_len;
        assert_eq!(tree.style(thumb).size.height, length(thumb_len));
        let top = length_px(tree.style(thumb).inset.top);
        assert!(
            (top - travel).abs() <= 1e-3,
            "thumb top {top} != esperado {travel} (±1e-3)"
        );
    }

    /// El thumb respeta `min_thumb` también tras el camino post-layout.
    #[test]
    fn scrollbar_1e_thumb_min() {
        let (mut tree, root, parent, target) = scroll_fixture(1);
        add_items(&mut tree, target, 99);
        let opts = ScrollBarOpts::default();
        let bar = ScrollBar::attach(&mut tree, parent, target, Orientation::Vertical, opts);
        let (_track, thumb) = bar.widgets();
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        assert_eq!(tree.scroll_max(target), [0.0, 9800.0]);
        assert_eq!(tree.style(thumb).size.height, length(opts.min_thumb));
        tree.scroll_to_end(target, crate::tree::Axis::Y);
        assert_eq!(tree.style(thumb).size.height, length(opts.min_thumb));
    }

    /// `Auto` oculta al dejar de desbordar; `Always` la mantiene visible;
    /// `Hidden` nunca se pinta pero el target sigue desplazable.
    #[test]
    fn scrollbar_1e_visibility_hidden_auto_always() {
        let (mut tree, root, parent, target) = scroll_fixture(4);
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        let (track, _thumb) = bar.widgets();
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        assert_eq!(tree.style(track).display, Display::Flex, "con overflow");

        // Dejar un solo item: ya no desborda. Auto (default) oculta.
        let extra = tree.children(target)[1..].to_vec();
        for id in extra {
            tree.remove(id);
        }
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        assert_eq!(
            tree.style(track).display,
            Display::None,
            "Auto sin overflow oculta"
        );

        bar.set_visibility(ScrollBarVisibility::Always);
        tree.run_post_layout_hooks();
        assert_eq!(
            tree.style(track).display,
            Display::Flex,
            "Always visible sin overflow"
        );

        // Hidden con overflow real: oculta pero el nodo sigue desplazable.
        add_items(&mut tree, target, 3);
        bar.set_visibility(ScrollBarVisibility::Hidden);
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        assert_eq!(
            tree.style(track).display,
            Display::None,
            "Hidden nunca visible"
        );
        assert!(tree.scrollable(target));
        let result = tree.scroll_by(target, 0.0, 40.0);
        assert_eq!(result.applied, [0.0, 40.0], "el nodo sigue desplazable");
        assert_eq!(bar.visibility(), ScrollBarVisibility::Hidden);
    }

    /// Cambiar el viewport (alto del target) actualiza el thumb SIN evento
    /// `Scroll`: solo el listener post-layout resincroniza.
    #[test]
    fn scrollbar_1e_viewport_change_updates_thumb_without_scroll_event() {
        let (mut tree, root, parent, target) = scroll_fixture(4);
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        let (_track, thumb) = bar.widgets();
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        // max 200 → thumb 200²/400 = 100.
        assert_eq!(tree.style(thumb).size.height, length(100.0));

        let scroll_events = Rc::new(Cell::new(0u32));
        let events_in = Rc::clone(&scroll_events);
        tree.add_scroll_listener(
            target,
            Box::new(move |_tree: &mut WidgetTree, _offset: [f32; 2]| {
                events_in.set(events_in.get() + 1);
            }),
        );

        // Viewport 100: contenido 400 → max 300, track 200 → thumb 200²/500.
        let mut style = tree.style(target).clone();
        style.size.height = length(100.0);
        tree.set_style(target, style);
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        assert_eq!(
            scroll_events.get(),
            0,
            "el re-layout no dispara eventos Scroll"
        );
        assert_eq!(tree.scroll_offset(target), [0.0, 0.0]);
        assert_eq!(tree.style(thumb).size.height, length(80.0));
    }

    /// Destruir el scroller corta el listener post-layout y el hook de scroll:
    /// no quedan callbacks colgantes ni pánicos.
    #[test]
    fn scrollbar_1e_destroyed_scroller_has_no_dangling_callbacks() {
        let (mut tree, root, parent, target) = scroll_fixture(4);
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        assert!(tree.compute_layout(root, vp()));
        tree.run_post_layout_hooks();
        assert_eq!(tree.post_layout_listener_count(), 1);

        tree.remove(target);
        assert!(!tree.contains(target));
        assert_eq!(
            tree.post_layout_listener_count(),
            0,
            "el listener muere con el target"
        );
        // Sin callbacks colgantes: ni el dispatcher ni el handle entran en
        // pánico, y la barra queda como no-op.
        assert_eq!(tree.run_post_layout_hooks(), 0);
        bar.sync(&mut tree);
    }

    /// Fixture horizontal: `parent` 300×180 con un target de la misma medida
    /// y 3 hijos de 150 px de ancho (contenido 450 → overflow X 150).
    fn horizontal_fixture() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        // Spacer para que el parent NO quede en el origen de la raíz: así se
        // distingue una posición relativa al parent de una relativa a la raíz.
        tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(40.0),
                    height: length(40.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(300.0),
                    height: length(180.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let target = tree.create_widget(
            Some(parent),
            Style {
                flex_direction: FlexDirection::Row,
                size: Size {
                    width: length(300.0),
                    height: length(180.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..3 {
            tree.create_widget(
                Some(target),
                Style {
                    size: Size {
                        width: length(150.0),
                        height: length(60.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
        }
        tree.set_scrollable(target, true);
        (tree, root, parent, target)
    }

    /// Origen absoluto (suma de `location` de todos los ancestros).
    fn abs_origin(tree: &WidgetTree, id: WidgetId) -> [f32; 2] {
        let mut origin = [0.0, 0.0];
        let mut current = Some(id);
        while let Some(widget) = current {
            let layout = tree.layout(widget).expect("layout vigente");
            origin[0] += layout.location.x;
            origin[1] += layout.location.y;
            current = tree.parent(widget);
        }
        origin
    }

    /// Horizontal: el track se ancla al borde inferior del `parent` con SU
    /// ancho (no el del viewport) y el thumb es proporcional en X.
    #[test]
    fn horizontal_track_uses_parent_width_and_bottom_edge() {
        let (mut tree, root, parent, target) = horizontal_fixture();
        let vp = Size {
            width: 600.0,
            height: 400.0,
        };
        assert!(tree.compute_layout(root, vp));
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Horizontal,
            ScrollBarOpts::default(),
        );
        let (track, thumb) = bar.widgets();

        // Estilo: absoluto, ancho nativo por left/right y alto = grosor (10).
        // 1F: el largo ya no se copia del parent; lo resuelve el containing block.
        let style = tree.style(track);
        assert_eq!(style.position, Position::Absolute);
        assert_eq!(style.size.width, auto(), "largo resuelto por insets");
        assert_eq!(style.size.height, length(10.0), "grosor en Y");
        assert_eq!(length_px(style.inset.left), 0.0);
        assert_eq!(length_px(style.inset.right), 0.0);
        assert_eq!(style.inset.top, auto());
        assert_eq!(length_px(style.inset.bottom), 0.0);

        // Layout: origen X del parent y borde inferior dentro de él.
        assert!(tree.compute_layout(root, vp));
        bar.sync(&mut tree);
        assert!(tree.compute_layout(root, vp));
        let track_layout = tree.layout(track).expect("layout del track");
        assert_eq!(track_layout.size.width, 300.0);
        assert_eq!(track_layout.size.height, 10.0);
        // Origen ABSOLUTO: el parent está a y=40 (spacer) y el track debe
        // quedar 170 px más abajo (180 − grosor), dentro del parent.
        let parent_origin = abs_origin(&tree, parent);
        let track_origin = abs_origin(&tree, track);
        assert_eq!(track_origin[0], parent_origin[0]);
        assert!(
            (track_origin[1] - parent_origin[1] - 170.0).abs() <= 1e-3,
            "track en el borde inferior del parent: {:?} vs {:?}",
            track_origin,
            parent_origin
        );

        // Thumb: 300² / (300 + 150) = 200 en X, grosor en Y, al inicio.
        let thumb_style = tree.style(thumb);
        assert_eq!(thumb_style.size.width, length(200.0));
        assert_eq!(thumb_style.size.height, length(10.0));
        assert_eq!(length_px(thumb_style.inset.left), 0.0);
        let thumb_layout = tree.layout(thumb).expect("layout del thumb");
        assert_eq!(thumb_layout.size.width, 200.0);
        assert_eq!(thumb_layout.size.height, 10.0);
    }

    /// Fixture vertical: `parent` 300×180 dentro de un viewport grande, con
    /// un target de la misma medida y 4 hijos de 100 px de alto (contenido
    /// 400 → overflow Y 220). El spacer desplaza el parent del origen de la
    /// raíz para distinguir posiciones relativas al parent.
    fn vertical_small_parent_fixture() -> (WidgetTree, WidgetId, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(40.0),
                    height: length(40.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(300.0),
                    height: length(180.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let target = tree.create_widget(
            Some(parent),
            Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: length(300.0),
                    height: length(180.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        for _ in 0..4 {
            tree.create_widget(
                Some(target),
                Style {
                    size: Size {
                        width: length(300.0),
                        height: length(100.0),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
        }
        tree.set_scrollable(target, true);
        (tree, root, parent, target)
    }

    /// Vertical: el track deriva su alto del `parent` (180, no el viewport
    /// de 900) y se ancla al borde derecho; el thumb es proporcional en Y.
    #[test]
    fn vertical_track_uses_parent_height_and_right_edge() {
        let (mut tree, root, parent, target) = vertical_small_parent_fixture();
        let vp = Size {
            width: 900.0,
            height: 900.0,
        };
        assert!(tree.compute_layout(root, vp));
        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        let (track, thumb) = bar.widgets();

        // Estilo: alto nativo por top/bottom y left resuelto por right.
        // 1F: el largo ya no se copia del parent; lo resuelve el containing block.
        let style = tree.style(track);
        assert_eq!(style.position, Position::Absolute);
        assert_eq!(style.size.width, length(10.0), "grosor en X");
        assert_eq!(style.size.height, auto(), "largo resuelto por insets");
        assert_eq!(style.inset.left, auto());
        assert_eq!(length_px(style.inset.right), 0.0);
        assert_eq!(length_px(style.inset.top), 0.0);
        assert_eq!(length_px(style.inset.bottom), 0.0);

        // Layout: el track mide el alto del parent, no el viewport.
        assert!(tree.compute_layout(root, vp));
        bar.sync(&mut tree);
        assert!(tree.compute_layout(root, vp));
        let track_layout = tree.layout(track).expect("layout del track");
        assert_eq!(track_layout.size.width, 10.0);
        assert_eq!(track_layout.size.height, 180.0);

        // Borde derecho del parent: el track termina donde termina el parent.
        let parent_origin = abs_origin(&tree, parent);
        let track_origin = abs_origin(&tree, track);
        assert!(
            (track_origin[0] + track_layout.size.width - parent_origin[0] - 300.0).abs() <= 1e-3,
            "track pegado al borde derecho del parent: {:?} vs {:?}",
            track_origin,
            parent_origin
        );
        assert!(
            (track_origin[1] - parent_origin[1]).abs() <= 1e-3,
            "top alineado al parent: {:?} vs {:?}",
            track_origin,
            parent_origin
        );

        // Thumb: 180² / (180 + 220) = 81 en Y, grosor en X, al inicio.
        let thumb_style = tree.style(thumb);
        assert_eq!(thumb_style.size.width, length(10.0));
        assert_eq!(thumb_style.size.height, length(81.0));
        assert_eq!(length_px(thumb_style.inset.top), 0.0);
        let thumb_layout = tree.layout(thumb).expect("layout del thumb");
        assert_eq!(thumb_layout.size.width, 10.0);
        assert_eq!(thumb_layout.size.height, 81.0);
    }

    /// `attach` apaga el indicador NATIVO del target para no duplicar barras;
    /// destruir la barra (track/thumb) NO lo reactiva: la app decide.
    #[test]
    fn attach_disables_native_indicator_and_destroy_does_not_restore_it() {
        let (mut tree, _root, parent, target) = scroll_fixture(4);
        assert_eq!(
            tree.scroll_indicator(target),
            Some(true),
            "el indicador nativo está activo por defecto"
        );

        let bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        assert_eq!(
            tree.scroll_indicator(target),
            Some(false),
            "attach apaga el indicador nativo del target"
        );

        // Destruir la barra (thumb y track) no toca el indicador del target:
        // el ciclo de vida no es del componente.
        let (track, thumb) = bar.widgets();
        tree.remove(thumb);
        tree.remove(track);
        assert!(tree.contains(parent) && tree.contains(target));
        assert_eq!(
            tree.scroll_indicator(target),
            Some(false),
            "destruir la barra no reactiva el indicador nativo"
        );
        bar.sync(&mut tree); // ids del subárbol muertos: no-op sin pánico.

        // Solo la app lo reactiva explícitamente.
        tree.set_scroll_indicator(target, true);
        assert_eq!(tree.scroll_indicator(target), Some(true));
    }

    /// Destruir la barra con el target vivo y re-adjuntar no acumula
    /// listeners: el listener/hook muerto se desregistra al detectar `!alive`.
    #[test]
    fn scrollbar_1f_destroy_reattach_does_not_accumulate_listeners() {
        let (mut tree, root, parent, target) = scroll_fixture(4);
        assert!(tree.compute_layout(root, vp()));

        for _ in 0..10 {
            let bar = ScrollBar::attach(
                &mut tree,
                parent,
                target,
                Orientation::Vertical,
                ScrollBarOpts::default(),
            );
            assert_eq!(tree.listener_count(target, EventKind::Scroll), 1);
            assert_eq!(tree.post_layout_listener_count(), 1);

            let (track, _thumb) = bar.widgets();
            tree.remove(track);
            // El dispatch post-layout ve la barra muerta y se desregistra.
            tree.run_post_layout_hooks();
            assert_eq!(
                tree.listener_count(target, EventKind::Scroll),
                0,
                "sin listeners de scroll acumulados tras destruir la barra"
            );
            assert_eq!(
                tree.post_layout_listener_count(),
                0,
                "sin hooks post-layout acumulados tras destruir la barra"
            );
        }

        let _bar = ScrollBar::attach(
            &mut tree,
            parent,
            target,
            Orientation::Vertical,
            ScrollBarOpts::default(),
        );
        assert_eq!(tree.listener_count(target, EventKind::Scroll), 1);
        assert_eq!(tree.post_layout_listener_count(), 1);
    }
}
