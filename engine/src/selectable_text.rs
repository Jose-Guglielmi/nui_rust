//! Texto estático SELECCIONABLE y copiable, opt-in (S1/S3).
//!
//! [`SelectableText`] es un bloque de texto retained-mode de SOLO LECTURA. No
//! es un editor: no tiene caret, no acepta edición, no activa IME ni registra
//! el protocolo de entrada de texto. Su única mutación de estado es la
//! selección, que se expone como un rango ORDENADO de índices de **char**.
//!
//! # Por qué no reutiliza `TextEditState`
//!
//! El contrato de un editor incluye caret, ancla, preedit, borrado y
//! mutaciones de texto. Un texto seleccionable no necesita nada de eso y no
//! debe arrastrar una máquina de edición que después alguien pueda usar para
//! mutar el contenido. Este componente posee únicamente:
//!
//! * el texto confirmado (`Rc<RefCell<String>>`),
//! * la selección ordenada (`Rc<Cell<Option<(usize, usize)>>>`), y
//! * el estado privado del gesto táctil de `crate::text_selection`.
//!
//! La semántica de selección por palabra NO se duplica: se reutiliza
//! `word_or_grapheme_range_at`, la misma lógica UAX #29 que usa
//! [`crate::text_edit::TextEditState::select_word_at`].
//!
//! # Subárbol
//!
//! ```text
//! container (enfocable, width 100%, alto auto, padding)
//! ├── text    (Paint::Text, width 100%: wrap real)
//! └── selection[0..N] (absolutos, Solid, z=-1: DEBAJO del texto)
//! ```
//!
//! Los tiradores táctiles (18×18) se crean bajo el `container` solo durante un
//! gesto de long press, centrados en horizontal sobre el caret y desplazados
//! `HANDLE_TEXT_GAP` px hacia abajo para no tapar el texto. La selección se
//! pinta con un pool de widgets por tramo
//! de LÍNEA VISUAL: crece bajo demanda y nunca se destruye por frame; al
//! reducirse la selección los widgets sobrantes quedan con `Paint::None`.
//!
//! # Gestos
//!
//! * **Ratón**: un click sin drag limpia la selección y enfoca el contenedor.
//!   Un arrastre (`on_drag`) selecciona desde el punto de presión hasta la
//!   posición actual; al soltar se abre el menú con `Copiar` y
//!   `Seleccionar todo` si hay rango. El drag táctil del contenedor NO se
//!   captura: el pan/tap normal de un ancestro sigue funcionando.
//! * **Táctil**: long press (`on_long_press`) selecciona la PALABRA cuya CELDA
//!   está bajo el dedo (la mitad derecha de una letra no cae en el separador
//!   siguiente) y crea dos tiradores con su caja táctil de 48. El padding
//!   (`OutsideText`) no crea selección. Sin presenter nativo abre el menú
//!   engine en `Started`; con presenter instalado difiere la apertura al
//!   `Ended` (ver *Menú nativo*). `Moved` extiende desde el ancla de la palabra
//!   con el hit-test de caret de [`TextLayout::index_at_point_with_affinity`]
//!   (clampeado, para que salirse del bloque siga extendiendo hasta el
//!   extremo) y conserva el pending; `Cancelled` limpia gesto, menú, tiradores
//!   y selección sin mostrar nada.
//! * **Tiradores**: los círculos y sus cajas táctiles capturan
//!   `on_touch_drag`. `Started` congela la selección base y cierra el menú,
//!   `Moved` mueve el extremo arrastrado, `Cancelled` restaura la base y
//!   `Ended` reabre el menú. Los pads nunca escapan del clip del owner.
//!
//! Todos los índices se CLAMPEAN a `0..=char_len` y se ajustan a frontera de
//! grafema (hacia el inicio del clúster). Los rangos son siempre ordenados.
//!
//! # Menú nativo
//!
//! Si hay un presenter de menú nativo instalado en el hilo UI, el `Started`
//! selecciona la palabra, arranca el gesto (`begin`), instala flags/tiradores
//! y el pending `Word`, pero NO abre el ActionMode. El `Ended` consume ese
//! pending y abre el menú una sola vez con la geometría y la máscara vigentes
//! (solo `Copiar`/`Seleccionar todo`). Sin presenter se mantiene el menú
//! engine en `Started`. Una máscara vacía no instala pending ni tiradores, y
//! un gesto encadenado cierra el token anterior de forma programática: solo
//! su `Ended` abre la sesión nueva.
//!
//! # Menú y teclado
//!
//! La máscara sale de `SelectionMenuMask::from_context` con
//! `editable = false`: `Copiar` solo con selección y `Seleccionar todo` solo
//! con texto. Nunca aparecen `Cortar` ni `Pegar`. `Copiar` escribe al
//! portapapeles SOLO si hay un handle y el backend está disponible; sin
//! portapapeles la acción no hace nada y no entra en pánico. `Cortar` y
//! `Pegar` son no-ops defensivos si una ruta externa los despacha.
//!
//! Con el contenedor enfocado, el atajo PRIMARIO de la plataforma (`Cmd` en
//! macOS, `Ctrl` en el resto) sin `Alt`/`Shift` copia la selección (`C`) y
//! selecciona todo (`A`). Solo se consumen cuando hay algo que
//! copiar/seleccionar; el resto de atajos queda intacto. `Escape` cierra el
//! menú/gesto táctil activo y se consume una sola vez.
//!
//! # Semántica
//!
//! [`SelectableText::describe_semantics`] devuelve la metadata
//! [`SemanticRole::Text`] con el texto en `label` (sin duplicarlo en `value`).
//! El componente NO instala
//! un [`SemanticStore`](crate::semantics::SemanticStore) por sí mismo: sigue
//! siendo opt-in del llamador.
//!
//! # Límites v1
//!
//! * Sin edición, caret, IME, placeholder ni overlay nativo de texto.
//! * Sin autoscroll al arrastrar una selección fuera del viewport.
//! * Sin reflow automático de los tiradores durante un scroll sin un nuevo
//!   layout: el hook post-layout y la sincronización visual los recolocan en
//!   el siguiente dispatch.
//! * Sin `TextInputRegistration` ni notificaciones de cambio: el texto solo
//!   cambia por [`SelectableText::set_text`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use taffy::Style;
use taffy::prelude::{AlignItems, FlexDirection, Position, Rect, Size, auto, length, percent};
use unicode_segmentation::UnicodeSegmentation;

use crate::clipboard::Clipboard;
use crate::color::srgb_rgba_from_hex;
use crate::drag::{DragInfo, DragPhase};
use crate::keyboard::{EngineKey, KeyInfo};
use crate::long_press::{LongPressInfo, LongPressPhase};
use crate::semantics::{SemanticInfo, SemanticRole};
use crate::text::{CaretAffinity, TextLayout, TextPointHit, TextStyle};
use crate::text_edit::word_or_grapheme_range_at;
use crate::text_selection::{
    HANDLE_SIZE, HANDLE_TEXT_GAP, HandleKind, MenuActionHandler, PendingLongPress,
    PendingLongPressBranch, SelectionAction, SelectionEndpoints, SelectionMenuContext,
    SelectionMenuMask, SelectionMenuOptions, SelectionMenuRect, TouchSelection, action_handler,
    handle_origin_below, open_menu_with_context, register_pending_selection_gesture,
    selection_menu_presenter_installed, unregister_pending_selection_gesture,
    update_selection_menu_rect,
};
use crate::tree::{FocusPolicy, OverflowContribution, Paint, WidgetId, WidgetTree};

/// Opciones de construcción de un [`SelectableText`].
///
/// Todos los colores son RGBA **sRGB** `0.0..=1.0`, igual que
/// [`Paint::Solid`] y [`Paint::Text`]. El texto es de solo lectura: no hay
/// opción de edición, caret, placeholder ni IME.
pub struct SelectableTextOpts {
    /// Contenido inicial (puede ser multilínea).
    pub text: String,
    /// Tamaño de fuente en px lógicos. Default `14.0`.
    pub font_size: f32,
    /// Color del texto. Default `#E8E8F0`.
    pub color: [f32; 4],
    /// Padding interior en px lógicos, aplicado en los cuatro lados.
    /// Default `6.0`.
    pub padding: f32,
    /// Color del rectángulo de selección (RGBA con alpha). Default `#4EA8DE`
    /// al 30 %.
    pub selection_color: [f32; 4],
    /// Portapapeles compartido. `None` (default en desktop) es opt-out:
    /// `Copiar` no hace nada y el menú no ofrece `Pegar` (nunca lo ofrece en
    /// solo lectura).
    pub clipboard: Option<Rc<RefCell<Clipboard>>>,
    /// Activa `overflow-wrap: anywhere` en el nodo de texto: las palabras
    /// largas/URLs sin espacios envuelven por grafema. Default `false`.
    pub wrap_anywhere: bool,
}

impl Default for SelectableTextOpts {
    fn default() -> Self {
        Self {
            text: String::new(),
            font_size: 14.0,
            color: srgb_rgba_from_hex(0xE8_E8_F0, 1.0),
            padding: 6.0,
            selection_color: srgb_rgba_from_hex(0x4E_A8_DE, 0.30),
            clipboard: default_clipboard(),
            wrap_anywhere: false,
        }
    }
}

/// Clipboard por defecto de la plataforma, SIN leerlo en construcción.
///
/// Android usa el handle perezoso del puente JNI (las operaciones siguen
/// fallando cerradas sin backend/primer plano); desktop queda en `None` y la
/// app puede aportar [`Clipboard::new`].
#[cfg(target_os = "android")]
fn default_clipboard() -> Option<Rc<RefCell<Clipboard>>> {
    Clipboard::platform_default().map(|clipboard| Rc::new(RefCell::new(clipboard)))
}

#[cfg(not(target_os = "android"))]
fn default_clipboard() -> Option<Rc<RefCell<Clipboard>>> {
    None
}

/// Ids estables del subárbol.
#[derive(Clone, Copy, Debug)]
struct Ids {
    container: WidgetId,
    text: WidgetId,
}

/// Datos visuales inmutables compartidos por handlers y sincronización.
struct Visuals {
    font_size: f32,
    color: [f32; 4],
    padding: f32,
    selection_color: [f32; 4],
    clipboard: Option<Rc<RefCell<Clipboard>>>,
    wrap_anywhere: bool,
}

/// Clave de la cache de layout shapeado de [`SelectableText`].
///
/// Incluye TODO input de
/// [`TextSystem::layout_text_with_wrap`](crate::text::TextSystem::layout_text_with_wrap):
/// generación del texto (`text_gen`), ancho de
/// wrap, tamaño de fuente y `wrap_anywhere`. La familia y el peso son `None`
/// por construcción (los mismos valores que emite `text_paint`), así que no
/// forman parte de la clave; si el componente llegara a exponerlos habría que
/// añadirlos. El `TextSystem` shapea en px LÓGICOS con escala 1.0 (la escala de
/// ventana se aplica al rasterizar), por lo que el DPI no es un input del
/// shaping y no entra en la clave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayoutKey {
    text_gen: u64,
    width_bits: u32,
    font_size_bits: u32,
    wrap_anywhere: bool,
}

/// Texto estático seleccionable de solo lectura.
///
/// Es `Clone` barato: los clones comparten texto, selección, pool y estado
/// táctil (todos `Rc`); los handlers instalados en el árbol usan ese clon
/// compartido. Construir el componente es opt-in: los labels normales no
/// cambian.
#[derive(Clone)]
pub struct SelectableText {
    ids: Ids,
    text: Rc<RefCell<String>>,
    selection: Rc<Cell<Option<(usize, usize)>>>,
    visuals: Rc<Visuals>,
    selection_pool: Rc<RefCell<Vec<WidgetId>>>,
    touch_selection: Rc<RefCell<TouchSelection>>,
    /// Ancla del arrastre de ratón en curso, si hay uno.
    mouse_anchor: Rc<Cell<Option<usize>>>,
    /// ¿El gesto de ratón sigue vivo desde `Started`? Distingue el primer
    /// `Moved` legítimo de eventos tardíos después de un teardown.
    mouse_pending: Rc<Cell<bool>>,
    /// Último layout shapeado, reutilizado por todos los hit-tests y por la
    /// sincronización de geometría mientras la [`LayoutKey`] no cambie.
    layout_cache: RefCell<Option<(LayoutKey, Rc<TextLayout>)>>,
    /// Generación del texto: sube en CADA mutación de `self.text` para
    /// invalidar la cache de layout.
    text_gen: Cell<u64>,
    /// Shapings ejecutados por la cache (observabilidad de tests; no existe en
    /// release).
    #[cfg(test)]
    shape_count: Cell<u32>,
}

impl SelectableText {
    /// Crea el subárbol como último hijo de `parent` y registra sus handlers.
    ///
    /// No computa layout: el motor lo hará en el siguiente frame (o el test
    /// llamará a [`WidgetTree::compute_layout`]). Instala un hook post-layout
    /// en el contenedor para recolocar la selección y los tiradores cuando el
    /// texto cambie de ancho/alto.
    ///
    /// # Panics
    /// Si `parent` es un id obsoleto (contrato de [`WidgetTree`]).
    pub fn new(tree: &mut WidgetTree, parent: WidgetId, opts: SelectableTextOpts) -> Self {
        let SelectableTextOpts {
            text,
            font_size,
            color,
            padding,
            selection_color,
            clipboard,
            wrap_anywhere,
        } = opts;

        let font_size = sanitize_positive(font_size, 1.0);
        let padding = sanitize_non_negative(padding);
        let text = normalize_line_endings(text);

        let container = tree.create_widget(
            Some(parent),
            Style {
                position: Position::Relative,
                size: Size {
                    width: percent(1.0),
                    height: auto(),
                },
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::STRETCH,
                flex_shrink: 0.0,
                padding: Rect {
                    left: length(padding),
                    right: length(padding),
                    top: length(padding),
                    bottom: length(padding),
                },
                ..Style::default()
            },
            Paint::None,
        );

        // El texto es una hoja de wrap: width 100% fuerza `break_all_lines` al
        // ancho del contenedor y el alto auto mide todas las líneas visuales.
        let text_id = tree.create_widget(
            Some(container),
            Style {
                size: Size {
                    width: percent(1.0),
                    height: auto(),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            text_paint(text.as_str(), font_size, color),
        );
        // El contenedor acepta foco por todas las vías (como antes, cuando era
        // enfocable por defecto). El nodo de texto y el pool de selección
        // conservan `FocusPolicy::NONE`.
        tree.set_focus_policy(container, FocusPolicy::ALL);
        tree.set_text_wrap_anywhere(text_id, wrap_anywhere);

        let selectable = Self {
            ids: Ids {
                container,
                text: text_id,
            },
            text: Rc::new(RefCell::new(text)),
            selection: Rc::new(Cell::new(None)),
            visuals: Rc::new(Visuals {
                font_size,
                color,
                padding,
                selection_color,
                clipboard,
                wrap_anywhere,
            }),
            selection_pool: Rc::new(RefCell::new(Vec::new())),
            touch_selection: Rc::new(RefCell::new(TouchSelection::new())),
            mouse_anchor: Rc::new(Cell::new(None)),
            mouse_pending: Rc::new(Cell::new(false)),
            layout_cache: RefCell::new(None),
            text_gen: Cell::new(0),
            #[cfg(test)]
            shape_count: Cell::new(0),
        };

        selectable.sync_visuals_impl(tree);

        // Click sin drag: limpia la selección y enfoca el contenedor. Un drag
        // activo suprime el click del ciclo en `input`, así que esta ruta no
        // compite con la selección por arrastre.
        {
            let selectable = selectable.clone();
            tree.set_on_click_at(
                container,
                Box::new(
                    move |tree: &mut WidgetTree, _target: WidgetId, _position: [f32; 2]| {
                        selectable.handle_click(tree);
                    },
                ),
            );
        }

        // Selección por arrastre de ratón. `total` acumula desde la presión,
        // así que el punto inicial se reconstruye en `Started`.
        {
            let selectable = selectable.clone();
            tree.set_on_drag(
                container,
                Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                    selectable.handle_mouse_drag(tree, info);
                }),
            );
        }

        // Long press: selección de palabra + tiradores + menú.
        {
            let selectable = selectable.clone();
            tree.set_on_long_press(
                container,
                Box::new(move |tree: &mut WidgetTree, info: &LongPressInfo| {
                    selectable.handle_long_press(tree, info);
                }),
            );
        }

        // Teclado: atajo primario de plataforma para C/A y Escape para cerrar
        // el gesto táctil activo.
        {
            let selectable = selectable.clone();
            tree.set_on_key(
                container,
                Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| {
                    selectable.handle_key(tree, info)
                }),
            );
        }

        // Blur real: cierra la UI táctil y conserva la selección pintada. Si el
        // foco se movió al menú, no se toca nada (el click del item está por
        // llegar).
        {
            let selectable = selectable.clone();
            tree.set_on_blur(
                container,
                Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                    selectable.handle_blur(tree);
                }),
            );
        }

        // Right click de macOS (también disponible en tests): menú neutral sin
        // mover la selección, sin tiradores y conservando la intención de IME.
        #[cfg(any(target_os = "macos", test))]
        {
            let selectable = selectable.clone();
            tree.set_on_context_menu(
                container,
                Box::new(
                    move |tree: &mut WidgetTree, _target: WidgetId, position: [f32; 2]| {
                        selectable.open_context_menu(tree, position);
                    },
                ),
            );
        }

        // Hook post-layout: el ancho del texto puede cambiar por resize o por
        // `set_text`; pools y tiradores se recolocan con la geometría nueva.
        {
            let selectable = selectable.clone();
            tree.set_post_layout_hook(
                container,
                Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                    selectable.sync_after_layout(tree);
                }),
            );
        }

        selectable
    }

    /// Id del contenedor enfocable del componente.
    ///
    /// Los handlers, el hook post-layout y el estado visual de sus
    /// descendientes son propiedad del componente. Reemplazarlos desde fuera
    /// (p. ej. con `set_on_drag`/`set_post_layout_hook`) desactiva la
    /// selección, la sincronización de geometría o el cierre del gesto sin que
    /// el componente pueda detectarlo.
    #[must_use]
    pub fn widget(&self) -> WidgetId {
        self.ids.container
    }

    /// Texto actual (copia).
    #[must_use]
    pub fn text(&self) -> String {
        self.text.borrow().clone()
    }

    /// Reemplaza el texto conservando el subárbol y el pool de selección.
    ///
    /// La selección vigente se clampea a `0..=char_len` y se ajusta a frontera
    /// de grafema; un rango que queda colapsado se descarta. El gesto táctil y
    /// el menú abiertos se cierran (no se aplican acciones sobre índices
    /// viejos), pero el pool de rectángulos se reutiliza.
    pub fn set_text(&self, tree: &mut WidgetTree, text: impl Into<String>) {
        if !self.contains_all(tree) {
            return;
        }
        let text = normalize_line_endings(text.into());
        let normalized = self
            .selection
            .get()
            .and_then(|(start, end)| normalize_selection(text.as_str(), start, end));
        *self.text.borrow_mut() = text;
        self.text_gen.set(self.text_gen.get() + 1);
        self.selection.set(normalized);
        self.cancel_mouse_gesture();
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.deactivate(tree);
        }
        if self.contains_all(tree) {
            self.sync_visuals_impl(tree);
        }
    }

    /// Selección actual como rango ORDENADO `(inicio, fin)` de chars.
    ///
    /// `None` cuando no hay selección o el rango es colapsado.
    #[must_use]
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.selection.get()
    }

    /// Texto seleccionado (copia). Cadena vacía si no hay selección.
    #[must_use]
    pub fn selected_text(&self) -> String {
        self.selected_text_opt().unwrap_or_default()
    }

    /// Limpia la selección y retira menú/tiradores vivos.
    ///
    /// Es idempotente y segura aunque el contenedor ya haya sido eliminado: los
    /// ids del gesto se retiran con guards de liveness (el menú y el watcher
    /// pueden seguir vivos bajo la raíz incluso si el owner murió).
    pub fn clear_selection(&self, tree: &mut WidgetTree) {
        self.selection.set(None);
        self.cancel_mouse_gesture();
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.deactivate(tree);
        }
        // Aunque el nodo de texto haya muerto, los rectángulos del pool pueden
        // seguir vivos bajo el contenedor: se ocultan sin necesitar layout.
        self.sync_selection_pool(tree, &[]);
        if self.contains_all(tree) {
            self.sync_visuals_impl(tree);
        }
    }

    /// Metadata semántica del bloque: rol [`SemanticRole::Text`] con el texto
    /// como `label` y sin `value` duplicado.
    ///
    /// Es la convención de [`SemanticRole::Text`]: el contenido legible se
    /// publica en el nombre accesible; `value` queda reservado a controles
    /// editables como [`SemanticRole::TextField`].
    ///
    /// El componente no instala el [`SemanticStore`](crate::semantics::SemanticStore):
    /// el llamador decide si publica la entrada.
    #[must_use]
    pub fn describe_semantics(&self) -> SemanticInfo {
        SemanticInfo::new(SemanticRole::Text, self.text())
    }

    /// Cancela el estado del gesto de ratón. Idempotente; cualquier teardown
    /// (click, blur, set_text, clear_selection, fin de gesto) debe usarlo para
    /// que un `Moved` tardío no reconstruya una selección muerta.
    fn cancel_mouse_gesture(&self) {
        self.mouse_anchor.set(None);
        self.mouse_pending.set(false);
    }

    /// ¿Siguen vivos los ids fijos del subárbol?
    ///
    /// Los handlers usan esta guarda ANTES de cualquier `set_paint`/`set_style`:
    /// un callback externo puede eliminar el nodo de texto dejando vivo el
    /// contenedor enfocado.
    fn contains_all(&self, tree: &WidgetTree) -> bool {
        tree.contains(self.ids.container) && tree.contains(self.ids.text)
    }

    /// Shapea el texto con el ancho REAL del nodo (o un fallback acotado si aún
    /// no hay layout) y la misma política de wrap del paint.
    ///
    /// Devuelve el layout de la cache mientras la [`LayoutKey`] no cambie: los
    /// hit-tests y la sincronización de geometría de un mismo evento/frame
    /// comparten UN shaping en vez de uno por llamada.
    fn compute_text_layout(&self, tree: &mut WidgetTree) -> Rc<TextLayout> {
        let width = self.text_width(tree).max(1.0);
        let key = LayoutKey {
            text_gen: self.text_gen.get(),
            width_bits: width.to_bits(),
            font_size_bits: self.visuals.font_size.to_bits(),
            wrap_anywhere: self.visuals.wrap_anywhere,
        };
        if let Some((cached_key, layout)) = self.layout_cache.borrow().as_ref()
            && *cached_key == key
        {
            return Rc::clone(layout);
        }
        let style = TextStyle {
            font_size: self.visuals.font_size,
            family: None,
            weight: None,
        };
        // Sin clonar el `String`: el `TextSystem` vive en `tree`, no en el
        // `RefCell` del texto, así que el borrow no se cruza con el árbol.
        let layout = Rc::new(tree.text_system_mut().layout_text_with_wrap(
            self.text.borrow().as_str(),
            &style,
            Some(width),
            self.visuals.wrap_anywhere,
        ));
        #[cfg(test)]
        self.shape_count.set(self.shape_count.get() + 1);
        *self.layout_cache.borrow_mut() = Some((key, Rc::clone(&layout)));
        layout
    }

    /// Shapings ejecutados por la cache (tests: 0 en release).
    #[cfg(test)]
    fn shape_count(&self) -> u32 {
        self.shape_count.get()
    }

    /// Ancho de wrap: tamaño real del nodo de texto, si no el content box del
    /// contenedor, si no un fallback estable por tamaño de fuente.
    fn text_width(&self, tree: &WidgetTree) -> f32 {
        tree.layout(self.ids.text)
            .map(|layout| layout.size.width)
            .filter(|width| width.is_finite() && *width > 0.0)
            .or_else(|| {
                tree.layout(self.ids.container)
                    .map(|layout| layout.content_box_width())
                    .filter(|width| width.is_finite() && *width > 0.0)
            })
            .unwrap_or_else(|| (self.visuals.font_size * 20.0).max(1.0))
    }

    /// Recalcula paint del texto y geometría de selección/tiradores.
    fn sync_visuals_impl(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            return;
        }
        let desired = text_paint(
            self.text.borrow().as_str(),
            self.visuals.font_size,
            self.visuals.color,
        );
        if tree.paint(self.ids.text) != &desired {
            tree.set_paint(self.ids.text, desired);
        }
        self.sync_geometry(tree);
    }

    /// Sincroniza pools y tiradores con el layout actual sin tocar el paint del
    /// texto.
    fn sync_geometry(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            return;
        }
        let layout = self.compute_text_layout(tree);
        let rects = self
            .selection
            .get()
            .map(|(start, end)| layout.selection_rects(start, end))
            .unwrap_or_default();
        self.sync_selection_pool(tree, &rects);
        self.sync_handles(tree, &layout);
        if let Some(origin) = absolute_origin(tree, self.ids.text)
            && let Some(rect) = self.menu_rect_from_layout(origin, &layout)
        {
            update_selection_menu_rect(tree, &self.touch_selection, rect);
        }
    }

    /// Hook post-layout: recoloca la geometría con el layout recién computado.
    fn sync_after_layout(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            self.cancel_mouse_gesture();
            if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                selection.deactivate(tree);
            }
            self.sync_selection_pool(tree, &[]);
            return;
        }
        self.sync_geometry(tree);
    }

    /// Pool de rectángulos de selección (uno por tramo de línea visual).
    fn sync_selection_pool(&self, tree: &mut WidgetTree, rects: &[crate::text::TextRect]) {
        let mut pool = self.selection_pool.borrow_mut();
        pool.retain(|&id| tree.contains(id));
        for (index, rect) in rects.iter().enumerate() {
            if index >= pool.len() {
                let id = tree.create_widget(
                    Some(self.ids.container),
                    absolute_style(0.0, 0.0, 0.0, 0.0),
                    Paint::None,
                );
                tree.set_overflow_contribution(id, OverflowContribution::Exclude);
                tree.set_z_index(id, -1);
                pool.push(id);
            }
            let id = pool[index];
            tree.set_style(
                id,
                absolute_style(
                    self.visuals.padding + rect.x,
                    self.visuals.padding + rect.y,
                    rect.width.max(0.0),
                    rect.height.max(0.0),
                ),
            );
            let desired = Paint::Solid {
                color: self.visuals.selection_color,
            };
            if tree.paint(id) != &desired {
                tree.set_paint(id, desired);
            }
        }
        for &id in pool.iter().skip(rects.len()) {
            if !matches!(tree.paint(id), Paint::None) {
                tree.set_paint(id, Paint::None);
                tree.set_style(
                    id,
                    absolute_style(self.visuals.padding, self.visuals.padding, 0.0, 0.0),
                );
            }
        }
    }

    /// Posiciona y muestra/oculta los tiradores desde la selección actual.
    fn sync_handles(&self, tree: &mut WidgetTree, layout: &TextLayout) {
        let handles = match self.touch_selection.try_borrow() {
            Ok(selection) => selection.handles(),
            Err(_) => None,
        };
        let Some(handles) = handles else {
            return;
        };
        if !tree.contains(handles.start) || !tree.contains(handles.end) {
            return;
        }
        let Some((start, end)) = self.selection.get() else {
            self.set_handles_visible(tree, handles, false);
            return;
        };
        if start >= end {
            self.set_handles_visible(tree, handles, false);
            return;
        }
        let start_rect =
            layout.caret_rect_with_affinity(start, layout.default_caret_affinity(start));
        let end_rect = layout.caret_rect_with_affinity(end, CaretAffinity::Upstream);
        if let Ok(selection) = self.touch_selection.try_borrow() {
            // Acota AMBOS bordes de los pads al owner interactivo: el izquierdo
            // a 0 y el derecho al ancho del contenedor. Conserva los 48 px
            // desplazándolos (nunca los encoge) y no toca los círculos. El pad
            // NUNCA escapa del clip, así que el viewport del scroller ancestro
            // limita el hit efectivo: junto a los bordes de un owner pequeño no
            // caben los 48 completos y la limitación es honesta (no hay captura
            // invisible fuera del owner). El límite izquierdo importa con el
            // caret en el índice 0: sin él el pad del inicio cruzaría el borde y
            // su mitad quedaría fuera del owner (aunque el círculo siga igual).
            let max_right = tree
                .layout(self.ids.container)
                .map(|container| container.size.width)
                .filter(|width| width.is_finite() && *width > 0.0);
            selection.place_handles_with_bounds(
                tree,
                self.handle_origin(start_rect),
                self.handle_origin(end_rect),
                Some(0.0),
                max_right,
            );
            selection.set_handles_visible(tree, true);
        }
    }

    fn set_handles_visible(
        &self,
        tree: &mut WidgetTree,
        handles: crate::text_selection::SelectionHandles,
        visible: bool,
    ) {
        if let Ok(selection) = self.touch_selection.try_borrow() {
            debug_assert!(selection.handles().is_some());
            selection.set_handles_visible(tree, visible);
        } else {
            // Fallback sin estado prestado: oculta/muestra solo esta pareja
            // (círculos y pads) sin tocar el escape de clip.
            let ids = [
                Some(handles.start),
                Some(handles.end),
                handles.touch_start,
                handles.touch_end,
            ];
            for id in ids.into_iter().flatten() {
                if !tree.contains(id) {
                    continue;
                }
                let mut style = tree.style(id).clone();
                style.display = if visible {
                    taffy::Display::Flex
                } else {
                    taffy::Display::None
                };
                tree.set_style_keeping_gesture(id, style);
            }
        }
    }

    /// Origen de un tirador 18×18 bajo el rect de caret del extremo
    /// ([`handle_origin_below`]); el padre es el contenedor (padding sumado).
    fn handle_origin(&self, caret: crate::text::TextRect) -> [f32; 2] {
        handle_origin_below(
            self.visuals.padding + caret.x,
            self.visuals.padding + caret.y + caret.height,
        )
    }

    /// Rect de anclaje del menú neutral en coordenadas de VENTANA. Usa la unión
    /// de los rects de selección sobre el origen real del texto (padding y
    /// scroll de ancestros incluidos).
    fn menu_rect(&self, tree: &mut WidgetTree) -> Option<SelectionMenuRect> {
        let origin = absolute_origin(tree, self.ids.text)?;
        let layout = self.compute_text_layout(tree);
        self.menu_rect_from_layout(origin, &layout)
    }

    fn menu_rect_from_layout(
        &self,
        origin: [f32; 2],
        layout: &TextLayout,
    ) -> Option<SelectionMenuRect> {
        let (start, end) = self.selection.get()?;
        if start >= end {
            return None;
        }
        let rects = layout.selection_rects(start, end);
        if rects.is_empty() {
            return None;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for rect in rects {
            min_x = min_x.min(rect.x);
            min_y = min_y.min(rect.y);
            max_x = max_x.max(rect.x + rect.width);
            max_y = max_y.max(rect.y + rect.height);
        }
        Some(SelectionMenuRect::new(
            origin[0] + min_x,
            origin[1] + min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        ))
    }

    /// Índice de char y afinidad del punto de VENTANA con el hit-test de caret.
    ///
    /// Clampea al borde más cercano del texto: lo usan el arrastre de ratón y
    /// de tiradores, donde salirse del bloque debe extender hasta el extremo en
    /// vez de detener el gesto. La selección táctil por palabra usa
    /// [`Self::touch_hit_at`] para la semántica de celda.
    fn index_at_point(
        &self,
        tree: &mut WidgetTree,
        position: [f32; 2],
    ) -> Option<(usize, CaretAffinity)> {
        let origin = absolute_origin(tree, self.ids.text)?;
        let layout = self.compute_text_layout(tree);
        Some(layout.index_at_point_with_affinity(position[0] - origin[0], position[1] - origin[1]))
    }

    /// Hit-test de CELDA del punto de ventana para el long press táctil.
    ///
    /// Distingue un punto sobre una celda de texto ([`TextPointHit::Cell`]), un
    /// punto con layout pero fuera del bloque de texto
    /// ([`TextPointHit::OutsideText`], padding) y la falta de geometría. La
    /// celda manda en la mitad derecha de una letra: no se selecciona el
    /// separador siguiente.
    fn touch_hit_at(&self, tree: &mut WidgetTree, position: [f32; 2]) -> TextPointHit {
        let Some(origin) = absolute_origin(tree, self.ids.text) else {
            return TextPointHit::NoGeometry;
        };
        let layout = self.compute_text_layout(tree);
        layout.char_cell_at_point(position[0] - origin[0], position[1] - origin[1])
    }

    /// Máscara del menú: SOLO `Copiar` (con rango) y `Seleccionar todo` (con
    /// texto). `editable = false` impide `Cortar`/`Pegar`.
    fn selection_mask(&self) -> SelectionMenuMask {
        let has_text = !self.text.borrow().is_empty();
        let has_selection = self.selection.get().is_some_and(|(start, end)| start < end);
        SelectionMenuMask::from_context(SelectionMenuContext {
            has_text,
            has_selection,
            editable: false,
            clipboard_available: self
                .visuals
                .clipboard
                .as_ref()
                .is_some_and(|_| Clipboard::is_supported()),
        })
    }

    /// Abre el menú neutral con la máscara vigente.
    fn open_menu(
        &self,
        tree: &mut WidgetTree,
        fallback_position: [f32; 2],
        attach_handles: bool,
        preserve_ime: bool,
    ) -> bool {
        if !self.contains_all(tree) {
            return false;
        }
        let mask = self.selection_mask();
        if mask.is_empty() {
            return false;
        }
        let fallback_position = sanitize_position(fallback_position);
        let rect = self
            .menu_rect(tree)
            .unwrap_or_else(|| SelectionMenuRect::point(fallback_position));
        let options = SelectionMenuOptions {
            rect,
            fallback_position,
            mask,
            attach_handles,
            preserve_ime,
        };
        let outcome = open_menu_with_context(
            tree,
            &self.touch_selection,
            self.ids.container,
            options,
            self.menu_dispatch(),
        );
        !outcome.is_failed()
    }

    fn menu_dispatch(&self) -> MenuActionHandler {
        // Clon con estado táctil PROPIO: el core desacopla la sesión real antes
        // del dispatcher y no queremos un ciclo editor ↔ handler de menú.
        let mut selectable = self.clone();
        selectable.touch_selection = Rc::new(RefCell::new(TouchSelection::new()));
        action_handler(move |tree: &mut WidgetTree, action: SelectionAction| {
            selectable.apply_menu_action(tree, action);
        })
    }

    fn apply_menu_action(&self, tree: &mut WidgetTree, action: SelectionAction) {
        if !tree.contains(self.ids.container) {
            return;
        }
        match action {
            SelectionAction::Copy => self.copy_selection(),
            SelectionAction::SelectAll => self.select_all(tree),
            // Solo lectura: nunca mutan el texto. Defensivo por si una ruta
            // externa despacha una acción fuera de la máscara.
            SelectionAction::Cut | SelectionAction::Paste => {}
        }
        if self.contains_all(tree) {
            self.sync_visuals_impl(tree);
        }
    }

    /// Escribe la selección al portapapeles si hay backend. Sin portapapeles es
    /// un no-op silencioso; nunca entra en pánico por un `RefCell` prestado.
    fn copy_selection(&self) {
        let Some(text) = self.selected_text_opt() else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let Some(clipboard) = self.visuals.clipboard.as_ref() else {
            return;
        };
        if !Clipboard::is_supported() {
            return;
        }
        let Ok(mut clipboard) = clipboard.try_borrow_mut() else {
            return;
        };
        let _ = clipboard.set_text(text);
    }

    /// Selecciona todo si hay texto. Cierra la UI táctil vigente.
    fn select_all(&self, tree: &mut WidgetTree) {
        let char_len = self.text.borrow().chars().count();
        self.selection.set((char_len > 0).then_some((0, char_len)));
        self.cancel_mouse_gesture();
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.deactivate(tree);
        }
    }

    fn selected_text_opt(&self) -> Option<String> {
        let (start, end) = self.selection.get()?;
        if start >= end {
            return None;
        }
        let text = self.text.borrow();
        Some(char_slice(text.as_str(), start, end))
    }

    fn handle_click(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        self.selection.set(None);
        self.cancel_mouse_gesture();
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.deactivate(tree);
        }
        tree.set_focus(Some(self.ids.container));
        if self.contains_all(tree) {
            self.sync_visuals_impl(tree);
        }
    }

    fn handle_mouse_drag(&self, tree: &mut WidgetTree, info: &DragInfo) {
        if !self.contains_all(tree) {
            return;
        }
        match info.phase {
            // El motor entrega `Started` DESPUÉS del slop y con `total = [0,0]`:
            // la presión real no se conoce todavía. No se fija ancla aquí; el
            // primer `Moved` la reconstruye con `position - total`.
            DragPhase::Started => {
                self.cancel_mouse_gesture();
                if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                    selection.deactivate(tree);
                }
                if !self.contains_all(tree) {
                    return;
                }
                self.selection.set(None);
                tree.set_focus(Some(self.ids.container));
                if !self.contains_all(tree) {
                    return;
                }
                self.mouse_pending.set(true);
                self.sync_visuals_impl(tree);
            }
            DragPhase::Moved => {
                // Un `Moved` sin `Started` vigente es un evento tardío tras
                // click/blur/clear/set_text: no debe resucitar la selección.
                if !self.mouse_pending.get() {
                    return;
                }
                let anchor = match self.mouse_anchor.get() {
                    Some(anchor) => anchor,
                    // Primer `Moved`: `total` acumula desde la presión real,
                    // así que `position - total` recupera el punto de origen
                    // aunque `Started` llegara sin delta.
                    None => {
                        let press = [
                            info.position[0] - info.total[0],
                            info.position[1] - info.total[1],
                        ];
                        let Some((index, _affinity)) = self.index_at_point(tree, press) else {
                            return;
                        };
                        self.mouse_anchor.set(Some(index));
                        index
                    }
                };
                let Some((index, _affinity)) = self.index_at_point(tree, info.position) else {
                    return;
                };
                let range = {
                    let text = self.text.borrow();
                    normalize_selection(text.as_str(), anchor, index)
                };
                self.selection.set(range);
                self.sync_visuals_impl(tree);
            }
            // Sin `Moved` no hay selección que ofrecer: se limpia el ancla y no
            // se abre menú.
            DragPhase::Ended => {
                let had_gesture = self.mouse_pending.get();
                let had_anchor = self.mouse_anchor.get().is_some();
                self.cancel_mouse_gesture();
                if had_gesture && had_anchor && self.selection.get().is_some() {
                    self.open_menu(tree, menu_position_below(info.position), false, true);
                }
                if self.contains_all(tree) {
                    self.sync_visuals_impl(tree);
                }
            }
            DragPhase::Cancelled => {
                if !self.mouse_pending.get() {
                    return;
                }
                self.cancel_mouse_gesture();
                self.selection.set(None);
                if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                    selection.deactivate(tree);
                }
                self.sync_visuals_impl(tree);
            }
        }
    }

    fn handle_long_press(&self, tree: &mut WidgetTree, info: &LongPressInfo) {
        if !self.contains_all(tree) {
            return;
        }
        match info.phase {
            LongPressPhase::Started => self.start_touch_selection(tree, info.position),
            LongPressPhase::Moved => self.extend_touch_selection(tree, info.position),
            // Sin pending (flujo engine) el menú ya se abrió en `Started`; con
            // presenter nativo este es el ÚNICO punto que abre el ActionMode.
            LongPressPhase::Ended => self.finish_touch_selection(tree),
            LongPressPhase::Cancelled => self.cancel_touch_selection(tree),
        }
    }

    fn start_touch_selection(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        if !self.contains_all(tree) {
            return;
        }
        // D0: intención EXACTA de IME capturada antes de limpiar/focalizar.
        // `SelectableText` nunca la activa; solo la registra en el pending
        // compartido para que el contrato no dependa del tipo de consumidor.
        let ime_intent = tree.ime_active();
        self.cancel_mouse_gesture();
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            // Un gesto NUEVO cierra programáticamente la sesión anterior (token
            // viejo) antes de empezar; el menú nuevo se abre en `finish`.
            selection.deactivate(tree);
        }
        if !self.contains_all(tree) {
            return;
        }
        // La pulsación inicia un gesto NUEVO: una selección previa no debe
        // sobrevivir a un fallo de hit-test sin layout.
        self.selection.set(None);
        let text = self.text.borrow().clone();
        if text.is_empty() {
            tree.set_focus(Some(self.ids.container));
            return;
        }
        // El `Started` usa la CELDA bajo el dedo (no la frontera de caret):
        // pulsar la mitad derecha de la última letra no selecciona el
        // separador. Padding fuera del texto no crea selección.
        let index = match self.touch_hit_at(tree, position) {
            TextPointHit::Cell(index) => index,
            _ => {
                tree.set_focus(Some(self.ids.container));
                return;
            }
        };
        let Some((start, end)) = word_or_grapheme_range_at(text.as_str(), index) else {
            tree.set_focus(Some(self.ids.container));
            return;
        };
        if start >= end {
            tree.set_focus(Some(self.ids.container));
            return;
        }
        self.selection.set(Some((start, end)));

        tree.set_focus(Some(self.ids.container));
        if !self.contains_all(tree) {
            return;
        }
        // Máscara vacía (sin texto/acciones): no se instala pending ni
        // tiradores y el gesto se descarta como en el flujo previo.
        if self.selection_mask().is_empty() {
            self.cancel_touch_selection(tree);
            return;
        }
        // Con presenter nativo (D3) el `Started` solo prepara el gesto: palabra,
        // `begin`, flags, tiradores y pending `Word`. El ActionMode se abre en
        // el `Ended` una sola vez.
        let defer_menu = selection_menu_presenter_installed();
        let pending_installed = {
            let Ok(mut selection) = self.touch_selection.try_borrow_mut() else {
                return;
            };
            if !selection.begin(self.ids.container) {
                return;
            }
            selection.set_base_selection(Some(SelectionEndpoints::new(start, end)));
            selection.set_word_anchor(Some(start));
            selection.set_menu_flags(true, true);
            if defer_menu {
                selection.set_pending_long_press(PendingLongPress {
                    start_position: position,
                    ime_intent: Some(ime_intent),
                    branch: PendingLongPressBranch::Word,
                });
            }
            defer_menu
        };
        if pending_installed {
            // D4: `Started` con presenter dejó el pending D0; hasta que
            // `Ended` lo consuma o `Cancelled` lo descarte, la pérdida
            // transitoria de foco no debe cancelar el gesto táctil.
            register_pending_selection_gesture(tree, self.ids.container, &self.touch_selection);
        }
        self.attach_touch_handles(tree);
        self.sync_visuals_impl(tree);
        if pending_installed {
            // Sin ActionMode en `Started`: manos y selección ya están pintadas.
            return;
        }
        self.open_menu(
            tree,
            menu_position_below(position),
            true,
            // El texto estático nunca activa el IME: se conserva la intención
            // exacta (incluida apagada) durante todo el flujo.
            true,
        );
        if self.contains_all(tree) {
            self.sync_visuals_impl(tree);
        }
    }

    /// `Ended`: consume el pending D0 y abre el ActionMode nativo UNA vez.
    ///
    /// Sin pending (flujo engine) no hace nada: el menú ya se abrió en
    /// `Started` y la selección/tiradores se conservan. Con pending recalcula
    /// geometría/máscara desde la selección FINAL (posibles `Moved`) y usa los
    /// flags capturados al iniciar el gesto.
    fn finish_touch_selection(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            return;
        }
        let pending = match self.touch_selection.try_borrow_mut() {
            Ok(mut selection) => selection.take_pending_long_press(),
            Err(_) => None,
        };
        let Some(pending) = pending else {
            return;
        };
        // El `Ended` cierra la interacción: la pérdida transitoria de foco deja
        // de tener un gesto que proteger. Un arrastre (imposible a la vez que el
        // long press) no se toca aquí: solo se desregistra si consumimos pending.
        unregister_pending_selection_gesture(tree, self.ids.container);
        if pending.branch != PendingLongPressBranch::Word {
            return;
        }
        if self.selection.get().is_none() || self.selection_mask().is_empty() {
            self.cancel_touch_selection(tree);
            return;
        }
        let (attach_handles, preserve_ime) = match self.touch_selection.try_borrow() {
            Ok(selection) => selection.menu_flags(),
            Err(_) => (true, true),
        };
        self.open_menu(
            tree,
            // D0: el ancla de respaldo sale del press original; el rect real
            // gana cuando hay selección y layout, así que `Moved` usa la
            // geometría final.
            menu_position_below(pending.start_position),
            attach_handles,
            preserve_ime,
        );
        if self.contains_all(tree) {
            self.sync_visuals_impl(tree);
        }
    }

    fn extend_touch_selection(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        // La palabra base completa (no solo su inicio) se conserva: al mover a
        // la izquierda el rango es `index..word_end`; a la derecha,
        // `word_start..index`. `base_selection` ya está ordenada y normalizada.
        let base = match self.touch_selection.try_borrow() {
            Ok(selection) if selection.is_active() => {
                selection.base_selection().map(SelectionEndpoints::ordered)
            }
            _ => None,
        };
        let Some((word_start, word_end)) = base else {
            return;
        };
        let Some((index, _affinity)) = self.index_at_point(tree, position) else {
            return;
        };
        let range = {
            let text = self.text.borrow();
            if index < word_start {
                normalize_selection(text.as_str(), index, word_end)
            } else {
                normalize_selection(text.as_str(), word_start, index)
            }
        };
        self.selection.set(range);
        self.sync_visuals_impl(tree);
    }

    fn cancel_touch_selection(&self, tree: &mut WidgetTree) {
        self.selection.set(None);
        self.cancel_mouse_gesture();
        // Un `Cancelled` del long press cierra el gesto completo: se desregistra
        // antes del teardown real.
        unregister_pending_selection_gesture(tree, self.ids.container);
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.deactivate(tree);
        }
        if self.contains_all(tree) {
            self.sync_visuals_impl(tree);
        }
    }

    fn attach_touch_handles(&self, tree: &mut WidgetTree) {
        let handles = match self.touch_selection.try_borrow_mut() {
            Ok(mut selection) => {
                selection.attach_handles_with_touch_target(tree, self.ids.container)
            }
            Err(_) => None,
        };
        let Some(handles) = handles else {
            return;
        };
        for (kind, id) in [
            (HandleKind::Start, Some(handles.start)),
            (HandleKind::End, Some(handles.end)),
            (HandleKind::Start, handles.touch_start),
            (HandleKind::End, handles.touch_end),
        ] {
            let Some(id) = id else {
                continue;
            };
            let selectable = self.clone();
            tree.set_on_touch_drag(
                id,
                Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                    selectable.handle_handle_drag(tree, kind, info);
                }),
            );
        }
    }

    fn handle_handle_drag(&self, tree: &mut WidgetTree, kind: HandleKind, info: &DragInfo) {
        if !self.contains_all(tree) {
            return;
        }
        match info.phase {
            DragPhase::Started => {
                let Some((start, end)) = self.selection.get() else {
                    return;
                };
                let mut started = false;
                if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                    selection.set_base_selection(Some(SelectionEndpoints::new(start, end)));
                    selection.set_dragging(Some(kind));
                    selection.close_menu(tree);
                    started = true;
                }
                if !started {
                    return;
                }
                // Mientras el dedo arrastra, una pérdida transitoria de foco no
                // debe cancelar el gesto (se desregistra en Ended/Cancelled).
                register_pending_selection_gesture(tree, self.ids.container, &self.touch_selection);
                tree.set_focus(Some(self.ids.container));
                if self.contains_all(tree) {
                    self.sync_visuals_impl(tree);
                }
            }
            DragPhase::Moved => {
                let base = match self.touch_selection.try_borrow() {
                    Ok(selection) if selection.dragging() == Some(kind) => {
                        selection.base_selection()
                    }
                    _ => None,
                };
                let Some(base) = base else {
                    return;
                };
                let Some((index, _affinity)) = self.index_at_point(tree, info.position) else {
                    return;
                };
                let range = {
                    let text = self.text.borrow();
                    normalize_selection(text.as_str(), base.fixed_endpoint(kind), index)
                };
                self.selection.set(range);
                self.sync_visuals_impl(tree);
            }
            DragPhase::Cancelled => {
                let (base, dragging) = match self.touch_selection.try_borrow() {
                    Ok(selection) => (
                        selection.base_selection().map(SelectionEndpoints::ordered),
                        selection.dragging() == Some(kind),
                    ),
                    Err(_) => (None, false),
                };
                if !dragging {
                    // `Cancelled` sin arrastre activo (long press o un tirador
                    // distinto) no toca el gesto.
                    return;
                }
                if let Some((start, end)) = base {
                    self.selection.set(Some((start, end)));
                }
                // Cancelled restaura la base/snapshot y limpia drag/registro,
                // pero NO desactiva el gesto ni detacha menú/tiradores:
                // `is_active`, owner y handles se conservan y el menú sigue
                // cerrado (sin reapertura).
                if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                    selection.set_dragging(None);
                    selection.set_base_selection(None);
                }
                unregister_pending_selection_gesture(tree, self.ids.container);
                if self.contains_all(tree) {
                    self.sync_visuals_impl(tree);
                }
            }
            DragPhase::Ended => {
                let dragging = match self.touch_selection.try_borrow() {
                    Ok(selection) => selection.dragging() == Some(kind),
                    Err(_) => return,
                };
                if !dragging {
                    // `Ended` tardío tras `Cancelled`/otro handle: no reabre ni
                    // resucita la base.
                    return;
                }
                if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                    selection.set_dragging(None);
                    selection.set_base_selection(None);
                }
                unregister_pending_selection_gesture(tree, self.ids.container);
                let flags = match self.touch_selection.try_borrow() {
                    Ok(selection) => selection.menu_flags(),
                    Err(_) => (true, true),
                };
                if self.selection.get().is_some() {
                    self.open_menu(tree, menu_position_below(info.position), flags.0, flags.1);
                } else if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                    selection.deactivate(tree);
                }
                if self.contains_all(tree) {
                    self.sync_visuals_impl(tree);
                }
            }
        }
    }

    fn handle_key(&self, tree: &mut WidgetTree, info: &KeyInfo) -> bool {
        if !self.contains_all(tree) {
            return false;
        }
        // Escape cierra el menú/gesto táctil activo y se consume una sola vez;
        // sin gesto activo no roba la tecla a otros consumidores.
        if info.key == EngineKey::Escape {
            let active = match self.touch_selection.try_borrow() {
                Ok(selection) => selection.is_active() || selection.menu().is_some(),
                Err(_) => false,
            };
            if !active {
                return false;
            }
            self.cancel_mouse_gesture();
            if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                selection.deactivate(tree);
            }
            if self.contains_all(tree) {
                self.sync_visuals_impl(tree);
            }
            return true;
        }
        // Solo el atajo "primario" de plataforma (Cmd en macOS, Ctrl en el
        // resto) sin Alt/Shift. El contrato de `KeyInfo` conserva el char.
        #[cfg(target_os = "macos")]
        let primary = info.modifiers.cmd;
        #[cfg(not(target_os = "macos"))]
        let primary = info.modifiers.ctrl;
        if !primary || info.modifiers.alt || info.modifiers.shift {
            return false;
        }
        match info.key {
            EngineKey::Character(c) if c.eq_ignore_ascii_case(&'c') => {
                if self.selection.get().is_some() {
                    self.copy_selection();
                    true
                } else {
                    false
                }
            }
            EngineKey::Character(c) if c.eq_ignore_ascii_case(&'a') => {
                if self.text.borrow().is_empty() {
                    false
                } else {
                    self.select_all(tree);
                    if self.contains_all(tree) {
                        self.sync_visuals_impl(tree);
                    }
                    true
                }
            }
            _ => false,
        }
    }

    fn handle_blur(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        // El menú necesita el foco para recibir el click de su item: un blur
        // hacia su subárbol no desactiva el gesto.
        if let Ok(selection) = self.touch_selection.try_borrow()
            && selection.is_focus_inside(tree)
        {
            return;
        }
        self.cancel_mouse_gesture();
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.deactivate(tree);
        }
        // La selección pintada se conserva en un blur real.
        if self.contains_all(tree) {
            self.sync_geometry(tree);
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn open_context_menu(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        if !self.contains_all(tree) {
            return;
        }
        let _ = self.open_menu(tree, menu_position_below(position), false, true);
    }
}

/// Paint de texto con la misma forma que mide el nodo.
fn text_paint(content: &str, font_size: f32, color: [f32; 4]) -> Paint {
    Paint::Text {
        content: content.to_owned(),
        font_size,
        color,
        family: None,
        weight: None,
    }
}

/// Estilo de un hijo ABSOLUTO con origen `(left, top)` relativo al contenedor.
fn absolute_style(left: f32, top: f32, width: f32, height: f32) -> Style {
    Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(left),
            right: auto(),
            top: length(top),
            bottom: auto(),
        },
        size: Size {
            width: length(width),
            height: length(height),
        },
        ..Style::default()
    }
}

/// Origen ABSOLUTO (px lógicos de ventana) del border box de un widget.
///
/// Delegado a la primitiva única del árbol: aplica el `scroll_offset` de cada
/// ANCESTRO scrolleable y ancla a la raíz los descendientes de un ancestro
/// `Position::Fixed`, igual que el pintado y el hit-test del engine.
fn absolute_origin(tree: &WidgetTree, id: WidgetId) -> Option<[f32; 2]> {
    crate::text_editor_common::absolute_origin(tree, id)
}

/// Normaliza `\r\n`/`\r` a `\n` para que el layout multilínea sea estable.
fn normalize_line_endings(text: String) -> String {
    if !text.contains('\r') {
        return text;
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Rango de selección ORDENADO y ajustado a grafema; `None` si colapsa.
///
/// Inicio hacia atrás (`floor`) y fin hacia adelante (`ceil`) salvo cuando el
/// fin ya está en una frontera: así un índice dentro de un clúster expande el
/// rango completo y nunca se parte un grafema (mismo contrato que
/// `TextEditState`). Es lo que preserva una selección tras `set_text` cuando
/// el texto nuevo descompone un carácter.
fn normalize_selection(text: &str, a: usize, b: usize) -> Option<(usize, usize)> {
    let (first, last) = if a <= b { (a, b) } else { (b, a) };
    let start = snap_grapheme_start(text, first);
    let end = snap_grapheme_end(text, last);
    (start < end).then_some((start, end))
}

/// Inicio del clúster de grafema que contiene `char_index` (hacia atrás). Un
/// índice `>= char_len` devuelve `char_len`.
fn snap_grapheme_start(text: &str, char_index: usize) -> usize {
    let char_len = text.chars().count();
    if char_index >= char_len {
        return char_len;
    }
    let mut start = 0;
    for (_, grapheme) in text.grapheme_indices(true) {
        let end = start + grapheme.chars().count();
        if char_index < end {
            return start;
        }
        start = end;
    }
    char_len
}

/// Fin del clúster de grafema que contiene `char_index` (hacia adelante) o el
/// propio índice si ya es una frontera. Un índice `>= char_len` devuelve
/// `char_len`.
fn snap_grapheme_end(text: &str, char_index: usize) -> usize {
    let mut start = 0;
    for (_, grapheme) in text.grapheme_indices(true) {
        if char_index <= start {
            return start;
        }
        let end = start + grapheme.chars().count();
        if char_index < end {
            return end;
        }
        start = end;
    }
    start
}

/// Subcadena por índices de CHAR, segura para UTF-8.
fn char_slice(text: &str, start: usize, end: usize) -> String {
    let char_len = text.chars().count();
    let start = start.min(char_len);
    let end = end.min(char_len);
    if start >= end {
        return String::new();
    }
    let start_byte = char_to_byte(text, start);
    let end_byte = char_to_byte(text, end);
    text.get(start_byte..end_byte)
        .unwrap_or_default()
        .to_owned()
}

fn char_to_byte(text: &str, char_index: usize) -> usize {
    if char_index == 0 {
        return 0;
    }
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Sanea un tamaño: no finito o menor que `min` → `min`.
fn sanitize_positive(value: f32, min: f32) -> f32 {
    if value.is_finite() && value >= min {
        value
    } else {
        min
    }
}

/// Sanea un padding: no finito o negativo → 0.
fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        0.0
    }
}

fn sanitize_position(position: [f32; 2]) -> [f32; 2] {
    [
        if position[0].is_finite() {
            position[0]
        } else {
            0.0
        },
        if position[1].is_finite() {
            position[1]
        } else {
            0.0
        },
    ]
}

fn menu_position_below(position: [f32; 2]) -> [f32; 2] {
    [
        position[0],
        position[1] + HANDLE_TEXT_GAP + HANDLE_SIZE + 2.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::KeyModifiers;
    use crate::taffy::Display;
    use crate::taffy::prelude::Size;
    use crate::taffy::{ExpandedLengthPercentageAuto, LengthPercentageAuto};
    use crate::text_selection::SelectionMenuEvent;
    use crate::text_selection::SelectionMenuMask;
    use crate::text_selection::poll_platform_selection_menu_with_serial;
    use crate::text_selection::selection_gesture_pending;
    use crate::text_selection::test_support::{FakeShowMode, install_fake_on};

    fn viewport() -> Size<f32> {
        Size {
            width: 600.0,
            height: 400.0,
        }
    }

    fn opts(text: &str) -> SelectableTextOpts {
        SelectableTextOpts {
            text: text.to_owned(),
            font_size: 16.0,
            padding: 4.0,
            clipboard: None,
            ..SelectableTextOpts::default()
        }
    }

    fn setup(text: &str) -> (WidgetTree, WidgetId, SelectableText) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let selectable = SelectableText::new(&mut tree, root, opts(text));
        dispatch(&mut tree, root);
        (tree, root, selectable)
    }

    fn dispatch(tree: &mut WidgetTree, root: WidgetId) {
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
    }

    #[test]
    fn overflow_1f_selection_pool_does_not_extend_scroll_max() {
        let (mut tree, root, selectable) = setup(&"palabra ".repeat(80));
        selectable.select_all(&mut tree);
        selectable.sync_geometry(&mut tree);
        let pool: Vec<_> = selectable.selection_pool.borrow().clone();
        assert!(!pool.is_empty(), "la selección completa crea rects");
        for id in pool {
            assert_eq!(
                tree.overflow_contribution(id),
                OverflowContribution::Exclude,
                "rect de selección excluido del overflow"
            );
        }
        assert!(tree.compute_layout(root, viewport()));
        let with_selection = tree.scroll_max(selectable.widget());
        for id in selectable.selection_pool.borrow().iter().copied() {
            let mut style = tree.style(id).clone();
            style.display = Display::None;
            tree.set_style(id, style);
        }
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(
            tree.scroll_max(selectable.widget()),
            with_selection,
            "la selección no extiende el max_offset"
        );
    }

    fn layout_for(tree: &mut WidgetTree, selectable: &SelectableText) -> Rc<TextLayout> {
        selectable.compute_text_layout(tree)
    }

    fn point_at_char(
        tree: &mut WidgetTree,
        selectable: &SelectableText,
        char_index: usize,
    ) -> [f32; 2] {
        let layout = layout_for(tree, selectable);
        let caret = layout.caret_rect(char_index);
        let origin = absolute_origin(tree, selectable.ids.text).expect("origen del texto");
        [
            origin[0] + caret.x + 0.5,
            origin[1] + caret.y + caret.height * 0.5,
        ]
    }

    fn long_press(target: WidgetId, phase: LongPressPhase, position: [f32; 2]) -> LongPressInfo {
        LongPressInfo {
            phase,
            position,
            target,
        }
    }

    fn drag(phase: DragPhase, position: [f32; 2], total: [f32; 2]) -> DragInfo {
        DragInfo {
            phase,
            position,
            delta: total,
            total,
            modifiers: KeyModifiers::default(),
        }
    }

    #[cfg(target_os = "macos")]
    fn primary_modifiers() -> KeyModifiers {
        KeyModifiers {
            cmd: true,
            ..KeyModifiers::default()
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn primary_modifiers() -> KeyModifiers {
        KeyModifiers {
            ctrl: true,
            ..KeyModifiers::default()
        }
    }

    #[cfg(target_os = "macos")]
    fn non_primary_modifiers() -> KeyModifiers {
        KeyModifiers {
            ctrl: true,
            ..KeyModifiers::default()
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn non_primary_modifiers() -> KeyModifiers {
        KeyModifiers {
            cmd: true,
            ..KeyModifiers::default()
        }
    }

    fn primary(ch: char) -> KeyInfo {
        key_with(ch, primary_modifiers())
    }

    fn key_with(ch: char, modifiers: KeyModifiers) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Character(ch),
            text: Some(ch),
            modifiers,
        }
    }

    fn escape() -> KeyInfo {
        KeyInfo {
            key: EngineKey::Escape,
            text: None,
            modifiers: KeyModifiers::default(),
        }
    }

    fn painted_selection_rects(tree: &WidgetTree, selectable: &SelectableText) -> usize {
        selectable
            .selection_pool
            .borrow()
            .iter()
            .filter(|id| matches!(tree.paint(**id), Paint::Solid { .. }))
            .count()
    }

    /// Px de un `inset` absoluto del estilo (representación compacta →
    /// expandida). Falla con contexto si no fuera un largo absoluto.
    fn inset_px(value: LengthPercentageAuto, context: &str) -> f32 {
        match value.expand() {
            ExpandedLengthPercentageAuto::Length(px) => px,
            _ => panic!("{context}: se esperaba un inset absoluto en px"),
        }
    }

    /// Compara rects con tolerancia sub-píxel (misma geometría recalculada).
    fn assert_rect_close(actual: SelectionMenuRect, expected: SelectionMenuRect) {
        assert!(
            (actual.x - expected.x).abs() <= 0.5
                && (actual.y - expected.y).abs() <= 0.5
                && (actual.width - expected.width).abs() <= 0.5
                && (actual.height - expected.height).abs() <= 0.5,
            "rect {actual:?} != esperado {expected:?}"
        );
    }

    /// Drena un `Dismiss` del token vigente para no dejar la ruta nativa viva
    /// en el thread-local entre casos.
    fn dismiss_native(
        tree: &mut WidgetTree,
        fake: &Rc<RefCell<crate::text_selection::test_support::FakePresenter>>,
        token: crate::text_selection::SelectionMenuToken,
    ) {
        fake.borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_serial(tree, None));
    }

    #[test]
    fn long_press_selects_word_and_attaches_handles_with_read_only_mask() {
        let (mut tree, root, selectable) = setup("hola mundo");
        let position = point_at_char(&mut tree, &selectable, 1);

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );

        assert_eq!(selectable.selection(), Some((0, 4)));
        assert_eq!(selectable.selected_text(), "hola");
        assert_eq!(tree.focused(), Some(selectable.widget()));
        assert_eq!(
            selectable.selection_mask().bits(),
            SelectionMenuMask::COPY | SelectionMenuMask::SELECT_ALL
        );
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores tras long press");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        let menu = selectable
            .touch_selection
            .borrow()
            .menu()
            .expect("menú tras long press");
        assert!(tree.contains(menu.root));
        assert_eq!(tree.root(), Some(root));
    }

    #[test]
    fn long_press_right_half_of_last_letter_selects_real_word() {
        let (mut tree, _root, selectable) = setup("hola, mundo");
        let layout = layout_for(&mut tree, &selectable);
        let line = layout.line_bounds(0).expect("línea 0");
        let origin = absolute_origin(&tree, selectable.ids.text).expect("origen del texto");
        let left = layout.caret_x(3);
        let right = layout.caret_x(4);
        let position = [
            origin[0] + line.rect.x + left + (right - left) * 0.75,
            origin[1] + line.rect.y + line.rect.height * 0.5,
        ];

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );

        assert_eq!(
            selectable.selection(),
            Some((0, 4)),
            "la celda de la 'a' selecciona 'hola', no la coma"
        );
        assert_eq!(selectable.selected_text(), "hola");
    }

    #[test]
    fn long_press_attaches_touch_targets_and_pad_starts_drag() {
        // Palabra amplia: ambos tiradores quedan a más de 48 px, así que cada
        // pad conserva el máximo completo. Los pads de una selección cercana se
        // reparten el span y NO miden 48 (lo cubre el test de borde corto).
        let word = "abcdefghijklmnopqrstuvwxyz";
        let (mut tree, _root, selectable) = setup(word);
        let position = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        assert_eq!(
            selectable.selection(),
            Some((0, word.chars().count())),
            "la palabra completa y amplia queda seleccionada"
        );

        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores");
        let touch_end = handles.touch_end.expect("pad del extremo final");
        for (label, id) in [
            ("start", handles.touch_start.expect("pad start")),
            ("end", touch_end),
        ] {
            let style = tree.style(id).clone();
            assert_eq!(style.size.width, length(48.0), "{label}: ancho del pad");
            assert_eq!(style.size.height, length(48.0), "{label}: alto del pad");
        }

        tree.invoke_on_touch_drag(touch_end, &drag(DragPhase::Started, position, [0.0, 0.0]));
        assert_eq!(
            selectable.touch_selection.borrow().dragging(),
            Some(HandleKind::End),
            "el drag del extremo arranca desde el pad"
        );
    }

    #[test]
    fn long_press_padding_outside_text_does_not_select_cursor_word() {
        for left_side in [true, false] {
            let (mut tree, _root, selectable) = setup("hola mundo");
            let layout = layout_for(&mut tree, &selectable);
            let line = layout.line_bounds(0).expect("línea 0");
            let origin = absolute_origin(&tree, selectable.ids.text).expect("origen del texto");
            let x = if left_side {
                origin[0] + line.rect.x - 40.0
            } else {
                origin[0] + layout.width() + 60.0
            };
            let position = [x, origin[1] + line.rect.y + line.rect.height * 0.5];

            tree.invoke_on_long_press(
                selectable.widget(),
                &long_press(selectable.ids.text, LongPressPhase::Started, position),
            );

            assert_eq!(
                selectable.selection(),
                None,
                "padding fuera del texto no selecciona"
            );
            assert!(
                selectable.touch_selection.borrow().handles().is_none(),
                "sin selección no hay tiradores"
            );
        }
    }

    #[test]
    fn long_press_handles_keep_centered_x_and_18px_size_with_vertical_gap() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let position = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );

        // Mover los tiradores no altera selección ni máscara read-only.
        assert_eq!(selectable.selection(), Some((0, 4)));
        assert_eq!(
            selectable.selection_mask().bits(),
            SelectionMenuMask::COPY | SelectionMenuMask::SELECT_ALL
        );

        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores tras long press");
        let layout = layout_for(&mut tree, &selectable);
        let start_rect = layout.caret_rect_with_affinity(0, layout.default_caret_affinity(0));
        let end_rect = layout.caret_rect_with_affinity(4, CaretAffinity::Upstream);
        let padding = selectable.visuals.padding;

        for (label, id, caret) in [
            ("inicio", handles.start, start_rect),
            ("fin", handles.end, end_rect),
        ] {
            assert!(tree.contains(id), "{label}: tirador vivo");
            assert!(!tree.widget_data(id).focusable(), "{label}: no enfocable");
            let style = tree.style(id).clone();
            let x = inset_px(style.inset.left, label);
            let y = inset_px(style.inset.top, label);
            let expected = handle_origin_below(padding + caret.x, padding + caret.y + caret.height);

            assert!(
                (x - expected[0]).abs() <= 1.0e-3,
                "{label}: X centrada sobre el caret (x={x}, esperado={})",
                expected[0]
            );
            assert!(
                (y - expected[1]).abs() <= 1.0e-3,
                "{label}: top = caret_bottom + HANDLE_TEXT_GAP (y={y}, esperado={})",
                expected[1]
            );
            assert!(
                (y - (padding + caret.y + caret.height) - HANDLE_TEXT_GAP).abs() <= 1.0e-3,
                "{label}: gap exacto del helper"
            );
            // Tamaño/hit target intactos: caja 18×18 absoluta, no enfocable.
            assert_eq!(style.size.width, length(HANDLE_SIZE), "{label}: ancho");
            assert_eq!(style.size.height, length(HANDLE_SIZE), "{label}: alto");
            assert_eq!(style.position, Position::Absolute, "{label}: absoluto");
            assert!(
                !tree.widget_data(id).scroll_clip_escape(),
                "{label}: SelectableText NO activa escape global"
            );
        }
    }

    #[test]
    fn selectable_text_never_escapes_external_viewport_clip() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        // Viewport externo que recorta la página: el texto seleccionable vive
        // dentro y NO debe escapar de su clip.
        let viewport = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(120.0),
                    height: length(48.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(viewport, true);
        let selectable = SelectableText::new(&mut tree, viewport, opts("hola mundo largo"));
        dispatch(&mut tree, root);
        let position = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );

        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores del gesto");
        for handle in [handles.start, handles.end] {
            assert!(
                !tree.widget_data(handle).scroll_clip_escape(),
                "SelectableText no activa escape: el viewport de página sigue recortando"
            );
        }
        assert!(!tree.widget_data(selectable.ids.text).scroll_clip_escape());
        assert!(!tree.widget_data(selectable.widget()).scroll_clip_escape());
    }

    /// Selección corta pegada al borde izquierdo (`[0, 1]`): el pad del inicio
    /// no puede cruzar el borde del owner o su mitad quedaría inalcanzable. El
    /// clamp izquierdo desplaza ambos pads (sin encogerlos), el split resuelve
    /// el solape con los centros originales y los círculos quedan intactos.
    #[test]
    fn short_selection_touch_targets_stay_inside_left_edge_and_start_is_reachable() {
        let (mut tree, root, selectable) = setup("a b");
        let position = point_at_char(&mut tree, &selectable, 0);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        assert_eq!(
            selectable.selection(),
            Some((0, 1)),
            "la palabra de un solo char da una selección corta en el borde"
        );

        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores tras long press");
        let touch_start = handles.touch_start.expect("pad del inicio");
        let touch_end = handles.touch_end.expect("pad del final");

        // Las cajas son absolutas: un dispatch resuelve su layout para leer
        // rects numéricos sin reimplementar la expansión de estilos de taffy.
        dispatch(&mut tree, root);

        for (label, id) in [("inicio", touch_start), ("fin", touch_end)] {
            let inset = inset_px(tree.style(id).inset.left, label);
            assert!(
                inset >= -1.0e-3,
                "{label}: el pad no cruza el borde izquierdo del owner (inset={inset})"
            );
            assert!(
                !tree.widget_data(id).scroll_clip_escape(),
                "{label}: el pad sigue recortado por el clip del owner"
            );
        }

        // El clamp es SOLO de las cajas táctiles: los círculos conservan su
        // tamaño histórico de 18 px.
        for (label, id) in [("inicio", handles.start), ("fin", handles.end)] {
            let style = tree.style(id).clone();
            assert_eq!(
                style.size.width,
                length(HANDLE_SIZE),
                "{label}: el clamp no encoge el círculo visual"
            );
            assert_eq!(
                style.size.height,
                length(HANDLE_SIZE),
                "{label}: el clamp no cambia el alto del círculo visual"
            );
        }

        let start_layout = tree.layout(touch_start).expect("layout del pad inicial");
        let end_layout = tree.layout(touch_end).expect("layout del pad final");
        let start_rect = [
            start_layout.location.x,
            start_layout.location.y,
            start_layout.size.width,
            start_layout.size.height,
        ];
        let end_rect = [
            end_layout.location.x,
            end_layout.location.y,
            end_layout.size.width,
            end_layout.size.height,
        ];

        // Contrato A1: cada pad mide como MÁXIMO 48 px. En una selección
        // cercana se reparten el span en dos zonas positivas (sin solape ni
        // anchos nulos), así que ambos quedan en (0, 48].
        assert!(
            start_rect[2] > 0.0
                && start_rect[2] <= 48.0 + 1.0e-3
                && end_rect[2] > 0.0
                && end_rect[2] <= 48.0 + 1.0e-3,
            "ambos pads conservan ancho en (0, 48] (start={}, end={})",
            start_rect[2],
            end_rect[2]
        );
        assert!(
            start_rect[3] > 0.0
                && start_rect[3] <= 48.0 + 1.0e-3
                && end_rect[3] > 0.0
                && end_rect[3] <= 48.0 + 1.0e-3,
            "ambos pads conservan alto en (0, 48]"
        );
        let horizontal_gap = start_rect[0] + start_rect[2] <= end_rect[0] + 1.0e-3
            || end_rect[0] + end_rect[2] <= start_rect[0] + 1.0e-3;
        let vertical_gap = start_rect[1] + start_rect[3] <= end_rect[1] + 1.0e-3
            || end_rect[1] + end_rect[3] <= start_rect[1] + 1.0e-3;
        assert!(
            horizontal_gap || vertical_gap,
            "los pads no se solapan: start={start_rect:?} end={end_rect:?}"
        );

        let start_center = [
            start_rect[0] + start_rect[2] * 0.5,
            start_rect[1] + start_rect[3] * 0.5,
        ];
        let end_center = [
            end_rect[0] + end_rect[2] * 0.5,
            end_rect[1] + end_rect[3] * 0.5,
        ];

        // Cada centro cae dentro de SU pad y fuera del otro: ambos objetivos
        // siguen alcanzables sin invadir el vecino.
        for (label, center, own, other) in [
            ("inicio", start_center, start_rect, end_rect),
            ("fin", end_center, end_rect, start_rect),
        ] {
            let inside = |rect: [f32; 4]| {
                center[0] >= rect[0]
                    && center[0] <= rect[0] + rect[2]
                    && center[1] >= rect[1]
                    && center[1] <= rect[1] + rect[3]
            };
            assert!(inside(own), "{label}: el centro cae en su pad");
            assert!(!inside(other), "{label}: el centro no cae en el otro pad");
        }

        // El pad inicial recibe el drag y arranca el extremo Start (no End).
        tree.invoke_on_touch_drag(
            touch_start,
            &drag(DragPhase::Started, start_center, [0.0, 0.0]),
        );
        assert_eq!(
            selectable.touch_selection.borrow().dragging(),
            Some(HandleKind::Start),
            "el centro del pad inicial arranca el tirador Start"
        );
        tree.invoke_on_touch_drag(
            touch_start,
            &drag(DragPhase::Cancelled, start_center, [0.0, 0.0]),
        );

        tree.invoke_on_touch_drag(touch_end, &drag(DragPhase::Started, end_center, [0.0, 0.0]));
        assert_eq!(
            selectable.touch_selection.borrow().dragging(),
            Some(HandleKind::End),
            "el centro del pad final arranca el tirador End"
        );
        tree.invoke_on_touch_drag(
            touch_end,
            &drag(DragPhase::Cancelled, end_center, [0.0, 0.0]),
        );
    }

    #[test]
    fn mask_never_offers_cut_or_paste() {
        let (mut tree, _root, selectable) = setup("texto");
        let position = point_at_char(&mut tree, &selectable, 0);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        let with_selection = selectable.selection_mask();
        assert_eq!(
            with_selection.bits(),
            SelectionMenuMask::COPY | SelectionMenuMask::SELECT_ALL
        );
        assert!(!with_selection.contains(SelectionAction::Cut));
        assert!(!with_selection.contains(SelectionAction::Paste));

        selectable.clear_selection(&mut tree);
        let without_selection = selectable.selection_mask();
        assert_eq!(without_selection.bits(), SelectionMenuMask::SELECT_ALL);
    }

    #[test]
    fn touch_long_press_extends_from_word_anchor_across_emoji_cluster() {
        let (mut tree, _root, selectable) = setup("x👍🏻yz");
        let start = point_at_char(&mut tree, &selectable, 0);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, start),
        );
        assert_eq!(selectable.selection(), Some((0, 1)));

        let moved = point_at_char(&mut tree, &selectable, 3);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Moved, moved),
        );

        let (start, end) = selectable.selection().expect("selección extendida");
        assert_eq!(start, 0);
        // `👍🏻` ocupa los chars 1..3: la frontera nunca parte el clúster.
        assert_eq!(end, 3);
        assert_eq!(selectable.selected_text(), "x👍🏻");
    }

    #[test]
    fn normalize_selection_snaps_emoji_and_combining_clusters() {
        assert_eq!(normalize_selection("a👍🏻b", 2, 3), Some((1, 3)));
        // El fin cae DENTRO del clúster: avanza al final, no lo parte.
        assert_eq!(normalize_selection("a👍🏻b", 1, 2), Some((1, 3)));
        assert_eq!(normalize_selection("e\u{301}x", 0, 1), Some((0, 2)));
        assert_eq!(normalize_selection("e\u{301}x", 0, 2), Some((0, 2)));
        assert_eq!(normalize_selection("abc", 2, 2), None);
        // Un rango invertido se ordena antes de ajustar (drag hacia atrás).
        assert_eq!(normalize_selection("abcdef", 4, 1), Some((1, 4)));
    }

    #[test]
    fn mouse_drag_selects_from_press_after_post_slop_started() {
        let (mut tree, _root, selectable) = setup("abcdef");
        let press = point_at_char(&mut tree, &selectable, 1);
        let mid = point_at_char(&mut tree, &selectable, 2);
        let end = point_at_char(&mut tree, &selectable, 4);

        // `Started` real: ya pasó el slop y `total` es [0,0]; la posición de
        // presión no está disponible en ese evento.
        tree.invoke_on_drag(
            selectable.widget(),
            &drag(DragPhase::Started, mid, [0.0, 0.0]),
        );
        assert!(selectable.selection().is_none());

        // Primer `Moved`: `total` acumula desde la presión real.
        let total = [end[0] - press[0], end[1] - press[1]];
        tree.invoke_on_drag(selectable.widget(), &drag(DragPhase::Moved, end, total));
        assert_eq!(selectable.selection(), Some((1, 4)));

        tree.invoke_on_drag(selectable.widget(), &drag(DragPhase::Ended, end, total));

        assert_eq!(selectable.selected_text(), "bcd");
        assert!(selectable.touch_selection.borrow().menu().is_some());
    }

    #[test]
    fn mouse_drag_ended_without_moved_is_clean_and_opens_no_menu() {
        let (mut tree, _root, selectable) = setup("abcdef");
        let start = point_at_char(&mut tree, &selectable, 1);

        tree.invoke_on_drag(
            selectable.widget(),
            &drag(DragPhase::Started, start, [0.0, 0.0]),
        );
        tree.invoke_on_drag(
            selectable.widget(),
            &drag(DragPhase::Ended, start, [0.0, 0.0]),
        );

        assert!(selectable.mouse_anchor.get().is_none());
        assert!(!selectable.mouse_pending.get());
        assert!(selectable.selection().is_none());
        assert!(selectable.touch_selection.borrow().menu().is_none());
    }

    #[test]
    fn cleared_mouse_drag_does_not_resurrect_selection_or_menu() {
        let (mut tree, _root, selectable) = setup("abcdef");
        let press = point_at_char(&mut tree, &selectable, 1);
        let end = point_at_char(&mut tree, &selectable, 4);
        let total = [end[0] - press[0], end[1] - press[1]];

        tree.invoke_on_drag(
            selectable.widget(),
            &drag(DragPhase::Started, end, [0.0, 0.0]),
        );
        tree.invoke_on_drag(selectable.widget(), &drag(DragPhase::Moved, end, total));
        assert_eq!(selectable.selection(), Some((1, 4)));
        assert!(selectable.mouse_pending.get());

        selectable.clear_selection(&mut tree);
        assert!(selectable.selection().is_none());
        assert!(!selectable.mouse_pending.get());

        let later = point_at_char(&mut tree, &selectable, 5);
        tree.invoke_on_drag(selectable.widget(), &drag(DragPhase::Moved, later, total));
        assert!(selectable.selection().is_none(), "Moved tardío ignorado");
        tree.invoke_on_drag(selectable.widget(), &drag(DragPhase::Ended, later, total));
        assert!(selectable.selection().is_none());
        assert!(selectable.touch_selection.borrow().menu().is_none());
        assert!(!selectable.mouse_pending.get());
    }

    #[test]
    fn set_text_cancels_pending_mouse_drag() {
        let (mut tree, _root, selectable) = setup("abcdef");
        let press = point_at_char(&mut tree, &selectable, 1);
        let end = point_at_char(&mut tree, &selectable, 4);
        let total = [end[0] - press[0], end[1] - press[1]];

        tree.invoke_on_drag(
            selectable.widget(),
            &drag(DragPhase::Started, end, [0.0, 0.0]),
        );
        tree.invoke_on_drag(selectable.widget(), &drag(DragPhase::Moved, end, total));
        assert_eq!(selectable.selection(), Some((1, 4)));

        selectable.set_text(&mut tree, "abcdef");
        assert!(!selectable.mouse_pending.get());

        let later = point_at_char(&mut tree, &selectable, 5);
        tree.invoke_on_drag(selectable.widget(), &drag(DragPhase::Moved, later, total));
        assert_eq!(
            selectable.selection(),
            Some((1, 4)),
            "Moved tardío no reescribe la selección"
        );
        tree.invoke_on_drag(selectable.widget(), &drag(DragPhase::Ended, later, total));
        assert!(selectable.touch_selection.borrow().menu().is_none());
        assert!(!selectable.mouse_pending.get());
    }

    #[test]
    fn touch_word_selection_keeps_base_word_when_extending_left_and_right() {
        let (mut tree, _root, selectable) = setup("hola mundo final");
        let word = point_at_char(&mut tree, &selectable, 6);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        assert_eq!(selectable.selection(), Some((5, 10)));

        // Mover hacia "hola": `index..word_end`, no `index..word_start`.
        let left = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Moved, left),
        );
        assert_eq!(selectable.selection(), Some((1, 10)));
        assert_eq!(selectable.selected_text(), "ola mundo");

        // Mover a la derecha conserva el inicio de la palabra base.
        let right = point_at_char(&mut tree, &selectable, 13);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Moved, right),
        );
        assert_eq!(selectable.selection(), Some((5, 13)));
        assert_eq!(selectable.selected_text(), "mundo fi");
    }

    #[test]
    fn handle_drag_moves_endpoint_and_reopens_menu() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let word = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores");
        let target = point_at_char(&mut tree, &selectable, 9);

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Started, target, [0.0, 0.0]));
        assert!(selectable.touch_selection.borrow().menu().is_none());
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Moved, target, [0.0, 0.0]));
        assert_eq!(selectable.selection(), Some((0, 9)));

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Ended, target, [0.0, 0.0]));
        assert_eq!(selectable.selection(), Some((0, 9)));
        assert_eq!(selectable.selected_text(), "hola mund");
        assert!(selectable.touch_selection.borrow().menu().is_some());
    }

    #[test]
    fn handle_drag_registers_gesture_for_its_own_tree_only() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let word = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores");
        let target = point_at_char(&mut tree, &selectable, 9);

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Started, target, [0.0, 0.0]));
        assert!(
            selection_gesture_pending(&tree),
            "un arrastre activo protege la pérdida transitoria de foco"
        );
        let foreign = WidgetTree::new();
        assert!(
            !selection_gesture_pending(&foreign),
            "un árbol ajeno nunca observa el gesto registrado"
        );

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Ended, target, [0.0, 0.0]));
        assert!(
            !selection_gesture_pending(&tree),
            "el Ended desregistra la interacción"
        );
    }

    #[test]
    fn handle_drag_moved_updates_handle_geometry_without_swapping_ids() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let word = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores");
        let before = inset_px(tree.style(handles.end).inset.left, "antes del arrastre");
        let target = point_at_char(&mut tree, &selectable, 9);

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Started, target, [0.0, 0.0]));
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Moved, target, [0.0, 0.0]));

        assert_eq!(selectable.selection(), Some((0, 9)));
        let layout = layout_for(&mut tree, &selectable);
        let caret = layout.caret_rect_with_affinity(9, CaretAffinity::Upstream);
        let expected = handle_origin_below(
            selectable.visuals.padding + caret.x,
            selectable.visuals.padding + caret.y + caret.height,
        );
        let after = inset_px(tree.style(handles.end).inset.left, "después del arrastre");
        assert!(
            (after - expected[0]).abs() <= 1.0e-3,
            "el tirador se recoloca sobre el caret final (x={after}, esperado={})",
            expected[0]
        );
        assert!(
            (after - before).abs() > 1.0e-3,
            "mover el extremo cambia la geometría pintada"
        );
        // La identidad no se reemplaza: mismos ids vivos durante el arrastre.
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(selectable.touch_selection.borrow().handles(), Some(handles));
    }

    #[test]
    fn handle_drag_cancelled_restores_base_and_keeps_handles() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let word = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores");
        let target = point_at_char(&mut tree, &selectable, 9);

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Started, target, [0.0, 0.0]));
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Moved, target, [0.0, 0.0]));
        assert_eq!(selectable.selection(), Some((0, 9)));
        assert!(selectable.touch_selection.borrow().menu().is_none());

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Cancelled, target, [0.0, 0.0]));

        assert_eq!(
            selectable.selection(),
            Some((0, 4)),
            "Cancelled restaura el snapshot base"
        );
        let state = selectable.touch_selection.borrow();
        assert!(state.is_active(), "el gesto sigue activo tras Cancelled");
        assert!(state.handles().is_some(), "los tiradores no se detachan");
        assert!(state.menu().is_none(), "el menú sigue cerrado");
        assert!(state.dragging().is_none(), "el drag queda limpio");
        assert!(state.base_selection().is_none(), "la base queda limpia");
        drop(state);
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(!selection_gesture_pending(&tree));
    }

    #[test]
    fn handle_cancelled_without_drag_keeps_session_and_menu() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let word = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        assert_eq!(selectable.selection(), Some((0, 4)));
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores");
        assert!(selectable.touch_selection.borrow().menu().is_some());

        let target = point_at_char(&mut tree, &selectable, 9);
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Cancelled, target, [0.0, 0.0]));

        assert_eq!(
            selectable.selection(),
            Some((0, 4)),
            "un Cancelled sin arrastre no altera la selección"
        );
        let state = selectable.touch_selection.borrow();
        assert!(state.is_active(), "la sesión del long press sigue viva");
        assert!(
            state.menu().is_some(),
            "el menú del long press no se cierra"
        );
        assert!(state.handles().is_some(), "los tiradores siguen vivos");
    }

    #[test]
    fn late_ended_after_cancelled_does_not_reopen_menu() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let word = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores");
        let target = point_at_char(&mut tree, &selectable, 9);

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Started, target, [0.0, 0.0]));
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Moved, target, [0.0, 0.0]));
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Cancelled, target, [0.0, 0.0]));
        assert!(selectable.touch_selection.borrow().menu().is_none());

        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Ended, target, [0.0, 0.0]));

        assert_eq!(
            selectable.selection(),
            Some((0, 4)),
            "el Ended tardío no resucita el arrastre cancelado"
        );
        assert!(
            selectable.touch_selection.borrow().menu().is_none(),
            "no se reabre el menú tras Cancelled"
        );
    }

    /// Arrastrar el extremo final hasta el punto fijo colapsa el rango: el
    /// modelo de solo lectura representa el colapso como `None` (no como un
    /// `(i, i)` imposible). Sin teardown durante `Moved`: gesto activo,
    /// `dragging` vivo y handles existentes pero ocultos. El `Ended` cierra el
    /// gesto sin abrir un menú de selección inválido.
    #[test]
    fn handle_drag_crossing_collapses_and_hides_without_teardown() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let word = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        assert_eq!(selectable.selection(), Some((0, 4)));
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores");

        // Arrastrar el extremo final a la izquierda del inicio (índice fijo 0)
        // colapsa el rango en el punto fijo.
        let mut crossed = point_at_char(&mut tree, &selectable, 0);
        crossed[0] -= 8.0;
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Started, crossed, [0.0, 0.0]));
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Moved, crossed, [0.0, 0.0]));

        assert!(
            selectable.selection().is_none(),
            "el modelo read-only representa el colapso como None"
        );
        let state = selectable.touch_selection.borrow();
        assert!(state.is_active(), "colapsar no desactiva el gesto");
        assert_eq!(
            state.handles(),
            Some(handles),
            "no se intercambia identidad"
        );
        assert_eq!(state.dragging(), Some(HandleKind::End));
        assert!(
            state.menu().is_none(),
            "el menú sigue cerrado durante Moved"
        );
        drop(state);
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(
            tree.style(handles.start).display,
            crate::taffy::Display::None,
            "el tirador inicial se oculta, no se destruye"
        );
        assert_eq!(
            tree.style(handles.end).display,
            crate::taffy::Display::None,
            "el tirador final se oculta, no se destruye"
        );
        assert!(selection_gesture_pending(&tree));

        // `Ended` seguro: sin selección que mostrar cierra el gesto y no abre
        // un menú de selección inválido (ni paniquea).
        tree.invoke_on_touch_drag(handles.end, &drag(DragPhase::Ended, crossed, [0.0, 0.0]));
        let state = selectable.touch_selection.borrow();
        assert!(!state.is_active(), "el Ended cierra el gesto colapsado");
        assert!(state.menu().is_none(), "no hay menú de selección inválida");
        drop(state);
        assert!(!selection_gesture_pending(&tree));
    }

    #[test]
    fn select_all_and_selected_text_handle_utf8_rtl_and_newlines() {
        let text = "Hola ñandú\nمرحبا بالعالم";
        let (mut tree, _root, selectable) = setup(text);
        assert!(tree.invoke_on_key(selectable.widget(), &primary('a')));

        let char_len = text.chars().count();
        assert_eq!(selectable.selection(), Some((0, char_len)));
        assert_eq!(selectable.selected_text(), text);
        assert!(painted_selection_rects(&tree, &selectable) >= 2);
    }

    #[test]
    fn copy_without_clipboard_is_silent_and_keeps_selection() {
        let (mut tree, _root, selectable) = setup("copiar esto");
        let position = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        let before = selectable.selection();

        assert!(tree.invoke_on_key(selectable.widget(), &primary('c')));

        assert_eq!(selectable.selection(), before);
        assert_eq!(selectable.selected_text(), "copiar");
    }

    #[test]
    fn context_menu_without_selection_offers_select_all_only() {
        let (mut tree, _root, selectable) = setup("texto");
        assert!(tree.try_invoke_on_context_menu(selectable.widget(), [24.0, 24.0]));

        assert_eq!(
            selectable.selection_mask().bits(),
            SelectionMenuMask::SELECT_ALL
        );
        let menu = selectable
            .touch_selection
            .borrow()
            .menu()
            .expect("menú contextual");
        assert!(tree.contains(menu.root));
    }

    #[test]
    fn keyboard_does_not_steal_unrelated_shortcuts() {
        let (mut tree, _root, selectable) = setup("abc");
        assert!(tree.invoke_on_key(selectable.widget(), &primary('a')));
        let before = selectable.selection();

        assert!(!tree.invoke_on_key(selectable.widget(), &key_with('c', KeyModifiers::default())));
        let mut shift_primary = primary_modifiers();
        shift_primary.shift = true;
        assert!(!tree.invoke_on_key(selectable.widget(), &key_with('c', shift_primary)));
        assert!(!tree.invoke_on_key(selectable.widget(), &primary('v')));
        assert_eq!(selectable.selection(), before);
    }

    #[test]
    fn keyboard_uses_only_the_platform_primary_modifier() {
        let (mut tree, _root, selectable) = setup("abc");

        assert!(!tree.invoke_on_key(selectable.widget(), &key_with('a', non_primary_modifiers())));
        assert!(selectable.selection().is_none());

        assert!(tree.invoke_on_key(selectable.widget(), &primary('a')));
        assert_eq!(selectable.selection(), Some((0, 3)));
    }

    #[test]
    fn escape_closes_active_touch_selection_and_is_consumed_once() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let position = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        assert!(selectable.touch_selection.borrow().menu().is_some());
        assert!(selectable.touch_selection.borrow().handles().is_some());

        assert!(tree.invoke_on_key(selectable.widget(), &escape()));

        assert!(selectable.touch_selection.borrow().menu().is_none());
        assert!(selectable.touch_selection.borrow().handles().is_none());
        // Cerrar la UI no borra la selección pintada.
        assert_eq!(selectable.selection(), Some((0, 4)));
        assert!(!tree.invoke_on_key(selectable.widget(), &escape()));
    }

    #[test]
    fn set_text_reuses_nodes_and_clamps_snaps_selection() {
        let (mut tree, _root, selectable) = setup("ae\u{301}b");
        let text_id = selectable.ids.text;
        selectable.selection.set(Some((2, 4)));

        selectable.set_text(&mut tree, "a👍🏻b");

        assert_eq!(selectable.ids.text, text_id);
        assert!(tree.contains(text_id));
        assert_eq!(selectable.text(), "a👍🏻b");
        assert_eq!(selectable.selection(), Some((1, 4)));
        assert_eq!(selectable.selected_text(), "👍🏻b");
    }

    #[test]
    fn set_text_preserves_selection_when_cluster_is_decomposed() {
        let (mut tree, _root, selectable) = setup("é");
        assert!(tree.invoke_on_key(selectable.widget(), &primary('a')));
        assert_eq!(selectable.selection(), Some((0, 1)));

        selectable.set_text(&mut tree, "e\u{301}x");

        assert_eq!(selectable.selection(), Some((0, 2)));
        assert_eq!(selectable.selected_text(), "e\u{301}");
    }

    #[test]
    fn clear_selection_hides_pool_and_removes_handles() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let position = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        assert!(painted_selection_rects(&tree, &selectable) > 0);
        assert!(selectable.touch_selection.borrow().handles().is_some());

        selectable.clear_selection(&mut tree);

        assert!(selectable.selection().is_none());
        assert!(selectable.touch_selection.borrow().handles().is_none());
        assert_eq!(painted_selection_rects(&tree, &selectable), 0);
    }

    #[test]
    fn selection_pool_is_reused_between_ranges() {
        let (mut tree, _root, selectable) = setup("uno\ndos\ntres");
        assert!(tree.invoke_on_key(selectable.widget(), &primary('a')));
        let capacity = selectable.selection_pool.borrow().len();
        assert!(capacity >= 3);

        selectable.clear_selection(&mut tree);
        assert_eq!(selectable.selection_pool.borrow().len(), capacity);

        assert!(tree.invoke_on_key(selectable.widget(), &primary('a')));
        assert_eq!(selectable.selection_pool.borrow().len(), capacity);
        assert_eq!(painted_selection_rects(&tree, &selectable), capacity);
    }

    #[test]
    fn describe_semantics_is_text_with_label_only() {
        let (_tree, _root, selectable) = setup("Etiqueta");
        let info = selectable.describe_semantics();
        assert_eq!(info.role, SemanticRole::Text);
        assert_eq!(info.label, "Etiqueta");
        assert_eq!(info.value, None, "Text no duplica label en value");
        assert!(!info.disabled);
    }

    #[test]
    fn removing_text_mid_gesture_does_not_panic() {
        let (mut tree, root, selectable) = setup("hola mundo");
        let position = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );

        tree.remove(selectable.ids.text);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Cancelled, position),
        );
        selectable.set_text(&mut tree, "no debe aplicarse");
        selectable.clear_selection(&mut tree);

        assert!(tree.contains(root));
        assert!(tree.contains(selectable.widget()));
        assert!(!tree.contains(selectable.ids.text));
    }

    #[test]
    fn removing_container_mid_gesture_leaves_stale_state_inert() {
        let (mut tree, root, selectable) = setup("hola mundo");
        let position = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );

        tree.remove(selectable.widget());

        // Ninguna API debe tocar ids muertos ni panickear tras el remove.
        selectable.set_text(&mut tree, "x");
        selectable.clear_selection(&mut tree);
        assert!(!tree.contains(selectable.widget()));
        assert!(tree.contains(root));
        assert!(selectable.touch_selection.borrow().menu().is_none());
        assert!(selectable.touch_selection.borrow().handles().is_none());
    }

    #[test]
    fn native_presenter_defers_action_mode_from_started_to_ended() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let presenter = install_fake_on(&mut tree, FakeShowMode::Echo);
        let fake = presenter.fake();
        let position = point_at_char(&mut tree, &selectable, 1);

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );

        assert_eq!(selectable.selection(), Some((0, 4)));
        assert!(
            fake.borrow().shows.is_empty(),
            "Started con presenter NO abre ActionMode"
        );
        assert!(selectable.touch_selection.borrow().menu().is_none());
        assert!(selectable.touch_selection.borrow().native_token().is_none());
        assert_eq!(
            selectable.touch_selection.borrow().menu_flags(),
            (true, true)
        );
        let pending = selectable
            .touch_selection
            .borrow()
            .pending_long_press()
            .copied();
        assert_eq!(
            pending.map(|pending| pending.branch),
            Some(PendingLongPressBranch::Word)
        );
        assert_eq!(
            pending.map(|pending| pending.start_position),
            Some(position)
        );
        assert_eq!(pending.map(|pending| pending.ime_intent), Some(Some(None)));
        let handles = selectable
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores en Started");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(
            selection_gesture_pending(&tree),
            "D4: el Started diferido registra el gesto"
        );

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Ended, position),
        );
        assert!(
            !selection_gesture_pending(&tree),
            "D4: Ended consume el pending"
        );

        let shows = fake.borrow().shows.clone();
        assert_eq!(
            shows.len(),
            1,
            "Ended abre el ActionMode exactamente una vez"
        );
        let request = shows[0];
        assert_eq!(
            request.mask.bits(),
            SelectionMenuMask::COPY | SelectionMenuMask::SELECT_ALL
        );
        let expected = selectable.menu_rect(&mut tree).expect("rect de selección");
        assert_rect_close(request.rect, expected);
        assert!(
            selectable
                .touch_selection
                .borrow()
                .pending_long_press()
                .is_none(),
            "Ended consume el pending"
        );
        assert_eq!(
            selectable.touch_selection.borrow().native_token(),
            Some(request.token)
        );

        // Un segundo `Ended` no vuelve a mostrar.
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Ended, position),
        );
        assert_eq!(fake.borrow().shows.len(), 1);

        dismiss_native(&mut tree, &fake, request.token);
    }

    #[test]
    fn native_moved_keeps_selection_and_pending_and_ended_uses_final_geometry() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let presenter = install_fake_on(&mut tree, FakeShowMode::Echo);
        let fake = presenter.fake();
        let word = point_at_char(&mut tree, &selectable, 1);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, word),
        );
        let word_rect = selectable.menu_rect(&mut tree).expect("rect de palabra");

        let moved = point_at_char(&mut tree, &selectable, 9);
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Moved, moved),
        );

        let (start, end) = selectable.selection().expect("selección extendida");
        assert_eq!(start, 0);
        assert!(end > 4, "Moved extiende la selección final");
        assert!(fake.borrow().shows.is_empty(), "Moved no abre ActionMode");
        assert!(
            selectable
                .touch_selection
                .borrow()
                .pending_long_press()
                .is_some(),
            "Moved conserva el pending"
        );

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Ended, moved),
        );

        let shows = fake.borrow().shows.clone();
        assert_eq!(shows.len(), 1);
        let expected = selectable.menu_rect(&mut tree).expect("rect final");
        assert_rect_close(shows[0].rect, expected);
        assert!(
            shows[0].rect.width > word_rect.width + 0.5,
            "geometría de la selección FINAL, no la palabra inicial"
        );

        dismiss_native(&mut tree, &fake, shows[0].token);
    }

    #[test]
    fn native_cancelled_never_shows_and_cleans_touch_state() {
        let (mut tree, root, selectable) = setup("hola mundo");
        let presenter = install_fake_on(&mut tree, FakeShowMode::Echo);
        let fake = presenter.fake();
        let position = point_at_char(&mut tree, &selectable, 1);

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        assert!(selectable.touch_selection.borrow().handles().is_some());
        assert!(
            selection_gesture_pending(&tree),
            "D4: Started diferido registra el gesto"
        );

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Cancelled, position),
        );
        assert!(
            !selection_gesture_pending(&tree),
            "D4: Cancelled descarta la protección"
        );

        assert!(
            fake.borrow().shows.is_empty(),
            "Cancelled no muestra ningún menú"
        );
        assert!(selectable.selection().is_none());
        assert!(selectable.touch_selection.borrow().handles().is_none());
        assert!(selectable.touch_selection.borrow().menu().is_none());
        assert!(selectable.touch_selection.borrow().native_token().is_none());
        assert!(
            selectable
                .touch_selection
                .borrow()
                .pending_long_press()
                .is_none()
        );
        assert!(tree.contains(root));
    }

    #[test]
    fn native_ended_mask_is_copy_and_select_all_only() {
        let (mut tree, _root, selectable) = setup("texto");
        let presenter = install_fake_on(&mut tree, FakeShowMode::Echo);
        let fake = presenter.fake();
        let position = point_at_char(&mut tree, &selectable, 0);

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Ended, position),
        );

        let shows = fake.borrow().shows.clone();
        assert_eq!(shows.len(), 1);
        let mask = shows[0].mask;
        assert!(mask.contains(SelectionAction::Copy));
        assert!(mask.contains(SelectionAction::SelectAll));
        assert!(!mask.contains(SelectionAction::Cut));
        assert!(!mask.contains(SelectionAction::Paste));
        assert_eq!(
            mask.bits(),
            SelectionMenuMask::COPY | SelectionMenuMask::SELECT_ALL
        );

        dismiss_native(&mut tree, &fake, shows[0].token);
    }

    #[test]
    fn native_empty_mask_installs_no_pending_or_handles() {
        let (mut tree, _root, selectable) = setup("");
        let presenter = install_fake_on(&mut tree, FakeShowMode::Echo);
        let fake = presenter.fake();
        assert!(selectable.selection_mask().is_empty());

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, [12.0, 14.0]),
        );

        assert!(fake.borrow().shows.is_empty());
        assert!(selectable.selection().is_none());
        assert!(
            selectable
                .touch_selection
                .borrow()
                .pending_long_press()
                .is_none()
        );
        assert!(selectable.touch_selection.borrow().handles().is_none());
        assert!(selectable.touch_selection.borrow().menu().is_none());
        assert!(!selectable.touch_selection.borrow().is_active());
    }

    #[test]
    fn native_chained_gesture_closes_old_token_and_stale_event_is_inert() {
        let (mut tree, _root, selectable) = setup("hola mundo");
        let presenter = install_fake_on(&mut tree, FakeShowMode::Echo);
        let fake = presenter.fake();
        let position = point_at_char(&mut tree, &selectable, 1);

        // Gesto 1: solo `Ended` abre.
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        assert!(fake.borrow().shows.is_empty());
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Ended, position),
        );
        let first = fake.borrow().shows[0].token;
        assert_eq!(
            selectable.touch_selection.borrow().native_token(),
            Some(first)
        );

        // Gesto 2 encadenado: cierra programáticamente el token viejo y NO abre
        // en `Started`.
        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Started, position),
        );
        assert_eq!(
            fake.borrow().shows.len(),
            1,
            "Started encadenado no muestra menú"
        );
        assert!(
            selectable.touch_selection.borrow().native_token().is_none(),
            "el token viejo se cerró de forma programática"
        );
        assert!(fake.borrow().hides >= 1, "hide de la sesión vieja");

        tree.invoke_on_long_press(
            selectable.widget(),
            &long_press(selectable.ids.text, LongPressPhase::Ended, position),
        );
        let shows = fake.borrow().shows.clone();
        assert_eq!(shows.len(), 2, "solo el Ended del gesto nuevo abre");
        let second = shows[1].token;
        assert_ne!(second, first);
        assert_eq!(
            selectable.touch_selection.borrow().native_token(),
            Some(second)
        );

        // Un evento del token viejo no mata la sesión nueva.
        fake.borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token: first,
                action: SelectionAction::Copy,
            });
        assert!(
            !poll_platform_selection_menu_with_serial(&mut tree, None),
            "token stale no se consume"
        );
        assert_eq!(
            selectable.touch_selection.borrow().native_token(),
            Some(second)
        );
        assert!(selectable.selection().is_some());
        assert_eq!(tree.focused(), Some(selectable.widget()));

        dismiss_native(&mut tree, &fake, second);
    }

    /// Layout shapeado desde cero con los mismos inputs que el componente: la
    /// referencia "sin cache" para verificar semántica idéntica.
    fn fresh_layout(tree: &mut WidgetTree, selectable: &SelectableText) -> TextLayout {
        let width = selectable.text_width(tree).max(1.0);
        let style = TextStyle {
            font_size: selectable.visuals.font_size,
            family: None,
            weight: None,
        };
        tree.text_system_mut().layout_text_with_wrap(
            selectable.text.borrow().as_str(),
            &style,
            Some(width),
            selectable.visuals.wrap_anywhere,
        )
    }

    fn assert_layout_rects_equal(
        actual: &[crate::text::TextRect],
        expected: &[crate::text::TextRect],
    ) {
        assert_eq!(actual.len(), expected.len(), "misma cantidad de tramos");
        for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (a.x - e.x).abs() <= 1.0e-3
                    && (a.y - e.y).abs() <= 1.0e-3
                    && (a.width - e.width).abs() <= 1.0e-3
                    && (a.height - e.height).abs() <= 1.0e-3,
                "tramo {index}: cache {a:?} != fresco {e:?}"
            );
        }
    }

    #[test]
    fn selectable_text_layout_cache_ten_drag_moves_shape_once() {
        let (mut tree, root, selectable) = setup("lorem ipsum dolor sit amet consectetur");
        let _ = selectable.compute_text_layout(&mut tree);
        let baseline = selectable.shape_count();
        // 1 shaping con el fallback del constructor + 1 con el ancho real tras
        // el `compute_layout` inicial de `setup`.
        assert!(baseline >= 1, "el layout quedó shapeado al menos una vez");

        let start = point_at_char(&mut tree, &selectable, 2);
        selectable.handle_mouse_drag(&mut tree, &drag(DragPhase::Started, start, [0.0, 0.0]));

        for step in 1..=10 {
            let position = point_at_char(&mut tree, &selectable, 2 + step);
            let total = [position[0] - start[0], position[1] - start[1]];
            selectable.handle_mouse_drag(&mut tree, &drag(DragPhase::Moved, position, total));
            assert!(
                selectable.selection().is_some(),
                "paso {step}: el arrastre produce selección"
            );
            // El frame intermedio re-layouta y corre el hook post-layout.
            dispatch(&mut tree, root);
            assert_eq!(
                selectable.shape_count(),
                baseline,
                "paso {step}: 10 moves con el mismo texto/ancho no re-shapean"
            );
        }
    }

    #[test]
    fn selectable_text_layout_cache_set_text_invalidates_once() {
        let (mut tree, root, selectable) = setup("hola mundo");
        let _ = selectable.compute_text_layout(&mut tree);
        let baseline = selectable.shape_count();
        assert!(baseline >= 1, "el layout quedó shapeado");

        selectable.select_all(&mut tree);
        selectable.set_text(&mut tree, "nuevo\ntexto largo");
        assert_eq!(
            selectable.shape_count(),
            baseline + 1,
            "set_text invalida la cache y shapea una sola vez"
        );

        let cached = selectable.compute_text_layout(&mut tree);
        assert_eq!(
            selectable.shape_count(),
            baseline + 1,
            "el segundo acceso sirve cache"
        );
        let fresh = fresh_layout(&mut tree, &selectable);
        let expected_len = "nuevo\ntexto largo".chars().count();
        assert_eq!(cached.char_count(), expected_len);
        assert_eq!(cached.char_count(), fresh.char_count());
        assert_eq!(cached.line_count(), fresh.line_count());
        assert!(cached.line_count() >= 2, "el texto nuevo tiene dos líneas");
        assert_layout_rects_equal(
            &cached.selection_rects(0, expected_len),
            &fresh.selection_rects(0, expected_len),
        );

        dispatch(&mut tree, root);
        assert_eq!(
            selectable.shape_count(),
            baseline + 1,
            "el hook post-layout con la misma clave no re-shapea"
        );
    }

    #[test]
    fn selectable_text_layout_cache_width_change_invalidates() {
        let (mut tree, root, selectable) = setup("lorem ipsum dolor sit amet");
        let _ = selectable.compute_text_layout(&mut tree);
        let baseline = selectable.shape_count();
        assert!(baseline >= 1, "el layout quedó shapeado");

        tree.set_style(
            selectable.ids.text,
            Style {
                size: Size {
                    width: length(150.0),
                    height: auto(),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
        );
        dispatch(&mut tree, root);

        let cached = selectable.compute_text_layout(&mut tree);
        assert_eq!(
            selectable.shape_count(),
            baseline + 1,
            "un ancho de wrap distinto invalida la cache"
        );
        assert!(
            cached.line_count() > 1,
            "el wrap angosto crea varias líneas"
        );
        let fresh = fresh_layout(&mut tree, &selectable);
        assert_eq!(cached.line_count(), fresh.line_count());

        let _ = selectable.compute_text_layout(&mut tree);
        assert_eq!(
            selectable.shape_count(),
            baseline + 1,
            "con la misma clave el layout cacheado se reutiliza"
        );
    }

    #[test]
    fn selectable_text_layout_cache_preserves_indices_and_selection() {
        let (mut tree, _root, selectable) = setup("lorem ipsum dolor sit amet");
        let cached = selectable.compute_text_layout(&mut tree);
        let fresh = fresh_layout(&mut tree, &selectable);
        let origin = absolute_origin(&tree, selectable.ids.text).expect("origen del texto");
        let line = fresh.line_bounds(0).expect("línea 0");
        let mid_y = line.rect.y + line.rect.height * 0.5;

        for step in 0..=20 {
            let local_x = line.rect.x + line.rect.width * (step as f32 / 20.0);
            assert_eq!(
                cached.index_at_point_with_affinity(local_x, mid_y),
                fresh.index_at_point_with_affinity(local_x, mid_y),
                "paso {step}: caret cache != fresco"
            );
            assert_eq!(
                cached.char_cell_at_point(local_x, mid_y),
                fresh.char_cell_at_point(local_x, mid_y),
                "paso {step}: celda cache != fresco"
            );
        }

        let start_local_x = line.rect.x + line.rect.width * 0.1;
        let end_local_x = line.rect.x + line.rect.width * 0.8;
        let start = [origin[0] + start_local_x, origin[1] + mid_y];
        let end = [origin[0] + end_local_x, origin[1] + mid_y];
        selectable.handle_mouse_drag(&mut tree, &drag(DragPhase::Started, start, [0.0, 0.0]));
        selectable.handle_mouse_drag(
            &mut tree,
            &drag(
                DragPhase::Moved,
                end,
                [end[0] - start[0], end[1] - start[1]],
            ),
        );

        let (anchor, _) = fresh.index_at_point_with_affinity(start_local_x, mid_y);
        let (cursor, _) = fresh.index_at_point_with_affinity(end_local_x, mid_y);
        let expected = normalize_selection(selectable.text.borrow().as_str(), anchor, cursor);
        assert_eq!(
            selectable.selection(),
            expected,
            "la selección cacheada coincide con el layout fresco"
        );
    }

    // ------------------------------------------------------------------
    // U3-E1: coordenadas de un texto seleccionable bajo `Position::Fixed`.
    // ------------------------------------------------------------------

    /// Scroller vertical (200×100) con contenido de 400 px de alto; devuelve
    /// `(scroller, content)`.
    fn e1_scroller(tree: &mut WidgetTree, root: WidgetId) -> (WidgetId, WidgetId) {
        let scroller = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                overflow: crate::taffy::Point {
                    x: crate::taffy::Overflow::Scroll,
                    y: crate::taffy::Overflow::Scroll,
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let content = tree.create_widget(
            Some(scroller),
            Style {
                size: Size {
                    width: length(200.0),
                    height: length(400.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        (scroller, content)
    }

    fn e1_fixed_node(tree: &mut WidgetTree, scroller: WidgetId) -> WidgetId {
        tree.create_widget(
            Some(scroller),
            Style {
                position: Position::Fixed,
                inset: Rect {
                    left: length(20.0),
                    top: length(15.0),
                    right: auto(),
                    bottom: auto(),
                },
                size: Size {
                    width: length(260.0),
                    height: length(120.0),
                },
                ..Style::default()
            },
            Paint::None,
        )
    }

    #[test]
    fn e1_selectable_selection_under_fixed_ignores_ancestor_scroll() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let (scroller, _content) = e1_scroller(&mut tree, root);
        let fixed = e1_fixed_node(&mut tree, scroller);
        let selectable = SelectableText::new(&mut tree, fixed, opts("abcdef"));
        assert!(tree.compute_layout(root, viewport()));
        selectable.select_all(&mut tree);
        selectable.sync_geometry(&mut tree);
        assert!(tree.compute_layout(root, viewport()));

        assert_eq!(
            tree.set_scroll_offset(scroller, [0.0, 20.0]),
            [0.0, 20.0],
            "fixture: el scroller ancestro admite offset"
        );

        let container_abs = tree
            .absolute_rect(selectable.widget())
            .expect("rect del contenedor");
        assert!(
            (container_abs[1] - 15.0).abs() <= 0.5,
            "el texto cuelga del nodo fijo anclado a la raíz: {}",
            container_abs[1]
        );
        let text_abs = tree
            .absolute_rect(selectable.ids.text)
            .expect("rect del texto");
        let origin = absolute_origin(&tree, selectable.ids.text).expect("origen del texto");
        assert!(
            (origin[0] - text_abs[0]).abs() <= 0.5 && (origin[1] - text_abs[1]).abs() <= 0.5,
            "absolute_origin del texto coincide con absolute_rect: {origin:?} vs {text_abs:?}"
        );

        let pool = selectable.selection_pool.borrow().clone();
        let pool_abs = tree.absolute_rect(pool[0]).expect("rect del pool");
        let menu = selectable.menu_rect(&mut tree).expect("rect de selección");
        assert!(
            (menu.x - pool_abs[0]).abs() <= 0.5 && (menu.y - pool_abs[1]).abs() <= 0.5,
            "rect de selección {menu:?} no coincide con absolute_rect {pool_abs:?}"
        );
    }

    #[test]
    fn e1_selectable_scroll_without_fixed_keeps_previous_geometry() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let (scroller, content) = e1_scroller(&mut tree, root);
        let selectable = SelectableText::new(&mut tree, content, opts("abcdef"));
        assert!(tree.compute_layout(root, viewport()));
        selectable.select_all(&mut tree);
        selectable.sync_geometry(&mut tree);
        assert!(tree.compute_layout(root, viewport()));

        let before = tree
            .absolute_rect(selectable.ids.text)
            .expect("rect sin scroll")[1];
        assert_eq!(
            tree.set_scroll_offset(scroller, [0.0, 20.0]),
            [0.0, 20.0],
            "fixture: scroll aplicado"
        );
        let after = tree
            .absolute_rect(selectable.ids.text)
            .expect("rect con scroll");
        assert!(
            (after[1] - (before - 20.0)).abs() <= 0.5,
            "sin Fixed el scroll ancestro resta 20 px: {before} → {}",
            after[1]
        );
        let origin = absolute_origin(&tree, selectable.ids.text).expect("origen con scroll");
        assert!(
            (origin[0] - after[0]).abs() <= 0.5 && (origin[1] - after[1]).abs() <= 0.5,
            "sin Fixed absolute_origin conserva la semántica previa: {origin:?} vs {after:?}"
        );
        let pool = selectable.selection_pool.borrow().clone();
        let pool_abs = tree.absolute_rect(pool[0]).expect("rect del pool");
        let menu = selectable.menu_rect(&mut tree).expect("rect de selección");
        assert!(
            (menu.x - pool_abs[0]).abs() <= 0.5 && (menu.y - pool_abs[1]).abs() <= 0.5,
            "sin Fixed el rect de selección sigue coincidiendo: {menu:?} vs {pool_abs:?}"
        );
    }
}
