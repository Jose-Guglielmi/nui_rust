//! Área de texto multilínea v1 (Fase 7): edición con saltos de línea, wrap,
//! scroll vertical y caret/selección por línea VISUAL.
//!
//! [`TextArea`] es un componente retained-mode construido sobre
//! [`WidgetTree`] y reutiliza **toda** la edición y el portapapeles de
//! [`TextEditState`] en modo multilínea
//! ([`TextEditState::new_multiline`]). No duplica el editor: `apply_key`
//! decide insertar/borrar/mover/seleccionar y este componente añade solo lo
//! que necesita el layout real de parley.
//!
//! # Subárbol
//!
//! ```text
//! container (Solid, viewport fijo o auto, scrolleable, recibe foco)
//! └── content (None, Relative, width 100%, height auto, padding)
//!     ├── text    (Paint::Text, width 100%: wrap real)
//!     ├── selection[0..N] (absolutos, Solid, z=-1: DEBAJO del texto)
//!     └── caret   (absoluto, Solid: solo con foco)
//! ```
//!
//! El `container` es el viewport scrolleable y el único widget enfocable: los
//! hijos (texto, selección y caret) son decorativos y se crean con
//! `focusable = false`. `content` crece con el texto y el engine calcula
//! [`WidgetTree::scroll_max`] desde su overflow; `build_scene` ya traslada y
//! clipea los hijos del scrolleable, así que el renderer NO cambia.
//!
//! # Geometría multilínea
//!
//! La fuente de verdad del caret, la selección y el hit-test es
//! [`crate::text::TextLayout`] con sus APIs multilínea:
//! [`crate::text::TextLayout::caret_rect`],
//! [`crate::text::TextLayout::line_of_char`],
//! [`crate::text::TextLayout::line_bounds`],
//! [`crate::text::TextLayout::index_at_point`] y
//! [`crate::text::TextLayout::selection_rects`]. NO se simula el área con la
//! geometría de la primera línea: cada línea visual tiene su propio `y`, su
//! rango de chars y sus rects de selección.
//!
//! * **Enter** inserta exactamente un `\n` (vía `TextEditState`, que normaliza
//!   CRLF/CR) y NUNCA dispara un submit: este componente no tiene `on_enter`.
//! * **↑/↓** mueven el caret a la línea visual anterior/siguiente conservando
//!   una `x` preferida entre pulsaciones consecutivas cuando es viable.
//! * **Home/End** van al inicio/fin de la línea VISUAL actual (antes del `\n`
//!   final, no al inicio de la línea siguiente). Con `shift` extienden la
//!   selección usando [`TextEditState::set_cursor_at_char_extend`].
//! * **Cmd/Ctrl+Home/End/↑/↓** NO se consumen: el componente no los roba como
//!   movimientos de línea; quedan para atajos de la app/plataforma. Shift sin
//!   Cmd/Ctrl sigue extendiendo por línea visual.
//! * El click convierte las coordenadas de ventana al origen real del texto
//!   (incluido el `scroll_offset` de los ancestros) y aplica
//!   [`crate::text::TextLayout::index_at_point`].
//!
//! # Focus, IME y eventos
//!
//! * Foco/blur re-sincronizan caret/fondo; la intención de teclado virtual la
//!   mantiene el ÁRBOL automáticamente (`ime_active` sigue al foco y a
//!   `text_input_enabled`). Un click en el editor ya enfocado registra además
//!   una re-petición (`WidgetTree::request_ime`) para que el motor vuelva a
//!   pedir el teclado aunque foco/`ime_active` no cambien (best effort en
//!   Android; sin promesa de runtime). El click no dispara `on_change` ni
//!   modifica el texto.
//! * [`TextArea::handle_blur`] es la ruta pública del blur que instala el
//!   constructor. Si el foco se movió al menú de selección conserva la
//!   selección/tiradores/menú (el click del item aún no llegó); un blur real
//!   desactiva la UI táctil, deselecciona y confirma el preedit. Si cambia el
//!   texto confirmado, emite `on_change` antes de que continúe el nuevo foco.
//!
//! # Selección táctil (S1)
//!
//! El contenedor instala `on_long_press` y, de forma ADITIVA, `on_double_tap`:
//! un toque quieto de 500 ms selecciona la PALABRA cuya CELDA está bajo el
//! dedo con el hit-test real de [`crate::text::TextLayout`] (padding y scroll
//! incluidos), adjunta dos tiradores 18×18 con caja táctil de 48 bajo
//! `content` para que sigan al scroll y abre el menú contextual del engine.
//! **Composición IME:** antes de
//! limpiar nada se mide la CELDA sobre el texto de PRESENTACIÓN; si la palabra
//! pulsada intersecta (half-open) un preedit NO vacío, se CONFIRMA con
//! [`TextEditState::commit_preedit`] (`on_change` UNA vez si el texto
//! confirmado cambió) y la selección se recalcula con un nuevo hit-test sobre
//! el texto confirmado (el commit normaliza CRLF/CR a LF, así que el índice
//! presentacional no se reutiliza). Pulsar otra palabra, un separador o el
//! padding conserva el `clear_preedit` previo y NO emite `on_change`. Si la
//! selección PREVIA es colapsada/`None`, una PALABRA bajo el dedo gana SIEMPRE
//! (también sobre el rect exacto del caret); sin palabra, un press dentro del
//! rect real del caret inflado por 8 px lógicos es "junto al caret" y
//! `OutsideText` (padding/zona vacía con layout y texto) también colapsa: NO
//! se selecciona palabra, NO se inventa ancla/rango, NO se crean tiradores y se
//! abre el menú
//! con la máscara colapsada actual (Paste + SelectAll si aplican) conservando
//! caret e intención de IME exactos. Sin layout se degrada al flujo de palabra
//! (conservador: nunca se clasifica near sin geometría). Un desplazamiento >
//! 8 px ANTES del deadline cancela el long press pendiente y conserva el
//! pan/scroll normal sin foco, IME ni caret. Después de la activación, `Moved`
//! extiende la selección desde el ancla de la palabra inicial y el gesto
//! captura el toque.
//!
//! **Doble tap táctil (DT-05).** Dos taps cortos (sin activar el long press) a
//! no más de [`crate::DOUBLE_TAP_MAX_DISTANCE`] seleccionan la PALABRA bajo la
//! posición de `Started` del SEGUNDO tap con el MISMO pipeline que el long
//! press: hit-test real, commit del preedit intersectante con re-hit
//! confirmado, foco/IME exactos, tiradores y menú. El dispatch de
//! [`crate::input::InputState`] ocurre DESPUÉS de los dos clicks, así que la
//! selección final es la de este gesto. Con presenter nativo el handler simula
//! el `Ended` del long press ([`TextArea`] consume el pending) para abrir el
//! ActionMode UNA sola vez; sin presenter el `Started` ya abrió el menú engine
//! y ese `Ended` es un no-op. No reemplaza click, long press ni foco y no
//! duplica selección, snapshot ni `on_change`.
//!
//! **Presenter nativo instalado (D2).** `Started` NO abre el ActionMode: hace
//! la selección de palabra (o la ruta junto al caret), enfoca el owner,
//! restaura la intención de IME capturada, llama a `begin`, fija los flags
//! `(attach_handles, preserve_ime) = (branch == Word, true)`, guarda
//! base/ancla, tiradores y un [`PendingLongPress`] con la posición inicial, y
//! solo publica la visualización. `Ended` consume ese pending UNA vez y delega
//! en la MISMA ruta de reapertura del arrastre de tiradores, que recalcula rect
//! y máscara desde la selección FINAL. La rama junto al caret usa
//! `start_position` y la intención de IME exacta del pending. Sin presenter se
//! conserva el contrato previo: `Started` abre el menú engine y `Ended` no
//! reabre nada.
//!
//! La palabra también conserva la intención de IME previa EXACTA: el gesto no
//! enciende el teclado si antes estaba apagado ni lo apaga si estaba
//! encendido. La ruta junto al caret y el arrastre de tiradores siguen la
//! misma regla (`preserve_ime`).
//!
//! * **Tiradores**: los círculos y sus cajas táctiles son los ÚNICOS widgets
//!   del área con `on_touch_drag`; el contenedor y el texto NUNCA capturan
//!   arrastre táctil. `Started` guarda la
//!   selección base/snapshot, `Moved` aplica
//!   [`TextEditState::set_selection`] con `caret_rect_with_affinity` y el
//!   índice de grafema del hit-test, `Cancelled` restaura el snapshot y
//!   `Ended` reabre el menú. Sin IME visible no hay autoscroll de selección en
//!   v1; con el teclado visible el reveal W4 intenta mantener ambos extremos y
//!   el margen de los tiradores, sujeto al clamp de `scroll_max` (en la última
//!   línea sin contenido desplazable debajo puede no reservarse completo).
//! * **Menú**: el dispatcher one-shot mapea `Copiar/Cortar/Pegar/Seleccionar
//!   todo` a su `cmd+<tecla>` exacto y llama a [`TextArea::handle_key`]; el
//!   portapapeles SOLO se lee en un click explícito de Pegar. Tanto el flujo de
//!   palabra como el de junto al caret conservan la intención de IME previa
//!   EXACTA (encendida o apagada) al abrir, al arrastrar los tiradores y al
//!   despachar: el gesto nunca enciende ni apaga el teclado. La selección no
//!   notifica `on_change`.
//! * **Cancelación**: un segundo dedo o `Cancelled` limpia menú/tiradores,
//!   deselecciona y publica un snapshot final sin `on_change`.
//!
//! * [`TextArea::handle_ime_event`] aplica CUALQUIER `ImeEvent` recibido con el
//!   área enfocada: `Preedit` se registra y se PINTA como texto de
//!   presentación con subrayado, sin tocar el texto confirmado; `Commit`
//!   inserta (con normalización multilínea) y `Disabled` descarta la
//!   composición. `on_change` corre solo cuando el TEXTO confirmado cambió.
//!   [`TextArea::new`] instala un [`WidgetTree::set_ime_receiver`] en el
//!   contenedor: `App` entrega los eventos con `tree.dispatch_ime` y el árbol
//!   los enruta al área enfocada (la ruta manual con
//!   `EngineConfig::with_ime_handler` sigue disponible). Si el puente Android
//!   está presente o ausente lo decide `App`/el routing: el widget no suprime
//!   ni infiere autoridad por sesión, comandos o timing.
//! * [`TextArea::set_on_change`] instala UN callback que se invoca tras
//!   teclear, borrar, cortar/pegar (si hay portapapeles), commit IME o
//!   [`TextArea::set_value`]. Se extrae con `take` y se restaura fuera del
//!   `RefCell`, así que el callback puede leer el estado sin re-borrow.
//! * Reentrada acotada: si el callback reemplaza o limpia `on_change`
//!   ([`TextArea::set_on_change`]), el cambio es explícito y se conserva
//!   (epoch); no se restaura el callback viejo. Una edición ANIDADA desde el
//!   callback no re-emite `on_change` de forma inmediata: la ranura está
//!   tomada; el texto sí cambia. No hay recursión infinita.
//!
//! # Límites v1 (documentados, NO entregados)
//!
//! * Sin placeholder ni validator. Los estados **ReadOnly**
//!   ([`TextArea::set_editable`]) y **Disabled** ([`TextArea::set_enabled`])
//!   SÍ están soportados: ReadOnly conserva foco/Tab, selección y copia, pero
//!   rechaza edición, pegar/cortar, IME y teclado virtual (Enter NO inserta
//!   salto); Disabled pasa el contenedor a `FocusPolicy::NONE`, libera el foco
//!   y no interactúa. Ambos permiten [`TextArea::set_value`] programático.
//! * El `container` es un scroll container **solo vertical**: el componente
//!   enmascara el eje X con la API interna de ejes del árbol
//!   (`WidgetTree::set_scroll_axes`, no pública) y activa
//!   `overflow-wrap: anywhere` en SU nodo de texto. Así las palabras
//!   largas/URLs sin espacios envuelven por grafema, `scroll_max[0] == 0` y
//!   `set_scroll_offset` clampa X a 0 en la misma llamada: no existe pan
//!   horizontal, ni siquiera transitorio. El clip del content box se conserva
//!   para el caso límite de un grafema individual más ancho que la línea.
//! * La selección por arrastre de RATÓN SÍ está soportada (además de la táctil
//!   por long press/tiradores y del doble/triple click que selecciona
//!   palabra/línea lógica). Incluye parpadeo de 530 ms con wakes one-shot del
//!   árbol; reinicia al editar o mover el caret; se detiene sin foco o con
//!   ventana inactiva; paint-only. Sin caret bidi/RTL perfecto
//!   (la geometría es la visual de parley, pero el modelo de cursor es
//!   lógico por char) y sin emoji a color. El preedit IME SÍ se pinta como
//!   texto de presentación y con subrayado por línea visual.
//! * En Android el componente instala automáticamente su
//!   [`crate::text_input::TextInputRegistration`]; el texto de presentación,
//!   el caret, la selección y el subrayado se derivan de
//!   [`crate::text_edit::TextEditState::composition_presentation`], sin mutar
//!   el modelo confirmado.
//! * Con un gesto táctil VIVO —long-press pendiente del presenter nativo,
//!   arrastre de tirador con el dedo abajo o UI/menú ya desplegada tras
//!   `Ended`—, los comandos puramente de estado IME (`SetSelection`,
//!   `SetComposingRegion`, `FinishComposing`, `SetComposingText` vacío) no
//!   desactivan el gesto ni aplican el shadow: se reafirman selección, ids de
//!   tiradores, menú y el snapshot canónico, y se responde `Applied` con
//!   `repaint = false`/`text_changed = false` sin `on_change`. Las ediciones
//!   reales y `PerformEditorAction` conservan el cierre previo del gesto.
//! * **Alto**: default [`TextAreaHeightMode::Fixed`] (alto de
//!   [`TextAreaOpts::height`], autoscroll Y). En
//!   [`TextAreaHeightMode::Content`] el contenedor pasa a `height: auto` con
//!   un mínimo de una línea; taffy mide el alto desde el texto envuelto y el
//!   offset queda `[0, 0]`. El hook post-layout NO escribe alturas numéricas
//!   (sería un feedback contra el measure). Si el `TextArea` fuera la RAÍZ,
//!   el motor normaliza la raíz a `100%`: montarlo bajo un padre normal. Si el
//!   padre impone una altura máxima/fija menor, el crecimiento queda sujeto a
//!   ese espacio y el exceso se recorta (el modo no habilita scroll Y).
//! * **Afinidad visual explícita (por operación)**: en una frontera de
//!   wrap/salto el mismo índice de char tiene dos posiciones. TextArea guarda
//!   la afinidad del cursor FOCUS y no usa una heurística única:
//!   - **End** → Upstream (fin de la línea visual actual).
//!   - **Home** → Downstream (inicio de la línea).
//!   - **Click** → afinidad del lado real del clúster.
//!   - **←/→** → afinidad del RESULTADO: Downstream si cae en inicio de línea
//!     visual, Upstream si queda dentro.
//!   - **Delete sin selección** → conserva la afinidad previa (el cursor no se
//!     mueve).
//!   - **Backspace/Cut/Delete con selección** → afinidad del inicio colapsado;
//!     Downstream si ese inicio era frontera de línea.
//!   - **Inserción**: un salto final o cursor 0 → Downstream; un carácter
//!     normal → Upstream (se adhiere al clúster insertado).
//!   - **↑/↓** → afinidad derivada del destino; `preferred_x` se conserva.
//!
//!   Caret pintado, `line_at_cursor`, movimiento, hit-test y autoscroll usan
//!   esa afinidad. El editor single-line conserva sus APIs y política default.
//! * El clipboard se hereda por defecto:
//!   [`TextAreaOpts::default`] usa `default_clipboard` (Android:
//!   `Clipboard::platform_default`, handle perezoso; desktop de producción:
//!   handle perezoso del sistema que abre `arboard` en el primer uso; desktop
//!   bajo `cfg(test)`: `None`).
//!   Construir el área NO lee el clipboard. `clipboard: None` explícito es
//!   opt-out; en Android las operaciones siguen fallando cerrado
//!   (`Unsupported`) si el puente JNI no está instalado o no hay primer plano.
//! * El click degrada a "caret al final" si aún no hay layout computado (no
//!   hay origen absoluto que restar).
//! * **Reveal post-layout (hook genérico).** Las rutas internas actualizan
//!   paints/geometría ANTES del re-layout y ARMAN un reveal pendiente solo
//!   cuando una acción cambió caret/selección/composición (edición, protocolo,
//!   IME, click, foco o `set_value`). El hook
//!   ([`TextArea::sync_after_layout`]) recalcula la geometría, clampa el offset
//!   y consume el reveal UNA vez con el layout actualizado: mantiene X en 0 y,
//!   en `Fixed`, deja visible el objetivo en Y. Sin teclado visible el objetivo
//!   es el caret activo con el margen mínimo de 2 px. Con
//!   `WidgetTree::ime_keyboard_visible` el objetivo es el caret activo —o
//!   ambos extremos si hay selección no colapsada— más
//!   `SELECTION_REVEAL_MARGIN` bajo el borde inferior; si ambos extremos no
//!   caben se prioriza el extremo activo. El reveal es BEST-EFFORT: se clampa
//!   al `scroll_max`, así que en la última línea/selección sin contenido
//!   desplazable debajo puede no reservar el margen completo (el círculo sigue
//!   visible por clip escape, pero parte del target táctil puede quedar
//!   recortada). El contenedor registra ese margen con `set_ime_reveal_bottom`
//!   para la evitación externa: sin scroller ancestro la raíz reserva
//!   `2 × margen` como fallback BEST-EFFORT (desplaza de forma fiable una raíz
//!   centrada; con `flex-start`/contenido alto hace falta un scroller real).
//!   Un pan, resize, IME avoidance o layout de hermanos SIN cambio de caret NO
//!   arma reveal: el offset se conserva. En `Content` el offset es `[0, 0]` y
//!   la caja externa la resuelve el core. Un consumidor CPU directo
//!   debe llamar a [`WidgetTree::run_post_layout_hooks`] después de
//!   `compute_layout`. El foco intenta consumir su reveal en el acto (frames
//!   paint-only) SOLO si `WidgetTree::layout_is_dirty()` es `false` (fresco
//!   tras compute, incluido viewport fraccionario); si el árbol no ha
//!   computado o está interno-dirty queda pendiente para el hook. No detecta
//!   un resize externo que aún no haya invalidado el árbol. La ruta pública
//!   [`TextArea::sync_visuals`] arma reveal tras reflejar una mutación externa
//!   de `state()`; no lo revela por sí misma. Si un pool debe crecer en el
//!   hook, dirtya layout UNA vez y converge en el dispatch siguiente (sin
//!   bucle una vez asentado).
//! * La selección se dibuja con un pool de widgets por línea visual: crece
//!   bajo demanda y NUNCA se destruye por frame; al reducirse la selección los
//!   widgets sobrantes quedan con `Paint::None`.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};

use taffy::Style;
use taffy::prelude::{
    AlignItems, Dimension, Display, FlexDirection, LengthPercentageAuto, Position, Rect, Size,
    auto, length, percent,
};

use crate::WakeSignal;
use crate::clipboard::Clipboard;
use crate::color::srgb_rgba_from_hex;
use crate::config::ImeEvent;
use crate::double_tap::DoubleTapInfo;
use crate::drag::{DragInfo, DragPhase};
use crate::keyboard::{EngineKey, KeyInfo};
use crate::listeners::{ListenerId, ListenerPhase};
use crate::long_press::{LongPressInfo, LongPressPhase};
use crate::text::{
    CaretAffinity, TextLayout, TextLayoutOptions, TextPointHit, TextRect, TextStyle,
};
use crate::text_composition::{
    EditorLayoutCache, EditorView, ShapingText, layout_cached, layout_cached_with_options,
    new_editor_layout_cache,
};
use crate::text_edit::{EditAction, EditMark, TextEditSnapshot, TextEditState, word_range_at};
use crate::text_editor_common::{
    CaretBlink, CaretSnapshot, ChangeSlot, EditorFlags, absolute_origin, absolute_style,
    default_clipboard, ime_commit_prefix, placeholder_visible, read_clipboard,
    read_only_allows_key, restore_ime_intent, split_terminal_line_break, text_paint,
    write_clipboard,
};
use crate::text_field::{BackspaceAtStartHandler, EnterInterceptor};
use crate::text_input::{
    ApplyOutcome, Disposition, EndReason, KeyboardType, TextInputAction, TextInputEditorSnapshot,
    TextInputEvent, TextInputKind, TextInputOp, TextInputRegistration, Utf16Selection,
    apply_text_input_op, editor_snapshot_from_edit,
};
use crate::text_selection::{
    HANDLE_SIZE, HANDLE_TEXT_GAP, HandleKind, MenuActionHandler, PendingLongPress,
    PendingLongPressBranch, SELECTION_REVEAL_MARGIN, SelectionAction, SelectionEndpoints,
    SelectionMenuContext, SelectionMenuMask, SelectionMenuOptions, SelectionMenuRect,
    TouchSelection, action_handler, clamp_menu_rect_to_visible, handle_origin_below,
    open_menu_with_context, point_near_caret, register_pending_selection_gesture,
    selection_menu_presenter_installed, unregister_pending_selection_gesture,
    update_selection_menu_rect, visible_window_rect,
};
use crate::tree::{
    Border, ChangeListener, FocusPolicy, OverflowContribution, Paint, ScrollMode, ScrollPolicy,
    WidgetId, WidgetTree,
};

/// Callback invocado cuando el TEXTO del área cambia.
///
/// No recibe el árbol: el engine lo llama después de sincronizar las visuales
/// y de soltar cualquier préstamo del estado, de modo que el consumidor puede
/// leer el valor sin `BorrowMutError`. Mover el cursor o cambiar la selección
/// NO lo dispara.
pub type ChangeHandler = Box<dyn FnMut(&str)>;

/// Modo de altura del viewport del área de texto.
///
/// El default es [`Self::Fixed`]: el viewport conserva el alto de
/// `TextAreaOpts::height` y el contenido que desborda scrollea en Y. En
/// [`Self::Content`] el alto lo mide el layout (taffy) desde el contenido, con
/// un mínimo de una línea, y el área crece/encoge con el texto envuelto.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum TextAreaHeightMode {
    /// Alto FIJO de `TextAreaOpts::height` (comportamiento v1, default).
    #[default]
    Fixed,
    /// Alto AUTO medido por el layout, con un mínimo de una línea.
    ///
    /// El texto se envuelve al ancho del viewport; no se escribe una altura
    /// numérica desde el hook post-layout (sería un feedback que pelea con el
    /// measure de taffy). Si el `TextArea` fuera la RAÍZ del árbol, el motor
    /// normaliza la raíz a `100%` de la viewport y este modo no puede definir
    /// el alto: montarlo bajo un padre normal.
    ///
    /// Límite del contenedor padre: si el padre impone una altura máxima/fija
    /// menor que el contenido, el alto auto queda ACOTADO por el padre y el
    /// exceso se RECORTA (este modo no habilita scroll Y); el crecimiento está
    /// sujeto al espacio que el padre conceda.
    Content,
    /// Alto automático ACOTADO entre `min_height` y `max_height`, con scroll
    /// vertical interno cuando el contenido excede el alto efectivo.
    ///
    /// Las dos medidas son dimensiones EXTERIORES (`BorderBox`: incluyen
    /// padding y borde) y se escriben UNA vez en el `Style` del contenedor:
    /// `size.height = auto()`, `min_size.height = min` efectivo,
    /// `max_size.height = max` (o `auto()` si `None`), `align_self = START` y
    /// el overflow vertical `Scroll` (vía `set_scroll_policy`). El mínimo
    /// efectivo nunca es menor que UNA línea real de la medición de texto más
    /// el padding vertical y el borde. Taffy resuelve la altura con la
    /// medición intrínseca y las restricciones del padre; si no cabe, el
    /// scroll interno del contenedor permite recorrer el resto.
    ///
    /// **Precedencia:** el modo escribe el `Style`; un `set_style` directo
    /// posterior gana hasta el próximo `set_height_mode`. El padre puede
    /// acotar más (Taffy).
    ///
    /// Normalización al fijar el modo: `NaN` o negativos en `min_height` se
    /// convierten en `0`; `±inf` (y cualquier no finito) en `max_height` se
    /// convierte en `None`; si `min > max`, `max` se eleva a `min`
    /// (documentado).
    Auto {
        /// Altura mínima exterior (`BorderBox`). Se eleva, si hace falta, a
        /// una línea real de texto más padding y borde.
        min_height: f32,
        /// Altura máxima exterior (`BorderBox`); `None` = sin tope.
        max_height: Option<f32>,
    },
}

/// Estilos que [`TextAreaHeightMode::Content`] y
/// [`TextAreaHeightMode::Auto`] reemplazan y que se restauran al volver a
/// [`TextAreaHeightMode::Fixed`].
///
/// Guarda alto, `min_size.height`, `max_size.height` y `align_self`
/// (necesario para que un padre flex en fila no estire el alto auto). El ancho
/// y el resto del estilo vigente NO se pisan: se parte siempre del `Style`
/// actual del contenedor.
#[derive(Debug, Clone, Copy)]
struct HeightStyles {
    height: Dimension,
    min_height: LengthPercentageAuto,
    max_height: LengthPercentageAuto,
    align_self: Option<AlignItems>,
}

/// Política de wrap del nodo de texto del `TextArea`: `overflow-wrap:
/// anywhere` para que palabras largas/URLs sin espacios envuelvan en vez de
/// producir overflow X. Es un opt-in interno del componente; el texto normal,
/// `TextField` y los labels conservan el wrap normal.
const WRAP_ANYWHERE: bool = true;

/// Opciones de construcción de un [`TextArea`].
///
/// Todos los colores son RGBA **sRGB** `0.0..=1.0` (mismo espacio que
/// [`Paint::Solid`] y [`Paint::Text`]). Los defaults forman un área neutra
/// oscura coherente con [`crate::text_field::TextFieldOpts`].
pub struct TextAreaOpts {
    /// Ancho del viewport en px lógicos. Default `320.0`.
    pub width: f32,
    /// Alto FIJO del viewport en px lógicos. Default `160.0`.
    ///
    /// Es el alto de [`TextAreaHeightMode::Fixed`] (default). En
    /// [`TextAreaHeightMode::Content`] el layout mide el alto desde el
    /// contenido y este valor se conserva para restaurarlo al volver a
    /// `Fixed`.
    pub height: f32,
    /// Tamaño de fuente del texto, px lógicos. Default `14.0`.
    pub font_size: f32,
    /// Padding horizontal interior (ambos lados), px lógicos. Default `10.0`.
    pub horizontal_padding: f32,
    /// Padding vertical interior (arriba/abajo), px lógicos. Default `8.0`.
    pub vertical_padding: f32,
    /// Radio de las esquinas del fondo, px lógicos. Default `8.0`.
    pub corner_radius: f32,
    /// Borde del contenedor/viewport. `None` (default) deja grosor 0 y color
    /// transparente. `Some` aplica grosor y color vía
    /// [`WidgetTree::set_border`] una sola vez en [`TextArea::new`]; el borde
    /// ocupa layout y reduce el ancho de wrapping (exterior − 2·borde −
    /// 2·padding).
    pub border: Option<Border>,
    /// Ancho del caret en px lógicos. Default `2.0`.
    pub caret_width: f32,
    /// Fondo SIN foco. Default `#1A1A2E`.
    pub background: [f32; 4],
    /// Fondo CON foco. Default `#0F3460`.
    pub background_focused: [f32; 4],
    /// Color del texto. Default `#E8E8F0`.
    pub text_color: [f32; 4],
    /// Texto mostrado cuando el área está vacía (y sin preedit), con o sin
    /// foco. Vacío = sin placeholder. Default vacío.
    pub placeholder: String,
    /// Color del placeholder. Default `#9AA0B5`.
    pub placeholder_color: [f32; 4],
    /// Color del caret. Default `#4EA8DE`.
    pub caret_color: [f32; 4],
    /// Color del rectángulo de selección (RGBA con alpha). Default `#4EA8DE`
    /// al 30 %.
    pub selection_color: [f32; 4],
    /// Portapapeles compartido.
    ///
    /// Default: en Android, `Clipboard::platform_default()` envuelto en
    /// `Rc<RefCell<_>>` (handle perezoso; no se lee al construir). En desktop
    /// de producción, handle perezoso del sistema: `arboard` se abre en el
    /// primer copy/cut/paste/menú y, si falla, la operación falla cerrada; bajo
    /// `cfg(test)` el default desktop es `None`. `Some` comparte el backend;
    /// `None` explícito es el opt-out.
    pub clipboard: Option<Rc<RefCell<Clipboard>>>,
}

impl Default for TextAreaOpts {
    fn default() -> Self {
        Self {
            width: 320.0,
            height: 160.0,
            font_size: 14.0,
            horizontal_padding: 10.0,
            vertical_padding: 8.0,
            corner_radius: 8.0,
            border: None,
            caret_width: 2.0,
            background: srgb_rgba_from_hex(0x1A_1A_2E, 1.0),
            background_focused: srgb_rgba_from_hex(0x0F_34_60, 1.0),
            text_color: srgb_rgba_from_hex(0xE8_E8_F0, 1.0),
            placeholder: String::new(),
            placeholder_color: srgb_rgba_from_hex(0x9A_A0_B5, 1.0),
            caret_color: srgb_rgba_from_hex(0x4E_A8_DE, 1.0),
            selection_color: srgb_rgba_from_hex(0x4E_A8_DE, 0.30),
            clipboard: default_clipboard(),
        }
    }
}

/// Ids estables del subárbol.
#[derive(Debug, Clone, Copy)]
struct Ids {
    container: WidgetId,
    content: WidgetId,
    text: WidgetId,
    placeholder: WidgetId,
    caret: WidgetId,
}

/// Datos visuales inmutables compartidos por handlers y sincronización.
struct Visuals {
    width: f32,
    font_size: Cell<f32>,
    default_font_size: f32,
    horizontal_padding: Cell<f32>,
    vertical_padding: Cell<f32>,
    default_horizontal_padding: f32,
    default_vertical_padding: f32,
    /// Grosor uniforme solicitado del borde (fallback cuando aún no hay
    /// layout del contenedor para leer `layout.border`).
    border_width: f32,
    caret_width: f32,
    background: Cell<[f32; 4]>,
    background_focused: Cell<[f32; 4]>,
    default_background: [f32; 4],
    default_background_focused: [f32; 4],
    text_color: Cell<[f32; 4]>,
    default_text_color: [f32; 4],
    font_weight: Cell<Option<f32>>,
    text_options: Cell<TextLayoutOptions>,
    placeholder: RefCell<String>,
    placeholder_color: Cell<[f32; 4]>,
    caret_color: [f32; 4],
    selection_color: [f32; 4],
    clipboard: Option<Rc<RefCell<Clipboard>>>,
}

/// Área de texto multilínea retained-mode.
///
/// [`TextArea::new`] crea el subárbol como último hijo de `parent` y registra
/// click, teclado, foco, blur e IME. El widget devuelto por
/// [`TextArea::widget`] es el contenedor que recibe foco
/// (`tree.set_focus(Some(area.widget()))`).
///
/// Los métodos operativos toman `&self` porque TODO el estado mutable vive en
/// `Rc<RefCell<_>>`/`Rc<Cell<_>>`: el tipo se puede clonar y compartir sin
/// `RefCell<TextArea>`. `Clone` es barato y comparte estado, portapapeles,
/// pools de selección/subrayado, callback y modo de altura
/// ([`TextArea::set_height_mode`]).
#[derive(Clone)]
pub struct TextArea {
    ids: Ids,
    state: Rc<RefCell<TextEditState>>,
    visuals: Rc<Visuals>,
    on_change: Rc<ChangeSlot>,
    on_enter_intercept: Rc<RefCell<Option<EnterInterceptor>>>,
    on_backspace_at_start: Rc<RefCell<Option<BackspaceAtStartHandler>>>,
    /// Estado editable/enabled compartido y política de foco guardada al
    /// deshabilitar (Fase 1D, U3). En `editable == false` (ReadOnly) el `apply`
    /// del protocolo devuelve `ResyncRequired` sin editar y el teclado solo
    /// permite navegación/selección/copia. En `enabled == false` (Disabled) el
    /// contenedor pasa a [`FocusPolicy::NONE`], libera el foco y no edita ni
    /// selecciona.
    flags: Rc<EditorFlags>,
    /// Pool de widgets de selección (uno por línea visual como máximo en uso).
    /// Crece bajo demanda; no se destruye por frame.
    selection_pool: Rc<RefCell<Vec<WidgetId>>>,
    /// Pool de subrayados del preedit IME (uno por tramo de línea visual).
    /// Comparte la política del pool de selección: crece bajo demanda y los
    /// sobrantes se ocultan con `Paint::None` sin destruirlos.
    underline_pool: Rc<RefCell<Vec<WidgetId>>>,
    /// `x` preferida entre ↑/↓ consecutivos (px del layout).
    preferred_x: Rc<Cell<Option<f32>>>,
    /// Reveal pendiente del caret para el próximo `sync_after_layout`.
    ///
    /// Lo arman SOLO las rutas que cambian caret/selección/composición por una
    /// acción del usuario, edición, IME, protocolo, foco o `set_value`. Un pan,
    /// resize, IME avoidance o layout de hermanos NO lo arma: el hook no debe
    /// reescribir el offset en cada frame.
    reveal_pending: Rc<Cell<bool>>,
    /// Orden de los scrolls pedidos al recibir el foco con el layout pendiente:
    /// uno posterior sobre un scroll que contiene al área gana, igual que con el
    /// layout limpio. `None` = lo armó otra acción, que siempre revela.
    reveal_since: Rc<Cell<Option<u64>>>,
    /// Un foco con el layout limpio ya se mostró; se repite solo si la app cambia
    /// el layout antes de que se pinte ([`WidgetTree::settled_frames`]).
    reveal_settle: Rc<Cell<Option<u64>>>,
    /// Última geometría interna observada en `sync_after_layout`
    /// `[viewport_w, viewport_h, content_w, content_h]`. Distingue un
    /// rewrap/resize (geometría distinta) de un pan del usuario (geometría
    /// intacta, aunque el offset cambie).
    last_geometry: Rc<Cell<Option<[f32; 4]>>>,
    /// ¿El caret quedó completo dentro del viewport interno en el último
    /// `sync_after_layout`? Solo entonces un rewrap/resize posterior lo
    /// re-revela; si el usuario lo había dejado fuera, se conserva su pan.
    caret_visible_last: Rc<Cell<Option<bool>>>,
    /// Offset interno observado al final del último `sync_after_layout`.
    /// Si cambió sin mediar un reveal, hubo un pan manual (o IME/clamp) y un
    /// rewrap/resize posterior NO debe devolver el caret a la vista.
    last_offset: Rc<Cell<Option<[f32; 2]>>>,
    /// Afinidad visual del cursor FOCUS y el índice al que pertenece. En una
    /// frontera de wrap el mismo índice puede pintarse al fin de una línea
    /// (Upstream) o al inicio de la siguiente (Downstream). `None`/índice
    /// desincronizado (mutación externa de `state`) cae a la afinidad default
    /// del layout.
    cursor_affinity: Rc<Cell<Option<(usize, CaretAffinity)>>>,
    /// Modo de altura vigente (compartido entre clones del componente).
    height_mode: Rc<Cell<TextAreaHeightMode>>,
    /// Alto/min-size originales que se restauran al volver a `Fixed`.
    height_restore: Rc<RefCell<HeightStyles>>,
    /// Estado compartido del gesto táctil (menú, tiradores, watcher, ancla y
    /// endpoints base). El núcleo vive en [`crate::text_selection`].
    touch_selection: Rc<RefCell<TouchSelection>>,
    /// Weak al `TouchSelection` REAL cuando este `TextArea` es un clon
    /// dispatcher del menú (que usa un estado táctil propio para no crear un
    /// ciclo). Permite que SelectAll reutilice/recree el gesto real sin
    /// retenerlo. `None` en el editor original.
    selection_weak: Option<Weak<RefCell<TouchSelection>>>,
    /// Selección CON DIRECCIÓN del inicio de un arrastre de tirador, para
    /// restaurarla en `Cancelled`. `selection()` del editor solo conserva el
    /// rango ordenado; este snapshot conserva `(anchor, caret)`.
    touch_snapshot: Rc<Cell<Option<(usize, usize)>>>,
    /// Ancla del arrastre de ratón (índice CONFIRMADO). `None` hasta el primer
    /// `Moved`, que reconstruye el punto de press con `position - total`.
    mouse_anchor: Rc<Cell<Option<usize>>>,
    /// ¿Hay un gesto de ratón vigente? Un `Moved` sin `Started` es tardío y no
    /// debe resucitar la selección.
    mouse_pending: Rc<Cell<bool>>,
    /// Layout de presentación cacheado (texto + estilo + wrap + ancho +
    /// generación de fuentes). Mover caret/selección no re-shapea.
    layout_cache: EditorLayoutCache,
    /// Estado del parpadeo del caret con wakes one-shot del árbol.
    caret_blink: Rc<RefCell<CaretBlink>>,
}

impl TextArea {
    /// Crea el subárbol multilínea como último hijo de `parent` y registra sus
    /// handlers. No computa layout: el motor lo hará en el siguiente frame (o
    /// el test llamará a [`WidgetTree::compute_layout`]). En Android instala
    /// además el [`TextInputRegistration`] del protocolo `InputConnection`.
    ///
    /// El contenedor registra su selección por arrastre de ratón como
    /// listener INTERNO de `Drag` (Fase 1D): el slot `set_on_drag` del
    /// consumidor queda libre y corre además del comportamiento del editor.
    ///
    /// # Panics
    /// Si `parent` es un id obsoleto (contrato de [`WidgetTree`]).
    pub fn new(tree: &mut WidgetTree, parent: WidgetId, opts: TextAreaOpts) -> Self {
        let TextAreaOpts {
            width,
            height,
            font_size,
            horizontal_padding,
            vertical_padding,
            corner_radius,
            border,
            caret_width,
            background,
            background_focused,
            text_color,
            placeholder,
            placeholder_color,
            caret_color,
            selection_color,
            clipboard,
        } = opts;

        // Frontera pública: tamaños/paddings no finitos o negativos no deben
        // contaminar taffy ni el shaping. Los mínimos conservan un viewport y
        // un caret utilizables.
        let width = sanitize_positive(width, 1.0);
        let height = sanitize_positive(height, 1.0);
        let font_size = sanitize_positive(font_size, 1.0);
        let horizontal_padding = sanitize_non_negative(horizontal_padding);
        let vertical_padding = sanitize_non_negative(vertical_padding);
        let caret_width = sanitize_positive(caret_width, 1.0);
        let corner_radius = sanitize_non_negative(corner_radius);
        let border_width = border.map_or(0.0, |border| sanitize_non_negative(border.width));

        let container = tree.create_widget(
            Some(parent),
            Style {
                size: Size {
                    width: length(width),
                    height: length(height),
                },
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::STRETCH,
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::Solid { color: background },
        );
        tree.set_corner_radius(container, corner_radius);
        if let Some(border) = border {
            tree.set_border(container, border);
        }
        // El CONTENEDOR es el único widget enfocable del área: recibe foco
        // programático, por click/tap y por Tab. Sus descendientes conservan
        // el default `FocusPolicy::NONE`.
        tree.set_focus_policy(container, FocusPolicy::ALL);

        // `position: Relative` NO es obligatorio: en este motor todo nodo es
        // containing block de sus hijos absolutos (también con `Static`), así
        // que selección/caret/placeholder se contienen igual. Se deja como
        // valor explícito inocuo. `width: 100%` y alto auto dejan que el texto
        // envuelva al ancho real del viewport y que el content crezca en
        // vertical (scroll).
        let content = tree.create_widget(
            Some(container),
            Style {
                position: Position::Relative,
                size: Size {
                    width: percent(1.0),
                    height: auto(),
                },
                flex_direction: FlexDirection::Column,
                flex_shrink: 0.0,
                padding: Rect {
                    left: length(horizontal_padding),
                    right: length(horizontal_padding),
                    top: length(vertical_padding),
                    bottom: length(vertical_padding),
                },
                ..Style::default()
            },
            Paint::None,
        );

        // El texto es una hoja de wrap: width 100% fuerza `break_all_lines` al
        // ancho del content (no al ancho natural), y el alto auto mide todas
        // las líneas visuales.
        let text = tree.create_widget(
            Some(content),
            Style {
                size: Size {
                    width: percent(1.0),
                    height: auto(),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            text_paint(String::new(), font_size, text_color),
        );

        let caret = tree.create_widget(
            Some(content),
            absolute_style(
                horizontal_padding,
                vertical_padding,
                caret_width,
                (font_size + 4.0).max(1.0),
            ),
            Paint::None,
        );
        tree.set_overflow_contribution(caret, OverflowContribution::Exclude);

        // Placeholder: hijo ABSOLUTO del `content` (igual que caret/selección),
        // fuera del flujo y de la medición. Se ancla al origen del texto (mismo
        // inset que el nodo `text`) y se estira con `left`/`right` nativos
        // hasta el padding box del content (`width: auto`), sin calcular el
        // ancho a mano. Sin hit-test propia ni foco (FocusPolicy default).
        let placeholder_widget = tree.create_widget(
            Some(content),
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(horizontal_padding),
                    right: length(horizontal_padding),
                    top: length(vertical_padding),
                    bottom: auto(),
                },
                size: Size {
                    width: auto(),
                    height: auto(),
                },
                ..Style::default()
            },
            text_paint(placeholder.clone(), font_size, placeholder_color),
        );
        // El placeholder se pinta con su bloque real, pero no aporta
        // `content_size` ni extensión de scroll (su measure es 0×0).
        tree.set_text_measure_zero(placeholder_widget, true);
        tree.set_overflow_contribution(placeholder_widget, OverflowContribution::Exclude);

        // El viewport es el scroll container; el content define el overflow.
        tree.set_scrollable(container, true);
        // El `TextArea` scrollea SOLO en Y: el eje X queda enmascarado
        // (scroll_max X = 0 y clamp inmediato), así que la rueda/pan no puede
        // producir un offset X transitorio. El clipping del content box sigue
        // intacto para el caso límite de un grafema más ancho que la línea.
        tree.set_scroll_axes(container, [false, true]);
        // Opt-in interno: palabras largas/URLs sin espacios envuelven por
        // grafema en vez de desbordar en horizontal.
        tree.set_text_wrap_anywhere(text, WRAP_ANYWHERE);
        // `content`, `text` y `caret` conservan el default
        // `FocusPolicy::NONE` (decorativos).

        // El margen de revelado del IME se registra en el MISMO widget que
        // recibe foco y `ime_active` (este contenedor scrolleable): la
        // evitación del core infla su caja para intentar dejar visible el
        // espacio de los tiradores. Sin scroller ancestro el fallback de raíz
        // reserva `2 × margen`, pero es BEST-EFFORT: solo desplaza de forma
        // fiable una raíz centrada; con `flex-start`/contenido alto hace falta
        // un scroller real. `SELECTION_REVEAL_MARGIN` deriva del tamaño real
        // de la caja táctil; no se hardcodea.
        tree.set_ime_reveal_bottom(container, SELECTION_REVEAL_MARGIN);
        tree.set_ime_caret_widget(container, caret, false);

        // Capturar los estilos REALES de altura/alineación del contenedor ya
        // construido (no defaults asumidos): son los que `Fixed` restaura.
        let initial_height_styles = {
            let style = tree.style(container);
            HeightStyles {
                height: style.size.height,
                min_height: style.min_size.height,
                max_height: style.max_size.height,
                align_self: style.align_self,
            }
        };

        let area = Self {
            ids: Ids {
                container,
                content,
                text,
                placeholder: placeholder_widget,
                caret,
            },
            state: Rc::new(RefCell::new(TextEditState::new_multiline())),
            visuals: Rc::new(Visuals {
                width,
                font_size: Cell::new(font_size),
                default_font_size: font_size,
                horizontal_padding: Cell::new(horizontal_padding),
                vertical_padding: Cell::new(vertical_padding),
                default_horizontal_padding: horizontal_padding,
                default_vertical_padding: vertical_padding,
                border_width,
                caret_width,
                background: Cell::new(background),
                background_focused: Cell::new(background_focused),
                default_background: background,
                default_background_focused: background_focused,
                text_color: Cell::new(text_color),
                default_text_color: text_color,
                font_weight: Cell::new(None),
                text_options: Cell::new(TextLayoutOptions::default()),
                placeholder: RefCell::new(placeholder),
                placeholder_color: Cell::new(placeholder_color),
                caret_color,
                selection_color,
                clipboard,
            }),
            on_change: Rc::new(ChangeSlot::new()),
            on_enter_intercept: Rc::new(RefCell::new(None)),
            on_backspace_at_start: Rc::new(RefCell::new(None)),
            flags: Rc::new(EditorFlags::new()),
            selection_pool: Rc::new(RefCell::new(Vec::new())),
            underline_pool: Rc::new(RefCell::new(Vec::new())),
            preferred_x: Rc::new(Cell::new(None)),
            reveal_pending: Rc::new(Cell::new(false)),
            reveal_since: Rc::new(Cell::new(None)),
            reveal_settle: Rc::new(Cell::new(None)),
            last_geometry: Rc::new(Cell::new(None)),
            caret_visible_last: Rc::new(Cell::new(None)),
            last_offset: Rc::new(Cell::new(None)),
            cursor_affinity: Rc::new(Cell::new(Some((0, CaretAffinity::Downstream)))),
            height_mode: Rc::new(Cell::new(TextAreaHeightMode::Fixed)),
            height_restore: Rc::new(RefCell::new(initial_height_styles)),
            touch_selection: Rc::new(RefCell::new(TouchSelection::new())),
            selection_weak: None,
            touch_snapshot: Rc::new(Cell::new(None)),
            mouse_anchor: Rc::new(Cell::new(None)),
            mouse_pending: Rc::new(Cell::new(false)),
            layout_cache: new_editor_layout_cache(),
            caret_blink: Rc::new(RefCell::new(CaretBlink::default())),
        };

        area.sync_visuals_impl(tree);

        // Slot primario de cambio de texto (Fase 1D): `set_on_change` conserva
        // su firma y el árbol despacha en la capa del slot primario.
        {
            let on_change = Rc::clone(&area.on_change);
            tree.set_change_slot(
                container,
                Box::new(move |_tree, _id, value| on_change.dispatch(value)),
            );
        }

        // Click CON POSICIÓN: usa el origen real del texto (incluye padding de
        // content y scroll de ancestros) y el hit-test multilínea de parley.
        {
            let area = area.clone();
            let _ = tree.add_internal_click_at_listener(
                container,
                Box::new(
                    move |tree: &mut WidgetTree, _target: WidgetId, position: [f32; 2]| {
                        area.handle_click(tree, position);
                    },
                ),
            );
        }

        // Selección por arrastre de ratón (SOLO mouse: el touch sigue en los
        // listeners internos de drag táctil de los tiradores). `Started` llega
        // tras el slop con `total = [0, 0]`: el primer `Moved` reconstruye el
        // punto de press con `position - total`. No abre menú ni tiradores.
        // Fase INTERNAL (Fase 1D): el slot `set_on_drag` del consumidor queda
        // libre.
        {
            let drag_area = area.clone();
            let _ = tree.add_internal_drag_listener(
                container,
                Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                    drag_area.handle_mouse_drag(tree, info);
                }),
            );
        }

        // Right click de macOS (W5b): menú neutral sin mover caret/selección,
        // sin tiradores (`attach_handles = false`) y conservando el IME
        // (`preserve_ime = true`). Clon barato del área (estado compartido);
        // la ruta W1 `open_context_menu` y el despacho por capas de `tree.rs`
        // garantizan que un área removida no reciba el handler. Fase INTERNAL
        // (Fase 1D): el slot `set_on_context_menu` del consumidor queda libre.
        #[cfg(any(target_os = "macos", test))]
        {
            let context_area = area.clone();
            let _ = tree.add_internal_context_menu_listener(
                container,
                Box::new(
                    move |tree: &mut WidgetTree, _target: WidgetId, position: [f32; 2]| {
                        let _ = context_area.open_context_menu(tree, position, false, true);
                    },
                ),
            );
        }

        // Teclado: toda la edición se delega en `TextEditState::apply_key`;
        // ↑/↓ y Home/End se interceptan ANTES para usar las líneas VISUALES.
        {
            let area = area.clone();
            let _ = tree.add_internal_key_handler(
                container,
                Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| {
                    if !area.flags.enabled.get() {
                        // Disabled: la tecla no se edita ni se consume.
                        return false;
                    }
                    area.handle_key(tree, info)
                }),
            );
        }

        // Long press: SOLO instala la captura del gesto; el pan normal sigue
        // intacto porque un long press pendiente no consume `Moved` y se
        // cancela en cuanto el dedo supera el slop del tap. No se instala
        // `on_touch_drag` en el contenedor ni en el texto: solo los dos
        // tiradores de selección capturan arrastre. Fase INTERNAL (Fase 1D):
        // el slot `set_on_long_press` del consumidor queda libre.
        {
            let area = area.clone();
            let _ = tree.add_internal_long_press_listener(
                container,
                Box::new(move |tree: &mut WidgetTree, info: &LongPressInfo| {
                    area.handle_long_press(tree, info);
                }),
            );
        }

        // Doble tap (DT-05): aditivo al click y al long press. Reutiliza la
        // MISMA ruta de selección por palabra; el handler solo decide el
        // `Started` (posición del segundo tap) y el `Ended` sintético que abre
        // el ActionMode/menú diferido una sola vez. Fase INTERNAL (Fase 1D):
        // el slot `set_on_double_tap` del consumidor queda libre.
        {
            let area = area.clone();
            let _ = tree.add_internal_double_tap_listener(
                container,
                Box::new(move |tree: &mut WidgetTree, info: &DoubleTapInfo| {
                    area.handle_double_tap(tree, info);
                }),
            );
        }

        // Foco/blur: IME + caret/fondo. Fase INTERNAL: los `set_on_focus`/
        // `set_on_blur` del usuario quedan libres sin pisar el comportamiento
        // esencial del editor.
        {
            let focus_area = area.clone();
            let _ = tree.add_internal_focus_listener(
                container,
                Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                    if !tree.contains(focus_area.ids.container) {
                        return;
                    }
                    focus_area.preferred_x.set(None);
                    focus_area.sync_visuals_impl(tree);
                    focus_area.reveal_on_focus(tree);
                }),
            );
            // La app puede pedir el foco para el área que ya lo tiene: no hay
            // evento de foco, pero sí hay que mostrarla.
            let area = area.clone();
            tree.set_focus_reveal(
                container,
                Rc::new(move |tree: &mut WidgetTree| area.reveal_on_focus(tree)),
            );
        }
        // Parpadeo del caret: wake INTERNO del contenedor. `Due` repinta SOLO
        // el caret (sin tocar estilo) y `WindowActivity` re-sincroniza para
        // detener o reanudar el blink al ganar/perder actividad la ventana.
        {
            let area = area.clone();
            tree.set_on_wake_internal(
                container,
                Some(Box::new(
                    move |tree: &mut WidgetTree, _owner: WidgetId, signal: WakeSignal| {
                        area.on_caret_wake(tree, signal);
                    },
                )),
            );
        }
        {
            let area = area.clone();
            let _ = tree.add_internal_blur_listener(
                container,
                Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                    area.handle_blur(tree);
                }),
            );
        }

        // Hook POST-LAYOUT: el `App` lo despacha tras `compute_layout` y antes
        // de `build_scene`; consume el reveal pendiente (solo si una acción
        // cambió caret/selección/composición) y clampa el offset con el
        // `scroll_max` del layout nuevo, sin que la app llame a `sync` por
        // tecla. El callback captura un clon de TextArea (no hay ciclo: el
        // árbol no vive dentro de TextArea).
        {
            let area = area.clone();
            let _ = tree.add_internal_post_layout_hook(
                container,
                Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                    area.sync_after_layout(tree);
                }),
            );
        }

        // 1B.3: receptor IME automático en TODAS las plataformas. `App` llama
        // a `tree.dispatch_ime` sin handler externo y el árbol entrega al
        // área enfocada. El clon no crea ciclo con el árbol: `TextArea` no
        // guarda el `WidgetTree`.
        {
            let ime_area = area.clone();
            tree.set_ime_receiver(
                container,
                Box::new(move |tree: &mut WidgetTree, event: &ImeEvent| {
                    ime_area.handle_ime_event(tree, event)
                }),
            );
        }

        // Android: se instala el registro neutral del protocolo para que el
        // puente `InputConnection` pueda conducir la edición cuando esté
        // presente. La POLÍTICA de autoridad (puente vs ImeEvent legacy) vive
        // en `App`/routing, no en el widget: `handle_ime_event` aplica siempre
        // lo que reciba.
        #[cfg(target_os = "android")]
        area.install_text_input_registration(tree);

        area
    }

    /// Id del contenedor (el widget que recibe foco y teclas).
    #[must_use]
    pub fn widget(&self) -> WidgetId {
        self.ids.container
    }

    /// ¿Siguen vivos TODOS los ids fijos del subárbol (container, content,
    /// text y caret)?
    ///
    /// Los handlers de scroll (`on_scroll`) y otros callbacks pueden mutar el
    /// árbol libremente, incluido eliminar este componente o alguno de sus
    /// descendientes. Los caminos que llaman a `set_scroll_offset` (que puede
    /// disparar `on_scroll`) revalidan con este helper ANTES de volver a tocar
    /// cualquier id; un id muerto no debe llegar a `layout`/`set_style`/
    /// `set_paint`, que paniquean por contrato.
    fn contains_all(&self, tree: &WidgetTree) -> bool {
        tree.contains(self.ids.container)
            && tree.contains(self.ids.content)
            && tree.contains(self.ids.text)
            && tree.contains(self.ids.placeholder)
            && tree.contains(self.ids.caret)
    }

    /// Instala el [`TextInputRegistration`] neutral para el protocolo
    /// `InputConnection` Android.
    ///
    /// Privado y compilado en todos los targets para poder ejercitarlo en
    /// tests de host; la construcción automática en [`TextArea::new`] está
    /// gateada a `target_os = "android"`. Las clausuras capturan solo estado
    /// compartido del editor y un clon barato de los `Rc` del componente: el
    /// árbol no se guarda dentro de sí mismo, así que no se forma un ciclo.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    pub(crate) fn install_text_input_registration(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        let snapshot_state = Rc::clone(&self.state);
        let snapshot = Box::new(move |_tree: &WidgetTree| {
            let state = snapshot_state.borrow();
            registration_snapshot(&state)
        });
        let apply_area = self.clone();
        let apply = Box::new(move |tree: &mut WidgetTree, event: &TextInputEvent| {
            apply_area.apply_text_input_event(tree, event)
        });
        tree.set_text_input_internal(
            self.ids.container,
            TextInputRegistration::new(snapshot, apply),
        );
    }

    /// Cierra de forma fail-closed un editor cuyo subárbol VISUAL quedó
    /// incompleto (contenedor vivo, pero falta `content`/`text`/`caret`).
    ///
    /// Se ejecuta dentro de `apply`: retira el registro con la API real del
    /// árbol ([`WidgetTree::clear_text_input`]), que termina/difiere la sesión
    /// con `EndReason::Removed` y sube la epoch para que el registro tomado no
    /// se restaure. También descarta el preedit sin materializarlo ni emitir
    /// `on_change`. Devuelve [`Disposition::ResyncRequired`] para que el
    /// adaptador sepa que el comando no se aplicó; al quedar el registro
    /// retirado, un resync posterior no reabre esta sesión ni reintenta el
    /// mismo comando en bucle.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    fn close_broken_text_input(&self, tree: &mut WidgetTree) -> Disposition {
        // El editor no puede seguir representando composición: descártala sin
        // materializarla ni emitir `on_change`.
        self.state.borrow_mut().clear_preedit();
        if tree.contains(self.ids.container) {
            tree.clear_text_input(self.ids.container);
        }
        Disposition::ResyncRequired
    }

    /// Traduce una operación/shadow del protocolo a una [`Disposition`].
    ///
    /// El árbol controla sesión, `seq`, `ack` y el snapshot POST-apply; aquí
    /// NO se llama a [`WidgetTree::mark_text_input_changed`] (sería un
    /// snapshot prematuro dentro del callback). Sí se publica el flag de
    /// composición con [`WidgetTree::set_text_input_composing`] y se
    /// re-sincronizan las visuales desde el resultado aplicado.
    ///
    /// `on_change` se emite UNA vez y solo si cambió el TEXTO CONFIRMADO
    /// (`text_changed`); composición y selección no notifican. Un
    /// `PerformEditorAction` no muta ni finge un submit: se acepta sin
    /// repintar.
    ///
    /// Durante un long-press pendiente, un comando puramente de estado IME no
    /// aplica el shadow ni desactiva la UI táctil: reafirma el snapshot canónico
    /// y responde `Applied { repaint: false, text_changed: false }`.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    fn apply_text_input_event(&self, tree: &mut WidgetTree, event: &TextInputEvent) -> Disposition {
        if !tree.contains(self.ids.container) {
            return Disposition::StaleSession;
        }
        match event {
            TextInputEvent::EndSession { reason, .. } => {
                if !self.contains_all(tree) {
                    return self.close_broken_text_input(tree);
                }
                // FocusLost conserva temporalmente el preedit: el listener de
                // blur confirma en blur real o lo preserva si el foco pasó al
                // menú de selección. `Suspended` lo confirma en su sitio: la
                // conexión se reabre (al tocar el área, por ejemplo) y lo
                // escrito ya se veía. Otras terminaciones lo descartan.
                let keep_preedit = *reason == EndReason::FocusLost;
                let (had_preedit, text_changed) = {
                    let mut state = self.state.borrow_mut();
                    let had_preedit = state.preedit().is_some() && !keep_preedit;
                    let mark = state.begin_edit();
                    if *reason == EndReason::Suspended {
                        state.finish_composition_in_place();
                    }
                    if had_preedit {
                        state.clear_preedit();
                    }
                    (had_preedit, state.finish_edit(&mark))
                };
                tree.set_text_input_composing(self.ids.container, false);
                if had_preedit {
                    self.preferred_x.set(None);
                    self.cursor_affinity.set(None);
                    self.arm_reveal();
                    self.sync_visuals_impl(tree);
                }
                if text_changed {
                    let text = self.state.borrow().text().to_owned();
                    self.emit_change(tree, &text);
                }
                Disposition::Applied {
                    repaint: had_preedit,
                    text_changed,
                }
            }
            TextInputEvent::Command { op, shadow, .. } => {
                if !self.contains_all(tree) {
                    return self.close_broken_text_input(tree);
                }
                if !self.flags.editable.get() {
                    // Fail-closed: un editor ReadOnly no aplica comandos del
                    // protocolo, no muta el modelo y no emite `on_change`.
                    return Disposition::ResyncRequired;
                }
                let ime_enter_prefix = match op {
                    TextInputOp::CommitText { text } => {
                        split_terminal_line_break(text).map(|(prefix, _line_break)| prefix)
                    }
                    _ => None,
                };
                // Un comando que se cruzó con una edición local llega ya
                // transformado. Solo un Enter interceptado actúa sobre el
                // cursor vigente; los demás son texto con su lugar.
                let intercepted =
                    ime_enter_prefix.is_some() && self.on_enter_intercept.borrow().is_some();
                let rebased = tree.take_text_input_rebased().filter(|_| !intercepted);
                let key = match op {
                    _ if rebased.is_some() => None,
                    TextInputOp::CommitText { .. } if ime_enter_prefix.is_some() => {
                        Some(EngineKey::Enter)
                    }
                    TextInputOp::DeleteSurrounding {
                        before, after: 0, ..
                    } if *before > 0
                        && self.state.borrow().preedit().is_none()
                        && self.state.borrow().cursor() == 0
                        && self.state.borrow().selection().is_none()
                        && self.on_backspace_at_start.borrow().is_some() =>
                    {
                        Some(EngineKey::Backspace)
                    }
                    _ => None,
                };
                if let Some(key) = key {
                    // El atajo de bloque no debe saltarse la reconciliación
                    // op/shadow del protocolo. Se valida primero sobre una
                    // copia; si Java y Rust discrepan, no se dispara ningún
                    // callback y la sesión pide resync como en el camino normal.
                    let mut candidate = self.state.borrow().duplicate();
                    if matches!(
                        apply_text_input_op(&mut candidate, op, shadow),
                        ApplyOutcome::ResyncRequired
                    ) {
                        return Disposition::ResyncRequired;
                    }
                    let before = self.state.borrow().text().to_owned();
                    if key == EngineKey::Enter {
                        let commit_text = ime_enter_prefix.and_then(|prefix| {
                            let state = self.state.borrow();
                            ime_commit_prefix(&state, prefix)
                        });
                        if let Some(commit_text) = commit_text {
                            self.commit_ime_text(tree, &commit_text);
                            if !self.contains_all(tree) {
                                return self.close_broken_text_input(tree);
                            }
                        }
                    }
                    let info = KeyInfo {
                        key,
                        text: None,
                        modifiers: crate::keyboard::KeyModifiers::default(),
                    };
                    let _ = self.handle_key(tree, &info);
                    if !self.contains_all(tree) {
                        return self.close_broken_text_input(tree);
                    }
                    let text_changed = self.state.borrow().text() != before;
                    self.reassert_text_input_snapshot(tree);
                    return Disposition::Applied {
                        repaint: true,
                        text_changed,
                    };
                }
                // Los IME pueden mandar una acción de editor (por ejemplo
                // `Done`) en vez de `commitText("\n")`. El TextArea sigue sin
                // submit: solo un interceptor explícito la traduce a Enter.
                // Si devuelve false, `handle_key` inserta el salto normal; sin
                // interceptor se conserva el no-op histórico de la acción.
                if matches!(
                    op,
                    TextInputOp::PerformEditorAction {
                        action: TextInputAction::None
                            | TextInputAction::Done
                            | TextInputAction::Next
                    }
                ) && self.state.borrow().preedit().is_none()
                    && self.on_enter_intercept.borrow().is_some()
                {
                    let before = self.state.borrow().text().to_owned();
                    let info = KeyInfo {
                        key: EngineKey::Enter,
                        text: None,
                        modifiers: crate::keyboard::KeyModifiers::default(),
                    };
                    let _ = self.handle_key(tree, &info);
                    if !self.contains_all(tree) {
                        return self.close_broken_text_input(tree);
                    }
                    let text_changed = self.state.borrow().text() != before;
                    self.reassert_text_input_snapshot(tree);
                    return Disposition::Applied {
                        repaint: true,
                        text_changed,
                    };
                }
                // Gate D5: mientras hay un gesto táctil VIVO (long-press
                // pendiente, ARRASTRE DE TIRADOR con el dedo aún abajo o la UI
                // de selección ya desplegada tras `Ended`), un comando
                // puramente de estado IME (típicamente el `SetSelection`
                // colapsado que llega al materializarse el teclado) NO debe
                // desactivar el gesto ni aplicar su shadow: eso borraría
                // tiradores/pending/dragging/menú y pisaría la selección. Se
                // reafirma el snapshot canónico Rust→Java y se acepta sin
                // mutar ni repintar. Si el préstamo del gesto no está
                // disponible (reentrada), se falla cerrado al camino actual.
                let state_only_ime = op.is_ime_state_only_while_pending()
                    && self.touch_selection.try_borrow().is_ok_and(|selection| {
                        selection.is_active()
                            || selection.pending_long_press().is_some()
                            || selection.dragging().is_some()
                    });
                if state_only_ime {
                    self.reassert_text_input_snapshot(tree);
                    return Disposition::Applied {
                        repaint: false,
                        text_changed: false,
                    };
                }
                // Un comando del protocolo puede editar/confirmar: la UI
                // táctil se cierra antes de tocar el modelo. `EndSession` NO
                // limpia (el cambio de foco al menú termina la sesión antes
                // del blur y el menú debe sobrevivir hasta su click).
                self.deactivate_touch_selection(tree);
                if !self.contains_all(tree) {
                    return self.close_broken_text_input(tree);
                }
                let outcome = {
                    let mut state = self.state.borrow_mut();
                    match &rebased {
                        Some(edit) => edit.apply_to(&mut state),
                        None => apply_text_input_op(&mut state, op, shadow),
                    }
                };
                match outcome {
                    ApplyOutcome::Applied {
                        text_changed,
                        composing_changed: _,
                        repaint,
                    } => {
                        let composing = self.state.borrow().preedit().is_some();
                        tree.set_text_input_composing(self.ids.container, composing);
                        if repaint {
                            self.preferred_x.set(None);
                            self.cursor_affinity.set(None);
                            self.arm_reveal();
                            self.sync_visuals_impl(tree);
                        }
                        if text_changed {
                            let text = self.state.borrow().text().to_owned();
                            self.emit_change(tree, &text);
                        }
                        Disposition::Applied {
                            repaint,
                            text_changed,
                        }
                    }
                    ApplyOutcome::EditorAction(_action) => {
                        // `TextArea` no tiene submit: la acción no se traduce
                        // a Enter ni se presenta como confirmación.
                        Disposition::Applied {
                            repaint: false,
                            text_changed: false,
                        }
                    }
                    ApplyOutcome::ResyncRequired => Disposition::ResyncRequired,
                }
            }
        }
    }

    /// Arma un reveal de caret para el próximo `sync_after_layout`.
    ///
    /// Debe llamarse solo cuando una acción cambió caret/selección/
    /// composición o cuando la ruta pública [`Self::sync_visuals`] refleja una
    /// mutación externa. Pan, resize, IME avoidance y layouts de hermanos no
    /// deben armarlo.
    fn arm_reveal(&self) {
        self.reveal_pending.set(true);
        self.reveal_since.set(None);
        self.reveal_settle.set(None);
    }

    /// Muestra el caret al recibir el foco.
    ///
    /// Un frame paint-only no ejecutará el hook post-layout: con viewport y
    /// layout LIMPIO se consume ahora, y se repite solo si la app cambia el
    /// layout antes de pintar. Con layout ausente o sucio queda pendiente. Un
    /// scroll pedido después sobre un ancestro gana.
    fn reveal_on_focus(&self, tree: &mut WidgetTree) {
        if tree.focused() != Some(self.ids.container) {
            return;
        }
        self.arm_reveal();
        self.try_reveal_pending_now(tree);
        if !self.reveal_pending.get() {
            self.reveal_settle.set(Some(tree.settled_frames()));
        }
        self.reveal_since.set(Some(tree.scroll_request_serial()));
    }

    /// Arma el reveal de una selección CAMBIADA por una ruta táctil cuando el
    /// teclado virtual está visible.
    ///
    /// Con el IME visible el contrato W4 intenta mantener ambos extremos de la
    /// selección y [`SELECTION_REVEAL_MARGIN`] bajo el extremo inferior, sujeto
    /// al clamp de `scroll_max` (puede no reservarse completo en la última
    /// línea sin contenido desplazable debajo). Sin teclado visible es un
    /// no-op: la selección táctil v1 conserva su comportamiento y el reveal de
    /// caret sigue con el margen mínimo de 2 px.
    ///
    /// Reutiliza el pendiente existente: si el layout ya está limpio intenta
    /// consumirlo en el acto (mismo patrón que el foco); si está sucio lo deja
    /// para el siguiente hook post-layout. No publica snapshot, ActionMode ni
    /// `on_change`.
    fn arm_ime_selection_reveal(&self, tree: &mut WidgetTree) {
        if !tree.ime_keyboard_visible() {
            return;
        }
        let has_selection = self
            .state
            .borrow()
            .selection()
            .is_some_and(|(anchor, caret)| anchor != caret);
        if !has_selection {
            return;
        }
        self.arm_ime_reveal(tree);
    }

    /// Arma el reveal con el teclado visible sin exigir selección: cubre los
    /// cambios táctiles que colapsan la selección (el objetivo pasa a ser el
    /// caret activo con el margen de los tiradores).
    fn arm_ime_reveal(&self, tree: &mut WidgetTree) {
        if !tree.ime_keyboard_visible() {
            return;
        }
        self.arm_reveal();
        self.try_reveal_pending_now(tree);
    }

    /// Publica una mutación hecha FUERA del callback `apply` al protocolo:
    /// actualiza el flag de composición y encola/coalesce un snapshot. Es
    /// no-op si no hay sesión activa/enfocada (escritorio sin registro). NO
    /// decide si un `ImeEvent` legacy se aplica: eso ya ocurrió en la ruta de
    /// edición.
    fn publish_text_input_change(&self, tree: &mut WidgetTree) {
        if tree.text_input_focused() != Some(self.ids.container) {
            return;
        }
        self.reassert_text_input_snapshot(tree);
    }

    /// Reafirma el snapshot canónico Rust→Java SIN el gate de foco de
    /// [`Self::publish_text_input_change`].
    ///
    /// Dentro de un `apply` el registro está TOMADO, así que
    /// `text_input_focused` devuelve `None` aunque la sesión siga viva. El
    /// árbol sí conoce la sesión y `mark_text_input_changed` difiere el
    /// snapshot hasta salir del callback; ese es el camino del gate D5.
    fn reassert_text_input_snapshot(&self, tree: &mut WidgetTree) {
        let composing = self.state.borrow().preedit().is_some();
        tree.set_text_input_composing(self.ids.container, composing);
        tree.mark_text_input_changed(self.ids.container);
    }

    /// Afinidad del caret de PRESENTACIÓN: con preedit manda el cursor del
    /// IME (rango ordenado), así que se usa la afinidad default del layout en
    /// el índice de presentación. Sin preedit se conserva la afinidad lógica
    /// del cursor confirmado.
    fn affinity_for_view(&self, view: &EditorView, layout: &TextLayout) -> CaretAffinity {
        if view.preedit.is_some() {
            layout.default_caret_affinity(view.caret_char)
        } else {
            self.affinity_for(layout, view.caret_char)
        }
    }

    /// Estado de edición compartido (modo multilínea, índices de char).
    #[must_use]
    pub fn state(&self) -> Rc<RefCell<TextEditState>> {
        Rc::clone(&self.state)
    }

    /// Modo de altura vigente ([`TextAreaHeightMode::Fixed`] por default).
    #[must_use]
    pub fn height_mode(&self) -> TextAreaHeightMode {
        self.height_mode.get()
    }

    /// Cambia entre alto fijo, alto automático por contenido y alto automático
    /// acotado con scroll interno.
    ///
    /// * `Fixed`: restaura el alto, el `min_size.height`, el
    ///   `max_size.height` y el `align_self` originales del contenedor
    ///   (capturados al entrar en un modo automático) sin pisar el ancho ni el
    ///   resto del estilo vigente. El autoscroll Y vuelve a funcionar.
    /// * `Content`: guarda (solo al entrar desde `Fixed`) los estilos de
    ///   altura/alineación vigentes, pasa el contenedor a `height: auto` y le
    ///   da un mínimo de UNA línea (métrica del editor + paddings). El alto
    ///   real lo mide taffy en el siguiente `compute_layout`; este setter NO
    ///   escribe alturas numéricas desde el hook post-layout.
    /// * `Auto { min_height, max_height }`: igual que `Content` pero con
    ///   mínimo/máximo exteriores `BorderBox`, overflow vertical `Scroll`
    ///   (política por eje, sin enmascarar Y) y scroll interno cuando el
    ///   contenido excede el alto efectivo. El mínimo se eleva a una línea REAL
    ///   de la medición de texto más padding y borde; la normalización de
    ///   `NaN`, negativos, `±inf` y `min > max` se aplica antes de escribir.
    ///
    /// El scroll de este componente es solo Y (eje X enmascarado), así que
    /// todos los modos dejan `scroll_max[0] == 0`; en `Content` el offset es
    /// siempre `[0, 0]`. Idempotente por igualdad de modo normalizado. No-op
    /// tras el dismount.
    pub fn set_height_mode(&self, tree: &mut WidgetTree, mode: TextAreaHeightMode) {
        if !tree.contains(self.ids.container) {
            return;
        }
        let previous = self.height_mode.get();
        // Normaliza `Auto` con la métrica REAL de línea antes de comparar y
        // publicar: el valor guardado es el efectivo, no el crudo.
        let mode = match mode {
            TextAreaHeightMode::Auto {
                min_height,
                max_height,
            } => {
                let line_min = self.auto_one_line_height(tree);
                let min_height = normalize_auto_min(min_height, line_min);
                TextAreaHeightMode::Auto {
                    min_height,
                    max_height: normalize_auto_max(max_height, min_height),
                }
            }
            other => other,
        };
        if self.height_mode.get() == mode {
            return;
        }
        // Partir del estilo VIGENTE conserva width, padding, overflow, etc.;
        // solo se tocan las propiedades de altura/alineación del contrato.
        let mut style = tree.style(self.ids.container).clone();
        match mode {
            TextAreaHeightMode::Fixed => {
                let restore = *self.height_restore.borrow();
                style.size.height = restore.height;
                style.min_size.height = restore.min_height;
                style.max_size.height = restore.max_height;
                style.align_self = restore.align_self;
            }
            TextAreaHeightMode::Content => {
                // Solo se captura el estilo ORIGINAL al salir de `Fixed`: una
                // transición entre modos automáticos no debe pisar el snapshot
                // que restaurará `Fixed`.
                if previous == TextAreaHeightMode::Fixed {
                    *self.height_restore.borrow_mut() = HeightStyles {
                        height: style.size.height,
                        min_height: style.min_size.height,
                        max_height: style.max_size.height,
                        align_self: style.align_self,
                    };
                }
                let restore = *self.height_restore.borrow();
                style.size.height = auto();
                style.min_size.height = length(self.content_min_height());
                style.max_size.height = restore.max_height;
                // Sin esto, un padre flex en fila con el `align-items:
                // stretch` normal estiraría el alto AUTO y `Content` nunca
                // encogería. Se restaura junto con la altura al volver a
                // `Fixed`, así que la alineación fija no cambia.
                style.align_self = Some(AlignItems::START);
            }
            TextAreaHeightMode::Auto {
                min_height,
                max_height,
            } => {
                if previous == TextAreaHeightMode::Fixed {
                    *self.height_restore.borrow_mut() = HeightStyles {
                        height: style.size.height,
                        min_height: style.min_size.height,
                        max_height: style.max_size.height,
                        align_self: style.align_self,
                    };
                }
                style.size.height = auto();
                // `min_size` explícito (nunca 0): evita el mínimo automático 0
                // de los contenedores de scroll y garantiza al menos una línea.
                style.min_size.height = length(min_height);
                style.max_size.height = match max_height {
                    Some(max) => length(max),
                    None => auto(),
                };
                style.align_self = Some(AlignItems::START);
            }
        }
        tree.set_style(self.ids.container, style);
        // Publicar el modo ANTES de tocar ejes/offset: un handler de scroll
        // reentrante debe ver el modo y el estilo nuevos.
        self.height_mode.set(mode);
        // En `Auto` el overflow vertical es `Scroll` vía la política por eje
        // (única fuente); el horizontal conserva el modo vigente. `Content` y
        // `Fixed` no cambian el overflow, como antes.
        if matches!(mode, TextAreaHeightMode::Auto { .. }) {
            let current = tree
                .scroll_policy(self.ids.container)
                .unwrap_or(ScrollPolicy::VERTICAL);
            tree.set_scroll_policy(
                self.ids.container,
                ScrollPolicy {
                    horizontal: current.horizontal,
                    vertical: ScrollMode::Auto,
                },
            );
            // `set_scroll_policy` puede CLAMPEAR el offset y disparar
            // `on_scroll`; el callback puede matar el subárbol.
            if !self.contains_all(tree) {
                return;
            }
        }
        // El eje X está SIEMPRE deshabilitado; Y se habilita en `Fixed` y en
        // `Auto` (scroll interno), y se enmascara solo en `Content`. Así
        // `Content` no puede recibir un scroll Y transitorio entre el cambio
        // de modo y el siguiente compute (su alto auto debe contener todo).
        let axes = match mode {
            TextAreaHeightMode::Content => [false, false],
            TextAreaHeightMode::Fixed | TextAreaHeightMode::Auto { .. } => [false, true],
        };
        tree.set_scroll_axes(self.ids.container, axes);
        // `set_scroll_axes` puede CLAMPEAR el offset y disparar `on_scroll`.
        // Ese callback puede haber eliminado el contenedor o un descendiente:
        // no volver a tocar ids antes de revalidar.
        if !self.contains_all(tree) {
            // El subárbol murió en el callback. El modo ya quedó publicado,
            // pero todas las entradas del componente comprueban `contains`;
            // no hay más usos válidos que puedan observar ese estado.
            return;
        }

        // El cambio de modo modifica el viewport: en Content no hay scroll (Y)
        // y en todos los modos X queda a 0. Se aplica ya, no solo en el hook.
        let offset = tree.scroll_offset(self.ids.container);
        let target = match mode {
            TextAreaHeightMode::Content => [0.0, 0.0],
            TextAreaHeightMode::Fixed | TextAreaHeightMode::Auto { .. } => [0.0, offset[1]],
        };
        tree.set_scroll_offset(self.ids.container, target);
        // Segundo punto con callback (`on_scroll`): el widget puede morir en
        // la propia llamada. Revalidar antes de `sync_visuals` (que también
        // tiene su guard, pero no se debe entrar con ids muertos).
        if !self.contains_all(tree) {
            return;
        }
        self.sync_visuals_impl(tree);
    }

    /// Alto mínimo de UNA línea en `Content`: métrica del editor
    /// (`font_size + 4.0`, la misma del fallback del caret) más el padding
    /// vertical del content. El `Style` es border-box, así que este valor es
    /// directamente el `min_size.height` del contenedor.
    fn content_min_height(&self) -> f32 {
        (2.0 * self.visuals.vertical_padding.get() + (self.visuals.font_size.get() + 4.0).max(1.0))
            .max(1.0)
    }

    /// Alto mínimo exterior (`BorderBox`) de UNA línea en `Auto`: la altura de
    /// línea REAL de la medición de texto (parley, `LineHeight::NORMAL`, misma
    /// fuente/estilo que el nodo de texto) más el padding vertical y el borde
    /// resuelto del contenedor.
    fn auto_one_line_height(&self, tree: &mut WidgetTree) -> f32 {
        let line_height = self.measured_line_height(tree);
        let border = self.container_border_height(tree);
        (2.0 * self.visuals.vertical_padding.get() + line_height + border).max(1.0)
    }

    /// Altura de línea REAL del layout de texto vigente. Si el texto está
    /// vacío (la medición devuelve 0×0), mide una sonda de una línea con la
    /// MISMA fuente/estilo que el nodo de texto; sin medición válida, cae al
    /// fallback histórico `font_size + 4.0`.
    fn measured_line_height(&self, tree: &mut WidgetTree) -> f32 {
        let text = self.state.borrow().text().to_owned();
        let layout = self.compute_text_layout(tree, &text, ShapingText::Confirmed);
        let line_height = if layout.line_count() > 0 && layout.height() > 0.0 {
            layout.height() / layout.line_count() as f32
        } else {
            let style = TextStyle {
                font_size: self.visuals.font_size.get(),
                family: None,
                weight: self.visuals.font_weight.get(),
            };
            let options = self.visuals.text_options.get();
            let probe = if has_extended_layout_options(options) {
                tree.text_system_mut().layout_text_with_options(
                    "A",
                    &style,
                    None,
                    WRAP_ANYWHERE,
                    0.0,
                    options,
                )
            } else {
                tree.text_system_mut()
                    .layout_text_with_wrap("A", &style, None, WRAP_ANYWHERE)
            };
            if probe.line_count() > 0 && probe.height() > 0.0 {
                probe.height() / probe.line_count() as f32
            } else {
                0.0
            }
        };
        if line_height.is_finite() && line_height > 0.0 {
            line_height
        } else {
            (self.visuals.font_size.get() + 4.0).max(1.0)
        }
    }

    /// Grosor vertical resuelto del borde del contenedor (suma de lados), o
    /// el de las opts mientras no hay layout.
    fn container_border_height(&self, tree: &WidgetTree) -> f32 {
        tree.layout(self.ids.container)
            .map(|layout| (layout.border.top + layout.border.bottom).max(0.0))
            .unwrap_or(self.visuals.border_width * 2.0)
    }

    /// Texto actual.
    #[must_use]
    pub fn text(&self) -> String {
        self.state.borrow().text().to_owned()
    }

    /// Placeholder vigente (vacío = sin placeholder).
    #[must_use]
    pub fn placeholder(&self) -> String {
        self.visuals.placeholder.borrow().clone()
    }

    /// Sustituye el placeholder y refresca las visuales. No emite
    /// `on_change`, no toca el caret ni la revisión.
    pub fn set_placeholder(&self, tree: &mut WidgetTree, placeholder: &str) {
        *self.visuals.placeholder.borrow_mut() = placeholder.to_owned();
        self.sync_visuals_impl(tree);
    }

    /// Sustituye el color del placeholder y refresca las visuales.
    pub fn set_placeholder_color(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        self.visuals.placeholder_color.set(color);
        self.sync_visuals_impl(tree);
    }

    /// Fija peso, interlineado y alineación horizontal del texto, el
    /// placeholder, caret, selección e hit-testing.
    pub fn set_text_style(
        &self,
        tree: &mut WidgetTree,
        weight: Option<f32>,
        mut options: TextLayoutOptions,
    ) {
        options.wrap = true;
        options = options.sanitized();
        if self.visuals.font_weight.get() == weight && self.visuals.text_options.get() == options {
            return;
        }
        let had_extended_options = has_extended_layout_options(self.visuals.text_options.get());
        let has_extended_options = has_extended_layout_options(options);
        self.visuals.font_weight.set(weight);
        self.visuals.text_options.set(options);
        if has_extended_options || had_extended_options {
            let tree_options = if has_extended_options {
                options
            } else {
                TextLayoutOptions::default()
            };
            if tree.contains(self.ids.text) {
                tree.set_text_layout_options(self.ids.text, tree_options);
            }
            if tree.contains(self.ids.placeholder) {
                tree.set_text_layout_options(self.ids.placeholder, tree_options);
            }
        }
        self.sync_visuals_impl(tree);
    }

    /// Sustituye el fondo del área sin foco y con foco por el mismo color.
    pub fn set_background(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        self.set_backgrounds(tree, color, color);
    }

    /// Sustituye el color del texto confirmado y de sus decoraciones.
    pub fn set_text_color(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        if self.visuals.text_color.get() == color {
            return;
        }
        self.visuals.text_color.set(color);
        self.sync_visuals_impl(tree);
    }

    /// Restaura el color de texto definido por las opciones de montaje.
    pub fn reset_text_color(&self, tree: &mut WidgetTree) {
        self.set_text_color(tree, self.visuals.default_text_color);
    }

    /// Sustituye el tamaño de fuente sin remontar el área.
    pub fn set_font_size(&self, tree: &mut WidgetTree, font_size: f32) {
        let font_size = sanitize_positive(font_size, 1.0);
        if self.visuals.font_size.get() == font_size {
            return;
        }
        self.visuals.font_size.set(font_size);
        self.sync_visuals_impl(tree);
    }

    /// Restaura el tamaño de fuente definido por las opciones de montaje.
    pub fn reset_font_size(&self, tree: &mut WidgetTree) {
        self.set_font_size(tree, self.visuals.default_font_size);
    }

    /// Cambia el padding interior y actualiza wrapping, caret, selección,
    /// placeholder y geometría de scroll.
    pub fn set_padding(&self, tree: &mut WidgetTree, horizontal: f32, vertical: f32) {
        let horizontal = sanitize_non_negative(horizontal);
        let vertical = sanitize_non_negative(vertical);
        if self.visuals.horizontal_padding.get() == horizontal
            && self.visuals.vertical_padding.get() == vertical
        {
            return;
        }
        self.visuals.horizontal_padding.set(horizontal);
        self.visuals.vertical_padding.set(vertical);
        let mut style = tree.style(self.ids.content).clone();
        style.padding.left = length(horizontal);
        style.padding.right = length(horizontal);
        style.padding.top = length(vertical);
        style.padding.bottom = length(vertical);
        tree.set_style(self.ids.content, style);
        self.sync_visuals_impl(tree);

        match self.height_mode.get() {
            TextAreaHeightMode::Content => {
                let mut style = tree.style(self.ids.container).clone();
                style.min_size.height = length(self.content_min_height());
                tree.set_style(self.ids.container, style);
            }
            mode @ TextAreaHeightMode::Auto { .. } => self.set_height_mode(tree, mode),
            TextAreaHeightMode::Fixed => {}
        }
    }

    /// Restaura los paddings configurados al montar el área.
    pub fn reset_padding(&self, tree: &mut WidgetTree) {
        self.set_padding(
            tree,
            self.visuals.default_horizontal_padding,
            self.visuals.default_vertical_padding,
        );
    }

    /// Sustituye los fondos de los estados sin foco y con foco.
    pub fn set_backgrounds(
        &self,
        tree: &mut WidgetTree,
        background: [f32; 4],
        background_focused: [f32; 4],
    ) {
        if self.visuals.background.get() == background
            && self.visuals.background_focused.get() == background_focused
        {
            return;
        }
        self.visuals.background.set(background);
        self.visuals.background_focused.set(background_focused);
        self.sync_visuals_impl(tree);
    }

    /// Restaura los fondos definidos por las opciones de montaje.
    pub fn reset_background(&self, tree: &mut WidgetTree) {
        self.set_backgrounds(
            tree,
            self.visuals.default_background,
            self.visuals.default_background_focused,
        );
    }

    /// Instala o sustituye un interceptor de Enter. `true` consume la tecla;
    /// `false` conserva el comportamiento multilínea normal.
    pub fn set_on_enter_intercept(&self, handler: Option<EnterInterceptor>) {
        *self.on_enter_intercept.borrow_mut() = handler;
    }

    /// Instala o sustituye el callback de Backspace en el inicio del texto.
    pub fn set_on_backspace_at_start(&self, handler: Option<BackspaceAtStartHandler>) {
        *self.on_backspace_at_start.borrow_mut() = handler;
    }

    /// Afinidad del cursor para `layout`: la guardada si corresponde al índice
    /// actual; si el estado se mutó externamente, la default determinista del
    /// layout (inicio de línea → Downstream, resto → Upstream).
    fn affinity_for(&self, layout: &TextLayout, cursor: usize) -> CaretAffinity {
        match self.cursor_affinity.get() {
            Some((index, affinity)) if index == cursor => affinity,
            _ => layout.default_caret_affinity(cursor),
        }
    }

    /// Aplica cursor + afinidad explícita (con `extend` de selección).
    fn set_cursor_with_affinity(&self, char_index: usize, affinity: CaretAffinity, extend: bool) {
        let cursor = {
            let mut state = self.state.borrow_mut();
            state.set_cursor_at_char_extend(char_index, extend);
            state.cursor()
        };
        self.cursor_affinity.set(Some((cursor, affinity)));
    }

    /// Escribe la afinidad elegida por la OPERACIÓN para el cursor actual.
    /// No decide política por sí sola: la operación (navegación, inserción,
    /// colapso, Delete) calcula qué afinidad corresponde.
    fn set_affinity(&self, affinity: CaretAffinity) {
        let cursor = self.state.borrow().cursor();
        self.cursor_affinity.set(Some((cursor, affinity)));
    }

    /// Afinidad de una navegación horizontal/resultado de selección que no
    /// inserta texto: si el cursor cae en el inicio de una línea visual
    /// (incluye 0) → Downstream; si cae dentro → Upstream. Usa el layout del
    /// texto ACTUAL (no fuerza re-layout del árbol).
    fn navigation_affinity(&self, tree: &mut WidgetTree) -> CaretAffinity {
        let (text, cursor) = {
            let state = self.state.borrow();
            (state.text().to_owned(), state.cursor())
        };
        let layout = self.compute_text_layout(tree, &text, ShapingText::Confirmed);
        if cursor == 0 || layout.default_caret_affinity(cursor) == CaretAffinity::Downstream {
            CaretAffinity::Downstream
        } else {
            CaretAffinity::Upstream
        }
    }

    /// Afinidad al colapsar una selección: el caret queda en `start_char` del
    /// rango (texto previo sin cambios). Si ese índice era inicio de línea
    /// visual → Downstream; si no → Upstream.
    fn collapse_affinity(
        &self,
        tree: &mut WidgetTree,
        before_text: &str,
        start_char: usize,
    ) -> CaretAffinity {
        let layout = {
            let style = TextStyle {
                font_size: self.visuals.font_size.get(),
                family: None,
                weight: self.visuals.font_weight.get(),
            };
            let width = text_width(tree, &self.ids, &self.visuals);
            let options = self.visuals.text_options.get();
            let layout = if has_extended_layout_options(options) {
                tree.text_system_mut().layout_text_with_options(
                    before_text,
                    &style,
                    Some(width.max(1.0)),
                    WRAP_ANYWHERE,
                    0.0,
                    options,
                )
            } else {
                tree.text_system_mut().layout_text_with_wrap(
                    before_text,
                    &style,
                    Some(width.max(1.0)),
                    WRAP_ANYWHERE,
                )
            };
            Rc::new(layout)
        };
        if start_char == 0 || layout.default_caret_affinity(start_char) == CaretAffinity::Downstream
        {
            CaretAffinity::Downstream
        } else {
            CaretAffinity::Upstream
        }
    }

    /// Afinidad tras insertar `inserted` (texto ya aplicado al estado).
    ///
    /// * Un salto final (`\n`/`\r`) o cursor 0 → Downstream (nueva línea).
    /// * Inserción no vacía normal → Upstream (se adhiere al clúster insertado).
    /// * Inserción vacía que colapsó una selección → afinidad del inicio de
    ///   esa selección (Downstream si era frontera de línea).
    fn affinity_after_insert(
        &self,
        tree: &mut WidgetTree,
        before_text: &str,
        before_selection: Option<(usize, usize)>,
        inserted: &str,
    ) -> CaretAffinity {
        if inserted.is_empty()
            && let Some((start, _)) = before_selection
        {
            return self.collapse_affinity(tree, before_text, start);
        }
        let cursor = self.state.borrow().cursor();
        if cursor == 0 || inserted.ends_with('\n') || inserted.ends_with('\r') {
            CaretAffinity::Downstream
        } else {
            CaretAffinity::Upstream
        }
    }

    /// Reemplaza TODO el texto (cursor al final) como una edición. Normaliza
    /// CRLF/CR a LF por la misma ruta que el tecleo y dispara `on_change` si
    /// el texto cambió. No-op si el id ya no está vivo.
    pub fn set_value(&self, tree: &mut WidgetTree, value: &str) {
        if !tree.contains(self.ids.container) {
            return;
        }
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        let mark = self.state.borrow_mut().begin_edit();
        {
            let mut state = self.state.borrow_mut();
            // Reemplazo programático = nueva edición: descartar cualquier
            // composición IME en curso para no mezclarla con el valor.
            state.clear_preedit();
            state.select_all();
            state.insert_str(value);
        }
        let changed = self.state.borrow_mut().finish_edit(&mark);
        self.preferred_x.set(None);
        let cursor = self.state.borrow().cursor();
        let ends_with_newline = self.state.borrow().text().ends_with('\n');
        let affinity = if cursor == 0 || ends_with_newline {
            CaretAffinity::Downstream
        } else {
            CaretAffinity::Upstream
        };
        self.set_affinity(affinity);
        self.arm_reveal();
        self.sync_visuals_impl(tree);
        if changed {
            let after = self.state.borrow().text().to_owned();
            self.emit_change(tree, &after);
        }
        // `set_value` siempre deja un estado nuevo de presentación (aunque el
        // texto sea idéntico, el cursor va al final y el preedit se descarta):
        // el protocolo Android necesita el snapshot y el flag de composición.
        self.publish_text_input_change(tree);
    }

    /// Selección activa como `(anchor, cursor)` en **chars**, o `None` sin
    /// selección.
    ///
    /// A diferencia de [`Self::selection_range`], conserva la **dirección**:
    /// `anchor > cursor` es una selección inversa. Los índices son de char y
    /// están en frontera de grafema.
    #[must_use]
    pub fn selection(&self) -> Option<(usize, usize)> {
        let state = self.state.borrow();
        let (anchor, cursor) = state.anchored_selection();
        (anchor != cursor).then_some((anchor, cursor))
    }

    /// Selección activa como rango **ordenado** `start..end` en chars, o `None`
    /// sin selección.
    #[must_use]
    pub fn selection_range(&self) -> Option<Range<usize>> {
        self.selection().map(|(anchor, cursor)| {
            let start = anchor.min(cursor);
            let end = anchor.max(cursor);
            start..end
        })
    }

    /// Posición del caret como índice de **char** (`0..=len`).
    #[must_use]
    pub fn caret(&self) -> usize {
        self.state.borrow().cursor()
    }

    /// Fija ancla y caret en índices de **char** y refresca las visuales.
    ///
    /// Los índices se **clampan** a `[0, len]` y se ajustan a **frontera de
    /// grafema** (retroceden al inicio del clúster que los contiene). La
    /// dirección se preserva: `anchor > cursor` deja una selección inversa.
    /// Cancela cualquier composición activa sin materializar su preedit y **no
    /// emite `on_change`** (el texto confirmado no cambia). `state()` es la API
    /// de bajo nivel: sus mutaciones no sincronizan ni notifican.
    pub fn set_selection(&self, tree: &mut WidgetTree, anchor: usize, cursor: usize) {
        if !self.contains_all(tree) {
            return;
        }
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.set_selection(anchor, cursor);
        }
        self.preferred_x.set(None);
        let affinity = self.navigation_affinity(tree);
        self.set_affinity(affinity);
        self.sync_visuals_impl(tree);
        self.publish_text_input_change(tree);
        self.arm_reveal();
    }

    /// Reemplaza el texto y fija el caret en una sola llamada de aplicación.
    /// Emite como máximo un `on_change` por el cambio de texto.
    pub fn set_text_and_caret(&self, tree: &mut WidgetTree, value: &str, caret: usize) {
        self.set_value(tree, value);
        self.set_caret(tree, caret);
    }

    /// Reemplaza el texto y fija una selección dirigida `(anchor, cursor)`.
    /// Emite como máximo un `on_change` por el cambio de texto.
    pub fn set_text_and_selection(
        &self,
        tree: &mut WidgetTree,
        value: &str,
        anchor: usize,
        cursor: usize,
    ) {
        self.set_value(tree, value);
        self.set_selection(tree, anchor, cursor);
    }

    /// Coloca el caret en `pos` (índice de **char**) y limpia la selección.
    ///
    /// `pos` se **clampa** a `[0, len]` y se ajusta a **frontera de grafema**.
    /// Cancela la composición activa y **no emite `on_change`**. No toca el
    /// foco.
    pub fn set_caret(&self, tree: &mut WidgetTree, pos: usize) {
        self.set_selection(tree, pos, pos);
    }

    /// Selecciona todo el texto (ancla en 0, caret al final).
    ///
    /// Con texto vacío no hay selección. Cancela la composición y no emite
    /// `on_change`.
    pub fn select_all(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            return;
        }
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.select_all();
        }
        self.preferred_x.set(None);
        let affinity = self.navigation_affinity(tree);
        self.set_affinity(affinity);
        self.sync_visuals_impl(tree);
        self.publish_text_input_change(tree);
        self.arm_reveal();
    }

    /// Quita la selección conservando la posición del caret.
    ///
    /// Cancela la composición activa y no emite `on_change`.
    pub fn clear_selection(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            return;
        }
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.deselect();
        }
        self.preferred_x.set(None);
        let affinity = self.navigation_affinity(tree);
        self.set_affinity(affinity);
        self.sync_visuals_impl(tree);
        self.publish_text_input_change(tree);
        self.arm_reveal();
    }

    /// Inserta `text` como operación **programática**: reemplaza la selección o
    /// inserta en el caret.
    ///
    /// * Permitida en **ReadOnly** y **Disabled** (no es una acción de usuario).
    /// * Multilínea: conserva `\n` y normaliza CRLF/CR a LF (misma
    ///   normalización que [`Self::set_value`]).
    /// * Cancela la composición activa antes de editar (sin preedit en el
    ///   valor) y emite `on_change` **una sola vez** si el resultado neto
    ///   cambió el texto.
    pub fn insert_text(&self, tree: &mut WidgetTree, text: &str) {
        if !self.contains_all(tree) {
            return;
        }
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        let (before, before_selection) = {
            let state = self.state.borrow();
            (state.text().to_owned(), state.selection())
        };
        let mark = self.state.borrow_mut().begin_edit();
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.insert_str(text);
        }
        self.preferred_x.set(None);
        let changed = self.state.borrow_mut().finish_edit(&mark);
        if changed {
            let affinity = self.affinity_after_insert(tree, &before, before_selection, text);
            self.set_affinity(affinity);
        }
        self.sync_visuals_impl(tree);
        if changed {
            let after = self.state.borrow().text().to_owned();
            tree.notify_change(self.ids.container, after);
        }
        self.publish_text_input_change(tree);
        self.arm_reveal();
    }

    /// Copia la selección al portapapeles como acción de **usuario**.
    ///
    /// Respeta los estados: ReadOnly permite copiar; Disabled no hace nada.
    /// Reutiliza el camino de clipboard del editor
    /// (`SelectionAction::Copy` → `handle_key`). No emite `on_change` (el texto
    /// no cambia). Devuelve si la acción se ejecutó.
    pub fn copy(&self, tree: &mut WidgetTree) -> bool {
        self.clipboard_action(tree, SelectionAction::Copy)
    }

    /// Corta la selección al portapapeles como acción de **usuario**.
    ///
    /// Respeta los estados: ReadOnly y Disabled no hacen nada. Reutiliza el
    /// camino de clipboard existente y emite `on_change` una sola vez si el
    /// texto cambió. Devuelve si la acción se ejecutó.
    pub fn cut(&self, tree: &mut WidgetTree) -> bool {
        self.clipboard_action(tree, SelectionAction::Cut)
    }

    /// Pega el portapapeles como acción de **usuario**.
    ///
    /// Respeta los estados: ReadOnly y Disabled no hacen nada. Reutiliza el
    /// camino de clipboard existente, reemplaza la selección y emite
    /// `on_change` una sola vez si el texto cambió. Devuelve si la acción se
    /// aceptó (un portapapeles vacío o ausente consume la intención).
    pub fn paste(&self, tree: &mut WidgetTree) -> bool {
        self.clipboard_action(tree, SelectionAction::Paste)
    }

    /// Ejecuta una acción de clipboard de usuario por el MISMO camino que el
    /// teclado. Disabled bloquea todo; ReadOnly deja pasar solo `Copy` (lo
    /// decide `handle_key`). Cancela la composición activa sin confirmarla
    /// antes de operar.
    fn clipboard_action(&self, tree: &mut WidgetTree, action: SelectionAction) -> bool {
        if !self.contains_all(tree) || !self.flags.enabled.get() {
            return false;
        }
        if self.state.borrow().preedit().is_some() {
            self.cancel_composition(tree);
            if !self.contains_all(tree) {
                return false;
            }
        }
        self.handle_key(tree, &action.key_info())
    }

    /// Cambia el estado editable compartido (default `true`).
    ///
    /// Contrato de **ReadOnly** (`editable = false` con `enabled`):
    ///
    /// * conserva foco y navegación por Tab; permite selección (ratón,
    ///   teclado y táctil) y copiar;
    /// * NO permite edición interactiva (teclas que editan, pegar, cortar,
    ///   borrar, preedit/commit IME ni comandos de texto Android) ni activa el
    ///   IME/teclado virtual; `Enter` NO inserta salto;
    /// * al pasar a `false` cancela la composición en curso SIN `on_change`,
    ///   desactiva el gesto táctil, FINALIZA la sesión de entrada de texto y
    ///   apaga [`WidgetTree::ime_active`] si apuntaba a esta área;
    /// * al volver a `true` restaura la capacidad: si sigue enfocada y
    ///   habilitada, reabre la sesión y pide el IME.
    ///
    /// La escritura programática ([`Self::set_value`]) sigue funcionando.
    pub fn set_editable(&self, tree: &mut WidgetTree, editable: bool) {
        let changed = self.flags.editable.get() != editable;
        self.flags.editable.set(editable);
        if !tree.contains(self.ids.container) {
            return;
        }
        if !editable {
            self.clear_touch_selection(tree, true);
            self.cancel_composition(tree);
        }
        if changed {
            self.sync_text_input_capability(tree);
        } else if !editable {
            tree.set_text_input_enabled(self.ids.container, false);
        }
    }

    /// ¿El área admite edición interactiva? `true` en ReadOnly (solo cambia
    /// cuando [`Self::set_editable`] lo modifica).
    #[must_use]
    pub fn is_editable(&self) -> bool {
        self.flags.editable.get()
    }

    /// ¿El área está habilitada para interacción?
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.flags.enabled.get()
    }

    /// Cambia la política de interacción propia del editor (default `true`).
    ///
    /// Contrato de **Disabled** (`enabled = false`):
    ///
    /// * la [`FocusPolicy`] vigente se guarda en el ÁRBOL SOLO en el primer
    ///   `false` (lock idempotente) y el contenedor pasa a
    ///   [`FocusPolicy::NONE`]: sin foco programático, por puntero ni por Tab;
    ///   si el foco era de esta área lo LIBERA;
    /// * no edita, no selecciona de forma interactiva ni abre menú/gesto;
    /// * cancela composición y FINALIZA la sesión de entrada de texto,
    ///   apagando también [`WidgetTree::ime_active`];
    /// * al volver a `true` restaura la política guardada en el árbol y la
    ///   limpia; **NO** re-enfoca ni toca `editable`.
    ///
    /// Es independiente de [`Self::set_editable`].
    pub fn set_enabled(&self, tree: &mut WidgetTree, enabled: bool) {
        let changed = self.flags.enabled.get() != enabled;
        self.flags.enabled.set(enabled);
        if !tree.contains(self.ids.container) {
            return;
        }
        if !enabled {
            // Lock idempotente en el árbol: la segunda llamada no pisa la
            // política original guardada.
            tree.lock_focus_policy(self.ids.container);
            self.clear_touch_selection(tree, true);
            self.cancel_composition(tree);
            if tree.focused() == Some(self.ids.container) {
                tree.set_focus(None);
            }
            tree.set_text_input_enabled(self.ids.container, false);
        } else if changed {
            tree.unlock_focus_policy(self.ids.container);
            self.sync_text_input_capability(tree);
        }
    }

    /// Ajusta la [`FocusPolicy`] del contenedor delegando en el árbol.
    ///
    /// Con el editor habilitado se aplica de inmediato. Deshabilitado el árbol
    /// mantiene la efectiva en [`FocusPolicy::NONE`] y actualiza la política
    /// guardada, que se aplicará al rehabilitar. Por eso también un
    /// `tree.set_focus_policy`/`set_focusable` directo durante Disabled
    /// actualiza la política a restaurar (no devuelve el foco).
    pub fn set_focus_policy(&self, tree: &mut WidgetTree, policy: FocusPolicy) {
        if tree.contains(self.ids.container) {
            tree.set_focus_policy(self.ids.container, policy);
        }
    }

    /// Aplica la capacidad de entrada de texto derivada de `editable` +
    /// `enabled`: cierra sesión/composición cuando no es capaz y, si vuelve a
    /// serlo estando enfocada, pide IME y reabre la sesión.
    fn sync_text_input_capability(&self, tree: &mut WidgetTree) {
        let capable = self.flags.editable.get() && self.flags.enabled.get();
        if !capable {
            self.clear_touch_selection(tree, true);
            self.cancel_composition(tree);
        }
        tree.set_text_input_enabled(self.ids.container, capable);
        if capable && tree.focused() == Some(self.ids.container) {
            // El árbol reenciende `ime_active`; solo se reabre la sesión si
            // aún no existe.
            if tree.text_input_session().is_none() {
                let _ = tree.refresh_text_input_session();
            }
        }
    }

    /// Cancela la composición IME (preedit) sin insertar texto confirmado y
    /// sin emitir `on_change`. Re-sincroniza visuales y publica el snapshot.
    fn cancel_composition(&self, tree: &mut WidgetTree) {
        self.state.borrow_mut().clear_preedit();
        self.sync_visuals(tree);
    }

    /// Desactiva el gesto táctil y, opcionalmente, colapsa la selección del
    /// modelo. No re-sincroniza: el llamador decide la publicación final.
    fn clear_touch_selection(&self, tree: &mut WidgetTree, deselect: bool) {
        self.deactivate_touch_selection(tree);
        if deselect {
            self.state.borrow_mut().deselect();
        }
    }

    /// Lleva el foco al área. El árbol activa el IME automáticamente al
    /// enfocar; si el foco CAMBIA, su sincronización re-sincroniza caret/fondo
    /// (no se shapea dos veces). No-op tras el dismount.
    pub fn focus(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        tree.set_focus(Some(self.ids.container));
        self.preferred_x.set(None);
    }

    /// Procesa la pérdida de foco del área. Es la MISMA ruta que instala
    /// [`TextArea::new`] en `on_blur`; se expone para consumidores que
    /// gestionen el foco fuera del árbol (p. ej. un wrapper que quiera
    /// desmontar el editor de forma explícita).
    ///
    /// * Si el foco se movió al MENÚ de selección (contrato H2 del núcleo
    ///   `text_selection`), la selección, los tiradores y el menú se
    ///   CONSERVAN: el click del item todavía está por llegar. Solo se apaga
    ///   la intención de IME y se repinta el estado sin foco.
    /// * Si el foco se fue de verdad, desactiva la UI táctil (menú, watcher y
    ///   tiradores), DESELECCIONA y confirma el preedit. Si cambia el texto
    ///   confirmado, emite `on_change` una vez antes de continuar con el nuevo
    ///   foco; publica el snapshot final una vez y no arma reveal de caret.
    ///
    /// Idempotente y tolerante a ids muertos: con el contenedor ya desmontado
    /// solo retira menú/tiradores vivos con guards de liveness (los ids stale
    /// son no-op).
    pub fn handle_blur(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            // Subárbol ya desmontado: al menos retira menú/tiradores vivos con
            // guards de liveness (ids stale = no-op).
            self.deactivate_touch_selection(tree);
            return;
        }
        let focus_inside_menu = self
            .touch_selection
            .try_borrow()
            .is_ok_and(|selection| selection.is_focus_inside(tree));
        self.preferred_x.set(None);
        self.reveal_pending.set(false);
        if focus_inside_menu {
            if self.contains_all(tree) {
                self.sync_visuals_impl(tree);
            } else {
                self.deactivate_touch_selection(tree);
            }
            return;
        }

        let mark = self.state.borrow_mut().begin_edit();
        let (had_preedit, preedit, had_selection) = {
            let mut state = self.state.borrow_mut();
            let had_preedit = state.preedit().is_some();
            // La composición de Android se confirma sin mover el caret.
            state.finish_composition_in_place();
            let preedit = state.preedit().map(|preedit| preedit.text.clone());
            let had_selection = state.selection().is_some();
            state.deselect();
            (had_preedit, preedit, had_selection)
        };
        if let Some(preedit) = preedit {
            self.state.borrow_mut().commit_preedit(preedit);
        }
        let changed = self.state.borrow_mut().finish_edit(&mark);
        tree.set_text_input_composing(self.ids.container, false);
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        if had_preedit || had_selection {
            self.cursor_affinity.set(None);
        }
        self.sync_visuals_impl(tree);
        if changed {
            let text = self.state.borrow().text().to_owned();
            self.emit_change(tree, &text);
        }
        self.publish_text_input_change(tree);
    }

    /// Reemplaza (o quita, con `None`) el callback de cambio de texto.
    ///
    /// Si se llama DESDE el propio callback, el reemplazo/limpieza es explícito
    /// y se conserva: el emisor detecta el cambio de epoch y no restaura el
    /// callback viejo. Las ediciones anidadas no re-emiten inmediatamente
    /// (ver [`WidgetTree::notify_change`]). Si el callback necesita referenciar al propio
    /// `TextArea`, captura un `Weak`/handle débil para no crear un ciclo `Rc`.
    pub fn set_on_change(&self, handler: Option<ChangeHandler>) {
        self.on_change.set(handler);
    }

    /// Registra un observador/layer aditivo de cambio de texto en el nodo del
    /// área, delegando en [`WidgetTree::add_change_listener_with_phase`].
    pub fn add_change_listener(
        &self,
        tree: &mut WidgetTree,
        phase: ListenerPhase,
        handler: ChangeListener,
    ) -> ListenerId {
        tree.add_change_listener_with_phase(self.ids.container, phase, handler)
    }

    /// Confirma un payload IME sin publicar todavía el snapshot del protocolo.
    ///
    /// La ruta legacy publica al salir; dentro de `TextInputEvent::Command` el
    /// árbol publica una sola vez después de ejecutar la tecla asociada.
    fn commit_ime_text(&self, tree: &mut WidgetTree, text: &str) {
        if !self.contains_all(tree) {
            return;
        }
        let (before, before_selection, had_preedit) = {
            let state = self.state.borrow();
            (
                state.text().to_owned(),
                state.selection(),
                state.preedit().is_some(),
            )
        };
        let mark = self.state.borrow_mut().begin_edit();
        self.state.borrow_mut().commit_preedit(text.to_owned());
        let changed = self.state.borrow_mut().finish_edit(&mark);
        tree.set_text_input_composing(self.ids.container, false);
        self.preferred_x.set(None);
        if changed {
            let affinity = self.affinity_after_insert(tree, &before, before_selection, text);
            self.set_affinity(affinity);
        }
        if changed || had_preedit {
            self.arm_reveal();
        }
        self.sync_visuals_impl(tree);
        if changed {
            let after = self.state.borrow().text().to_owned();
            self.emit_change(tree, &after);
        }
    }

    /// Aplica un evento IME LEGACY (winit) al área. Devuelve `true` si lo
    /// procesó.
    ///
    /// Aplica CUALQUIER evento recibido sin consultar el registro de protocolo,
    /// la sesión ni comandos previos: la autoridad sobre si el IME legacy debe
    /// entregarse vive en `App`/el routing de plataforma. Si el puente está
    /// presente no entrega legacy; si el puente está ausente o falló, lo
    /// entrega aunque el [`TextInputRegistration`] siga instalado.
    ///
    /// Solo no actúa sin foco o con el subárbol incompleto. `Commit` confirma
    /// el texto (normalizado a LF) y dispara `on_change` solo si cambia; si
    /// termina en LF, CRLF o CR, primero confirma el prefijo/preedit y enruta
    /// el último salto por `Enter`/`on_enter`. `Preedit` se pinta como texto de
    /// presentación con subrayado, pero no cambia el texto confirmado ni
    /// notifica ni dispara `on_enter`; `Disabled` descarta el preedit sin
    /// notificar y NO desactiva la UI táctil (puede llegar al apagar el IME
    /// para abrir el menú). Toda mutación publica el snapshot/flags del
    /// protocolo si hay una sesión activa.
    pub fn handle_ime_event(&self, tree: &mut WidgetTree, event: &ImeEvent) -> bool {
        // Mismo requisito que `handle_key`: el contenedor puede seguir vivo y
        // enfocado mientras `content`/`text`/`caret` murieron en un callback.
        if !self.contains_all(tree) || tree.focused() != Some(self.ids.container) {
            return false;
        }
        // ReadOnly/Disabled: el IME no puede componer ni confirmar texto.
        if matches!(event, ImeEvent::Preedit { .. } | ImeEvent::Commit(_))
            && (!self.flags.editable.get() || !self.flags.enabled.get())
        {
            return false;
        }
        // `Preedit`/`Commit` editan o pintan composición y cierran primero la
        // UI táctil. `Enabled` no edita. `Disabled` tampoco edita el texto
        // confirmado: llega al apagar el IME al abrir el menú, así que debe
        // conservar selección/menú/tiradores y solo cancelar la composición.
        if matches!(event, ImeEvent::Preedit { .. } | ImeEvent::Commit(_)) {
            self.deactivate_touch_selection(tree);
            if !self.contains_all(tree) {
                return false;
            }
        }
        match event {
            ImeEvent::Enabled => true,
            ImeEvent::Preedit { text, cursor } => {
                // winit 0.30/macOS emits empty Preedit for `unmarkText`
                // cancellation and before the following Commit event.
                if text.is_empty() {
                    let had_preedit = {
                        let mut state = self.state.borrow_mut();
                        let had = state.preedit().is_some();
                        state.clear_preedit();
                        had
                    };
                    if had_preedit {
                        self.arm_reveal();
                        self.sync_visuals_impl(tree);
                        self.publish_text_input_change(tree);
                    }
                    return true;
                }
                self.state.borrow_mut().set_preedit(text.clone(), *cursor);
                self.arm_reveal();
                self.sync_visuals_impl(tree);
                self.publish_text_input_change(tree);
                true
            }
            ImeEvent::Commit(text) => {
                let (commit_text, is_enter) =
                    if let Some((prefix, _line_break)) = split_terminal_line_break(text) {
                        (ime_commit_prefix(&self.state.borrow(), prefix), true)
                    } else {
                        (Some(text.clone()), false)
                    };
                if let Some(commit_text) = commit_text {
                    self.commit_ime_text(tree, &commit_text);
                    if !self.contains_all(tree) {
                        return true;
                    }
                }
                if is_enter {
                    let enter = KeyInfo {
                        key: EngineKey::Enter,
                        text: None,
                        modifiers: crate::keyboard::KeyModifiers::default(),
                    };
                    let _ = self.handle_key(tree, &enter);
                    if !self.contains_all(tree) {
                        return true;
                    }
                }
                self.publish_text_input_change(tree);
                true
            }
            ImeEvent::Disabled => {
                let had_preedit = {
                    let mut state = self.state.borrow_mut();
                    let had = state.preedit().is_some();
                    state.clear_preedit();
                    had
                };
                if had_preedit {
                    self.arm_reveal();
                    self.sync_visuals_impl(tree);
                    self.publish_text_input_change(tree);
                }
                true
            }
        }
    }

    /// Afinidad tras `EditAction::Changed` según la OPERACIÓN, no una regla
    /// única Upstream:
    ///
    /// * ↑/↓, Home/End se interceptan antes.
    /// * ←/→ y `Cmd/Ctrl+A`: afinidad del RESULTADO (Downstream si cae en
    ///   inicio de línea visual, Upstream si no).
    /// * Delete sin selección: conserva la afinidad previa (el cursor no se
    ///   mueve).
    /// * Backspace/Cut/Delete con selección: afinidad del inicio colapsado.
    /// * Insert/Enter: Downstream si termina en salto o cursor 0; si no,
    ///   Upstream (se adhiere al clúster insertado).
    fn affinity_after_changed_key(
        &self,
        tree: &mut WidgetTree,
        info: &KeyInfo,
        before_text: &str,
        before_selection: Option<(usize, usize)>,
    ) -> CaretAffinity {
        let cursor = self.state.borrow().cursor();
        match info.key {
            EngineKey::Backspace => {
                let start = before_selection.map(|(start, _)| start).unwrap_or(cursor);
                self.collapse_affinity(tree, before_text, start)
            }
            EngineKey::Delete => {
                if let Some((start, _)) = before_selection {
                    self.collapse_affinity(tree, before_text, start)
                } else {
                    // El cursor no cambia: conservar afinidad si sigue siendo
                    // la del índice actual; si no, Upstream (no inventar línea
                    // con un layout post-borrado).
                    self.cursor_affinity
                        .get()
                        .filter(|(index, _)| *index == cursor)
                        .map(|(_, affinity)| affinity)
                        .unwrap_or(CaretAffinity::Upstream)
                }
            }
            EngineKey::ArrowLeft | EngineKey::ArrowRight => self.navigation_affinity(tree),
            EngineKey::Enter => CaretAffinity::Downstream,
            EngineKey::Character(c) if !(info.modifiers.cmd || info.modifiers.ctrl) => {
                if c == '\n' || c == '\r' || cursor == 0 {
                    CaretAffinity::Downstream
                } else {
                    CaretAffinity::Upstream
                }
            }
            // Cmd/Ctrl+A (select_all) u otro Changed sin texto: navegación.
            EngineKey::Character(_) => self.navigation_affinity(tree),
            _ => {
                if cursor == 0 {
                    CaretAffinity::Downstream
                } else {
                    CaretAffinity::Upstream
                }
            }
        }
    }

    /// Recalcula TODOS los paints y geometrías desde el estado y el foco del
    /// árbol: texto de PRESENTACIÓN (confirmado + preedit), fondo, caret por
    /// línea visual, selección y subrayado de composición.
    ///
    /// Es la ruta PÚBLICA para consumidores que mutan el estado compartido
    /// ([`Self::state`]) directamente. Contrato:
    /// * NO emite `on_change` (la notificación pertenece a las rutas de
    ///   edición del componente).
    /// * Publica el flag de composición y encola/coalesce el snapshot del
    ///   protocolo si hay sesión activa.
    /// * ARMA un reveal de caret pendiente; NO mueve el scroll inmediatamente.
    ///   El caret se revela en el siguiente [`Self::sync_after_layout`],
    ///   después de `compute_layout` y con el layout actualizado. Los
    ///   consumidores CPU directos deben llamar a
    ///   [`WidgetTree::run_post_layout_hooks`]. Sin foco, solo se ajusta el
    ///   scroll INTERNO: los scrolls que contienen al editor no se mueven.
    ///
    /// El offset X se mantiene SIEMPRE en 0 (eje X enmascarado); en `Content`
    /// también Y. `on_scroll` puede eliminar el widget durante el reveal: los
    /// caminos revalidan los ids antes de volver a tocarlos.
    pub fn sync_visuals(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                selection.deactivate(tree);
            }
            return;
        }
        self.sync_visuals_impl(tree);
        self.arm_reveal();
        self.publish_text_input_change(tree);
    }

    /// Implementación interna de [`Self::sync_visuals`]: paints + pools +
    /// caret. No publica, no arma reveal y no mueve scroll. Los handlers la
    /// usan y arman/publican según la operación concreta para no duplicar
    /// snapshots ni reveals.
    fn sync_visuals_impl(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            return;
        }

        let (view, show_placeholder) = {
            let state = self.state.borrow();
            (EditorView::from_state(&state), placeholder_visible(&state))
        };
        let focused = tree.focused() == Some(self.ids.container);
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        let underlines = view.underline_rects(&layout);

        let background = Paint::Solid {
            color: if focused {
                self.visuals.background_focused.get()
            } else {
                self.visuals.background.get()
            },
        };
        if tree.paint(self.ids.container) != &background {
            tree.set_paint(self.ids.container, background);
        }
        let text_changed = !matches!(
            tree.paint(self.ids.text),
            Paint::Text { content, font_size, color, family: None, weight }
                if content == &view.text
                    && *font_size == self.visuals.font_size.get()
                    && *weight == self.visuals.font_weight.get()
                    && *color == self.visuals.text_color.get()
        );
        if text_changed {
            tree.set_paint(
                self.ids.text,
                Paint::Text {
                    content: view.text.clone(),
                    font_size: self.visuals.font_size.get(),
                    color: self.visuals.text_color.get(),
                    family: None,
                    weight: self.visuals.font_weight.get(),
                },
            );
        }

        // Placeholder: hijo absoluto del `content`, anclado al origen del nodo
        // de texto con los mismos insets. `left`/`right` nativos resuelven el
        // ancho contra el padding box, sin recalcularlo a mano. Al ser absoluto
        // no participa de la medición/altura/scroll del editor.
        let placeholder_style = Style {
            // Oculto = fuera del layout. Visible = caja de altura CERO y
            // ancho del content: no aporta extensión de scroll ni altura; el
            // `Paint::Text` se emite igual (el culling usa la unión de la
            // caja y el bloque de texto medido).
            display: if show_placeholder {
                Display::Flex
            } else {
                Display::None
            },
            position: Position::Absolute,
            inset: Rect {
                left: length(self.visuals.horizontal_padding.get()),
                right: length(self.visuals.horizontal_padding.get()),
                top: length(self.visuals.vertical_padding.get()),
                bottom: auto(),
            },
            size: Size {
                width: auto(),
                height: length(0.0),
            },
            ..Style::default()
        };
        if tree.style(self.ids.placeholder) != &placeholder_style {
            tree.set_style(self.ids.placeholder, placeholder_style);
        }
        let placeholder_content = if show_placeholder {
            self.visuals.placeholder.borrow().clone()
        } else {
            String::new()
        };
        let placeholder_paint = Paint::Text {
            content: placeholder_content,
            font_size: self.visuals.font_size.get(),
            color: self.visuals.placeholder_color.get(),
            family: None,
            weight: self.visuals.font_weight.get(),
        };
        if tree.paint(self.ids.placeholder) != &placeholder_paint {
            tree.set_paint(self.ids.placeholder, placeholder_paint);
        }

        self.sync_geometry(tree, &view, &layout, &underlines);
    }

    /// Intenta consumir YA un reveal pendiente SOLO con layout fresco.
    ///
    /// Se usa en el focus handler para frames paint-only que no ejecutan el
    /// hook post-layout. `tree.layout_is_dirty()` es la autoridad del árbol:
    /// `true` sin compute o con invalidación interna (p. ej. `set_value` largo
    /// sin compute); `false` tras `compute_layout`, también con viewports
    /// fraccionarios. Con layout sucio retorna sin mover scroll ni limpiar el
    /// pendiente; el primer [`Self::sync_after_layout`] lo consumirá con el
    /// layout nuevo. No pretende detectar un resize externo que aún no haya
    /// invalidado el árbol; ese caso queda al hook/compute correspondiente.
    ///
    /// Revalida la liveness después de `set_scroll_offset`: el callback
    /// `on_scroll` puede eliminar el área y no se debe seguir tocando.
    fn try_reveal_pending_now(&self, tree: &mut WidgetTree) {
        if !self.reveal_pending.get() || !self.contains_all(tree) {
            return;
        }
        if tree.layout_is_dirty() {
            return;
        }
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        let affinity = self.affinity_for_view(&view, &layout);
        let before_offset = tree.scroll_offset(self.ids.container);
        if self.ensure_caret_visible(tree, &layout, view.caret_char, affinity, view.selection) {
            // `set_scroll_offset` puede disparar `on_scroll` y eliminar el
            // subárbol: no se lee ningún id antes de revalidar.
            if !self.contains_all(tree) {
                return;
            }
            self.reveal_pending.set(false);
            if tree.scroll_offset(self.ids.container) != before_offset {
                // El offset movió la ventana: actualizar visibility/geometría
                // de tiradores y rect del menú por la ruta existente.
                self.sync_touch_handles(tree, &layout, &view);
            }
            let caret_rect = self.caret_rect_local(tree, &layout, view.caret_char, affinity);
            self.reveal_caret_ancestors(tree, caret_rect);
            if self.contains_all(tree) {
                self.last_offset
                    .set(Some(tree.scroll_offset(self.ids.container)));
                self.caret_visible_last.set(Some(true));
            }
        }
    }

    /// Ajuste POST-LAYOUT (lo llama el hook registrado en el árbol).
    ///
    /// Recalcula la geometría con el layout de texto actual y CLAMPEA el
    /// offset al nuevo `scroll_max`. El scroll solo se MUEVE por reveal si hay
    /// un `reveal_pending` armado por una acción que cambió
    /// caret/selección/composición. Con el teclado visible el objetivo incluye
    /// ambos extremos y el margen de selección (clampado al `scroll_max`); sin
    /// él se conserva el reveal de caret previo. Un pan, resize, IME
    /// avoidance o layout de hermanos sin cambio de caret conserva el offset
    /// dentro del rango.
    ///
    /// `reveal_pending` se consume UNA vez y SOLO si había layout suficiente
    /// para calcular el reveal; si aún no hay viewport/layout válido, queda
    /// armado para el dispatch siguiente. En `Content` el offset es `[0, 0]`.
    ///
    /// No escribe ninguna altura: el alto de `Content` lo mide taffy. No
    /// reescribe el paint del texto ni el fondo (los actualiza
    /// [`Self::sync_visuals`] en el handler); sólo geometría caret/selección/
    /// subrayado y scroll. Si un pool necesita crecer, crea nodos una vez
    /// (layout dirty → siguiente frame); en el dispatch siguiente ya no crece
    /// (convergencia acotada, sin bucle).
    ///
    /// El clamp o el reveal pueden disparar `on_scroll`; si ese callback
    /// elimina el widget o un descendiente, se revalida antes de seguir y no
    /// se toca ningún id muerto.
    pub fn sync_after_layout(&self, tree: &mut WidgetTree) {
        if !self.contains_all(tree) {
            // Subárbol incompleto (p. ej. dismount parcial): se limpia la UI
            // táctil con guards de liveness, sin tocar ids muertos.
            if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                selection.deactivate(tree);
            }
            return;
        }
        if let Some(frame) = self.reveal_settle.take() {
            // Un pan del área después de enfocarla también gana.
            let same = frame == tree.settled_frames()
                && tree.focused() == Some(self.ids.container)
                && self.last_offset.get() == Some(tree.scroll_offset(self.ids.container));
            if same {
                self.reveal_pending.set(true);
            } else if !self.reveal_pending.get() {
                self.reveal_since.set(None);
            }
        }
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        let underlines = view.underline_rects(&layout);
        let geometry = tree.scroll_metrics(self.ids.container).map(|metrics| {
            [
                metrics.viewport[0],
                metrics.viewport[1],
                metrics.content[0],
                metrics.content[1],
            ]
        });
        let geometry_changed = match (self.last_geometry.get(), geometry) {
            (Some(previous), Some(current)) => previous != current,
            _ => false,
        };
        let current_offset = tree.scroll_offset(self.ids.container);
        // Un cambio de offset entre post-layouts es un pan manual, salvo que
        // sea el clamp automático D3: offset previo por encima del máximo
        // NUEVO y offset actual exactamente en ese máximo.
        let new_max_y = geometry.map_or(0.0, |metrics| (metrics[3] - metrics[1]).max(0.0));
        let manual_scroll = self.last_offset.get().is_some_and(|previous| {
            previous != current_offset
                && !(previous[1] > new_max_y && (current_offset[1] - new_max_y).abs() <= 0.5)
        });
        // Rewrap/resize: re-revelar SOLO si el caret estaba visible antes del
        // cambio de geometría y el usuario no lo había sacado con un pan. Un
        // pan del usuario no cambia viewport/content (esta rama no aplica) y
        // además deja `manual_scroll` en `true` si ocurrió entre layouts.
        let reflow_reveal = geometry_changed
            && !self.reveal_pending.get()
            && !manual_scroll
            && self.caret_visible_last.get() == Some(true);

        // El offset vigente puede superar el nuevo max tras borrar contenido:
        // se clampa con el punto único de scroll. X SIEMPRE 0 (eje X
        // enmascarado en este componente) y en `Content` también Y, porque el
        // viewport crece con el contenido y no hay scroll. Sólo cambia si
        // difiere (idempotente). No se escribe altura aquí: el alto auto lo
        // mide taffy en el compute siguiente.
        let offset = current_offset;
        let clamped = match self.height_mode.get() {
            TextAreaHeightMode::Content => [0.0, 0.0],
            TextAreaHeightMode::Fixed | TextAreaHeightMode::Auto { .. } => {
                let max = tree.scroll_max(self.ids.container);
                [0.0, offset[1].max(0.0).min(max[1])]
            }
        };
        if (clamped[0] - offset[0]).abs() > 0.01 || (clamped[1] - offset[1]).abs() > 0.01 {
            tree.set_scroll_offset(self.ids.container, clamped);
            // `on_scroll` puede eliminar el contenedor/subárbol durante el
            // clamp: revalidar antes de `sync_geometry` (caret/pool).
            if !self.contains_all(tree) {
                return;
            }
        }

        self.sync_geometry(tree, &view, &layout, &underlines);

        let affinity = self.affinity_for_view(&view, &layout);
        let mut caret_reveal = false;
        if self.reveal_pending.get() {
            let before_offset = tree.scroll_offset(self.ids.container);
            if self.ensure_caret_visible(tree, &layout, view.caret_char, affinity, view.selection) {
                // `set_scroll_offset` puede disparar `on_scroll` y eliminar el
                // contenedor o un descendiente: revalidar antes de leer/tocar.
                if !self.contains_all(tree) {
                    return;
                }
                self.reveal_pending.set(false);
                caret_reveal = true;
                if tree.scroll_offset(self.ids.container) != before_offset {
                    self.sync_touch_handles(tree, &layout, &view);
                }
            }
        }
        if reflow_reveal && !caret_reveal {
            let before_offset = tree.scroll_offset(self.ids.container);
            if self.ensure_caret_visible(tree, &layout, view.caret_char, affinity, view.selection) {
                if !self.contains_all(tree) {
                    return;
                }
                caret_reveal = true;
                if tree.scroll_offset(self.ids.container) != before_offset {
                    self.sync_touch_handles(tree, &layout, &view);
                }
            }
        }
        if caret_reveal {
            // Tras resolver el scroll INTERNO, el caret puede seguir fuera del
            // scroller de página. Se piden los ANCESTROS (nunca se repite el
            // interno), salvo que la evitación IME ya cubra ese frame.
            let caret_rect = self.caret_rect_local(tree, &layout, view.caret_char, affinity);
            self.reveal_caret_ancestors(tree, caret_rect);
            if !self.contains_all(tree) {
                return;
            }
        }

        // Estado para el próximo frame: solo un cambio de geometría (no un
        // pan) puede disparar el re-reveal de arriba.
        self.caret_visible_last.set(Some(self.caret_visible_now(
            tree,
            &layout,
            view.caret_char,
            affinity,
        )));
        self.last_geometry
            .set(tree.scroll_metrics(self.ids.container).map(|metrics| {
                [
                    metrics.viewport[0],
                    metrics.viewport[1],
                    metrics.content[0],
                    metrics.content[1],
                ]
            }));
        self.last_offset
            .set(Some(tree.scroll_offset(self.ids.container)));
    }

    /// Rect VISUAL del caret relativo al border box del contenedor (las
    /// coordenadas que espera [`WidgetTree::ensure_rect_visible_in_ancestors`]):
    /// incluye borde/padding y descuenta el offset interno vigente.
    fn caret_rect_local(
        &self,
        tree: &WidgetTree,
        layout: &TextLayout,
        cursor: usize,
        affinity: CaretAffinity,
    ) -> [f32; 4] {
        let caret = layout.caret_rect_with_affinity(cursor, affinity);
        let height = caret_height(&self.visuals, caret);
        let (border_left, border_top) = tree
            .layout(self.ids.container)
            .map(|layout| (layout.border.left.max(0.0), layout.border.top.max(0.0)))
            .unwrap_or((self.visuals.border_width, self.visuals.border_width));
        let offset = tree.scroll_offset(self.ids.container);
        [
            border_left + self.visuals.horizontal_padding.get() + caret.x - offset[0],
            border_top + self.visuals.vertical_padding.get() + caret.y - offset[1],
            self.visuals.caret_width,
            height,
        ]
    }

    /// ¿El caret está COMPLETO dentro del viewport interno (sin margen)?
    ///
    /// Es el criterio de "estaba visible antes" para decidir si un rewrap o
    /// resize posterior debe re-revelarlo. En `Content` no hay scroll interno:
    /// el caret siempre está dentro de su caja.
    fn caret_visible_now(
        &self,
        tree: &WidgetTree,
        layout: &TextLayout,
        cursor: usize,
        affinity: CaretAffinity,
    ) -> bool {
        if self.height_mode.get() == TextAreaHeightMode::Content {
            return true;
        }
        let Some(container_layout) = tree.layout(self.ids.container) else {
            return false;
        };
        let viewport = container_layout.content_box_height().max(0.0);
        if viewport <= 0.0 {
            return false;
        }
        let caret = layout.caret_rect_with_affinity(cursor, affinity);
        let top = self.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&self.visuals, caret);
        let offset = tree.scroll_offset(self.ids.container)[1];
        top >= offset - 0.5 && bottom <= offset + viewport + 0.5
    }

    /// Pide al árbol revelar el rect visual del caret en los ANCESTROS.
    ///
    /// Solo el editor con foco los mueve
    /// ([`WidgetTree::caret_may_scroll_ancestors`]): sin foco, el reveal se
    /// queda en el scroll interno.
    ///
    /// Regla ANTI-DUPLICACIÓN IME: con el teclado virtual visible, la
    /// evitación IME post-layout revela el contenedor en su scroller ancestro
    /// en el MISMO frame; el editor no repite ese recorrido. Solo se invoca
    /// tras un reveal interno consumido por una operación que lo justifica;
    /// nunca por frame.
    fn reveal_caret_ancestors(&self, tree: &mut WidgetTree, caret_rect_local: [f32; 4]) {
        let since = self.reveal_since.take();
        if tree.ime_keyboard_visible()
            || !tree.caret_may_scroll_ancestors(self.ids.container)
            || since.is_some_and(|since| tree.ancestor_scrolled_since(self.ids.container, since))
        {
            return;
        }
        let _ = tree.ensure_rect_visible_in_ancestors(
            self.ids.container,
            caret_rect_local,
            crate::tree::RevealOptions::default(),
        );
    }

    /// Geometría compartida por el camino normal y el post-layout: pools de
    /// selección y subrayado y caret de presentación. NO mueve scroll; el
    /// reveal se decide en [`Self::sync_after_layout`] con el flag pendiente.
    /// No toca el paint del texto ni el fondo del contenedor.
    fn sync_geometry(
        &self,
        tree: &mut WidgetTree,
        view: &EditorView,
        layout: &TextLayout,
        underlines: &[crate::text::TextRect],
    ) {
        // Defensa de entrada: los callers ya revalidan, pero `sync_geometry`
        // crea/toca hijos del content y el caret; un id muerto aquí sería un
        // pánico estructural.
        if !self.contains_all(tree) {
            return;
        }
        let focused = tree.focused() == Some(self.ids.container);
        let rects = view
            .selection
            .map(|(start, end)| layout.selection_rects(start, end))
            .unwrap_or_default();
        self.sync_selection_pool(tree, &rects);
        self.sync_underline_pool(tree, underlines);

        let affinity = self.affinity_for_view(view, layout);
        let caret = layout.caret_rect_with_affinity(view.caret_char, affinity);
        let caret_height = caret_height(&self.visuals, caret);
        // El caret se CLAMPEA al ancho REAL del nodo de texto (padding 0
        // incluido): en una línea con un grafema individual más ancho que el
        // viewport, el caret nunca desborda en X. No se altera el texto ni se
        // dividen grafemas; el exceso visual lo recorta el scroll container.
        let text_viewport = text_width(tree, &self.ids, &self.visuals);
        let max_caret_x = (text_viewport - self.visuals.caret_width).max(0.0);
        let caret_x = caret.x.max(0.0).min(max_caret_x);
        tree.set_style(
            self.ids.caret,
            absolute_style(
                self.visuals.horizontal_padding.get() + caret_x,
                self.visuals.vertical_padding.get() + caret.y,
                self.visuals.caret_width,
                caret_height,
            ),
        );
        // Parpadeo: la instantánea se toma de la PRESENTACIÓN con un préstamo
        // corto del estado. `sync` reinicia el one-shot solo si cambió la
        // revisión, el caret o el ancla; sin foco o con la ventana inactiva lo
        // detiene y devuelve `true`.
        let snapshot = {
            let state = self.state.borrow();
            CaretSnapshot {
                revision: state.revision(),
                caret: view.caret_char,
                anchor: view.selection.map_or(view.caret_char, |(anchor, _)| anchor),
            }
        };
        let visible = self.caret_blink.borrow_mut().sync(
            tree,
            self.ids.container,
            focused && tree.window_active(),
            snapshot,
        );
        let desired = if focused && visible {
            Paint::Solid {
                color: self.visuals.caret_color,
            }
        } else {
            Paint::None
        };
        if tree.paint(self.ids.caret) != &desired {
            tree.set_paint(self.ids.caret, desired);
        }

        self.sync_touch_handles(tree, layout, view);
    }

    /// `Due`: si el token sigue vigente, recalcula la fase y repinta SOLO el
    /// paint del caret (nunca `set_style`) cuando el área tiene foco.
    /// `WindowActivity`: re-sincroniza las visuales para detener o reanudar el
    /// blink según la actividad real de la ventana.
    fn on_caret_wake(&self, tree: &mut WidgetTree, signal: WakeSignal) {
        match signal {
            WakeSignal::Due { token, now, .. } => {
                if !self.contains_all(tree) {
                    return;
                }
                let visible =
                    self.caret_blink
                        .borrow_mut()
                        .on_due(tree, self.ids.container, token, now);
                if let Some(visible) = visible
                    && tree.focused() == Some(self.ids.container)
                {
                    let desired = if visible {
                        Paint::Solid {
                            color: self.visuals.caret_color,
                        }
                    } else {
                        Paint::None
                    };
                    if tree.paint(self.ids.caret) != &desired {
                        tree.set_paint(self.ids.caret, desired);
                    }
                }
            }
            WakeSignal::WindowActivity { .. } => self.sync_visuals_impl(tree),
        }
    }

    /// Sincroniza el pool de rectángulos de selección (uno por línea visual).
    /// Crea widgets SOLO cuando hace falta más capacidad; nunca los elimina.
    fn sync_selection_pool(&self, tree: &mut WidgetTree, rects: &[crate::text::TextRect]) {
        let mut pool = self.selection_pool.borrow_mut();
        // Un callback (p. ej. `on_scroll`) puede haber eliminado algún widget
        // del pool, no solo el contenedor. Olvidar los ids muertos evita
        // `set_style`/`paint` con handles obsoletos; los widgets vivos del
        // pool se siguen reutilizando (no se destruye nada aquí).
        pool.retain(|&id| tree.contains(id));
        for (index, rect) in rects.iter().enumerate() {
            if index >= pool.len() {
                let id = tree.create_widget(
                    Some(self.ids.content),
                    absolute_style(0.0, 0.0, 0.0, 0.0),
                    Paint::None,
                );
                // Decorativo absoluto: fuera del overflow del área.
                tree.set_overflow_contribution(id, OverflowContribution::Exclude);
                // z=-1: la selección se pinta DEBAJO del texto aunque el pool
                // se cree después de él.
                tree.set_z_index(id, -1);
                pool.push(id);
            }
            let id = pool[index];
            tree.set_style(
                id,
                absolute_style(
                    self.visuals.horizontal_padding.get() + rect.x,
                    self.visuals.vertical_padding.get() + rect.y,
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
                // Colapsa también la geometría vieja: un absoluto oculto con
                // un rect grande podría contribuir al overflow scrolleable.
                tree.set_style(
                    id,
                    absolute_style(
                        self.visuals.horizontal_padding.get(),
                        self.visuals.vertical_padding.get(),
                        0.0,
                        0.0,
                    ),
                );
            }
        }
    }

    /// Sincroniza el pool de subrayados del preedit (uno por tramo de línea
    /// visual). Misma política que la selección: crece bajo demanda, nunca se
    /// destruye y los sobrantes quedan con `Paint::None` y geometría colapsada.
    ///
    /// Los rects ya vienen recortados a la franja inferior por
    /// [`EditorView::underline_rects`]; aquí solo se suma el origen de padding
    /// del content. z=1 los pinta SOBRE el texto.
    fn sync_underline_pool(&self, tree: &mut WidgetTree, rects: &[crate::text::TextRect]) {
        let mut pool = self.underline_pool.borrow_mut();
        pool.retain(|&id| tree.contains(id));
        for (index, rect) in rects.iter().enumerate() {
            if index >= pool.len() {
                let id = tree.create_widget(
                    Some(self.ids.content),
                    absolute_style(0.0, 0.0, 0.0, 0.0),
                    Paint::None,
                );
                tree.set_overflow_contribution(id, OverflowContribution::Exclude);
                tree.set_z_index(id, 1);
                pool.push(id);
            }
            let id = pool[index];
            tree.set_style(
                id,
                absolute_style(
                    self.visuals.horizontal_padding.get() + rect.x,
                    self.visuals.vertical_padding.get() + rect.y,
                    rect.width.max(0.0),
                    rect.height.max(0.0),
                ),
            );
            let desired = Paint::Solid {
                color: self.visuals.text_color.get(),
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
                    absolute_style(
                        self.visuals.horizontal_padding.get(),
                        self.visuals.vertical_padding.get(),
                        0.0,
                        0.0,
                    ),
                );
            }
        }
    }

    /// Autoscroll vertical mínimo para mantener visible el objetivo del reveal.
    ///
    /// Solo se invoca desde [`Self::sync_after_layout`]/[`Self::try_reveal_pending_now`]
    /// cuando hay un reveal armado. Devuelve `true` si había layout suficiente
    /// y el reveal se resolvió (el llamador puede limpiar el flag); `false` si
    /// aún no hay viewport/layout válido y el reveal debe quedar pendiente.
    ///
    /// En modo `Content` no hay scroll interno: fija `[0, 0]` y devuelve
    /// `true`; la caja externa (scroller ancestro, o fallback de raíz
    /// BEST-EFFORT sin scroller) la resuelve la evitación del core con el
    /// margen registrado.
    ///
    /// En `Fixed` el objetivo depende del teclado virtual:
    /// * **IME no visible:** se conserva EXACTAMENTE la conducta previa (margen
    ///   mínimo de 2 px alrededor del caret activo; la selección no autoscrollea).
    /// * **IME visible:** si hay selección no colapsada, el objetivo vertical es
    ///   `[min(top de ambos extremos), max(bottom de ambos extremos) +
    ///   SELECTION_REVEAL_MARGIN]`; si no, el caret activo más el mismo margen.
    ///   Cuando el objetivo completo excede el viewport se prioriza el extremo
    ///   ACTIVO (`cursor`/`affinity`) para no dejar el caret fuera mientras se
    ///   persigue un ancla inalcanzable.
    ///
    /// El ajuste es el mínimo (`Nearest`) y se clampa al `scroll_max` vigente
    /// con el punto único [`WidgetTree::set_scroll_offset`]. Mantiene X en 0
    /// (eje enmascarado). El margen es BEST-EFFORT: en la última
    /// línea/selección sin contenido desplazable debajo, el clamp puede impedir
    /// reservar el margen completo aunque el caret siga visible; el círculo
    /// puede seguir pintable por clip escape con parte del target táctil
    /// recortada.
    ///
    /// Revalida los ids al entrar: un callback anterior puede haber eliminado
    /// el widget. La llamada a `set_scroll_offset` puede disparar `on_scroll`
    /// (que también puede eliminar el subárbol), pero no se accede a ningún id
    /// después de ella.
    fn ensure_caret_visible(
        &self,
        tree: &mut WidgetTree,
        layout: &TextLayout,
        cursor: usize,
        affinity: CaretAffinity,
        selection: Option<(usize, usize)>,
    ) -> bool {
        if !self.contains_all(tree) {
            return false;
        }
        // `Content`: el viewport crece con el contenido y el offset es 0; no
        // hay autoscroll que calcular y X siempre queda a 0.
        if self.height_mode.get() == TextAreaHeightMode::Content {
            if tree.scroll_offset(self.ids.container) != [0.0, 0.0] {
                tree.set_scroll_offset(self.ids.container, [0.0, 0.0]);
            }
            return true;
        }
        let Some(container_layout) = tree.layout(self.ids.container) else {
            return false;
        };
        let viewport = container_layout.content_box_height().max(0.0);
        if viewport <= 0.0 {
            return false;
        }
        let caret = layout.caret_rect_with_affinity(cursor, affinity);
        let caret_top = self.visuals.vertical_padding.get() + caret.y;
        let caret_bottom = caret_top + caret_height(&self.visuals, caret);
        let offset = tree.scroll_offset(self.ids.container);
        let max = tree.scroll_max(self.ids.container);
        let margin = 2.0_f32.min(viewport * 0.25);
        let mut y = offset[1];
        if tree.ime_keyboard_visible() {
            let (mut target_top, mut target_bottom) = match selection
                .filter(|(anchor, caret)| anchor != caret)
            {
                Some((anchor, caret_char)) => {
                    // Misma geometría que tiradores y rect del menú: inicio
                    // con su afinidad default y fin `Upstream` (ambos índices
                    // son de PRESENTACIÓN, coherentes con `layout`).
                    let (start, end) = if anchor <= caret_char {
                        (anchor, caret_char)
                    } else {
                        (caret_char, anchor)
                    };
                    let start_rect = layout
                        .caret_rect_with_affinity(start, layout.default_caret_affinity(start));
                    let end_rect = layout.caret_rect_with_affinity(end, CaretAffinity::Upstream);
                    let start_top = self.visuals.vertical_padding.get() + start_rect.y;
                    let start_bottom = start_top + caret_height(&self.visuals, start_rect);
                    let end_top = self.visuals.vertical_padding.get() + end_rect.y;
                    let end_bottom = end_top + caret_height(&self.visuals, end_rect);
                    (
                        start_top.min(end_top),
                        start_bottom.max(end_bottom) + SELECTION_REVEAL_MARGIN,
                    )
                }
                None => (caret_top, caret_bottom + SELECTION_REVEAL_MARGIN),
            };
            if target_bottom - target_top > viewport {
                // No caben ambos extremos + margen: prioriza el extremo
                // activo para que el caret y su espacio de tirador queden
                // visibles.
                target_top = caret_top;
                target_bottom = caret_bottom + SELECTION_REVEAL_MARGIN;
            }
            if target_top < y {
                y = target_top;
            }
            if target_bottom > y + viewport {
                y = target_bottom - viewport;
            }
        } else if caret_top - margin < y {
            // Conducta previa EXACTA con el teclado cerrado.
            y = caret_top - margin;
        } else if caret_bottom + margin > y + viewport {
            y = caret_bottom + margin - viewport;
        }
        y = y.max(0.0).min(max[1]);
        // X siempre 0: el eje X está ENMASCARADO en `scroll_max`, así que
        // ningún offset horizontal puede sobrevivir ni un frame.
        if (y - offset[1]).abs() > 0.5 || offset[0] != 0.0 {
            tree.set_scroll_offset(self.ids.container, [0.0, y]);
        }
        true
    }

    // ------------------------------------------------------------------
    // Selección táctil (long press, menú y tiradores)
    // ------------------------------------------------------------------

    /// Cierra y elimina la UI táctil vigente (menú, watcher y tiradores) y
    /// olvida el snapshot de arrastre. Es idempotente y nunca toca ids stale:
    /// el núcleo de `text_selection` revalida con `contains`.
    fn deactivate_touch_selection(&self, tree: &mut WidgetTree) {
        self.touch_snapshot.set(None);
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.deactivate(tree);
        }
    }

    /// Marca un gesto nuevo para este owner. Devuelve `false` si el estado
    /// sigue prestado o quedó UI anterior registrada.
    fn begin_touch_selection(&self) -> bool {
        self.touch_selection
            .try_borrow_mut()
            .is_ok_and(|mut selection| selection.begin(self.ids.container))
    }

    /// Crea los dos tiradores bajo `content` (para que el scroll los arrastre
    /// con el texto), con su caja táctil ampliada, e instala su listener
    /// INTERNO de drag táctil por extremo en el círculo y en el pad (el slot
    /// `set_on_touch_drag` del consumidor queda libre).
    fn attach_touch_handles(&self, tree: &mut WidgetTree) {
        self.attach_touch_handles_for(tree, &self.touch_selection);
    }

    /// Igual que [`Self::attach_touch_handles`] pero sobre `selection` (el
    /// estado táctil REAL cuando el caller es un clon dispatcher).
    fn attach_touch_handles_for(
        &self,
        tree: &mut WidgetTree,
        selection_state: &Rc<RefCell<TouchSelection>>,
    ) {
        let handles = {
            let Ok(mut selection) = selection_state.try_borrow_mut() else {
                return;
            };
            selection.attach_handles_with_touch_target(tree, self.ids.content)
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
            let area = self.clone();
            tree.remove_internal_listeners(id, crate::listeners::EventKind::TouchDrag);
            let _ = tree.add_internal_touch_drag_listener(
                id,
                Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                    area.handle_touch_drag(tree, kind, info);
                }),
            );
        }
    }

    /// Handler de long press instalado SOLO en el contenedor.
    ///
    /// `Started` inicia la selección de palabra (o la ruta junto al caret);
    /// `Moved` la extiende por palabras (el gesto ya capturó el toque, así que
    /// no hay pan) y preserva el pending D0; `Ended` abre el menú diferido UNA
    /// vez si había pending (sin presenter el menú ya se abrió en `Started`);
    /// `Cancelled` (incluido el segundo dedo) limpia la UI, descarta el pending,
    /// deselecciona y publica el snapshot SIN `on_change`.
    fn handle_long_press(&self, tree: &mut WidgetTree, info: &LongPressInfo) {
        if !self.contains_all(tree) || !self.flags.enabled.get() {
            // Disabled no abre gesto/menú; ReadOnly sí permite selección.
            return;
        }
        match info.phase {
            LongPressPhase::Started => self.start_touch_selection(tree, info.position),
            LongPressPhase::Moved => self.extend_touch_selection(tree, info.position),
            LongPressPhase::Ended => self.finish_pending_long_press(tree),
            LongPressPhase::Cancelled => self.cancel_touch_selection(tree, true),
        }
    }

    /// Handler del doble tap táctil instalado en el mismo contenedor (DT-05).
    ///
    /// `InputState` despacha DESPUÉS de los dos clicks (y del foco/blur del
    /// segundo tap), por lo que la selección que fija este handler es la
    /// final. Reutiliza EXACTAMENTE el pipeline del long press: `Started` en
    /// la posición de `Started` del SEGUNDO tap (hit-test de celda, commit del
    /// preedit intersectante, re-hit confirmado, foco/IME exactos y
    /// tiradores) y, si el subárbol sigue vivo, un `Ended` sintético
    /// ([`Self::finish_pending_long_press`]) que consume el pending D0 y abre
    /// el ActionMode/menú UNA sola vez. Sin presenter el `Started` ya abrió el
    /// menú engine y el `Ended` es un no-op: no se duplica selección, commit,
    /// snapshot ni `on_change`.
    fn handle_double_tap(&self, tree: &mut WidgetTree, info: &DoubleTapInfo) {
        if !self.contains_all(tree) || !self.flags.enabled.get() {
            return;
        }
        self.start_touch_selection(tree, info.position);
        // El `Started` puede ejecutar callbacks que muten o remuevan el
        // subárbol: el `Ended` sintético solo corre con los ids vivos.
        if !self.contains_all(tree) {
            return;
        }
        self.finish_pending_long_press(tree);
    }

    /// `Ended` del long press: consume el pending D0 y abre el menú neutral UNA
    /// sola vez con la selección FINAL.
    ///
    /// Con presenter instalado el `Started` no mostró nada: este es el punto
    /// único del ActionMode diferido. El rect y la máscara se recalculan ahora
    /// (después del `Moved`), se restaura la intención de IME EXACTA capturada
    /// y se fija el foco del owner. La geometría final sigue siendo preferida;
    /// si no puede medirse, el fallback usa `pending.start_position` (también
    /// en la rama de palabra, una posición point/below válida) en vez de
    /// abortar el `show`. Sin pending (ruta sin presenter o `Started` fallido)
    /// es un no-op que conserva el menú ya abierto. Si un drag ya reabrió un
    /// menú/sesión, el pending se consume pero no se vuelve a mostrar.
    fn finish_pending_long_press(&self, tree: &mut WidgetTree) {
        let pending = {
            let Ok(mut selection) = self.touch_selection.try_borrow_mut() else {
                return;
            };
            selection.take_pending_long_press()
        };
        let Some(pending) = pending else {
            return;
        };
        // El `Ended` del long press cierra la interacción registrada. Un
        // arrastre (no simultáneo) se desregistra en su propio Ended/Cancelled.
        unregister_pending_selection_gesture(tree, self.ids.container);
        if !self.contains_all(tree) {
            return;
        }
        let (flags, already_open) = match self.touch_selection.try_borrow() {
            Ok(selection) => (
                selection.menu_flags(),
                selection.menu().is_some() || selection.native_token().is_some(),
            ),
            Err(_) => ((true, true), false),
        };
        if already_open {
            return;
        }
        // La rama caret ya usaba `start_position`; la de palabra usa ahora la
        // MISMA posición capturada como fallback de ausencia de geometría.
        let fallback_position = menu_position_below(pending.start_position);
        self.reopen_touch_selection_menu(tree, fallback_position, flags, pending.ime_intent);
        // Sin nueva publicación: la selección ya se publicó al fijarla
        // (`Started`/`Moved`). Reabrir el menú no cambia texto, selección ni
        // composición; duplicar el snapshot/`on_change` rompería el contrato.
        if self.contains_all(tree) {
            self.sync_visuals_impl(tree);
        }
    }

    /// Enfoca el owner, restaura la intención de IME EXACTA y deja el gesto
    /// nativo diferido listo para el `Ended`: flags
    /// `(branch == Word, preserve_ime = true)` y pending con la posición inicial
    /// y la rama elegida. NO abre menú/ActionMode ni arma un reveal nuevo (el
    /// dedo sigue sobre contenido visible).
    ///
    /// Debe llamarse con el gesto ya iniciado (`begin_touch_selection`) y, en
    /// la rama de palabra, con base/ancla y tiradores ya fijados. Publica la
    /// visualización una vez; si el foco elimina el subárbol se desactiva con
    /// guards de liveness.
    fn defer_long_press_menu(
        &self,
        tree: &mut WidgetTree,
        position: [f32; 2],
        previous_ime: Option<WidgetId>,
        branch: PendingLongPressBranch,
    ) {
        tree.set_focus(Some(self.ids.container));
        restore_ime_intent(tree, previous_ime);
        if !self.contains_all(tree) {
            self.deactivate_touch_selection(tree);
            return;
        }
        let pending_installed = if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.set_menu_flags(branch == PendingLongPressBranch::Word, true);
            selection.set_pending_long_press(PendingLongPress {
                start_position: position,
                ime_intent: Some(previous_ime),
                branch,
            });
            true
        } else {
            false
        };
        if pending_installed {
            // D4: el pending ya está instalado; hasta `Ended`/`Cancelled` la
            // pérdida transitoria de foco no debe cancelar el gesto táctil.
            register_pending_selection_gesture(tree, self.ids.container, &self.touch_selection);
        }
        self.reveal_pending.set(false);
        self.sync_visuals_impl(tree);
        // Con IME visible, la selección recién fijada debe revelarse; sin IME
        // visible el helper es no-op y se conserva la conducta previa.
        self.arm_ime_selection_reveal(tree);
        self.publish_text_input_change(tree);
    }

    /// Abre el menú neutral (nativo o fallback engine) para el gesto vigente.
    ///
    /// Recalcula rect y máscara del estado ACTUAL (selección final) y conserva
    /// la intención de IME `ime_intent` exacta. Lo comparten el `Ended` del
    /// arrastre de tiradores y el `Ended` del long press diferido, para no
    /// duplicar la ruta de reapertura. No publica snapshot ni sincroniza: el
    /// caller decide la publicación única de su fase.
    fn reopen_touch_selection_menu(
        &self,
        tree: &mut WidgetTree,
        fallback_position: [f32; 2],
        flags: (bool, bool),
        ime_intent: Option<Option<WidgetId>>,
    ) {
        if !self.contains_all(tree) {
            return;
        }
        // La geometría se mide antes del foco (mismo orden que el reapertura
        // previa del drag): un reveal de foco no debe alterar el rect base.
        let rect = self
            .selection_menu_rect(tree)
            .unwrap_or_else(|| SelectionMenuRect::point(fallback_position));
        if let Some(previous_ime) = ime_intent {
            tree.set_focus(Some(self.ids.container));
            restore_ime_intent(tree, previous_ime);
            if !self.contains_all(tree) {
                return;
            }
        }
        let options = SelectionMenuOptions {
            rect,
            fallback_position,
            mask: self.menu_mask(),
            attach_handles: flags.0,
            preserve_ime: flags.1,
        };
        let dispatch = match ime_intent {
            Some(previous_ime) => self.menu_dispatch_with_ime(Some(previous_ime)),
            None => self.menu_dispatch(),
        };
        let _ = open_menu_with_context(
            tree,
            &self.touch_selection,
            self.ids.container,
            options,
            dispatch,
        );
        if !flags.1 && self.contains_all(tree) {
            tree.set_ime_active(self.ids.container, false);
        }
    }

    /// `Started`: cierra la UI anterior, mide la CELDA bajo el dedo sobre la
    /// PRESENTACIÓN (padding y scroll reales) y decide la composición ANTES de
    /// limpiarla: si la palabra pulsada intersecta (half-open) un preedit NO
    /// vacío se CONFIRMA ([`TextEditState::commit_preedit`], que normaliza
    /// CRLF/CR a LF) y, si el texto confirmado cambió, se emite `on_change`
    /// UNA vez sin préstamo vivo; en cualquier otro caso se conserva el
    /// `clear_preedit` previo. Después se repite el hit-test sobre el texto
    /// confirmado (nunca se reutiliza el índice presentacional), se selecciona
    /// la palabra, se deja el foco en el owner y se adjuntan los tiradores al
    /// `content`. Sin presenter abre el menú engine aquí; con presenter nativo
    /// difiere el ActionMode a `Ended` mediante [`PendingLongPress`].
    ///
    /// La intención de IME previa se conserva EXACTA (encendida o apagada):
    /// enfocar el owner puede encenderla, así que se restaura antes de abrir y
    /// el flujo se marca `preserve_ime` para que la acción y el cierre no la
    /// reescriban. El gesto nunca abre el teclado si antes estaba inactivo.
    ///
    /// Si la selección PREVIA es colapsada/`None`:
    /// * una PALABRA bajo el dedo gana SIEMPRE, incluso si el press cae dentro
    ///   del rect exacto del caret (long press táctil = selección de palabra);
    /// * `OutsideText` (padding/zona vacía CON layout y texto) colapsa al caret
    ///   aunque esté lejos de él: nunca selecciona la palabra del cursor;
    /// * sin palabra, un press en la banda del caret inflada por
    ///   `TOUCH_TAP_MAX_DISTANCE` (8 px lógicos) es "junto al caret": NO crea
    ///   tiradores y abre el menú con la máscara colapsada actual, conservando
    ///   caret e intención de IME exactos.
    ///
    /// Sin layout se degrada al flujo de palabra (conservador: nunca se
    /// clasifica near/outside sin geometría).
    fn start_touch_selection(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        // Intención EXACTA de IME antes de cualquier limpieza/foco. Enfocar el
        // owner dispara `on_focus` (que la enciende); tanto la ruta near como
        // la de palabra la restauran antes de abrir y marcan `preserve_ime`.
        let previous_ime = tree.ime_active();
        let defer_to_ended = selection_menu_presenter_installed();
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        self.preferred_x.set(None);
        // 1) Hit-test de CELDA sobre la PRESENTACIÓN (preedit CRUDO incluido)
        // ANTES de confirmar o descartar la composición: una palabra visible
        // puede vivir completa dentro del preedit y solo el índice
        // presentacional la identifica. No se rechaza el interior ni se mapea
        // a confirmado.
        let presentation_hit = self.presentation_cell_hit_at(tree, position);
        // 2) Composición: se CONFIRMA solo si la palabra PRESENTACIONAL pulsada
        // intersecta (half-open) el rango NO VACÍO del preedit. Pulsar otra
        // palabra, un separador o el padding conserva el `clear` previo y no
        // emite `on_change`. Se construye UN solo snapshot de presentación.
        let commit_text = {
            let state = self.state.borrow();
            let presentation = state.composition_presentation();
            let press_cell = match presentation_hit {
                TextPointHit::Cell(index) => Some(index),
                _ => None,
            };
            match (presentation.as_ref(), press_cell) {
                (Some(presentation), Some(index)) => {
                    let pressed_word = word_range_at(presentation.text(), index);
                    let (preedit_start, preedit_end) = presentation.preedit_range();
                    let intersects = pressed_word.is_some_and(|(word_start, word_end)| {
                        preedit_start < preedit_end
                            && word_start < preedit_end
                            && preedit_start < word_end
                    });
                    // Un preedit vacío (`preedit_start == preedit_end`) nunca
                    // habilita el commit. El texto es el CRUDO: `commit_preedit`
                    // aplica su propia normalización de saltos.
                    if intersects {
                        state.preedit().map(|preedit| preedit.text.clone())
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        let had_preedit = {
            let state = self.state.borrow();
            state.preedit().is_some()
        };
        let mut commit_mark = None;
        if had_preedit {
            match commit_text {
                Some(text) => {
                    let mut state = self.state.borrow_mut();
                    commit_mark = Some(state.begin_edit());
                    state.commit_preedit(text);
                }
                None => self.state.borrow_mut().clear_preedit(),
            }
            self.preferred_x.set(None);
            self.cursor_affinity.set(None);
        }
        // 3) Tras commit/clear se vuelve a medir sobre el texto CONFIRMADO: el
        // índice presentacional NO se reutiliza ni se remapea con el conteo del
        // preedit crudo, porque `commit_preedit` normaliza CRLF/CR a LF.
        // La celda sigue mandando: la mitad derecha de la última letra antes de
        // un separador selecciona la palabra real, no el separador. Distingue
        // `OutsideText` (padding con layout) de la falta de geometría.
        let hit = self.touch_hit_at(tree, position);
        let press_on_word = match hit {
            TextPointHit::Cell(index) => {
                let state = self.state.borrow();
                word_range_at(state.text(), index).is_some()
            }
            _ => false,
        };
        // Heurística "junto al caret": una PALABRA bajo el dedo gana siempre a
        // la banda del caret. `OutsideText` colapsa al caret aunque esté lejos
        // (nunca selecciona la palabra del cursor). Sin palabra, un press en la
        // banda del caret (espacio/puntuación) conserva el caret y no inventa
        // ancla ni tiradores. Con selección previa no colapsada se mantiene el
        // flujo de selección existente.
        let (collapsed_selection, has_text) = {
            let state = self.state.borrow();
            (state.selection().is_none(), !state.text().is_empty())
        };
        // `OutsideText` solo colapsa con texto: en un área vacía se conserva el
        // flujo previo (la máscara decide si hay menú que ofrecer).
        let outside_text = has_text && hit == TextPointHit::OutsideText;
        let near_caret = !press_on_word && self.caret_near_press(tree, position);
        if collapsed_selection && (outside_text || near_caret) {
            self.notify_committed_edit(tree, &mut commit_mark);
            if !self.contains_all(tree) {
                self.deactivate_touch_selection(tree);
                return;
            }
            self.open_collapsed_caret_menu(tree, position, previous_ime);
            return;
        }
        if !self.begin_touch_selection() {
            self.notify_committed_edit(tree, &mut commit_mark);
            if !self.contains_all(tree) {
                self.deactivate_touch_selection(tree);
                return;
            }
            self.sync_visuals_impl(tree);
            self.publish_text_input_change(tree);
            return;
        }
        // La celda manda en el `Started`; para `OutsideText`/`NoGeometry` se
        // conserva el hit-test de caret previo (degradado sin layout).
        let index = match hit {
            TextPointHit::Cell(index) => index,
            _ => match self.touch_index_at(tree, position) {
                Some((index, _affinity)) => index,
                None => {
                    self.notify_committed_edit(tree, &mut commit_mark);
                    self.deactivate_touch_selection(tree);
                    if self.contains_all(tree) {
                        self.sync_visuals_impl(tree);
                        self.publish_text_input_change(tree);
                    }
                    return;
                }
            },
        };
        let (endpoints, anchor) = {
            let mut state = self.state.borrow_mut();
            state.select_word_at(index);
            (state.selection(), state.selection().map(|(start, _)| start))
        };
        let ordered = endpoints.map(|(start, end)| SelectionEndpoints::new(start, end));
        self.cursor_affinity
            .set(endpoints.map(|(_, end)| (end, CaretAffinity::Upstream)));
        let anchored = {
            let state = self.state.borrow();
            state.anchored_selection()
        };
        self.touch_snapshot.set(Some(anchored));
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.set_base_selection(ordered);
            selection.set_word_anchor(anchor);
            selection.set_dragging(None);
        }
        // Un commit cambia el TEXTO confirmado: se notifica UNA sola vez, sin
        // préstamo vivo, con selección/ancla ya fijadas y antes de cualquier
        // retorno/defer/apertura de menú (que pueden ejecutar callbacks). Las
        // rutas anteriores a la selección también consumen el aviso.
        self.notify_committed_edit(tree, &mut commit_mark);
        if !self.contains_all(tree) {
            self.deactivate_touch_selection(tree);
            return;
        }
        let mask = self.menu_mask();
        if mask.is_empty() {
            // Sin acciones: no se adjuntan handles, no se abre watcher/menú y
            // el gesto no queda activo.
            self.touch_snapshot.set(None);
            self.deactivate_touch_selection(tree);
            if self.contains_all(tree) {
                self.sync_visuals_impl(tree);
                // La selección de palabra se fijó aunque no haya acciones de
                // menú: con IME visible también se revela.
                self.arm_ime_selection_reveal(tree);
                self.publish_text_input_change(tree);
            }
            return;
        }
        self.attach_touch_handles(tree);
        if defer_to_ended {
            // D2: el ActionMode nativo se difiere a `Ended`. La selección,
            // base/ancla, tiradores, foco, intención de IME y flags ya están
            // fijados; aquí solo se guarda el pending y se publica la vista.
            self.defer_long_press_menu(tree, position, previous_ime, PendingLongPressBranch::Word);
            return;
        }
        let fallback_position = menu_position_below(position);
        let rect = self
            .selection_menu_rect(tree)
            .unwrap_or_else(|| SelectionMenuRect::point(fallback_position));
        // Enfoque del owner ANTES de abrir (contrato D2) y restauración de la
        // intención EXACTA de IME: `on_focus` la enciende, pero el gesto no
        // debe abrir el teclado si antes estaba apagado ni apagarlo si estaba
        // encendido. El flujo queda `preserve_ime` y el dispatcher recibe la
        // intención para conservarla también al aplicar la acción.
        tree.set_focus(Some(self.ids.container));
        restore_ime_intent(tree, previous_ime);
        let options = SelectionMenuOptions {
            rect,
            fallback_position,
            mask,
            attach_handles: true,
            preserve_ime: true,
        };
        let outcome = open_menu_with_context(
            tree,
            &self.touch_selection,
            self.ids.container,
            options,
            self.menu_dispatch_with_ime(Some(previous_ime)),
        );
        if !self.contains_all(tree) {
            self.deactivate_touch_selection(tree);
            return;
        }
        // La apertura conserva la intención de IME previa EXACTA (incluido
        // apagado). La selección de palabra no autoscrollea sin IME visible
        // (el dedo ya está sobre contenido visible); con el teclado visible,
        // el helper intenta mantener ambos extremos y el margen de los
        // tiradores, sujeto al clamp de `scroll_max`.
        self.reveal_pending.set(false);
        if outcome.is_failed() {
            // Sin menú utilizable (mask0/owner/raíz): no queda gesto activo,
            // handles ni watcher; la selección del modelo puede permanecer.
            self.touch_snapshot.set(None);
            self.deactivate_touch_selection(tree);
            if !self.contains_all(tree) {
                return;
            }
        }
        self.sync_visuals_impl(tree);
        self.arm_ime_selection_reveal(tree);
        self.publish_text_input_change(tree);
    }

    /// ¿El `Started` nace sobre el caret colapsado/`None` del área?
    ///
    /// Solo geometría: no mueve caret, no selecciona y no crea widgets.
    /// Devuelve `false` si el texto está vacío, si hay una selección no
    /// colapsada o si falta layout (fallback conservador: se prefiere el flujo
    /// de selección de palabra antes que robar el caret). Usa la MISMA
    /// geometría multilínea del menú/tiradores (padding y scroll reales) pero
    /// con la afinidad GUARDADA/PINTADA del caret
    /// ([`Self::affinity_for_view`]), no la default: en una frontera de wrap el
    /// press sobre el caret pintado debe ser near aunque la otra afinidad caiga
    /// en la línea vecina. Se compara con [`point_near_caret`].
    fn caret_near_press(&self, tree: &mut WidgetTree, position: [f32; 2]) -> bool {
        if !self.contains_all(tree) {
            return false;
        }
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        if view.text.is_empty() || view.selection.is_some() {
            return false;
        }
        let Some(origin) = absolute_origin(tree, self.ids.content) else {
            return false;
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        let affinity = self.affinity_for_view(&view, &layout);
        let rect =
            selection_menu_rect_from_layout(&self.visuals, origin, &layout, &view, Some(affinity));
        point_near_caret(rect, position)
    }

    /// Abre el menú del caret colapsado SIN seleccionar palabra ni adjuntar
    /// tiradores. Con presenter nativo instalado NO se muestra todavía: inicia
    /// el gesto, fija foco/flags/pending y el `Ended` abre una sola vez.
    ///
    /// La máscara es la ACTUAL del editor (`menu_mask`), así que con texto
    /// ofrece SelectAll y, si hay backend de clipboard, Paste; nunca se
    /// hardcodea. El foco se mueve al owner (contrato del menú) y la intención
    /// de IME `previous_ime` se conserva EXACTA —incluido `None`— tanto al
    /// abrir como en el dispatcher de la acción elegida. No toca caret,
    /// selección, ancla ni base del gesto.
    fn open_collapsed_caret_menu(
        &self,
        tree: &mut WidgetTree,
        position: [f32; 2],
        previous_ime: Option<WidgetId>,
    ) {
        if !self.contains_all(tree) {
            return;
        }
        let mask = self.menu_mask();
        if mask.is_empty() {
            // No hay acciones que ofrecer: solo se enfoca el owner y se
            // conserva la intención de IME exacta.
            tree.set_focus(Some(self.ids.container));
            restore_ime_intent(tree, previous_ime);
            self.sync_visuals_impl(tree);
            self.publish_text_input_change(tree);
            return;
        }
        if selection_menu_presenter_installed() {
            // D2: misma deferencia que la rama de palabra, conservando caret,
            // ausencia de rango y ausencia de tiradores.
            if !self.begin_touch_selection() {
                if self.contains_all(tree) {
                    self.sync_visuals_impl(tree);
                    self.publish_text_input_change(tree);
                }
                return;
            }
            self.defer_long_press_menu(tree, position, previous_ime, PendingLongPressBranch::Caret);
            return;
        }
        let fallback_position = menu_position_below(position);
        let rect = self
            .selection_menu_rect(tree)
            .unwrap_or_else(|| SelectionMenuRect::point(fallback_position));
        tree.set_focus(Some(self.ids.container));
        restore_ime_intent(tree, previous_ime);
        let options = SelectionMenuOptions {
            rect,
            fallback_position,
            mask,
            attach_handles: false,
            preserve_ime: true,
        };
        let _ = open_menu_with_context(
            tree,
            &self.touch_selection,
            self.ids.container,
            options,
            self.menu_dispatch_with_ime(Some(previous_ime)),
        );
        if !self.contains_all(tree) {
            self.deactivate_touch_selection(tree);
            return;
        }
        // El dedo ya está sobre el caret visible: no se autoscrollea para
        // revelar nada.
        self.reveal_pending.set(false);
        self.sync_visuals_impl(tree);
        self.publish_text_input_change(tree);
    }

    /// `Moved` de un long press activo: extiende desde el ANCLA de la palabra
    /// inicial hasta el índice confirmado actual. El modelo conserva la
    /// dirección ancla→posición y ajusta ambos extremos a grafema. Sin IME
    /// visible no arma reveal ni mueve el scroll (selección táctil v1 sin
    /// autoscroll); con el teclado visible arma el reveal W4 y, si el layout
    /// está limpio, lo consume en el acto.
    fn extend_touch_selection(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        let anchor = {
            let Ok(selection) = self.touch_selection.try_borrow() else {
                return;
            };
            if !selection.is_active() {
                return;
            }
            selection.word_anchor()
        };
        let Some(anchor) = anchor else {
            return;
        };
        let Some((index, affinity)) = self.touch_index_at(tree, position) else {
            return;
        };
        let cursor = {
            let mut state = self.state.borrow_mut();
            state.set_selection(anchor, index);
            state.cursor()
        };
        self.cursor_affinity.set(Some((cursor, affinity)));
        // Intentar el reveal ANTES de repintar: el shaping del texto no cambió
        // y, si el layout previo está limpio, se consume en el acto. Si está
        // sucio queda pendiente para el hook.
        self.arm_ime_reveal(tree);
        self.sync_visuals_impl(tree);
        self.publish_text_input_change(tree);
    }

    /// Cancela el gesto táctil: elimina menú/tiradores/watcher y, opcionalmente,
    /// deselecciona. Publica el snapshot final una vez y nunca emite
    /// `on_change` (el texto confirmado no cambia).
    fn cancel_touch_selection(&self, tree: &mut WidgetTree, deselect: bool) {
        // Un `Cancelled` de long press cierra el gesto completo: se desregistra
        // antes del teardown real.
        unregister_pending_selection_gesture(tree, self.ids.container);
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        if deselect {
            let had_selection = {
                let mut state = self.state.borrow_mut();
                let had = state.selection().is_some();
                state.deselect();
                had
            };
            if had_selection {
                self.cursor_affinity.set(None);
            }
        }
        self.preferred_x.set(None);
        self.sync_visuals_impl(tree);
        self.publish_text_input_change(tree);
    }

    /// Handler de `on_touch_drag` de un tirador.
    ///
    /// `Started` congela selección base y snapshot; `Moved` aplica
    /// `set_selection(ancla_fija, índice_hit)` con granularidad de grafema y
    /// dirección real; `Cancelled` restaura el snapshot SIN desactivar el
    /// gesto ni detachar los tiradores (menú cerrado); `Ended` conserva la
    /// selección y reabre el menú una sola vez.
    ///
    /// La intención de IME del flujo se conserva en TODAS las fases: `Started`
    /// no apaga el teclado y `Ended` reabre el menú con la misma intención
    /// exacta (encendida o apagada) y un dispatcher que también la conserva.
    fn handle_touch_drag(&self, tree: &mut WidgetTree, kind: HandleKind, info: &DragInfo) {
        if !self.contains_all(tree) {
            return;
        }
        match info.phase {
            DragPhase::Started => {
                let base = {
                    let state = self.state.borrow();
                    state
                        .selection()
                        .map(|(start, end)| SelectionEndpoints::new(start, end))
                };
                let Some(base) = base else {
                    return;
                };
                let anchored = {
                    let state = self.state.borrow();
                    state.anchored_selection()
                };
                self.touch_snapshot.set(Some(anchored));
                self.reveal_pending.set(false);
                let started = if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                    // Base y tirador activo ANTES de cerrar el menú: el restore
                    // de `Cancelled` y el registro no dependen del cierre.
                    selection.set_base_selection(Some(base));
                    selection.set_dragging(Some(kind));
                    // El menú no debe tapar el arrastre; sus ids se eliminan
                    // pero owner/tiradores/base se conservan.
                    selection.close_menu(tree);
                    true
                } else {
                    false
                };
                if started {
                    // Mientras el dedo arrastra, una pérdida transitoria de foco
                    // no debe cancelar el gesto.
                    register_pending_selection_gesture(
                        tree,
                        self.ids.container,
                        &self.touch_selection,
                    );
                }
                // La intención de IME NO se apaga aquí: el menú se cierra
                // mientras dura el arrastre, pero el teclado conserva el estado
                // que dejó el gesto (`preserve_ime`). `Ended` reabre con la
                // misma intención exacta.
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
                let Some((index, affinity)) = self.touch_index_at(tree, info.position) else {
                    return;
                };
                let cursor = {
                    let mut state = self.state.borrow_mut();
                    state.set_selection(base.fixed_endpoint(kind), index);
                    state.cursor()
                };
                self.cursor_affinity.set(Some((cursor, affinity)));
                self.reveal_pending.set(false);
                // Arrastre v1 sin autoscroll con el teclado cerrado; con IME
                // visible se revela la selección extendida (W4) antes de
                // repintar si el layout previo está limpio.
                self.arm_ime_reveal(tree);
                self.sync_visuals_impl(tree);
                self.publish_text_input_change(tree);
            }
            DragPhase::Cancelled => {
                let (base, dragging) = match self.touch_selection.try_borrow() {
                    Ok(selection) => (
                        selection.base_selection(),
                        selection.dragging() == Some(kind),
                    ),
                    Err(_) => (None, false),
                };
                if !dragging {
                    return;
                }
                let snapshot = self.touch_snapshot.take();
                {
                    let mut state = self.state.borrow_mut();
                    if let Some((anchor, caret)) = snapshot {
                        state.set_selection(anchor, caret);
                    } else if let Some(base) = base {
                        let (start, end) = base.ordered();
                        state.set_selection(start, end);
                    }
                }
                self.cursor_affinity.set(None);
                // Cancelled restaura la base/snapshot y limpia drag/registro,
                // pero NO desactiva el gesto ni detacha menú/tiradores: no se
                // reabre el menú y los handles siguen vivos con su owner.
                if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
                    selection.set_dragging(None);
                    selection.set_base_selection(None);
                }
                unregister_pending_selection_gesture(tree, self.ids.container);
                if self.contains_all(tree) {
                    // La restauración del snapshot también cambia la selección:
                    // con IME visible se revela por la misma ruta.
                    self.arm_ime_reveal(tree);
                    self.sync_visuals_impl(tree);
                    self.publish_text_input_change(tree);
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
                self.touch_snapshot.set(None);
                let flags = match self.touch_selection.try_borrow() {
                    Ok(selection) => selection.menu_flags(),
                    Err(_) => (true, false),
                };
                let fallback_position = menu_position_below(info.position);
                // Flujo `preserve_ime`: se captura la intención vigente (el
                // arrastre no la tocó en Started/Moved), se restaura antes de
                // reabrir y el dispatcher la conserva al aplicar la acción. El
                // fallback legado sin `preserve_ime` mantiene su política
                // previa (apagar el IME tras la apertura).
                let ime_intent = if flags.1 {
                    Some(tree.ime_active())
                } else {
                    None
                };
                self.reopen_touch_selection_menu(tree, fallback_position, flags, ime_intent);
                if self.contains_all(tree) {
                    self.sync_visuals_impl(tree);
                    self.publish_text_input_change(tree);
                }
            }
        }
    }

    /// Índice de CHAR CONFIRMADO y afinidad visual del punto de ventana.
    ///
    /// Resta el origen real del nodo de texto (padding del content y scroll de
    /// ancestros) y usa el mismo hit-test multilínea que el click. Con preedit
    /// mapea desde la presentación; su interior se rechaza (el long press ya
    /// descarta el preedit antes de llegar aquí).
    fn touch_index_at(
        &self,
        tree: &mut WidgetTree,
        position: [f32; 2],
    ) -> Option<(usize, CaretAffinity)> {
        let origin = absolute_origin(tree, self.ids.text)?;
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        let (presentation, affinity) =
            layout.index_at_point_with_affinity(position[0] - origin[0], position[1] - origin[1]);
        match view.preedit {
            Some((start, end)) => {
                if presentation > start && presentation < end {
                    return None;
                }
                self.state
                    .borrow()
                    .composition_presentation()
                    .map(|presentation_view| {
                        (presentation_view.confirmed_index(presentation), affinity)
                    })
            }
            None => Some((presentation, affinity)),
        }
    }

    /// Hit-test de CELDA sobre el texto de PRESENTACIÓN (preedit CRUDO
    /// incluido), en índices de PRESENTACIÓN.
    ///
    /// No rechaza el interior del preedit ni lo mapea al confirmado: el long
    /// press decide si la palabra pulsada intersecta el rango de composición
    /// antes de confirmar o descartar. Comparte origen y shaping con
    /// [`Self::touch_hit_at`]; `OutsideText`/`NoGeometry` conservan esa misma
    /// distinción.
    fn presentation_cell_hit_at(&self, tree: &mut WidgetTree, position: [f32; 2]) -> TextPointHit {
        let Some(origin) = absolute_origin(tree, self.ids.text) else {
            return TextPointHit::NoGeometry;
        };
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        layout.char_cell_at_point(position[0] - origin[0], position[1] - origin[1])
    }

    /// Hit-test de CELDA del punto de ventana, distinguiendo
    /// [`TextPointHit::OutsideText`] de la falta de geometría.
    ///
    /// Se invoca sobre el texto CONFIRMADO tras commit/clear; el índice de
    /// presentación no se reutiliza (el commit normaliza CRLF/CR a LF). Con
    /// preedit mapea la celda de presentación al índice confirmado; un punto
    /// estrictamente dentro del preedit se trata como fuera. Comparte origen y
    /// shaping con [`Self::touch_index_at`], pero devuelve la celda bajo el dedo
    /// y no la frontera de caret.
    fn touch_hit_at(&self, tree: &mut WidgetTree, position: [f32; 2]) -> TextPointHit {
        let Some(origin) = absolute_origin(tree, self.ids.text) else {
            return TextPointHit::NoGeometry;
        };
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        let hit = layout.char_cell_at_point(position[0] - origin[0], position[1] - origin[1]);
        let TextPointHit::Cell(presentation) = hit else {
            return hit;
        };
        match view.preedit {
            Some((start, end)) => {
                if presentation > start && presentation < end {
                    return TextPointHit::OutsideText;
                }
                let composition = self.state.borrow().composition_presentation();
                let confirmed = match composition {
                    Some(composition) => composition.confirmed_index(presentation),
                    None => presentation,
                };
                TextPointHit::Cell(confirmed)
            }
            None => TextPointHit::Cell(presentation),
        }
    }

    /// Sincroniza posición/visibilidad de los tiradores desde la selección del
    /// layout ACTUAL. No mueve scroll, no arma reveal y no publica snapshots.
    fn sync_touch_handles(&self, tree: &mut WidgetTree, layout: &TextLayout, view: &EditorView) {
        sync_touch_handles_from_state(
            tree,
            &self.ids,
            &self.visuals,
            &self.touch_selection,
            layout,
            view,
        );
    }

    /// Dispatcher ONE-SHOT del menú: mapea la acción a su atajo exacto,
    /// ejecuta [`Self::handle_key`] y, SIN intención capturada, deja
    /// `ime_active = false`. El último snapshot/`on_change` es el de la
    /// operación real (Copy no notifica; Cut y Paste sí, una vez). El
    /// portapapeles solo se lee en un click explícito de `Pegar`.
    ///
    /// El clon usa `TouchSelection`/snapshot PROPIOS (no los reales): el core
    /// limpia la sesión antes del handler y el estado real puede retener el Rc
    /// sin ciclo editor↔dispatcher.
    fn menu_dispatch(&self) -> MenuActionHandler {
        self.menu_dispatch_with_ime(None)
    }

    /// Dispatcher que además conserva la intención de IME `ime_intent` al
    /// aplicar su acción. `None` mantiene la política previa (apagar el IME
    /// tras la acción) para rutas que no capturaron una intención, como el
    /// right-click.
    fn menu_dispatch_with_ime(&self, ime_intent: Option<Option<WidgetId>>) -> MenuActionHandler {
        let real_selection = Rc::downgrade(&self.touch_selection);
        let mut area = self.clone();
        area.touch_selection = Rc::new(RefCell::new(TouchSelection::new()));
        area.touch_snapshot = Rc::new(std::cell::Cell::new(None));
        if area.selection_weak.is_none() {
            area.selection_weak = Some(real_selection);
        }
        action_handler(move |tree: &mut WidgetTree, action: SelectionAction| {
            area.apply_menu_action(tree, action, ime_intent);
        })
    }

    /// Contexto de capacidades para la máscara neutral (sin leer clipboard).
    /// `editable = false` (ReadOnly) oculta cortar/pegar; copiar y seleccionar
    /// todo siguen disponibles.
    fn menu_mask(&self) -> SelectionMenuMask {
        let (has_text, has_selection) = {
            let state = self.state.borrow();
            let has_text = !state.text().is_empty();
            let has_selection = state
                .selection()
                .is_some_and(|(anchor, caret)| anchor != caret);
            (has_text, has_selection)
        };
        SelectionMenuMask::from_context(SelectionMenuContext {
            has_text,
            has_selection,
            editable: self.flags.editable.get(),
            clipboard_available: self
                .visuals
                .clipboard
                .as_ref()
                .is_some_and(|_| Clipboard::is_supported()),
        })
    }

    /// Rect neutral de VENTANA para el menú nativo. Reutiliza los MISMOS
    /// `caret_rect_with_affinity` que los tiradores y el origen absoluto real
    /// (padding + scroll de ancestros); en multilínea devuelve la unión de los
    /// carets de ambos extremos (con el caret activo como referencia si no hay
    /// selección).
    fn selection_menu_rect(&self, tree: &mut WidgetTree) -> Option<SelectionMenuRect> {
        let origin = absolute_origin(tree, self.ids.content)?;
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        let rect = selection_menu_rect_from_layout(&self.visuals, origin, &layout, &view, None);
        Some(clamp_menu_rect_to_visible(tree, self.ids.content, rect))
    }

    fn apply_menu_action(
        &self,
        tree: &mut WidgetTree,
        action: SelectionAction,
        ime_intent: Option<Option<WidgetId>>,
    ) {
        if !self.contains_all(tree) {
            return;
        }
        // Disabled: ninguna acción del menú (ni selección) es interactiva.
        if !self.flags.enabled.get() {
            if let Some(previous_ime) = ime_intent {
                restore_ime_intent(tree, previous_ime);
            }
            return;
        }
        // Defensa fail-closed: Copy/SelectAll siguen permitidos en ReadOnly.
        if !self.flags.editable.get()
            && matches!(action, SelectionAction::Cut | SelectionAction::Paste)
        {
            if let Some(previous_ime) = ime_intent {
                restore_ime_intent(tree, previous_ime);
            }
            return;
        }
        // SelectAll desde el menú táctil NO es un tecleo físico: no debe
        // destruir el gesto. Se selecciona todo, se recrean los tiradores y se
        // reabre el menú con el rect recortado a la zona visible.
        if matches!(action, SelectionAction::SelectAll) {
            self.select_all_from_menu(tree, ime_intent);
            return;
        }
        let _ = self.handle_key(tree, &action.key_info());
        if !self.contains_all(tree) {
            return;
        }
        match ime_intent {
            Some(previous_ime) => restore_ime_intent(tree, previous_ime),
            None => tree.set_ime_active(self.ids.container, false),
        }
        self.sync_visuals_impl(tree);
    }

    /// SelectAll disparado por el menú (engine o ActionMode): conserva/recrea
    /// tiradores y reabre el menú, en vez de pasar por [`Self::handle_key`].
    fn select_all_from_menu(&self, tree: &mut WidgetTree, ime_intent: Option<Option<WidgetId>>) {
        if !self.contains_all(tree) || !self.flags.enabled.get() {
            return;
        }
        let selection_state = self
            .selection_weak
            .as_ref()
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| Rc::clone(&self.touch_selection));
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.select_all();
        }
        self.preferred_x.set(None);
        let affinity = self.navigation_affinity(tree);
        self.set_affinity(affinity);
        self.sync_visuals_impl(tree);
        if !self.contains_all(tree) {
            return;
        }
        // SelectAll desde el menú ancla la vista al INICIO de la selección: el
        // extremo inicial debe quedar visible y el rect del menú se calcula y
        // clampea con ese viewport (los scrolls posteriores actualizan ambos).
        if tree.scroll_offset(self.ids.container) != [0.0, 0.0] {
            tree.set_scroll_offset(self.ids.container, [0.0, 0.0]);
            if !self.contains_all(tree) {
                return;
            }
        }
        if let Ok(mut selection) = selection_state.try_borrow_mut() {
            selection.deactivate(tree);
        }
        if !self.contains_all(tree) {
            return;
        }
        if self.menu_mask().is_empty() {
            return;
        }
        let begun = selection_state
            .try_borrow_mut()
            .is_ok_and(|mut selection| selection.begin(self.ids.container));
        if !begun {
            return;
        }
        self.attach_touch_handles_for(tree, &selection_state);
        if !self.contains_all(tree) {
            return;
        }
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        sync_touch_handles_from_state(
            tree,
            &self.ids,
            &self.visuals,
            &selection_state,
            &layout,
            &view,
        );
        if !self.contains_all(tree) {
            return;
        }
        let rect = self.selection_menu_rect(tree).unwrap_or_else(|| {
            SelectionMenuRect::point(absolute_origin(tree, self.ids.content).unwrap_or([0.0, 0.0]))
        });
        let fallback_position = menu_position_below([rect.x + rect.width * 0.5, rect.y]);
        let options = SelectionMenuOptions {
            rect,
            fallback_position,
            mask: self.menu_mask(),
            attach_handles: true,
            preserve_ime: true,
        };
        let _ = open_menu_with_context(
            tree,
            &selection_state,
            self.ids.container,
            options,
            self.menu_dispatch_with_ime(ime_intent),
        );
        if !self.contains_all(tree) {
            return;
        }
        match ime_intent {
            Some(previous_ime) => restore_ime_intent(tree, previous_ime),
            None => tree.set_ime_active(self.ids.container, false),
        }
    }

    /// Ruta del right-click de macOS: abre el menú neutral sin mover
    /// selección/caret y opcionalmente sin crear tiradores ni tocar IME.
    /// [`TextArea::new`] instala el handler que la llama; no se ejecuta por sí
    /// sola.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn open_context_menu(
        &self,
        tree: &mut WidgetTree,
        position: [f32; 2],
        attach_handles: bool,
        preserve_ime: bool,
    ) -> bool {
        if !self.contains_all(tree) || !self.flags.enabled.get() {
            return false;
        }
        let rect = self
            .selection_menu_rect(tree)
            .unwrap_or_else(|| SelectionMenuRect::point(position));
        let options = SelectionMenuOptions {
            rect,
            fallback_position: position,
            mask: self.menu_mask(),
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
        if !preserve_ime {
            tree.set_ime_active(self.ids.container, false);
        }
        if attach_handles && !outcome.is_failed() {
            self.attach_touch_handles(tree);
            if self.contains_all(tree) {
                self.sync_visuals_impl(tree);
            }
        }
        !outcome.is_failed()
    }

    /// Aplica una tecla. Devuelve `true` si la consumió.
    pub fn handle_key(&self, tree: &mut WidgetTree, info: &KeyInfo) -> bool {
        // Un callback puede haber eliminado `content`/`text` dejando vivo el
        // contenedor (y con foco). Toda la edición/navegación usa esos ids, así
        // que se exige el subárbol completo, no solo el contenedor.
        if !self.contains_all(tree) {
            return false;
        }
        // ReadOnly: solo navegación/selección/copiar. Edición, borrado,
        // pegar/cortar y Enter (que en multilínea inserta salto) no se
        // consumen ni mutan el modelo.
        if !self.flags.editable.get() && !read_only_allows_key(info, true) {
            return false;
        }
        // Una tecla real cierra la UI táctil antes de editar/navegar.
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return false;
        }
        if info.key == EngineKey::Enter && self.on_enter_intercept.borrow().is_some() {
            let composing = self.state.borrow().preedit().is_some();
            if composing {
                // Un Enter de bloque confirma primero la composición activa.
                // Así el snapshot del interceptor describe texto confirmado y
                // consumirlo no descarta la palabra que el IME estaba editando.
                let mark = self.state.borrow_mut().begin_edit();
                self.state.borrow_mut().commit_composition_for_key();
                let changed = self.state.borrow_mut().finish_edit(&mark);
                tree.set_text_input_composing(self.ids.container, false);
                self.preferred_x.set(None);
                self.cursor_affinity.set(None);
                self.arm_reveal();
                self.sync_visuals_impl(tree);
                if changed {
                    let text = self.state.borrow().text().to_owned();
                    self.emit_change(tree, &text);
                }
                self.publish_text_input_change(tree);
                if !self.contains_all(tree) {
                    return true;
                }
            }
        }
        if info.key == EngineKey::Enter && self.state.borrow().preedit().is_none() {
            let pending = self.on_enter_intercept.borrow_mut().take();
            if let Some(mut handler) = pending {
                let snapshot = TextEditSnapshot::from_state(&self.state.borrow());
                let consumed = handler(tree, &snapshot);
                if self.on_enter_intercept.borrow().is_none() {
                    *self.on_enter_intercept.borrow_mut() = Some(handler);
                }
                if consumed {
                    return true;
                }
                if !self.contains_all(tree) {
                    return true;
                }
            }
        }
        if info.key == EngineKey::Backspace {
            let at_start = self.state.borrow().is_at_start_for_key();
            if at_start {
                let pending = self.on_backspace_at_start.borrow_mut().take();
                if let Some(mut handler) = pending {
                    let marked = self.state.borrow_mut().finish_composition_in_place();
                    if marked {
                        self.publish_text_input_change(tree);
                    }
                    let snapshot = TextEditSnapshot::from_state(&self.state.borrow());
                    handler(tree, &snapshot);
                    if self.on_backspace_at_start.borrow().is_none() {
                        *self.on_backspace_at_start.borrow_mut() = Some(handler);
                    }
                    return true;
                }
            }
        }
        // Cmd/Ctrl+Home/End/↑/↓ no son movimientos de LÍNEA VISUAL: se dejan
        // sin consumir para no robar atajos (doc start/end, historial…). El
        // contrato de `apply_key` para single-line tampoco los intercepta aquí.
        if (info.modifiers.cmd || info.modifiers.ctrl)
            && matches!(
                info.key,
                EngineKey::ArrowUp | EngineKey::ArrowDown | EngineKey::Home | EngineKey::End
            )
        {
            return false;
        }
        let vertical = matches!(info.key, EngineKey::ArrowUp | EngineKey::ArrowDown);
        if !vertical {
            // Cualquier movimiento/edición horizontal invalida la `x`
            // preferida de ↑/↓.
            self.preferred_x.set(None);
        }
        if matches!(
            info.key,
            EngineKey::ArrowUp | EngineKey::ArrowDown | EngineKey::Home | EngineKey::End
        ) && !self.finish_composition_before_move(tree)
        {
            return true;
        }
        match info.key {
            EngineKey::ArrowUp => return self.move_vertical(tree, -1, info.modifiers.shift),
            EngineKey::ArrowDown => return self.move_vertical(tree, 1, info.modifiers.shift),
            EngineKey::Home => return self.move_line_edge(tree, true, info.modifiers.shift),
            EngineKey::End => return self.move_line_edge(tree, false, info.modifiers.shift),
            _ => {}
        }

        let (before, before_selection, before_cursor, before_composing) = {
            let state = self.state.borrow();
            (
                state.text().to_owned(),
                state.selection(),
                state.cursor(),
                state.preedit().is_some(),
            )
        };
        let mark = self.state.borrow_mut().begin_edit();
        let action = { self.state.borrow_mut().apply_key(info) };
        match action {
            EditAction::None => false,
            EditAction::Changed => {
                let (after_selection, after_cursor, after_composing) = {
                    let state = self.state.borrow();
                    (state.selection(), state.cursor(), state.preedit().is_some())
                };
                let changed = self.state.borrow_mut().finish_edit(&mark);
                // Terminar la composición también se publica: el caret que se
                // veía era el del IME aunque el confirmado no cambie.
                let moved = changed
                    || before_selection != after_selection
                    || before_cursor != after_cursor
                    || before_composing != after_composing;
                let affinity =
                    self.affinity_after_changed_key(tree, info, &before, before_selection);
                self.set_affinity(affinity);
                if moved {
                    self.arm_reveal();
                }
                self.sync_visuals_impl(tree);
                if changed {
                    let after = self.state.borrow().text().to_owned();
                    self.emit_change(tree, &after);
                }
                if moved {
                    self.publish_text_input_change(tree);
                }
                true
            }
            EditAction::Cut(text) => {
                write_clipboard(self.visuals.clipboard.as_ref(), &text);
                let changed = self.state.borrow_mut().finish_edit(&mark);
                let affinity = before_selection
                    .map(|(start, _)| self.collapse_affinity(tree, &before, start))
                    .unwrap_or(CaretAffinity::Upstream);
                self.set_affinity(affinity);
                self.arm_reveal();
                self.sync_visuals_impl(tree);
                if changed {
                    let after = self.state.borrow().text().to_owned();
                    self.emit_change(tree, &after);
                }
                self.publish_text_input_change(tree);
                true
            }
            EditAction::Copy(text) => {
                write_clipboard(self.visuals.clipboard.as_ref(), &text);
                true
            }
            EditAction::Paste => {
                if let Some(text) = read_clipboard(self.visuals.clipboard.as_ref()) {
                    self.state.borrow_mut().paste_str(&text);
                    let changed = self.state.borrow_mut().finish_edit(&mark);
                    if changed {
                        let affinity =
                            self.affinity_after_insert(tree, &before, before_selection, &text);
                        self.set_affinity(affinity);
                    }
                    if changed {
                        self.arm_reveal();
                    }
                    self.sync_visuals_impl(tree);
                    if changed {
                        let after = self.state.borrow().text().to_owned();
                        self.emit_change(tree, &after);
                    }
                    // Pegar lo mismo que estaba seleccionado no cambia el
                    // texto, pero sí la selección: Android debe saberlo.
                    self.publish_text_input_change(tree);
                }
                true
            }
        }
    }

    /// Confirma en su sitio la composición de Android antes de un movimiento
    /// que se resuelve con el layout. `false`: un callback desmontó el editor.
    fn finish_composition_before_move(&self, tree: &mut WidgetTree) -> bool {
        let mark = self.state.borrow_mut().begin_edit();
        let finished = self.state.borrow_mut().finish_composition_in_place();
        let changed = self.state.borrow_mut().finish_edit(&mark);
        if !finished {
            return true;
        }
        self.arm_reveal();
        self.sync_visuals_impl(tree);
        if changed {
            let text = self.state.borrow().text().to_owned();
            self.emit_change(tree, &text);
        }
        self.publish_text_input_change(tree);
        self.contains_all(tree)
    }

    /// ↑ (`direction = -1`) o ↓ (`direction = 1`) por línea VISUAL,
    /// conservando la `x` preferida cuando es viable.
    ///
    /// En el inicio de una línea se usa la x de esa LÍNEA. La línea actual y
    /// la afinidad del destino salen de la geometría VISUAL
    /// ([`TextLayout::line_at_cursor`] / [`TextLayout::index_at_point_with_affinity`]):
    /// desde el fin de una línea con wrap (Upstream) ↑/↓ no saltan al inicio
    /// de la línea siguiente.
    fn move_vertical(&self, tree: &mut WidgetTree, direction: isize, extend: bool) -> bool {
        let (text, cursor, before_selection) = {
            let state = self.state.borrow();
            (state.text().to_owned(), state.cursor(), state.selection())
        };
        let layout = self.compute_text_layout(tree, &text, ShapingText::Confirmed);
        if layout.line_count() == 0 {
            return true;
        }
        let current_affinity = self.affinity_for(&layout, cursor);
        let current_line = layout.line_at_cursor(cursor, current_affinity).unwrap_or(0);
        let target_line = if direction < 0 {
            current_line.saturating_sub(1)
        } else {
            (current_line + 1).min(layout.line_count() - 1)
        };
        let Some(bounds) = layout.line_bounds(target_line) else {
            return true;
        };
        let current_bounds = layout.line_bounds(current_line);
        let x = self
            .preferred_x
            .get()
            .unwrap_or_else(|| match current_bounds {
                Some(bounds)
                    if bounds.start_char == cursor
                        && current_affinity == CaretAffinity::Downstream =>
                {
                    bounds.rect.x
                }
                _ => layout.caret_rect_with_affinity(cursor, current_affinity).x,
            });
        let y = bounds.rect.y + bounds.rect.height * 0.5;
        let (target, target_affinity) = layout.index_at_point_with_affinity(x, y);
        self.set_cursor_with_affinity(target, target_affinity, extend);
        self.preferred_x.set(Some(x));
        let moved = {
            let state = self.state.borrow();
            state.cursor() != cursor || state.selection() != before_selection
        };
        if moved {
            self.arm_reveal();
        }
        self.sync_visuals_impl(tree);
        if moved {
            self.publish_text_input_change(tree);
        }
        true
    }

    /// Home/End de la línea VISUAL actual (según la afinidad del cursor).
    /// `end_char` incluye el `\n` cuando la línea termina en salto explícito,
    /// así que End se posa ANTES del salto. Home fija Downstream (inicio de la
    /// línea); End fija Upstream (fin de la línea), por lo que End en un wrap
    /// permanece en la línea visual actual aunque comparta índice con el inicio
    /// de la siguiente.
    fn move_line_edge(&self, tree: &mut WidgetTree, home: bool, extend: bool) -> bool {
        let (text, cursor, before_selection) = {
            let state = self.state.borrow();
            (state.text().to_owned(), state.cursor(), state.selection())
        };
        let layout = self.compute_text_layout(tree, &text, ShapingText::Confirmed);
        let current_affinity = self.affinity_for(&layout, cursor);
        let Some(line_index) = layout.line_at_cursor(cursor, current_affinity) else {
            let mut state = self.state.borrow_mut();
            if home {
                state.move_home(extend);
            } else {
                state.move_end(extend);
            }
            let new_cursor = state.cursor();
            drop(state);
            let affinity = if home || new_cursor == 0 {
                CaretAffinity::Downstream
            } else {
                CaretAffinity::Upstream
            };
            self.cursor_affinity.set(Some((new_cursor, affinity)));
            let moved = new_cursor != cursor || self.state.borrow().selection() != before_selection;
            if moved {
                self.arm_reveal();
                self.publish_text_input_change(tree);
            }
            self.sync_visuals_impl(tree);
            return true;
        };
        let Some(bounds) = layout.line_bounds(line_index) else {
            return true;
        };
        let (target, affinity) = if home {
            (bounds.start_char, CaretAffinity::Downstream)
        } else {
            (
                bounds
                    .end_char
                    .saturating_sub(usize::from(bounds.hard_break))
                    .max(bounds.start_char),
                CaretAffinity::Upstream,
            )
        };
        self.set_cursor_with_affinity(target, affinity, extend);
        let moved = {
            let state = self.state.borrow();
            state.cursor() != cursor || state.selection() != before_selection
        };
        if moved {
            self.arm_reveal();
            self.publish_text_input_change(tree);
        }
        self.sync_visuals_impl(tree);
        true
    }

    /// Limpia el estado del gesto de ratón. Idempotente; `Ended`, `Cancelled`
    /// y el arranque de un gesto nuevo lo usan para que un `Moved` tardío no
    /// reconstruya una selección muerta.
    fn cancel_mouse_gesture(&self) {
        self.mouse_anchor.set(None);
        self.mouse_pending.set(false);
    }

    /// Tick de autoscroll (E3): extiende la selección con la última posición
    /// lógica del puntero, reutilizando el mismo hit-test que `Moved`. No
    /// arma reveal ni sintetiza eventos de puntero; el desplazamiento ya lo
    /// aplicó el árbol con `scroll_by`.
    fn autoscroll_tick(&self, tree: &mut WidgetTree, pointer: [f32; 2]) {
        if !self.flags.enabled.get() || !self.contains_all(tree) {
            tree.stop_autoscroll(self.ids.container);
            return;
        }
        let Some(anchor) = self.mouse_anchor.get() else {
            return;
        };
        let Some((index, affinity)) = self.touch_index_at(tree, pointer) else {
            return;
        };
        self.state.borrow_mut().set_selection(anchor, index);
        self.set_affinity(affinity);
        self.preferred_x.set(None);
        self.sync_visuals_impl(tree);
        if self.contains_all(tree) {
            self.publish_text_input_change(tree);
        }
    }

    /// Selección por arrastre de ratón (desktop). Solo mouse: el touch sigue
    /// en el listener interno de drag táctil de los tiradores y aquí NO se abre
    /// menú.
    ///
    /// * `Started` (tras el slop, `total` en cero): cierra el gesto táctil,
    ///   enfoca + IME, deselecciona y marca pending.
    /// * Primer `Moved`: reconstruye el press con `position - total` y fija el
    ///   ancla; los siguientes aplican `set_selection(ancla, índice)` con la
    ///   afinidad del punto.
    /// * `Ended`: limpia el gesto y CONSERVA la selección.
    /// * `Cancelled`: limpia el gesto y colapsa la selección (misma política
    ///   que `SelectableText`).
    ///
    /// El reveal reutiliza `arm_reveal` + `try_reveal_pending_now`: con el
    /// puntero fuera del viewport, el autoscroll vertical es el mecanismo
    /// existente (sin timers).
    fn handle_mouse_drag(&self, tree: &mut WidgetTree, info: &DragInfo) {
        if !self.contains_all(tree) || !self.flags.enabled.get() {
            return;
        }
        match info.phase {
            DragPhase::Started => {
                tree.stop_autoscroll(self.ids.container);
                self.deactivate_touch_selection(tree);
                if !self.contains_all(tree) {
                    return;
                }
                self.cancel_mouse_gesture();
                self.preferred_x.set(None);
                self.state.borrow_mut().deselect();
                self.mouse_pending.set(true);
                tree.set_focus(Some(self.ids.container));
                self.sync_visuals_impl(tree);
            }
            DragPhase::Moved => {
                if !self.mouse_pending.get() {
                    return;
                }
                let anchor = match self.mouse_anchor.get() {
                    Some(anchor) => anchor,
                    None => {
                        // `total` acumula desde la presión real: el primer
                        // `Moved` recupera el origen aunque `Started` llegara
                        // con delta cero.
                        let press = [
                            info.position[0] - info.total[0],
                            info.position[1] - info.total[1],
                        ];
                        let Some((index, _)) = self.touch_index_at(tree, press) else {
                            return;
                        };
                        self.mouse_anchor.set(Some(index));
                        index
                    }
                };
                let Some((index, affinity)) = self.touch_index_at(tree, info.position) else {
                    return;
                };
                self.state.borrow_mut().set_selection(anchor, index);
                self.set_affinity(affinity);
                self.preferred_x.set(None);
                self.sync_visuals_impl(tree);
                // Fuera del viewport el autoscroll es el único mecanismo: se
                // descarta el reveal one-shot (saltaría al límite y dejaría la
                // selección clavada en el mismo índice). Dentro, se conserva
                // el reveal de caret de teclado/IME.
                let outside = tree
                    .autoscroll_distance(self.ids.container, info.position)
                    .is_some_and(|distance| distance[0].abs() > 0.0 || distance[1].abs() > 0.0);
                if outside {
                    self.reveal_pending.set(false);
                } else {
                    self.arm_reveal();
                    self.try_reveal_pending_now(tree);
                }
                if self.contains_all(tree) {
                    self.publish_text_input_change(tree);
                }
                // Fuera del viewport: autoscroll por ticks; dentro: se detiene
                // hasta un nuevo `Moved` que lo justifique. El salto exacto de
                // `Moved` (arriba) se conserva.
                if outside {
                    let tick_area = self.clone();
                    tree.start_or_update_autoscroll(
                        self.ids.container,
                        self.ids.container,
                        info.position,
                        Box::new(move |tree, pointer| tick_area.autoscroll_tick(tree, pointer)),
                    );
                } else {
                    tree.stop_autoscroll(self.ids.container);
                }
            }
            DragPhase::Ended => {
                tree.stop_autoscroll(self.ids.container);
                self.cancel_mouse_gesture();
            }
            DragPhase::Cancelled => {
                tree.stop_autoscroll(self.ids.container);
                if !self.mouse_pending.get() {
                    return;
                }
                self.cancel_mouse_gesture();
                self.preferred_x.set(None);
                self.state.borrow_mut().deselect();
                self.sync_visuals_impl(tree);
                self.publish_text_input_change(tree);
            }
        }
    }

    /// Click con posición de ventana: resta el origen REAL del texto (padding
    /// del content y scroll de ancestros incluidos) y aplica el hit-test
    /// multilínea con la afinidad derivada del lado visual del clúster. Sin
    /// layout computado degrada a caret al final.
    ///
    /// Con preedit activo el hit-test usa el layout de PRESENTACIÓN y mapea el
    /// índice a CONFIRMADO. Un click dentro del preedit o en su borde mueve el
    /// cursor del IME, como en `TextField`; estrictamente dentro no mueve el
    /// caret confirmado, que no puede apuntar a texto sin confirmar.
    fn handle_click(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        if !self.flags.enabled.get() || !tree.contains(self.ids.text) {
            // Disabled: el click no mueve caret ni selecciona nada.
            return;
        }
        // Un click real en el editor cierra la UI táctil (menú/tiradores)
        // ANTES de mover el caret: la selección nueva es la del click, no la
        // del gesto anterior.
        self.deactivate_touch_selection(tree);
        if !self.contains_all(tree) {
            return;
        }
        self.preferred_x.set(None);
        // Tocar el editor enfocado reclama el teclado aunque el usuario lo
        // hubiera cerrado o el foco viniera de una restauración, igual que
        // `TextField`. ReadOnly no pide IME.
        if self.flags.editable.get() && tree.focused() == Some(self.ids.container) {
            tree.set_ime_active(self.ids.container, true);
        }
        let Some(origin) = absolute_origin(tree, self.ids.text) else {
            let (before_cursor, before_selection) = {
                let state = self.state.borrow();
                (state.cursor(), state.selection())
            };
            self.state.borrow_mut().move_end(false);
            let cursor = self.state.borrow().cursor();
            let affinity = if cursor == 0 {
                CaretAffinity::Downstream
            } else {
                CaretAffinity::Upstream
            };
            self.set_affinity(affinity);
            let moved = {
                let state = self.state.borrow();
                state.cursor() != before_cursor || state.selection() != before_selection
            };
            if moved {
                self.arm_reveal();
            }
            self.sync_visuals_impl(tree);
            self.publish_text_input_change(tree);
            // Sin layout el caret degrada, pero la re-petición de IME no:
            // tocar el mismo editor ya enfocado debe volver a mostrar el
            // teclado (no-op si no es el dueño/foco). ReadOnly no pide IME.
            if self.flags.editable.get() {
                tree.request_ime(self.ids.container);
            }
            return;
        };
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = self.compute_text_layout(tree, &view.text, ShapingText::Presentation);
        let local_x = position[0] - origin[0];
        let local_y = position[1] - origin[1];
        let (presentation_index, affinity) = layout.index_at_point_with_affinity(local_x, local_y);
        let inside_preedit = view
            .preedit
            .is_some_and(|(start, end)| presentation_index > start && presentation_index < end);
        let confirmed_index = if inside_preedit {
            None
        } else if view.preedit.is_some() {
            self.state
                .borrow()
                .composition_presentation()
                .map(|presentation| presentation.confirmed_index(presentation_index))
        } else {
            Some(presentation_index)
        };
        let click_count = tree.pointer_click_count();
        if click_count >= 2
            && let Some(index) = confirmed_index
        {
            // Multi-click del ratón: doble = palabra UAX #29 bajo el puntero;
            // triple o más = línea LÓGICA (párrafo entre '\n') que contiene el
            // índice, SIN incluir el '\n' final. Solo ratón.
            let text = self.state.borrow().text().to_owned();
            let mut state = self.state.borrow_mut();
            if click_count == 2 {
                state.select_word_at(index);
            } else {
                let (start, end) = logical_line_range_at(&text, index);
                state.set_selection(start, end);
            }
            drop(state);
            self.set_affinity(CaretAffinity::Downstream);
            self.arm_reveal();
            self.sync_visuals_impl(tree);
            self.publish_text_input_change(tree);
            if self.flags.editable.get() {
                tree.request_ime(self.ids.container);
            }
            return;
        }
        if let Some((start, end)) = view.preedit {
            let cursor = (start..=end).contains(&presentation_index).then(|| {
                let byte = |index: usize| {
                    view.text
                        .char_indices()
                        .nth(index)
                        .map_or(view.text.len(), |(byte, _)| byte)
                };
                byte(presentation_index) - byte(start)
            });
            let _ = self
                .state
                .borrow_mut()
                .set_preedit_cursor(cursor.map(|byte| (byte, byte)));
        }
        if let Some(index) = confirmed_index {
            self.set_cursor_with_affinity(index, affinity, false);
        }
        self.arm_reveal();
        self.sync_visuals_impl(tree);
        self.publish_text_input_change(tree);
        // Re-petición de IME tras colocar el caret: foco e `ime_active` no
        // cambian al tocar el MISMO editor, así que el serial es la señal que
        // permite re-aplicar `set_ime_allowed(true)` una vez por toque.
        // ReadOnly no pide teclado virtual.
        if self.flags.editable.get() {
            tree.request_ime(self.ids.container);
        }
    }

    /// Shapea el texto con el ancho REAL del nodo de texto (o el fallback del
    /// viewport si aún no hay layout) y el mismo estilo de su `Paint::Text`.
    fn compute_text_layout(
        &self,
        tree: &mut WidgetTree,
        text: &str,
        shaping_text: ShapingText,
    ) -> Rc<TextLayout> {
        let width = text_width(tree, &self.ids, &self.visuals);
        let style = TextStyle {
            font_size: self.visuals.font_size.get(),
            family: None,
            weight: self.visuals.font_weight.get(),
        };
        let state = self.state.borrow();
        let options = self.visuals.text_options.get();
        if has_extended_layout_options(options) {
            layout_cached_with_options(
                &self.layout_cache,
                tree.text_system_mut(),
                &state,
                text,
                &style,
                Some(width.max(1.0)),
                WRAP_ANYWHERE,
                options,
                shaping_text,
            )
        } else {
            layout_cached(
                &self.layout_cache,
                tree.text_system_mut(),
                &state,
                text,
                &style,
                Some(width.max(1.0)),
                WRAP_ANYWHERE,
                shaping_text,
            )
        }
    }

    /// Emite `on_change` sin retener ningún préstamo del estado ni del
    /// callback durante la llamada de usuario.
    fn emit_change(&self, tree: &mut WidgetTree, text: &str) {
        tree.notify_change(self.ids.container, text.to_owned());
    }

    /// Notifica UNA sola vez un commit de preedit que cambió el TEXTO
    /// confirmado.
    ///
    /// La marca se CONSUME: ninguna ruta posterior puede repetir la
    /// notificación. Sin préstamo del estado durante el callback; si este
    /// desmonta el subárbol, el llamador revalida con `contains_all` y
    /// desactiva/retorna. Un commit que no altera el neto (p. ej. preedit que
    /// se resuelve a lo mismo) no notifica.
    fn notify_committed_edit(&self, tree: &mut WidgetTree, mark: &mut Option<EditMark>) {
        let Some(mark) = mark.take() else {
            return;
        };
        let changed = self.state.borrow_mut().finish_edit(&mark);
        if changed {
            let text = self.state.borrow().text().to_owned();
            self.emit_change(tree, &text);
        }
    }
}

/// Snapshot de presentación para el registro `InputConnection`.
///
/// Usa la ruta compartida [`editor_snapshot_from_edit`] con
/// [`TextInputKind::MultiLine`], [`KeyboardType::Text`],
/// [`TextInputAction::None`] y `cursor_rect = None` (el protocolo Java no
/// transporta rect). Si el texto
/// excede [`crate::text_input::MAX_TEXT_BYTES`], se devuelve el texto completo
/// con selección `0,0` para que
/// [`crate::text_input::validate_editor_snapshot`] lo rechace y el árbol falle
/// cerrado (cancela la sesión) sin entregar datos inconsistentes a Java. Un
/// fallo de mapeo con texto válido no es alcanzable con las invariantes de
/// [`TextEditState`]; el fallback evita `unwrap`/pánico en la frontera.
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
fn registration_snapshot(state: &TextEditState) -> TextInputEditorSnapshot {
    editor_snapshot_from_edit(
        state,
        TextInputKind::MultiLine,
        KeyboardType::Text,
        TextInputAction::None,
        None,
    )
    .unwrap_or_else(|| TextInputEditorSnapshot {
        text: state.text().to_owned(),
        selection: Utf16Selection::new(0, 0),
        composing: None,
        kind: TextInputKind::MultiLine,
        keyboard: KeyboardType::Text,
        action: TextInputAction::None,
        cursor_rect: None,
    })
}

/// Sanea un valor de tamaño: no finito o menor que `min` → `min`.
fn sanitize_positive(value: f32, min: f32) -> f32 {
    if value.is_finite() && value >= min {
        value
    } else {
        min
    }
}

/// Sanea un padding/radio: no finito o negativo → 0.
fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        0.0
    }
}

/// Normaliza el mínimo de `TextAreaHeightMode::Auto`: `NaN`, negativos y
/// cualquier no finito (`±inf`) → `0`, y después nunca menor que el mínimo de
/// una línea real (`line_min`).
fn normalize_auto_min(value: f32, line_min: f32) -> f32 {
    let value = if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    };
    value.max(line_min)
}

/// Normaliza el máximo de `TextAreaHeightMode::Auto`: cualquier no finito
/// (`±inf`, `NaN`) → `None`; negativos → `0`; y si queda por debajo de `min`,
/// se eleva a `min` (documentado: `min > max` ⇒ `max = min`).
fn normalize_auto_max(value: Option<f32>, min: f32) -> Option<f32> {
    match value {
        Some(value) if value.is_finite() => Some(value.max(0.0).max(min)),
        _ => None,
    }
}

/// Origen en coordenadas del `content` para un tirador 18×18 centrado en el
/// rect de caret del extremo y colocado DEBAJO de él
/// ([`handle_origin_below`]). `content` es el padre de los tiradores: sus
/// posiciones se mueven con el scroll y llevan el padding sumado.
fn handle_origin(visuals: &Visuals, caret: TextRect) -> [f32; 2] {
    handle_origin_below(
        visuals.horizontal_padding.get() + caret.x,
        visuals.vertical_padding.get() + caret.y + caret.height,
    )
}

/// Muestra/oculta UN tirador y ajusta su escape del clip del viewport
/// inmediato. `display = None` lo saca del paint/hit-test; el escape solo se
/// activa cuando está visible (un endpoint fuera de viewport no debe flotar).
fn set_endpoint_handle(tree: &mut WidgetTree, handle: WidgetId, visible: bool) {
    if !tree.contains(handle) {
        return;
    }
    let mut style = tree.style(handle).clone();
    style.display = if visible {
        taffy::Display::Flex
    } else {
        taffy::Display::None
    };
    tree.set_style_keeping_gesture(handle, style);
    tree.set_scroll_clip_escape(handle, visible);
}

/// Sincroniza geometría/visibilidad de los tiradores usando `selection_state`
/// (el estado táctil REAL: el mismo en el editor y en el clon dispatcher).
///
/// El rect del menú se recorta a la zona visible de la ventana/ancestros. Cada
/// extremo se muestra solo si su caret intersecta el viewport interno Y el clip
/// efectivo de los ancestros; el otro extremo no influye.
fn sync_touch_handles_from_state(
    tree: &mut WidgetTree,
    ids: &Ids,
    visuals: &Visuals,
    selection_state: &Rc<RefCell<TouchSelection>>,
    layout: &TextLayout,
    view: &EditorView,
) {
    // El rect del menú nativo se actualiza aunque no existan tiradores
    // (right-click con attach_handles=false): comparte la MISMA geometría de
    // caret/selección y el origen absoluto (scroll incluido).
    if let Some(origin) = absolute_origin(tree, ids.content) {
        let rect = selection_menu_rect_from_layout(visuals, origin, layout, view, None);
        let rect = clamp_menu_rect_to_visible(tree, ids.content, rect);
        update_selection_menu_rect(tree, selection_state, rect);
    }
    let Ok(selection) = selection_state.try_borrow() else {
        return;
    };
    let Some(handles) = selection.handles() else {
        return;
    };
    let Some((anchor, caret)) = view.selection else {
        // S5/H4: sin selección se oculta y se limpia el escape de CADA tirador
        // vivo por separado.
        set_endpoint_handle(tree, handles.start, false);
        set_endpoint_handle(tree, handles.end, false);
        set_touch_target_visible(tree, handles.touch_start, false);
        set_touch_target_visible(tree, handles.touch_end, false);
        return;
    };
    let (start, end) = if anchor <= caret {
        (anchor, caret)
    } else {
        (caret, anchor)
    };
    let start_affinity = layout.default_caret_affinity(start);
    let start_rect = layout.caret_rect_with_affinity(start, start_affinity);
    let end_rect = layout.caret_rect_with_affinity(end, CaretAffinity::Upstream);
    // Acota los pads al padding box del `content` (el owner interactivo donde
    // viven): borde izquierdo en 0 y derecho al ancho del `content`; el clamp
    // desplaza los 48 px, nunca los encoge.
    let max_right = tree
        .layout(ids.content)
        .map(|content| content.size.width)
        .filter(|width| width.is_finite() && *width > 0.0);
    selection.place_handles_with_bounds(
        tree,
        handle_origin(visuals, start_rect),
        handle_origin(visuals, end_rect),
        Some(0.0),
        max_right,
    );
    // Cada extremo se muestra SOLO si su caret está dentro del viewport
    // interno (altura del content box, ya con el scroll) Y del clip efectivo de
    // los ancestros (página scrolleable incluida). El visible escapa del clip
    // inmediato; el fuera queda oculto y SIN escape.
    let viewport_height = tree
        .layout(ids.container)
        .map_or(0.0, |container| container.content_box_height())
        .max(0.0);
    let offset_y = tree.scroll_offset(ids.container)[1];
    let content_origin = absolute_origin(tree, ids.content);
    let window_clip = visible_window_rect(tree, ids.content);
    let visible = |rect: TextRect| {
        let top = visuals.vertical_padding.get() + rect.y;
        let bottom = top + caret_height(visuals, rect);
        if !(viewport_height > 0.0
            && top >= offset_y - 0.5
            && bottom <= offset_y + viewport_height + 0.5)
        {
            return false;
        }
        let (Some(origin), Some(clip)) = (content_origin, window_clip) else {
            return true;
        };
        let left = origin[0] + visuals.horizontal_padding.get() + rect.x;
        let right = left + rect.width.max(0.0);
        let world_top = origin[1] + top;
        let world_bottom = origin[1] + bottom;
        let clip_right = clip[0] + clip[2];
        let clip_bottom = clip[1] + clip[3];
        clip[2] > 0.0
            && clip[3] > 0.0
            && right >= clip[0]
            && left <= clip_right
            && world_bottom >= clip[1]
            && world_top <= clip_bottom
    };
    set_endpoint_handle(tree, handles.start, visible(start_rect));
    set_endpoint_handle(tree, handles.end, visible(end_rect));
    set_touch_target_visible(tree, handles.touch_start, visible(start_rect));
    set_touch_target_visible(tree, handles.touch_end, visible(end_rect));
}

/// Muestra/oculta SOLO el display de una caja táctil, sin tocar su escape de
/// clip: el pad nunca debe escapar del viewport del owner.
fn set_touch_target_visible(tree: &mut WidgetTree, handle: Option<WidgetId>, visible: bool) {
    let Some(handle) = handle else {
        return;
    };
    if !tree.contains(handle) {
        return;
    }
    let mut style = tree.style(handle).clone();
    style.display = if visible {
        taffy::Display::Flex
    } else {
        taffy::Display::None
    };
    tree.set_style_keeping_gesture(handle, style);
}

/// Rect lógico de VENTANA para el menú nativo a partir del layout ya shapeado.
///
/// Con selección usa la unión de los carets de ambos extremos (inicio con su
/// afinidad default, fin `Upstream`, los MISMOS que los tiradores) y como
/// mínimo el ancho del caret. Sin selección usa el caret activo; su afinidad es
/// `collapsed_affinity` cuando el caller la conoce (heurística near) o la
/// default del layout cuando no. `origin` es el origen absoluto de `content`,
/// que ya descuenta el scroll de ancestros.
fn selection_menu_rect_from_layout(
    visuals: &Visuals,
    origin: [f32; 2],
    layout: &TextLayout,
    view: &EditorView,
    collapsed_affinity: Option<CaretAffinity>,
) -> SelectionMenuRect {
    let (start_rect, end_rect) = match view.selection {
        Some((anchor, caret)) => {
            let (start, end) = if anchor <= caret {
                (anchor, caret)
            } else {
                (caret, anchor)
            };
            let start_affinity = layout.default_caret_affinity(start);
            (
                layout.caret_rect_with_affinity(start, start_affinity),
                layout.caret_rect_with_affinity(end, CaretAffinity::Upstream),
            )
        }
        None => {
            let affinity = collapsed_affinity
                .unwrap_or_else(|| layout.default_caret_affinity(view.caret_char));
            let caret = layout.caret_rect_with_affinity(view.caret_char, affinity);
            (caret, caret)
        }
    };
    let left = start_rect.x.min(end_rect.x).max(0.0);
    let right = start_rect
        .x
        .max(end_rect.x)
        .max(0.0)
        .max(left + visuals.caret_width);
    let top = start_rect.y.min(end_rect.y).max(0.0);
    let bottom = (start_rect.y + start_rect.height)
        .max(end_rect.y + end_rect.height)
        .max(top + 1.0);
    SelectionMenuRect::new(
        origin[0] + visuals.horizontal_padding.get() + left,
        origin[1] + visuals.vertical_padding.get() + top,
        (right - left).max(visuals.caret_width),
        (bottom - top).max(1.0),
    )
}

/// Posición del menú justo DEBAJO del tirador (gap + caja + margen). El núcleo
/// lo clampa al layout de la raíz.
fn menu_position_below(position: [f32; 2]) -> [f32; 2] {
    [
        position[0],
        position[1] + HANDLE_TEXT_GAP + HANDLE_SIZE + 2.0,
    ]
}

/// Alto visual del caret: el de la línea real de parley; con texto vacío no
/// hay línea (layout 0×0) y se usa un fallback del tamaño de fuente. NO se
/// simula una primera línea inexistente.
fn caret_height(visuals: &Visuals, caret: crate::text::TextRect) -> f32 {
    if caret.height > 0.5 {
        caret.height
    } else {
        (visuals.font_size.get() + 4.0).max(1.0)
    }
}

/// Los campos default conservan el camino histórico de shaping y caché.
fn has_extended_layout_options(options: TextLayoutOptions) -> bool {
    options.line_height.is_some() || options.align != crate::text::TextAlign::Start
}

/// Ancho disponible para el wrap: tamaño REAL del nodo de texto si ya se
/// computó, si no el content box del content, si no el viewport menos borde y
/// padding. El borde se toma del layout del contenedor (grosor resuelto, suma
/// de lados) cuando existe; sin layout se usa el grosor de las opts.
fn text_width(tree: &WidgetTree, ids: &Ids, visuals: &Visuals) -> f32 {
    let border_width = tree
        .layout(ids.container)
        .map(|layout| (layout.border.left + layout.border.right).max(0.0))
        .unwrap_or(visuals.border_width * 2.0);
    tree.layout(ids.text)
        .map(|layout| layout.size.width)
        .filter(|width| width.is_finite() && *width > 0.0)
        .or_else(|| {
            tree.layout(ids.content)
                .map(|layout| layout.content_box_width())
                .filter(|width| width.is_finite() && *width > 0.0)
        })
        .unwrap_or_else(|| {
            (visuals.width - border_width - 2.0 * visuals.horizontal_padding.get()).max(1.0)
        })
}

/// Rango de CHARS de la línea LÓGICA (párrafo entre `'\n'`) que contiene
/// `char_index`, sin incluir el `'\n'` final.
///
/// `char_index` se clampea a `0..=char_len`. Un índice exactamente sobre un
/// `'\n'` pertenece a la línea que ese salto TERMINA (selecciona su contenido
/// sin el salto); un índice igual a `char_len` cae en la línea final.
fn logical_line_range_at(text: &str, char_index: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let index = char_index.min(len);
    let start = chars[..index]
        .iter()
        .rposition(|&ch| ch == '\n')
        .map_or(0, |newline| newline + 1);
    let end = chars[index..]
        .iter()
        .position(|&ch| ch == '\n')
        .map_or(len, |offset| index + offset);
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_selection::SelectionMenuEvent;
    use crate::text_selection::poll_platform_selection_menu;
    use crate::text_selection::poll_platform_selection_menu_for_drag;
    use crate::text_selection::poll_platform_selection_menu_with_capture;
    use crate::text_selection::test_support::{FakeShowMode, install_fake};

    use std::time::{Duration, Instant};

    use winit::dpi::PhysicalPosition;
    use winit::event::{DeviceId, Touch, TouchPhase, WindowEvent};

    use crate::double_tap::DOUBLE_TAP_MAX_DELAY;
    use crate::input::{InputState, hit_test};
    use crate::keyboard::KeyModifiers;
    use crate::long_press::LONG_PRESS_DELAY;
    use crate::text::{TextAlign, TextLayoutOptions, TextStyle};
    use crate::text_field::{TextField, TextFieldOpts};
    use crate::text_input::{
        EndReason, SessionId, TextInputOp, TextInputShadow, TextInputUpdate, Utf16Range,
    };
    use crate::text_selection::MENU_ACTIONS;
    use crate::text_selection::selection_gesture_pending;
    use crate::tree::{Axis, Border};

    fn tree_with_root() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        (tree, root)
    }

    fn opts() -> TextAreaOpts {
        TextAreaOpts {
            width: 220.0,
            height: 140.0,
            font_size: 14.0,
            horizontal_padding: 6.0,
            vertical_padding: 4.0,
            clipboard: None,
            ..TextAreaOpts::default()
        }
    }

    #[test]
    fn perf_1g_caret_move_on_50kb_does_not_reshape() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, &"a".repeat(50 * 1024));
        assert!(tree.compute_layout(root, viewport()));
        let before = tree.text_system().shaping_count();
        area.set_caret(&mut tree, 1);
        area.set_selection(&mut tree, 0, 10);
        assert_eq!(
            tree.text_system().shaping_count(),
            before,
            "mover caret/selección no re-shapea 50 KB"
        );
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.text_system().shaping_count(), before);
    }

    #[test]
    fn perf_1g_ime_confirmed_and_presentation_layouts_do_not_collide() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "abcdef");
        assert!(tree.compute_layout(root, viewport()));
        {
            let state = area.state();
            state.borrow_mut().set_preedit("に".to_string(), None);
        }

        let confirmed_text = area.text();
        let confirmed =
            area.compute_text_layout(&mut tree, &confirmed_text, ShapingText::Confirmed);
        let view = {
            let state = area.state();
            let state = state.borrow();
            EditorView::from_state(&state)
        };
        let presentation =
            area.compute_text_layout(&mut tree, &view.text, ShapingText::Presentation);
        assert_eq!(
            confirmed.char_count(),
            6,
            "la navegación shapea el texto confirmado"
        );
        assert_eq!(
            presentation.char_count(),
            7,
            "la presentación incluye el preedit"
        );
        assert!(
            !Rc::ptr_eq(&confirmed, &presentation),
            "confirmado y presentación no comparten layout con preedit activo"
        );

        let shaped = tree.text_system().shaping_count();
        area.sync_visuals(&mut tree);
        assert!(area.move_vertical(&mut tree, 1, false));
        assert!(area.measured_line_height(&mut tree) > 0.0);
        assert_eq!(
            tree.text_system().shaping_count(),
            shaped,
            "alternar sync_visuals con navegación/medición reutiliza el shaping de cada variante"
        );

        let confirmed_again =
            area.compute_text_layout(&mut tree, &confirmed_text, ShapingText::Confirmed);
        let presentation_again =
            area.compute_text_layout(&mut tree, &view.text, ShapingText::Presentation);
        assert!(Rc::ptr_eq(&confirmed, &confirmed_again));
        assert!(Rc::ptr_eq(&presentation, &presentation_again));
    }

    #[test]
    fn overflow_1f_text_area_decorations_do_not_extend_scroll_max() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                placeholder: "placeholder visible".to_string(),
                ..opts()
            },
        );
        tree.set_focus(Some(area.widget()));
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(
            tree.style(area.ids.placeholder).display,
            Display::Flex,
            "el placeholder está visible con el área vacía"
        );
        assert_eq!(tree.scroll_max(area.widget()), [0.0, 0.0]);
        let text = "línea larga ".repeat(40);
        area.set_value(&mut tree, &text);
        let char_len = text.chars().count();
        assert!(tree.compute_layout(root, viewport()));
        area.set_selection(&mut tree, 0, char_len);

        let mut decorations = vec![area.ids.caret, area.ids.placeholder];
        decorations.extend(area.selection_pool.borrow().iter().copied());
        decorations.extend(area.underline_pool.borrow().iter().copied());
        for &id in &decorations {
            assert_eq!(
                tree.overflow_contribution(id),
                OverflowContribution::Exclude,
                "decorativo absoluto excluido del overflow"
            );
        }
        assert!(tree.compute_layout(root, viewport()));
        let with_decorations = tree.scroll_max(area.widget());
        assert!(
            with_decorations[1] > 0.0,
            "el contenido largo debe seguir generando scroll"
        );
        for &id in &decorations {
            let mut style = tree.style(id).clone();
            style.display = Display::None;
            tree.set_style(id, style);
        }
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(
            tree.scroll_max(area.widget()),
            with_decorations,
            "caret/selección/placeholder/subrayados no extienden el max_offset"
        );
    }

    // 1B.3: `App` llama a `tree.dispatch_ime` sin handler manual y el árbol
    // entrega al receptor instalado por el área.
    #[test]
    fn ime_auto_dispatch_commit_inserts_and_notifies_once() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let changes = change_counter(&area);
        tree.set_focus(Some(area.widget()));

        assert!(tree.dispatch_ime(&ImeEvent::Commit("ñ".to_string())));
        assert_eq!(area.text(), "ñ");
        assert_eq!(changes.get(), 1, "un solo on_change");
        assert_eq!(tree.ime_composition_owner(), None);
    }

    #[test]
    fn ime_auto_dispatch_preedit_then_commit() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let changes = change_counter(&area);
        tree.set_focus(Some(area.widget()));

        assert!(tree.dispatch_ime(&ImeEvent::Preedit {
            text: "k".to_string(),
            cursor: None,
        }));
        assert_eq!(area.text(), "", "el preedit no entra en el confirmado");
        assert!(area.state().borrow().preedit().is_some());
        assert_eq!(tree.ime_composition_owner(), Some(area.widget()));

        assert!(tree.dispatch_ime(&ImeEvent::Commit("k".to_string())));
        assert_eq!(area.text(), "k");
        assert_eq!(changes.get(), 1);
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(tree.ime_composition_owner(), None);
    }

    #[test]
    fn ime_auto_composition_move_commits_blur_and_discards_stale_commit() {
        let (mut tree, root) = tree_with_root();
        let first = TextArea::new(&mut tree, root, opts());
        let second = TextArea::new(&mut tree, root, opts());
        tree.set_focus(Some(first.widget()));
        assert!(tree.dispatch_ime(&ImeEvent::Preedit {
            text: "a".to_string(),
            cursor: None,
        }));
        assert!(first.state().borrow().preedit().is_some());

        tree.set_focus(Some(second.widget()));
        assert!(!tree.dispatch_ime(&ImeEvent::Commit("a".to_string())));
        assert_eq!(
            first.text(),
            "a",
            "el blur real confirma en la primera área"
        );
        assert_eq!(second.text(), "", "el tardío no llega al segundo");
        assert!(first.state().borrow().preedit().is_none());
    }

    #[test]
    fn ime_auto_read_only_and_disabled_do_not_receive() {
        let (mut tree, root) = tree_with_root();
        let readonly = TextArea::new(&mut tree, root, opts());
        tree.set_focus(Some(readonly.widget()));
        readonly.set_editable(&mut tree, false);
        assert!(!tree.dispatch_ime(&ImeEvent::Commit("x".to_string())));
        assert_eq!(readonly.text(), "");

        let disabled = TextArea::new(&mut tree, root, opts());
        tree.set_focus(Some(disabled.widget()));
        disabled.set_enabled(&mut tree, false);
        assert!(!tree.dispatch_ime(&ImeEvent::Commit("y".to_string())));
        assert_eq!(disabled.text(), "");
    }

    #[test]
    fn ime_auto_removing_area_releases_receiver() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let id = area.widget();
        assert!(tree.has_ime_receiver(id));
        let weak_state = Rc::downgrade(&area.state);
        drop(area);
        tree.remove(id);

        assert!(!tree.contains(id));
        assert!(!tree.has_ime_receiver(id));
        assert!(
            weak_state.upgrade().is_none(),
            "el receptor no retiene el área"
        );
    }

    #[test]
    fn ime_auto_focus_sets_ime_active_without_control_calls() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        assert_eq!(tree.ime_active(), None);
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None);
    }

    #[test]
    fn ime_auto_manual_handle_still_works_without_dispatch() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let changes = change_counter(&area);
        tree.set_focus(Some(area.widget()));

        assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit("k".to_string())));
        assert_eq!(area.text(), "k");
        assert_eq!(changes.get(), 1, "el modo manual no duplica");
    }

    fn key_char(ch: char) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Character(ch),
            text: Some(ch),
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

    fn key_with(key: EngineKey, modifiers: KeyModifiers) -> KeyInfo {
        KeyInfo {
            key,
            text: None,
            modifiers,
        }
    }

    fn key_shift(key: EngineKey) -> KeyInfo {
        KeyInfo {
            key,
            text: None,
            modifiers: KeyModifiers {
                shift: true,
                ..KeyModifiers::default()
            },
        }
    }

    fn key_cmd(ch: char) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Character(ch),
            text: Some(ch),
            modifiers: KeyModifiers {
                cmd: true,
                ..KeyModifiers::default()
            },
        }
    }

    fn viewport() -> crate::taffy::prelude::Size<f32> {
        crate::taffy::prelude::Size {
            width: 600.0,
            height: 400.0,
        }
    }

    #[test]
    fn area_layout_matches_text_typography_for_alignment_and_line_height() {
        let (mut tree, root) = tree_with_root();
        let mut root_style = tree.style(root).clone();
        root_style.flex_direction = crate::taffy::FlexDirection::Column;
        tree.set_style(root, root_style);
        let content = "Título breve\nUna segunda línea centrada";
        let font_size = 17.0;
        let weight = Some(700.0);
        let mut area_opts = opts();
        area_opts.width = 320.0;
        area_opts.height = 160.0;
        area_opts.font_size = font_size;
        area_opts.horizontal_padding = 0.0;
        area_opts.vertical_padding = 0.0;
        area_opts.corner_radius = 0.0;
        let area = TextArea::new(&mut tree, root, area_opts);
        area.set_value(&mut tree, content);

        let text_id = tree.create_widget(
            Some(root),
            Style {
                size: crate::taffy::Size {
                    width: crate::taffy::Dimension::length(320.0),
                    height: crate::taffy::Dimension::auto(),
                },
                ..Style::default()
            },
            Paint::Text {
                content: content.to_owned(),
                font_size,
                color: [0.0, 0.0, 0.0, 1.0],
                family: None,
                weight,
            },
        );

        for align in [TextAlign::Center, TextAlign::End] {
            let options = TextLayoutOptions {
                line_height: Some(1.6),
                align,
                wrap: true,
                max_lines: None,
            };
            area.set_text_style(&mut tree, weight, options);
            tree.set_text_layout_options(text_id, options);
            assert!(tree.compute_layout(root, viewport()));

            let actual = area.compute_text_layout(&mut tree, content, ShapingText::Confirmed);
            let width = text_width(&tree, &area.ids, &area.visuals);
            let expected = tree.text_system_mut().layout_text_with_options(
                content,
                &TextStyle {
                    font_size,
                    family: None,
                    weight,
                },
                Some(width.max(1.0)),
                WRAP_ANYWHERE,
                0.0,
                options,
            );

            assert_eq!(actual.line_count(), expected.line_count());
            assert!((actual.height() - expected.height()).abs() <= 0.01);
            assert!(
                (tree.layout(area.ids.text).unwrap().size.height
                    - tree.layout(text_id).unwrap().size.height)
                    .abs()
                    <= 0.01,
                "la medida de TextArea debe coincidir con Text para {align:?}: area={:?}, text={:?}",
                tree.layout(area.ids.text).unwrap(),
                tree.layout(text_id).unwrap()
            );
            for line in 0..actual.line_count() {
                let actual_bounds = actual.line_bounds(line).unwrap();
                let expected_bounds = expected.line_bounds(line).unwrap();
                assert_eq!(actual_bounds.start_char, expected_bounds.start_char);
                assert_eq!(actual_bounds.end_char, expected_bounds.end_char);
                assert!(
                    (actual_bounds.rect.x - expected_bounds.rect.x).abs() <= 0.01
                        && (actual_bounds.rect.y - expected_bounds.rect.y).abs() <= 0.01
                        && (actual_bounds.rect.width - expected_bounds.rect.width).abs() <= 0.01
                        && (actual_bounds.rect.height - expected_bounds.rect.height).abs() <= 0.01,
                    "bounds de línea distintos para {align:?}: {actual_bounds:?} vs {expected_bounds:?}"
                );
            }
            for index in 0..=content.chars().count() {
                let affinity = actual.default_caret_affinity(index);
                let actual_caret = actual.caret_rect_with_affinity(index, affinity);
                let expected_caret = expected.caret_rect_with_affinity(index, affinity);
                assert!(
                    (actual_caret.x - expected_caret.x).abs() <= 0.01
                        && (actual_caret.y - expected_caret.y).abs() <= 0.01
                        && (actual_caret.height - expected_caret.height).abs() <= 0.01,
                    "caret {index} distinto para {align:?}: {actual_caret:?} vs {expected_caret:?}"
                );
                assert_eq!(
                    actual
                        .index_at_point(actual_caret.x, actual_caret.y + actual_caret.height / 2.0),
                    expected.index_at_point(
                        expected_caret.x,
                        expected_caret.y + expected_caret.height / 2.0
                    ),
                    "hit-test del caret {index} distinto para {align:?}"
                );
            }
            let actual_spans = actual.scene_spans([0.0, 0.0], [1.0; 4]);
            let expected_spans = expected.scene_spans([0.0, 0.0], [1.0; 4]);
            assert_eq!(actual_spans.len(), expected_spans.len());
            for (actual, expected) in actual_spans.iter().zip(&expected_spans) {
                assert_eq!(actual.glyphs.len(), expected.glyphs.len());
                for (actual, expected) in actual.glyphs.iter().zip(&expected.glyphs) {
                    assert!(
                        (actual.x - expected.x).abs() <= 0.01
                            && (actual.y - expected.y).abs() <= 0.01,
                        "posición de glifo distinta para {align:?}"
                    );
                }
            }
        }
    }

    /// Layout con el MISMO ancho que usa el área ya computada.
    fn area_layout(tree: &mut WidgetTree, area: &TextArea) -> TextLayout {
        let text = area.text();
        let style = TextStyle {
            font_size: area.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        let width = text_width(tree, &area.ids, &area.visuals);
        tree.text_system_mut().layout_text_with_wrap(
            &text,
            &style,
            Some(width.max(1.0)),
            WRAP_ANYWHERE,
        )
    }

    /// Alto del viewport (border box del contenedor) tras un compute.
    fn area_height(tree: &WidgetTree, area: &TextArea) -> f32 {
        tree.layout(area.widget())
            .expect("layout del contenedor")
            .size
            .height
    }

    /// Cambia el ancho del contenedor conservando el resto del estilo vigente.
    fn set_area_width(tree: &mut WidgetTree, area: &TextArea, width: f32) {
        let mut style = tree.style(area.widget()).clone();
        style.size.width = length(width);
        tree.set_style(area.widget(), style);
    }

    /// Compute + hook post-layout: el pipeline real de un frame.
    fn dispatch(tree: &mut WidgetTree, root: WidgetId) {
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
    }

    /// 1E D8: ¿el caret está completo dentro del viewport INTERNO del área?
    fn reveal_1e_area_caret_visible(tree: &mut WidgetTree, area: &TextArea) -> bool {
        let viewport_height = tree
            .layout(area.widget())
            .expect("layout del área")
            .content_box_height();
        let layout = area_layout(tree, area);
        let cursor = area.state().borrow().cursor();
        let caret = layout.caret_rect(cursor);
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let offset = tree.scroll_offset(area.widget())[1];
        top >= offset - 0.5 && bottom <= offset + viewport_height + 0.5
    }

    /// Área con un scroller de PÁGINA (raíz) y 300 px de contenido previo:
    /// el borde inferior del área cae por debajo de la viewport de la página.
    fn reveal_1e_text_area_with_page() -> (WidgetTree, WidgetId, TextArea) {
        let (mut tree, root) = tree_with_root();
        let mut root_style = tree.style(root).clone();
        root_style.flex_direction = crate::taffy::prelude::FlexDirection::Column;
        tree.set_style(root, root_style);
        tree.set_scrollable(root, true);
        tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: percent(1.0),
                    height: length(300.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, &"0123456789".repeat(60));
        tree.set_focus(Some(area.widget()));
        dispatch(&mut tree, root);
        (tree, root, area)
    }

    #[test]
    fn reveal_1e_text_area_caret_below_reveals_in_area_and_page_scroller() {
        let (mut tree, root, area) = reveal_1e_text_area_with_page();
        let container = area.widget();
        assert!(
            reveal_1e_area_caret_visible(&mut tree, &area),
            "el caret queda dentro del área"
        );
        assert!(
            tree.scroll_offset(root)[1] > 0.0,
            "el scroller de página revela el caret"
        );

        // Geometría absoluta: el caret cae dentro de la viewport de la página.
        let container_abs = tree
            .absolute_rect(container)
            .expect("layout del contenedor");
        let offset = tree.scroll_offset(container)[1];
        let layout = area_layout(&mut tree, &area);
        let cursor = area.state().borrow().cursor();
        let caret = layout.caret_rect(cursor);
        let caret_bottom =
            area.visuals.vertical_padding.get() + caret.y + caret_height(&area.visuals, caret);
        let border_top = tree.layout(container).expect("layout").border.top.max(0.0);
        assert!(
            container_abs[1] + border_top + caret_bottom - offset <= 400.0 + 0.5,
            "caret visible sobre la página"
        );
    }

    #[test]
    fn reveal_1e_text_area_manual_pan_survives_following_layouts() {
        let (mut tree, root, area) = reveal_1e_text_area_with_page();
        let container = area.widget();
        let root_before = tree.scroll_offset(root);
        tree.set_scroll_offset(container, [0.0, 0.0]);

        for _ in 0..3 {
            let _ = tree.compute_layout(root, viewport());
            let _ = tree.run_post_layout_hooks();
            assert_eq!(
                tree.scroll_offset(container),
                [0.0, 0.0],
                "un pan sin edición no se revierte"
            );
        }
        assert_eq!(
            tree.scroll_offset(root),
            root_before,
            "la página tampoco se mueve sin edición"
        );
    }

    #[test]
    fn reveal_1e_text_area_rewrap_keeps_visible_caret_visible() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, &"0123456789".repeat(80));
        tree.set_focus(Some(area.widget()));
        dispatch(&mut tree, root);
        assert!(
            reveal_1e_area_caret_visible(&mut tree, &area),
            "fixture: caret visible antes del rewrap"
        );

        set_area_width(&mut tree, &area, 120.0);
        dispatch(&mut tree, root);
        assert!(
            reveal_1e_area_caret_visible(&mut tree, &area),
            "el rewrap re-revela un caret que estaba visible"
        );
    }

    #[test]
    fn reveal_1e_text_area_rewrap_does_not_move_invisible_caret() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, &"0123456789".repeat(80));
        tree.set_focus(Some(area.widget()));
        dispatch(&mut tree, root);

        // Pan al inicio: el caret queda fuera; el siguiente frame lo registra.
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);
        let _ = tree.compute_layout(root, viewport());
        let _ = tree.run_post_layout_hooks();
        assert!(
            !reveal_1e_area_caret_visible(&mut tree, &area),
            "fixture: caret fuera antes del rewrap"
        );
        let before = tree.scroll_offset(area.widget());

        set_area_width(&mut tree, &area, 120.0);
        dispatch(&mut tree, root);
        assert_eq!(
            tree.scroll_offset(area.widget()),
            before,
            "no se revive un caret que estaba fuera"
        );
    }

    const TOUCH_VIEWPORT: [f32; 2] = [600.0, 400.0];

    fn touch_event(phase: TouchPhase, id: u64, point: [f32; 2]) -> WindowEvent {
        WindowEvent::Touch(Touch {
            device_id: DeviceId::dummy(),
            phase,
            location: PhysicalPosition::new(f64::from(point[0]), f64::from(point[1])),
            force: None,
            id,
        })
    }

    fn send_touch(
        input: &mut InputState,
        tree: &mut WidgetTree,
        phase: TouchPhase,
        id: u64,
        point: [f32; 2],
        now: Instant,
    ) {
        input.handle_window_event_at(
            tree,
            TOUCH_VIEWPORT,
            &touch_event(phase, id, point),
            1.0,
            now,
        );
    }

    fn poll_long_press(input: &mut InputState, tree: &mut WidgetTree, now: Instant) -> bool {
        input.poll_touch_long_press(tree, now).repaint
    }

    /// Dispatch directo de una fase del long press sobre el contenedor del
    /// área (sin esperar el deadline real de `InputState`).
    fn long_press(
        tree: &mut WidgetTree,
        area: &TextArea,
        phase: LongPressPhase,
        position: [f32; 2],
    ) {
        tree.invoke_on_long_press(
            area.ids.container,
            &LongPressInfo {
                phase,
                position,
                target: area.ids.text,
            },
        );
    }

    /// Dispatch directo del doble tap sobre el contenedor del área (mismo
    /// camino que `InputState` tras el segundo click).
    fn double_tap(tree: &mut WidgetTree, area: &TextArea, position: [f32; 2]) {
        tree.invoke_on_double_tap(
            area.ids.container,
            &DoubleTapInfo {
                position,
                target: area.ids.text,
            },
        );
    }

    fn word_selection(text: &str, index: usize) -> Option<(usize, usize)> {
        let mut state = TextEditState::with_text(text);
        state.select_word_at(index);
        state.selection()
    }

    /// Punto de ventana dentro de una línea visual, en coordenadas locales
    /// `(x, y)` del layout de texto.
    fn window_point(tree: &WidgetTree, area: &TextArea, local: [f32; 2]) -> [f32; 2] {
        let origin = absolute_origin(tree, area.ids.text).expect("origen del texto");
        [origin[0] + local[0], origin[1] + local[1]]
    }

    /// Área con el registro de protocolo instalado y foco (sesión abierta).
    /// El registro es automático solo en Android; en host se instala con el
    /// helper privado que también usa el constructor Android.
    fn protocol_area(tree: &mut WidgetTree, root: WidgetId, opts: TextAreaOpts) -> TextArea {
        let area = TextArea::new(tree, root, opts);
        area.install_text_input_registration(tree);
        tree.set_focus(Some(area.widget()));
        area
    }

    fn session(tree: &WidgetTree) -> SessionId {
        tree.text_input_session().expect("sesión de texto activa")
    }

    fn command_event(
        session: SessionId,
        seq: u64,
        op: TextInputOp,
        shadow: TextInputShadow,
    ) -> TextInputEvent {
        TextInputEvent::Command {
            session,
            seq,
            op,
            shadow,
        }
    }

    fn shadow(text: &str, anchor: u32, caret: u32) -> TextInputShadow {
        TextInputShadow {
            text: text.to_string(),
            selection: Utf16Selection::new(anchor, caret),
            composing: None,
        }
    }

    fn shadow_composing(
        text: &str,
        anchor: u32,
        caret: u32,
        composing: Option<Utf16Range>,
    ) -> TextInputShadow {
        TextInputShadow {
            text: text.to_string(),
            selection: Utf16Selection::new(anchor, caret),
            composing,
        }
    }

    fn drain_updates(tree: &mut WidgetTree) {
        while tree.take_text_input_update().is_some() {}
    }

    /// Área con sesión de protocolo y un `Started` de palabra con presenter
    /// nativo fake: pending D1, palabra seleccionada y tiradores. Drena updates.
    fn protocol_area_with_pending_word(
        tree: &mut WidgetTree,
        root: WidgetId,
    ) -> (TextArea, [f32; 2]) {
        let area = protocol_area(tree, root, opts());
        area.set_value(tree, "uno dos tres");
        dispatch(tree, root);
        let point = {
            let layout = area_layout(tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(tree, &area, local)
        };
        long_press(tree, &area, LongPressPhase::Started, point);
        drain_updates(tree);
        (area, point)
    }

    /// Layout con el MISMO ancho que usa el área, pero sobre el texto de
    /// PRESENTACIÓN (confirmado + preedit).
    fn presentation_layout(tree: &mut WidgetTree, area: &TextArea) -> (EditorView, TextLayout) {
        let view = {
            let state_rc = area.state();
            let state = state_rc.borrow();
            EditorView::from_state(&state)
        };
        let style = TextStyle {
            font_size: area.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        let width = text_width(tree, &area.ids, &area.visuals);
        let layout = tree.text_system_mut().layout_text_with_wrap(
            &view.text,
            &style,
            Some(width.max(1.0)),
            WRAP_ANYWHERE,
        );
        (view, layout)
    }

    /// 1. Subárbol válido, modo multilínea, texto pintado y decoraciones no
    ///    enfocables (el contenedor es el único candidato de foco).
    #[test]
    fn new_creates_multiline_subtree_with_decorations_not_focusable() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        assert!(tree.contains(area.widget()));
        assert_eq!(tree.parent(area.widget()), Some(root));
        assert!(tree.scrollable(area.widget()), "el viewport debe scrollear");
        assert!(area.state().borrow().is_multiline());

        assert_eq!(tree.children(area.widget()).len(), 1, "solo content");
        assert!(tree.children(area.ids.content).contains(&area.ids.text));
        assert!(tree.children(area.ids.content).contains(&area.ids.caret));
        for descendant in [area.ids.content, area.ids.text, area.ids.caret] {
            assert!(
                !tree.widget_data(descendant).focusable(),
                "las decoraciones no deben ser enfocables"
            );
        }

        area.set_value(&mut tree, "uno\ndos");
        assert_eq!(area.text(), "uno\ndos");
        match tree.paint(area.ids.text) {
            Paint::Text { content, .. } => assert_eq!(content, "uno\ndos"),
            other => panic!("el nodo de texto debe ser Paint::Text: {other:?}"),
        }
    }

    /// Tecla que inserta texto con composición activa: el preedit "." se
    /// confirma antes del "4", igual que un `EditText` Android.
    #[test]
    fn key_after_preedit_confirms_composition_then_inserts() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.state().borrow_mut().insert_str("4");
        area.state()
            .borrow_mut()
            .set_composition((1, 1), ".".to_string(), None);

        assert!(tree.invoke_on_key(area.widget(), &key_char('4')));

        assert_eq!(area.text(), "4.4");
        assert_eq!(area.state().borrow().cursor(), 3);
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(area.state().borrow().composition_range(), None);
    }

    /// 2. Enter inserta exactamente un `\n`; `on_change` corre solo cuando el
    ///    TEXTO cambió (mover el cursor no notifica).
    #[test]
    fn enter_inserts_newline_and_on_change_only_tracks_text() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        area.set_on_change(Some(Box::new(move |text: &str| {
            sink.borrow_mut().push(text.to_string());
        })));

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Enter)));
        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert_eq!(area.text(), "a\nb");

        let before_moves = seen.borrow().len();
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowLeft)));
        assert_eq!(
            seen.borrow().len(),
            before_moves,
            "mover el cursor no es un cambio de texto"
        );

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Backspace)));
        assert_eq!(area.text(), "ab");
        assert_eq!(
            *seen.borrow(),
            vec![
                "a".to_string(),
                "a\n".to_string(),
                "a\nb".to_string(),
                "ab".to_string()
            ]
        );

        // Sin portapapeles configurado, pegar consume la tecla pero no cambia
        // el texto ni notifica (mismo contrato que el TextField del engine).
        assert!(tree.invoke_on_key(area.widget(), &key_cmd('v')));
        assert_eq!(area.text(), "ab");
        assert_eq!(seen.borrow().len(), 4);
    }

    /// 3. Foco/blur marcan IME; commit normaliza CRLF y notifica una vez;
    ///    sin foco el evento IME se ignora.
    #[test]
    fn focus_ime_commit_blur_contract() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        area.set_on_change(Some(Box::new(move |text: &str| {
            sink.borrow_mut().push(text.to_string());
        })));

        assert!(!area.handle_ime_event(&mut tree, &ImeEvent::Commit("x".to_string())));
        assert_eq!(area.text(), "");

        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: Some((0, 2)),
            }
        ));
        assert_eq!(area.text(), "", "el preedit no toca el texto");
        assert_eq!(seen.borrow().len(), 0);

        assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit("x\r\ny".to_string())));
        assert_eq!(area.text(), "x\ny", "CRLF normalizado a LF");
        assert_eq!(*seen.borrow(), vec!["x\ny".to_string()]);

        // Commit vacío: no cambia el texto y no vuelve a notificar.
        assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit(String::new())));
        assert_eq!(seen.borrow().len(), 1);

        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None);
        assert!(
            !area.handle_ime_event(&mut tree, &ImeEvent::Commit("z".to_string())),
            "sin foco no se procesa IME"
        );
        assert_eq!(area.text(), "x\ny");
    }

    /// 4. Click en la SEGUNDA línea visual (con layout computado) coloca el
    ///    caret en el char de esa línea; sin layout degrada al final.
    #[test]
    fn click_on_second_line_positions_caret() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "aaa\nbbb");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let layout = area_layout(&mut tree, &area);
        let second = layout.line_bounds(1).expect("segunda línea visual");
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        let local_x = 2.0;
        let local_y = second.rect.y + second.rect.height * 0.5;
        let click = [origin[0] + local_x, origin[1] + local_y];
        tree.invoke_on_click_at(area.widget(), click);
        let cursor = area.state().borrow().cursor();
        assert_eq!(
            cursor,
            layout.index_at_point(local_x, local_y),
            "el click usa las mismas coordenadas del contenido que el hit-test"
        );
        assert!(
            cursor >= second.start_char,
            "el click en la segunda línea no puede caer en la primera"
        );
        assert_eq!(
            layout.line_of_char(cursor),
            Some(1),
            "el caret queda en la segunda línea visual"
        );

        // Sin layout: degradación documentada al final.
        let (mut fresh, fresh_root) = tree_with_root();
        let fresh_area = TextArea::new(&mut fresh, fresh_root, opts());
        fresh_area.set_value(&mut fresh, "hola");
        fresh.invoke_on_click_at(fresh_area.widget(), [10.0, 10.0]);
        assert_eq!(fresh_area.state().borrow().cursor(), 4);
    }

    /// 4a2. Click con preedit: el interior NO mueve el caret confirmado; los
    ///      puntos fuera y en la frontera del preedit se mapean con
    ///      `confirmed_index`, conservando la afinidad visual.
    #[test]
    fn click_with_preedit_rejects_interior_and_maps_confirmed_boundaries() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "abcd");
        assert!(tree.compute_layout(root, viewport()));
        area.state()
            .borrow_mut()
            .set_composition((1, 3), "XY".to_string(), None);
        area.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, viewport()));

        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        let (view, layout) = presentation_layout(&mut tree, &area);
        assert_eq!(view.text, "aXYd");
        assert_eq!(view.preedit, Some((1, 3)));
        let line = layout.line_bounds(0).expect("línea 0");
        let y = line.rect.y + line.rect.height * 0.5;

        let preedit_rect = layout
            .selection_rects(1, 3)
            .into_iter()
            .next()
            .expect("rect del preedit");
        let interior = (
            preedit_rect.x + preedit_rect.width * 0.5,
            preedit_rect.y + preedit_rect.height * 0.5,
        );
        let (interior_index, _) = layout.index_at_point_with_affinity(interior.0, interior.1);
        assert!(
            interior_index > 1 && interior_index < 3,
            "fixture interior del preedit (idx={interior_index})"
        );
        let before = area.state().borrow().cursor();
        assert_eq!(before, 4);
        tree.invoke_on_click_at(
            area.widget(),
            [origin[0] + interior.0, origin[1] + interior.1],
        );
        assert_eq!(
            area.state().borrow().cursor(),
            before,
            "un click dentro del preedit no mueve el caret confirmado"
        );

        let outside_x = line.rect.x - 1.0;
        let (outside_index, outside_affinity) = layout.index_at_point_with_affinity(outside_x, y);
        assert_eq!(outside_index, 0, "fixture borde izquierdo");
        tree.invoke_on_click_at(area.widget(), [origin[0] + outside_x, origin[1] + y]);
        assert_eq!(area.state().borrow().cursor(), 0);
        assert_eq!(
            area.cursor_affinity.get(),
            Some((0, outside_affinity)),
            "afinidad del click fuera del preedit"
        );

        let boundary_x = layout.caret_rect(3).x;
        let mut boundary = None;
        for delta in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
            let x = boundary_x + delta;
            let (index, affinity) = layout.index_at_point_with_affinity(x, y);
            if index == 3 {
                boundary = Some((x, affinity));
                break;
            }
        }
        let (boundary_x, boundary_affinity) = boundary.expect("fixture frontera final del preedit");
        tree.invoke_on_click_at(area.widget(), [origin[0] + boundary_x, origin[1] + y]);
        assert_eq!(
            area.state().borrow().cursor(),
            3,
            "la frontera del preedit mapea al índice confirmado"
        );
        assert_eq!(
            area.cursor_affinity.get(),
            Some((3, boundary_affinity)),
            "afinidad visual conservada en la frontera"
        );
        assert_eq!(area.text(), "abcd", "el modelo confirmado no cambia");
        assert_eq!(changes.get(), 0, "el click/selección no emite on_change");
    }

    /// 4b. Tocar el MISMO editor ya enfocado re-pide el IME (serial) sin
    ///     cambiar texto; transferir el foco TextField→TextArea y tocar el
    ///     área también avanza el serial global.
    #[test]
    fn repeated_click_and_focus_transfer_request_ime_again() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let area = TextArea::new(&mut tree, root, opts());
        let changes = Rc::new(RefCell::new(0u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            *sink.borrow_mut() += 1;
        })));

        tree.set_focus(Some(field.widget()));
        let serial = tree.ime_request_serial();
        tree.invoke_on_click_at(field.widget(), [10.0, 10.0]);
        assert_eq!(
            tree.ime_request_serial(),
            serial + 1,
            "el primer click en el campo pide el IME"
        );

        // Transferencia de foco TF→TA: el campo pierde el IME y el área pasa
        // a ser la dueña.
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        let serial = tree.ime_request_serial();

        // Toques repetidos en el MISMO textarea (sin layout): cada uno
        // registra una petición y ninguno cambia texto ni dispara on_change.
        tree.invoke_on_click_at(area.widget(), [10.0, 10.0]);
        assert_eq!(tree.ime_request_serial(), serial + 1);
        tree.invoke_on_click_at(area.widget(), [20.0, 10.0]);
        assert_eq!(tree.ime_request_serial(), serial + 2);
        assert_eq!(field.text(), "");
        assert_eq!(area.text(), "");
        assert_eq!(*changes.borrow(), 0, "el click no dispara on_change");
    }

    /// 5. Home/End y ↑/↓ usan líneas VISUALES; con Shift extienden la
    ///    selección con el ancla del modelo.
    #[test]
    fn home_end_and_vertical_moves_use_visual_lines() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "a\nbbbb\nc");
        assert_eq!(area.text().chars().count(), 8);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let layout = area_layout(&mut tree, &area);
        let last = layout.line_bounds(2).expect("tercera línea");
        assert_eq!(last.start_char, 7);
        assert_eq!(last.end_char, 8);

        area.state().borrow_mut().set_cursor_at_char(8);
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Home)));
        assert_eq!(
            area.state().borrow().cursor(),
            7,
            "Home = inicio de línea visual"
        );

        assert!(tree.invoke_on_key(area.widget(), &key_shift(EngineKey::End)));
        assert_eq!(
            area.state().borrow().selection(),
            Some((7, 8)),
            "Shift+End selecciona hasta el fin de la línea"
        );

        // ↑/↓ conservan la `x` preferida: desde el final de "bbbb" (ancho
        // mayor que "a") sube al final de la línea 0 y baja otra vez al final
        // de la línea 1.
        area.state().borrow_mut().set_cursor_at_char(6);
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowUp)));
        assert_eq!(area.state().borrow().cursor(), 1);
        assert_eq!(layout.line_of_char(1), Some(0));

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowDown)));
        assert_eq!(area.state().borrow().cursor(), 6, "x preferida conservada");

        // Shift+↓ desde el inicio: conserva el ancla y baja a otra línea.
        area.state().borrow_mut().set_cursor_at_char(1);
        assert!(tree.invoke_on_key(area.widget(), &key_shift(EngineKey::ArrowDown)));
        let selection = area.state().borrow().selection().expect("selección");
        assert_eq!(selection.0, 1, "el ancla se conserva");
        assert_eq!(selection.1, 6, "el focus baja al final de la línea 1");
        assert_eq!(layout.line_of_char(area.state().borrow().cursor()), Some(1));
    }

    /// 5b. Home/↑ usan líneas VISUALES también cuando el corte es un WRAP sin
    ///     `\n`: el cursor no salta al inicio del texto.
    #[test]
    fn home_and_up_follow_soft_wrapped_visual_lines() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 100.0,
                height: 140.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let text = "palabras que envuelven en varias líneas visuales sin saltos";
        area.set_value(&mut tree, text);
        assert!(
            !text.contains('\n'),
            "el wrap debe venir del ancho, no de \\n"
        );
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let layout = area_layout(&mut tree, &area);
        let line_count = layout.line_count();
        assert!(line_count > 1, "el ancho estrecho debe envolver");
        let last = layout.line_bounds(line_count - 1).expect("última línea");
        assert!(
            last.start_char > 0,
            "la última línea visual no empieza en 0"
        );

        area.state()
            .borrow_mut()
            .set_cursor_at_char(text.chars().count());
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Home)));
        let home_cursor = area.state().borrow().cursor();
        assert_eq!(
            home_cursor, last.start_char,
            "Home va al inicio de la última línea VISUAL"
        );
        assert_eq!(
            layout.line_of_char(home_cursor),
            Some(line_count - 1),
            "el cursor de Home pertenece a la última línea"
        );
        let home_caret = layout.caret_rect(home_cursor);
        assert!(
            home_caret.y >= last.rect.y - 0.5
                && home_caret.y < last.rect.y + last.rect.height + 0.5,
            "el caret PINTADO tras Home queda en la última línea, no en la anterior"
        );

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowUp)));
        let up_cursor = area.state().borrow().cursor();
        let previous = layout.line_bounds(line_count - 2).expect("penúltima línea");
        assert_eq!(
            layout.line_of_char(up_cursor),
            Some(line_count - 2),
            "↑ sube exactamente una línea visual"
        );
        assert_eq!(
            up_cursor, previous.start_char,
            "desde el inicio de una línea, ↑ cae en el inicio de la anterior"
        );
        let up_caret = layout.caret_rect(up_cursor);
        assert!(
            up_caret.y >= previous.rect.y - 0.5
                && up_caret.y < previous.rect.y + previous.rect.height + 0.5,
            "el caret PINTADO tras ↑ queda en la línea anterior"
        );
    }

    /// 5b2. Afinidad en wrap: End deja el caret al FIN de la línea 0 (aunque
    ///      comparta índice con el inicio de la 1); ↑ no salta al inicio 0.
    ///      Shift+↓/↑ respetan la afinidad del destino.
    #[test]
    fn end_and_up_at_wrap_keep_caret_on_visual_line() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 100.0,
                height: 160.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let text = "palabras que envuelven en varias líneas visuales sin saltos";
        area.set_value(&mut tree, text);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let state = area.state();
        state.borrow_mut().set_cursor_at_char(0);

        let layout = area_layout(&mut tree, &area);
        let line0 = layout.line_bounds(0).expect("línea 0");
        let line1 = layout.line_bounds(1).expect("línea 1");
        assert!(!line0.hard_break, "fixture de wrap blando");
        let boundary = line0.end_char;
        assert_eq!(boundary, line1.start_char);

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::End)));
        let cursor = state.borrow().cursor();
        assert_eq!(cursor, boundary, "End de línea 0 deja el índice frontera");
        let (_, affinity) = area
            .cursor_affinity
            .get()
            .expect("End fija afinidad explícita");
        assert_eq!(affinity, CaretAffinity::Upstream);
        assert_eq!(
            layout.line_of_char(cursor),
            Some(1),
            "el índice puro mapea a la línea 1..."
        );
        assert_eq!(
            layout.line_at_cursor(cursor, affinity),
            Some(0),
            "...pero la afinidad lo mantiene en la línea 0"
        );
        let caret = layout.caret_rect_with_affinity(cursor, affinity);
        assert!(
            caret.y >= line0.rect.y - 0.5 && caret.y < line0.rect.y + line0.rect.height + 0.5,
            "el caret de End se PINTA en la línea 0"
        );

        // ↑ desde End de la primera línea: se queda, NO salta al inicio 0.
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowUp)));
        assert_eq!(state.borrow().cursor(), boundary);
        let (_, affinity) = area.cursor_affinity.get().expect("afinidad conservada");
        assert_eq!(affinity, CaretAffinity::Upstream);
        assert_eq!(layout.line_at_cursor(boundary, affinity), Some(0));

        // Shift+↓ baja a la línea 1; Shift+↑ vuelve al ancla (crossing).
        assert!(tree.invoke_on_key(area.widget(), &key_shift(EngineKey::ArrowDown)));
        let down_cursor = state.borrow().cursor();
        let (_, down_affinity) = area.cursor_affinity.get().expect("afinidad destino");
        assert_eq!(layout.line_at_cursor(down_cursor, down_affinity), Some(1));
        assert!(state.borrow().selection().is_some());
        assert!(tree.invoke_on_key(area.widget(), &key_shift(EngineKey::ArrowUp)));
        let up_cursor = state.borrow().cursor();
        let (_, up_affinity) = area.cursor_affinity.get().expect("afinidad destino");
        assert_eq!(layout.line_at_cursor(up_cursor, up_affinity), Some(0));
        assert_eq!(state.borrow().selection(), None, "cruce de ancla estándar");
    }

    /// 5b3. Click usa el lado visual: mitad derecha del último glifo de la
    ///      línea 0 → Upstream (línea 0); inicio de la línea 1 → Downstream.
    ///      Home de la línea 1 pinta en la línea 1.
    #[test]
    fn click_side_and_home_use_explicit_affinity() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 100.0,
                height: 160.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let text = "palabras que envuelven en varias líneas visuales sin saltos";
        area.set_value(&mut tree, text);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        area.state().borrow_mut().set_cursor_at_char(0);

        let layout = area_layout(&mut tree, &area);
        let line0 = layout.line_bounds(0).expect("línea 0");
        let line1 = layout.line_bounds(1).expect("línea 1");
        let boundary = line0.end_char;
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");

        let click_end = [
            origin[0] + line0.rect.x + line0.rect.width - 0.2,
            origin[1] + line0.rect.y + line0.rect.height * 0.5,
        ];
        tree.invoke_on_click_at(area.widget(), click_end);
        assert_eq!(area.state().borrow().cursor(), boundary);
        let (_, affinity) = area.cursor_affinity.get().expect("click fija afinidad");
        assert_eq!(affinity, CaretAffinity::Upstream);
        assert_eq!(layout.line_at_cursor(boundary, affinity), Some(0));

        let click_start = [
            origin[0] + line1.rect.x + 0.2,
            origin[1] + line1.rect.y + line1.rect.height * 0.5,
        ];
        tree.invoke_on_click_at(area.widget(), click_start);
        assert_eq!(area.state().borrow().cursor(), boundary);
        let (_, affinity) = area.cursor_affinity.get().expect("click fija afinidad");
        assert_eq!(affinity, CaretAffinity::Downstream);
        assert_eq!(layout.line_at_cursor(boundary, affinity), Some(1));

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Home)));
        assert_eq!(area.state().borrow().cursor(), line1.start_char);
        let (_, affinity) = area.cursor_affinity.get().expect("Home fija afinidad");
        assert_eq!(affinity, CaretAffinity::Downstream);
        assert_eq!(layout.line_at_cursor(line1.start_char, affinity), Some(1));
    }

    /// 5b4. Hard newline + Unicode/CRLF: End se posa antes del salto; Down
    ///      cruza a la línea siguiente por afinidad; End de la última línea
    ///      queda en esa línea.
    #[test]
    fn hard_newline_end_and_unicode_affinity() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "añ\r\nb");
        assert_eq!(area.text(), "añ\nb", "CRLF normalizado, sin regresión");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let state = area.state();
        state.borrow_mut().set_cursor_at_char(0);

        let layout = area_layout(&mut tree, &area);
        let line0 = layout.line_bounds(0).expect("línea 0");
        let line1 = layout.line_bounds(1).expect("línea 1");
        assert!(line0.hard_break);
        let before_newline = line0.end_char - 1;

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::End)));
        assert_eq!(state.borrow().cursor(), before_newline);
        let (_, affinity) = area.cursor_affinity.get().expect("End hard newline");
        assert_eq!(affinity, CaretAffinity::Upstream);
        assert_eq!(layout.line_at_cursor(before_newline, affinity), Some(0));

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowDown)));
        let down_cursor = state.borrow().cursor();
        let (_, down_affinity) = area.cursor_affinity.get().expect("Down afinidad");
        assert_eq!(
            layout.line_at_cursor(down_cursor, down_affinity),
            Some(1),
            "↓ cruza el hard newline"
        );

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::End)));
        assert_eq!(state.borrow().cursor(), line1.end_char);
        let (_, affinity) = area.cursor_affinity.get().expect("End última línea");
        assert_eq!(affinity, CaretAffinity::Upstream);
        assert_eq!(
            layout.line_at_cursor(line1.end_char, affinity),
            Some(1),
            "End de la última línea no sale de ella"
        );
    }

    /// 5b5. ←/→ usan la afinidad del RESULTADO: cruzar un wrap hacia el
    ///      inicio de la línea 1 pinta Downstream; el siguiente → no salta.
    #[test]
    fn arrow_right_across_wrap_sets_downstream_then_continues() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 100.0,
                height: 160.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(
            &mut tree,
            "palabras que envuelven en varias líneas visuales sin saltos",
        );
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let state = area.state();
        let layout = area_layout(&mut tree, &area);
        let line0 = layout.line_bounds(0).expect("línea 0");
        let line1 = layout.line_bounds(1).expect("línea 1");
        let boundary = line0.end_char;
        assert_eq!(boundary, line1.start_char);

        state.borrow_mut().set_cursor_at_char(boundary - 1);
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowRight)));
        assert_eq!(state.borrow().cursor(), boundary);
        let (_, affinity) = area.cursor_affinity.get().expect("→ fija afinidad");
        assert_eq!(
            affinity,
            CaretAffinity::Downstream,
            "el resultado cae en inicio de la línea 1"
        );
        assert_eq!(layout.line_at_cursor(boundary, affinity), Some(1));
        let caret = layout.caret_rect_with_affinity(boundary, affinity);
        assert!(caret.y >= line1.rect.y - 0.5);

        // Seguir moviendo a la derecha permanece en la línea 1; no vuelve a
        // "saltar" al inicio por haber dejado Upstream.
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowRight)));
        assert_eq!(state.borrow().cursor(), boundary + 1);
        let (_, affinity) = area.cursor_affinity.get().expect("→ siguiente");
        assert_eq!(affinity, CaretAffinity::Upstream);
        assert_eq!(layout.line_at_cursor(boundary + 1, affinity), Some(1));
    }

    /// 5b6. Delete en inicio de línea visual conserva la afinidad previa
    ///      (cursor no se mueve); el caret no salta a la línea anterior.
    #[test]
    fn delete_at_wrapped_line_start_preserves_downstream_affinity() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 100.0,
                height: 160.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let text = "palabras que envuelven en varias líneas visuales sin saltos";
        area.set_value(&mut tree, text);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let layout = area_layout(&mut tree, &area);
        let boundary = layout.line_bounds(0).expect("línea 0").end_char;

        area.set_cursor_with_affinity(boundary, CaretAffinity::Downstream, false);
        area.sync_visuals(&mut tree);
        let before = area.text();
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Delete)));
        assert_eq!(area.state().borrow().cursor(), boundary);
        assert_eq!(
            area.cursor_affinity.get(),
            Some((boundary, CaretAffinity::Downstream)),
            "Delete no mueve el cursor: conserva la afinidad previa"
        );
        assert_ne!(area.text(), before, "Delete sí borra el siguiente grafema");
        let layout = area_layout(&mut tree, &area);
        assert_eq!(
            layout.line_at_cursor(boundary, CaretAffinity::Downstream),
            Some(1)
        );
    }

    /// 5b7. Backspace/Cut de una selección que empieza en una frontera de
    ///      línea colapsan a esa frontera con Downstream (no a la línea 0).
    #[test]
    fn backspace_and_cut_selection_at_wrap_start_use_downstream() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 100.0,
                height: 160.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let text = "palabras que envuelven en varias líneas visuales sin saltos";
        area.set_value(&mut tree, text);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let layout = area_layout(&mut tree, &area);
        let boundary = layout.line_bounds(0).expect("línea 0").end_char;

        {
            let state_rc = area.state();
            let mut state = state_rc.borrow_mut();
            state.set_cursor_at_char(boundary + 2);
            state.set_cursor_at_char_extend(boundary, true);
            assert_eq!(state.selection(), Some((boundary, boundary + 2)));
        }
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Backspace)));
        assert_eq!(area.state().borrow().cursor(), boundary);
        assert_eq!(
            area.cursor_affinity.get(),
            Some((boundary, CaretAffinity::Downstream)),
            "Backspace colapsa al INICIO de la línea 1"
        );
        let layout = area_layout(&mut tree, &area);
        assert_eq!(
            layout.line_at_cursor(boundary, CaretAffinity::Downstream),
            Some(1)
        );

        // Cut por el pipeline sin portapapeles: apply_key devuelve Cut y el
        // colapso usa la misma afinidad de frontera.
        area.set_value(&mut tree, text);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        {
            let state_rc = area.state();
            let mut state = state_rc.borrow_mut();
            state.set_cursor_at_char(boundary + 2);
            state.set_cursor_at_char_extend(boundary, true);
        }
        assert!(tree.invoke_on_key(area.widget(), &key_cmd('x')));
        assert_eq!(area.state().borrow().cursor(), boundary);
        assert_eq!(
            area.cursor_affinity.get(),
            Some((boundary, CaretAffinity::Downstream))
        );

        // Backspace NORMAL (sin selección) que deja el cursor en el inicio de
        // la línea 1: no inserta texto, por lo que usa Downstream.
        area.set_value(&mut tree, text);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        area.state().borrow_mut().set_cursor_at_char(boundary + 1);
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Backspace)));
        assert_eq!(area.state().borrow().cursor(), boundary);
        assert_eq!(
            area.cursor_affinity.get(),
            Some((boundary, CaretAffinity::Downstream)),
            "Backspace normal que aterriza en inicio de línea usa Downstream"
        );
        let layout = area_layout(&mut tree, &area);
        assert_eq!(
            layout.line_at_cursor(boundary, CaretAffinity::Downstream),
            Some(1)
        );
    }

    /// 5b8. Insert/Enter: salto final → Downstream (línea nueva); carácter
    ///      normal → Upstream (se adhiere al clúster insertado).
    #[test]
    fn insert_affinity_depends_on_newline() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "a");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let state = area.state();
        state.borrow_mut().set_cursor_at_char(1);

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Enter)));
        assert_eq!(state.borrow().text(), "a\n");
        assert_eq!(state.borrow().cursor(), 2);
        assert_eq!(
            area.cursor_affinity.get(),
            Some((2, CaretAffinity::Downstream)),
            "Enter deja el caret al inicio de la línea nueva"
        );

        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert_eq!(state.borrow().text(), "a\nb");
        assert_eq!(
            area.cursor_affinity.get(),
            Some((3, CaretAffinity::Upstream)),
            "un carácter normal se adhiere al clúster insertado"
        );
    }

    /// 5c. Cmd/Ctrl+Home/End/↑/↓ NO se consumen como movimientos de línea
    ///     visual: no roban atajos. Shift sin Cmd/Ctrl sigue funcionando.
    #[test]
    fn modified_vertical_and_home_end_are_not_stolen() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "a\nbbbb\nc");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let state = area.state();
        state.borrow_mut().set_cursor_at_char(6);
        let before_text = area.text();
        let before_cursor = state.borrow().cursor();
        let before_selection = state.borrow().selection();

        for key in [
            EngineKey::ArrowUp,
            EngineKey::ArrowDown,
            EngineKey::Home,
            EngineKey::End,
        ] {
            for modifiers in [
                KeyModifiers {
                    ctrl: true,
                    ..KeyModifiers::default()
                },
                KeyModifiers {
                    cmd: true,
                    ..KeyModifiers::default()
                },
                KeyModifiers {
                    ctrl: true,
                    shift: true,
                    ..KeyModifiers::default()
                },
            ] {
                assert!(
                    !tree.invoke_on_key(area.widget(), &key_with(key, modifiers)),
                    "{key:?} con Cmd/Ctrl debe quedar sin consumir"
                );
                assert_eq!(area.text(), before_text);
                assert_eq!(state.borrow().cursor(), before_cursor);
                assert_eq!(state.borrow().selection(), before_selection);
            }
        }

        // Shift sin Cmd/Ctrl sigue siendo movimiento/selección de línea visual.
        assert!(tree.invoke_on_key(area.widget(), &key_shift(EngineKey::ArrowUp)));
        assert_eq!(state.borrow().cursor(), 1);
        assert_eq!(state.borrow().selection(), Some((1, 6)));

        // Colapsar y bajar con Shift vuelve a seleccionar (el ancla cruce
        // anterior colapsaría, semántica estándar del modelo).
        state.borrow_mut().set_cursor_at_char(1);
        assert_eq!(state.borrow().selection(), None);
        assert!(tree.invoke_on_key(area.widget(), &key_shift(EngineKey::ArrowDown)));
        assert_eq!(state.borrow().cursor(), 6);
        assert_eq!(state.borrow().selection(), Some((1, 6)));
    }

    // ------------------------------------------------------------------
    // Fase 1D: notificaciones Change en el editor (U5).
    // ------------------------------------------------------------------

    type ChangeCounters = (Rc<Cell<u32>>, Rc<Cell<u32>>, Rc<Cell<u32>>);

    fn change_counters() -> ChangeCounters {
        (
            Rc::new(Cell::new(0)),
            Rc::new(Cell::new(0)),
            Rc::new(Cell::new(0)),
        )
    }

    #[test]
    fn change_1d_edition_notifies_slot_and_two_observers() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let (slot, first, second) = change_counters();
        let sink = Rc::clone(&slot);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let sink = Rc::clone(&first);
        let _ = area.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, _value| {
                sink.set(sink.get() + 1);
            }),
        );
        let sink = Rc::clone(&second);
        let _ = area.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, _value| {
                sink.set(sink.get() + 1);
            }),
        );
        tree.set_focus(Some(area.widget()));

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert_eq!(slot.get(), 1, "slot = 1 edición");
        assert_eq!(first.get(), 1, "primer observer = 1 edición");
        assert_eq!(second.get(), 1, "segundo observer = 1 edición");
    }

    #[test]
    fn change_1d_noop_operations_do_not_notify_and_ime_commit_notifies_once() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let (slot, first, second) = change_counters();
        let sink = Rc::clone(&slot);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let sink = Rc::clone(&first);
        let _ = area.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, _value| {
                sink.set(sink.get() + 1);
            }),
        );
        let sink = Rc::clone(&second);
        let _ = area.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, _value| {
                sink.set(sink.get() + 1);
            }),
        );
        tree.set_focus(Some(area.widget()));
        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        for counter in [&slot, &first, &second] {
            counter.set(0);
        }

        area.set_value(&mut tree, "a");
        area.set_caret(&mut tree, 0);
        area.set_selection(&mut tree, 0, 1);
        area.set_placeholder(&mut tree, "pista");
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "k".to_string(),
                cursor: None,
            },
        ));
        area.cancel_composition(&mut tree);
        tree.set_border_color(area.widget(), [1.0, 0.0, 0.0, 1.0]);

        for (name, counter) in [("slot", &slot), ("first", &first), ("second", &second)] {
            assert_eq!(counter.get(), 0, "{name} no notifica en no-ops");
        }

        assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit("k".to_string())));
        for (name, counter) in [("slot", &slot), ("first", &first), ("second", &second)] {
            assert_eq!(counter.get(), 1, "{name} notifica UNA vez el commit");
        }
    }

    #[test]
    fn change_1d_observer_edits_other_editor_in_order() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let other = TextArea::new(&mut tree, root, opts());
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&log);
        let other_for_listener = other.clone();
        let _ = area.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |tree, _id, value| {
                sink.borrow_mut().push(format!("area:{value}"));
                if value == "x" {
                    other_for_listener.set_value(tree, "y");
                }
            }),
        );
        let sink = Rc::clone(&log);
        let _ = other.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, value| {
                sink.borrow_mut().push(format!("other:{value}"));
            }),
        );
        tree.set_focus(Some(area.widget()));

        assert!(tree.invoke_on_key(area.widget(), &key_char('x')));
        assert_eq!(
            *log.borrow(),
            vec!["area:x".to_string(), "other:y".to_string()],
            "el segundo editor se notifica después del evento actual"
        );
    }

    #[test]
    fn change_1d_remove_listener_inside_callback() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let id_slot = Rc::new(Cell::new(None::<ListenerId>));
        let calls = Rc::new(Cell::new(0_u32));
        let id = Rc::clone(&id_slot);
        let sink = Rc::clone(&calls);
        let listener = area.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |tree, _id, _value| {
                sink.set(sink.get() + 1);
                if let Some(id) = id.take() {
                    assert!(tree.remove_listener(id));
                }
            }),
        );
        id_slot.set(Some(listener));
        tree.set_focus(Some(area.widget()));

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert_eq!(calls.get(), 1);
        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert_eq!(calls.get(), 1, "el listener removido no corre otra vez");
    }

    #[test]
    fn change_1d_set_on_change_replaced_inside_callback_applies_next_edit() {
        let (mut tree, root) = tree_with_root();
        let area = Rc::new(TextArea::new(&mut tree, root, opts()));
        let old = Rc::new(Cell::new(0_u32));
        let new = Rc::new(Cell::new(0_u32));
        let weak = Rc::downgrade(&area);
        let old_sink = Rc::clone(&old);
        let new_sink = Rc::clone(&new);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            old_sink.set(old_sink.get() + 1);
            if let Some(area) = weak.upgrade() {
                let new_sink = Rc::clone(&new_sink);
                area.set_on_change(Some(Box::new(move |_text: &str| {
                    new_sink.set(new_sink.get() + 1);
                })));
            }
        })));
        tree.set_focus(Some(area.widget()));

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert_eq!(old.get(), 1);
        assert_eq!(new.get(), 0, "el reemplazo no corre en el evento actual");
        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert_eq!(old.get(), 1, "el callback viejo no vuelve");
        assert_eq!(new.get(), 1, "el nuevo corre en la próxima edición");
    }

    /// 5d. on_change puede reemplazarse a sí mismo sin que el emisor restaure
    ///     el callback viejo (epoch).
    #[test]
    fn on_change_can_replace_itself_during_callback() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let slot = Rc::downgrade(&area.on_change);
        let first = Rc::new(Cell::new(0_u32));
        let second = Rc::new(Cell::new(0_u32));
        let first_sink = Rc::clone(&first);
        let second_sink = Rc::clone(&second);

        area.set_on_change(Some(Box::new(move |_text: &str| {
            first_sink.set(first_sink.get() + 1);
            if let Some(slot) = slot.upgrade() {
                let second_sink = Rc::clone(&second_sink);
                slot.set(Some(Box::new(move |_text: &str| {
                    second_sink.set(second_sink.get() + 1);
                })));
            }
        })));

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert_eq!(first.get(), 1);
        assert_eq!(
            second.get(),
            0,
            "el reemplazo ocurre DESPUÉS de este callback"
        );
        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert_eq!(first.get(), 1, "el callback viejo no se restaura");
        assert_eq!(second.get(), 1, "el nuevo callback queda instalado");
        assert_eq!(area.text(), "ab");
    }

    /// 5e. on_change puede limpiarse a sí mismo; no se restaura el viejo.
    #[test]
    fn on_change_can_clear_itself_during_callback() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let slot = Rc::downgrade(&area.on_change);
        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
            if let Some(slot) = slot.upgrade() {
                slot.set(None);
            }
        })));

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert_eq!(calls.get(), 1);
        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert_eq!(calls.get(), 1, "el callback limpiado no se restaura");
        assert_eq!(area.text(), "ab");
    }

    /// 5f. Una notificación anidada se ENCOLA y corre después del evento
    ///     actual, sin reentrar el despacho en curso ni perder el orden.
    #[test]
    fn nested_on_change_notification_is_queued_not_reentrant() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&log);
        let _ = area.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |tree, id, value| {
                sink.borrow_mut().push(value.to_owned());
                if value == "outer" {
                    tree.notify_change(id, "inner".to_string());
                }
            }),
        );

        area.emit_change(&mut tree, "outer");
        assert_eq!(
            *log.borrow(),
            vec!["outer".to_string(), "inner".to_string()],
            "la emisión interna se encola y corre después"
        );
    }

    /// 5g. `set_value` anidado desde un listener: no pánico/corrupción; la
    ///     edición se aplica y su notificación se encola después del evento
    ///     actual.
    #[test]
    fn nested_set_value_from_on_change_is_queued_and_applied() {
        let (mut tree, root) = tree_with_root();
        let area = Rc::new(TextArea::new(&mut tree, root, opts()));
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&log);
        let nested_area = Rc::downgrade(&area);
        let _ = area.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |tree, _id, text| {
                sink.borrow_mut().push(text.to_owned());
                if text == "outer"
                    && let Some(area) = nested_area.upgrade()
                {
                    area.set_value(tree, "nested");
                }
            }),
        );

        area.emit_change(&mut tree, "outer");
        assert_eq!(
            *log.borrow(),
            vec!["outer".to_string(), "nested".to_string()],
            "la edición anidada se aplica y se notifica después"
        );
        assert_eq!(area.text(), "nested", "la edición anidada sí se aplica");
    }

    /// 5h. Default `Fixed`: conserva EXACTAMENTE el alto de las opts, no hay
    ///     scroll X y el modo se puede consultar.
    #[test]
    fn default_height_mode_is_fixed_and_preserves_opts_height() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        assert_eq!(area.height_mode(), TextAreaHeightMode::Fixed);
        assert!(tree.compute_layout(root, viewport()));
        assert!(
            (area_height(&tree, &area) - 140.0).abs() < 0.01,
            "Fixed conserva opts.height"
        );
        assert_eq!(tree.scroll_max(area.widget())[0], 0.0);
    }

    /// 5i. `Content` vacío mide UNA línea como mínimo (métrica del editor +
    ///     padding) y crece/encoge con el texto en varios saltos.
    #[test]
    fn content_height_starts_at_one_line_and_tracks_text() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert_eq!(area.height_mode(), TextAreaHeightMode::Content);
        assert!(tree.compute_layout(root, viewport()));

        let min_height = 2.0 * area.visuals.vertical_padding.get()
            + (area.visuals.font_size.get() + 4.0).max(1.0);
        let empty = area_height(&tree, &area);
        assert!(
            (empty - min_height).abs() < 0.5,
            "vacío = una línea (obtuve {empty}, esperaba {min_height})"
        );

        area.set_value(&mut tree, "uno\ndos\ntres");
        assert!(tree.compute_layout(root, viewport()));
        let grown = area_height(&tree, &area);
        assert!(
            grown > empty + 20.0,
            "tres líneas crecen el alto ({grown} vs {empty})"
        );

        area.set_value(&mut tree, "uno");
        assert!(tree.compute_layout(root, viewport()));
        let shrunk = area_height(&tree, &area);
        assert!(
            shrunk < grown && shrunk >= empty - 0.5,
            "borrar encoge el alto sin bajar del mínimo ({shrunk})"
        );

        area.set_value(&mut tree, "");
        assert!(tree.compute_layout(root, viewport()));
        assert!(
            (area_height(&tree, &area) - empty).abs() < 0.5,
            "volver a vacío recupera el mínimo de una línea"
        );
    }

    /// 5j. `Content`: tecleo, Enter, commit IME, borrado de selección,
    ///     `set_value`, payload virtual de paste y cambio de ancho reflotan el
    ///     alto. El payload de paste se aplica con `insert_str` (la MISMA
    ///     rama de texto que ejecuta `EditAction::Paste`) para no tocar el
    ///     portapapeles del SO en tests.
    #[test]
    fn content_height_tracks_typing_enter_ime_delete_paste_and_width() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert!(tree.compute_layout(root, viewport()));
        let empty = area_height(&tree, &area);

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert!(tree.compute_layout(root, viewport()));
        let after_char = area_height(&tree, &area);
        assert!(after_char >= empty - 0.5, "una línea mantiene el mínimo");

        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Enter)));
        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert!(tree.compute_layout(root, viewport()));
        let after_enter = area_height(&tree, &area);
        assert!(
            after_enter > after_char + 10.0,
            "Enter abre una línea nueva y crece"
        );

        // Commit IME multilínea (sin foco no se procesa; se enfoca primero).
        tree.set_focus(Some(area.widget()));
        assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit("c\nd\ne".to_string())));
        assert!(tree.compute_layout(root, viewport()));
        let after_ime = area_height(&tree, &area);
        assert!(after_ime > after_enter + 20.0, "el commit multilínea crece");

        // Payload virtual de paste: la rama de `Paste` inserta exactamente
        // este texto con `insert_str`; sin clipboard del SO.
        let pasted = "\nf\ng\nh\ni\nj";
        area.state().borrow_mut().insert_str(pasted);
        area.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, viewport()));
        let after_paste = area_height(&tree, &area);
        assert!(
            after_paste > after_ime + 40.0,
            "el texto pegado (virtual) crece el alto"
        );

        // Delete con TODA la selección: vuelve al mínimo de una línea.
        area.state().borrow_mut().select_all();
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::Delete)));
        assert!(tree.compute_layout(root, viewport()));
        assert!(
            (area_height(&tree, &area) - empty).abs() < 0.5,
            "borrar todo encoge al mínimo"
        );

        // `set_value` también reflota el alto.
        area.set_value(&mut tree, "1\n2\n3\n4\n5\n6");
        assert!(tree.compute_layout(root, viewport()));
        let wide = area_height(&tree, &area);
        assert!(wide > empty + 40.0);

        // Reflow por ANCHO: la misma frase envuelve más en un viewport
        // estrecho (alto sube) y menos al restaurar el ancho (alto baja).
        let sentence = "palabras que envuelven en varias lineas visuales sin saltos";
        area.set_value(&mut tree, sentence);
        assert!(tree.compute_layout(root, viewport()));
        let at_width = area_height(&tree, &area);

        set_area_width(&mut tree, &area, 100.0);
        assert!(tree.compute_layout(root, viewport()));
        let narrow = area_height(&tree, &area);
        let narrow_lines = area_layout(&mut tree, &area).line_count();
        assert!(
            narrow > at_width + 10.0 && narrow_lines > 1,
            "el ancho estrecho envuelve y crece ({narrow_lines} líneas)"
        );

        set_area_width(&mut tree, &area, 220.0);
        assert!(tree.compute_layout(root, viewport()));
        let restored = area_height(&tree, &area);
        assert!(
            restored < narrow,
            "recuperar ancho reduce las líneas y el alto"
        );
    }

    /// 5k. La URL de 200+ caracteres sin espacios envuelve por grafema y no
    ///     produce scroll X real en `Content`.
    #[test]
    fn content_mode_wraps_200_char_url_without_horizontal_overflow() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 110.0,
                height: 140.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        let url = format!("https://example.com/{}", "a".repeat(200));
        assert!(!url.contains(' '), "fixture: sin espacios");
        area.set_value(&mut tree, &url);
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();

        let layout = area_layout(&mut tree, &area);
        assert!(layout.line_count() > 1, "la URL debe envolver");
        let measured_width = text_width(&tree, &area.ids, &area.visuals);
        assert!(
            layout.width() <= measured_width + 0.5,
            "Anywhere mantiene las líneas dentro del ancho"
        );
        assert_eq!(tree.scroll_max(area.widget()), [0.0, 0.0]);
        assert_eq!(tree.scroll_offset(area.widget()), [0.0, 0.0]);
        let applied = tree.set_scroll_offset(area.widget(), [7.0, 0.0]);
        assert_eq!(applied[0], 0.0);
        assert!(
            area_height(&tree, &area) > area.content_min_height(),
            "el alto auto crece con las líneas envueltas"
        );
    }

    /// 5l. `Content -> Fixed` restaura el alto/min-size originales sin pisar
    ///     el ancho, y el autoscroll Y vuelve a dejar el caret visible.
    #[test]
    fn switching_back_to_fixed_restores_height_and_y_autoscroll() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let original = tree.style(area.widget()).clone();
        let original_height = area_height_after(&mut tree, root, &area);
        assert!((original_height - 140.0).abs() < 0.01);

        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        area.set_value(&mut tree, &"línea\n".repeat(20));
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
        let grown = area_height(&tree, &area);
        assert!(grown > original_height + 100.0);
        assert_eq!(tree.scroll_offset(area.widget()), [0.0, 0.0]);

        area.set_height_mode(&mut tree, TextAreaHeightMode::Fixed);
        // El cambio de modo NO arma reveal por sí solo (es un resize): un
        // movimiento real de caret sí, y el hook lo revela con el layout Fixed.
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowLeft)));
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
        let restored_style = tree.style(area.widget());
        assert_eq!(restored_style.size.height, original.size.height);
        assert_eq!(restored_style.min_size.height, original.min_size.height);
        assert_eq!(
            restored_style.align_self, original.align_self,
            "la alineación de Fixed se restaura"
        );
        assert_eq!(
            restored_style.size.width, original.size.width,
            "el ancho vigente no se pisa"
        );
        assert!(
            (area_height(&tree, &area) - original_height).abs() < 0.01,
            "vuelve al alto original"
        );
        assert!(
            tree.scroll_offset(area.widget())[1] > 0.0,
            "Fixed autoscrollea Y para mostrar el caret al final"
        );
        assert_eq!(tree.scroll_offset(area.widget())[0], 0.0);
    }

    /// 5m. Dos dispatches asentados en `Content` son estables: el hook no
    ///     escribe altura ni dirtya layout perpetuamente.
    #[test]
    fn content_mode_two_dispatches_settle_without_perpetual_layout_dirty() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        area.set_value(&mut tree, &"texto que envuelve\n".repeat(6));
        dispatch(&mut tree, root);
        // Si el primer hook creó pool/geometría, el siguiente compute asienta.
        if tree.needs_layout(viewport()) {
            dispatch(&mut tree, root);
        }
        let settled_height = area_height(&tree, &area);
        assert!(
            !tree.needs_layout(viewport()),
            "asentado: el hook de Content no dirtya layout en bucle"
        );

        dispatch(&mut tree, root);
        assert!(
            !tree.needs_layout(viewport()),
            "el segundo dispatch sigue paint-only"
        );
        assert!(
            (area_height(&tree, &area) - settled_height).abs() < 0.01,
            "el hook no escribe alturas numéricas ni oscila"
        );
        assert_eq!(tree.scroll_offset(area.widget()), [0.0, 0.0]);
    }

    /// M-1a. `set_height_mode` debe revalidar DESPUÉS de `set_scroll_axes`:
    ///       el clamp de ejes puede disparar `on_scroll` y ese callback puede
    ///       eliminar el contenedor. El setter retorna sin tocar ids muertos y
    ///       las llamadas posteriores son no-op silenciosos.
    #[test]
    fn set_height_mode_survives_on_scroll_removing_container() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, &"línea\n".repeat(20));
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
        let applied = tree.set_scroll_offset(area.widget(), [0.0, 10.0]);
        assert!(applied[1] > 0.0, "fixture: offset Y positivo");

        let container = area.widget();
        tree.set_on_scroll(
            container,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                tree.remove(container);
            }),
        );

        // `set_scroll_axes` clampa Y a 0 y dispara on_scroll, que elimina el
        // subárbol completo. El setter no debe leer `scroll_offset` después.
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert!(!tree.contains(container));
        assert!(tree.contains(root));

        // Todas las rutas posteriores llevan guard: no deben paniquear.
        area.set_height_mode(&mut tree, TextAreaHeightMode::Fixed);
        area.set_value(&mut tree, "x");
        area.focus(&mut tree);
        area.sync_visuals(&mut tree);
        area.sync_after_layout(&mut tree);
        assert!(!area.handle_ime_event(&mut tree, &ImeEvent::Commit("z".to_string())));
    }

    /// M-1b. El clamp post-layout debe revalidar después de `set_scroll_offset`:
    ///       tras reducir el contenido, el offset viejo supera el nuevo max y
    ///       el clamp dispara `on_scroll`, que puede eliminar el contenedor.
    ///       Sin panic; las llamadas posteriores son no-op.
    #[test]
    fn post_layout_clamp_survives_on_scroll_removing_container() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, &"línea\n".repeat(20));
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();

        let container = area.widget();
        let content = area.ids.content;
        let text = area.ids.text;
        assert!(
            tree.scroll_offset(container)[1] > 0.0,
            "fixture: offset Y positivo"
        );

        // Reducir el contenido SIN sync: el offset viejo queda por encima del
        // nuevo max y el clamp del hook post-layout debe ejecutarse.
        {
            let area_state = area.state();
            let mut state = area_state.borrow_mut();
            state.select_all();
            state.insert_str("corto");
        }
        // Publicar el texto nuevo en el paint sin que el autoscroll (aún con
        // el layout largo) dispare el handler que vamos a instalar. Después se
        // deja un offset positivo para forzar el clamp del siguiente compute.
        area.sync_visuals(&mut tree);
        let applied = tree.set_scroll_offset(container, [0.0, 10.0]);
        assert!(applied[1] > 0.0, "fixture: offset por encima del nuevo max");
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.scroll_max(container)[1], 0.0);
        assert!(tree.scroll_offset(container)[1] > 0.0);

        tree.set_on_scroll(
            container,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                tree.remove(container);
            }),
        );
        // 1E D3: el clamp genérico corre antes de los hooks; el on_scroll borra
        // el contenedor durante el clamp, así que el hook del área ya no llega a
        // ejecutarse (lo esencial —sin pánico, nodo eliminado— se mantiene).
        assert_eq!(tree.run_post_layout_hooks(), 0);
        assert!(!tree.contains(container));
        assert!(!tree.contains(content));
        assert!(!tree.contains(text));

        // Todas las rutas posteriores revalidan y no tocan ids muertos.
        area.sync_after_layout(&mut tree);
        area.sync_visuals(&mut tree);
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert!(!tree.contains(container));
    }

    /// M-1c. El callback `on_scroll` puede eliminar SOLO un descendiente
    ///       (`content`) y dejar vivo el contenedor. El clamp post-layout debe
    ///       revalidar TODOS los ids antes de entrar en `sync_geometry`.
    #[test]
    fn sync_after_layout_survives_on_scroll_removing_descendant() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, &"línea\n".repeat(20));
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();

        let container = area.widget();
        let content = area.ids.content;
        let text = area.ids.text;
        assert!(
            tree.scroll_offset(container)[1] > 0.0,
            "fixture: offset Y positivo"
        );
        // Foco REAL en el contenedor: eliminar `content` no lo limpia (el
        // foco es del ancestro), así que los entry guards deben morder.
        tree.set_focus(Some(container));
        assert_eq!(tree.focused(), Some(container));

        {
            let area_state = area.state();
            let mut state = area_state.borrow_mut();
            state.select_all();
            state.insert_str("corto");
        }
        // Publicar el texto nuevo en el paint sin que el autoscroll (aún con
        // el layout largo) dispare el handler que vamos a instalar. Después se
        // deja un offset positivo para forzar el clamp del siguiente compute.
        area.sync_visuals(&mut tree);
        let applied = tree.set_scroll_offset(container, [0.0, 10.0]);
        assert!(applied[1] > 0.0, "fixture: offset por encima del nuevo max");
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.scroll_max(container)[1], 0.0);
        assert!(tree.scroll_offset(container)[1] > 0.0);

        // Dejar una SELECCIÓN viva: un Commit IME vacío la colapsaría si el
        // entry no fuese no-op.
        {
            let area_state = area.state();
            area_state.borrow_mut().select_all();
            assert!(area_state.borrow().selection().is_some());
        }

        tree.set_on_scroll(
            container,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                tree.remove(content);
            }),
        );
        // El clamp elimina el content, no el container.
        area.sync_after_layout(&mut tree);
        assert!(!tree.contains(content));
        assert!(!tree.contains(text));
        assert!(tree.contains(container));
        assert_eq!(
            tree.focused(),
            Some(container),
            "el foco real del contenedor se conserva"
        );

        // Teclado y IME con el contenedor aún enfocado pero el subárbol visual
        // muerto: AMBOS entries devuelven false y no tocan texto/estado.
        let text_before = area.text();
        let cursor_before = area.state().borrow().cursor();
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        assert!(
            !tree.invoke_on_key(container, &key_named(EngineKey::ArrowLeft)),
            "ArrowLeft no se consume con el subárbol visual muerto"
        );
        assert_eq!(area.state().borrow().cursor(), cursor_before);
        assert_eq!(area.text(), text_before);
        assert!(
            !area.handle_ime_event(&mut tree, &ImeEvent::Commit(String::new())),
            "Commit IME es no-op con el subárbol visual muerto"
        );
        assert_eq!(area.text(), text_before);
        assert_eq!(area.state().borrow().cursor(), cursor_before);
        assert!(
            area.state().borrow().selection().is_some(),
            "el Commit no colapsa la selección"
        );
        assert_eq!(changes.get(), 0, "el entry no-op no emite on_change");
        assert_eq!(
            tree.focused(),
            Some(container),
            "el foco real no cambia en entries no-op"
        );

        // El contenedor sigue vivo pero el subárbol visual no: guard no-op.
        area.sync_after_layout(&mut tree);
        area.sync_visuals(&mut tree);
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert!(tree.contains(container));
    }

    /// Alto tras el primer compute de un área recién montada.
    fn area_height_after(tree: &mut WidgetTree, root: WidgetId, area: &TextArea) -> f32 {
        assert!(tree.compute_layout(root, viewport()));
        area_height(tree, area)
    }

    /// 5n. El reveal post-layout es explícito: un pan simulado se conserva en
    ///     el siguiente layout si no cambió el caret; un movimiento de caret
    ///     arma reveal y el hook lo consume con el layout actualizado.
    #[test]
    fn post_layout_preserves_pan_without_caret_change_and_reveals_after_move() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let text = format!("{}final", "línea\n".repeat(29));
        area.set_value(&mut tree, &text);
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let container = area.widget();
        assert!(
            tree.scroll_max(container)[1] >= 40.0,
            "fixture con overflow suficiente"
        );

        let applied = tree.set_scroll_offset(container, [0.0, 40.0]);
        assert_eq!(applied[1], 40.0, "pan simulado aplicado");

        // Layout posterior SIN cambio de caret: no hay reveal y el pan vive.
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert_eq!(
            tree.scroll_offset(container)[1],
            40.0,
            "un layout de resize/hermano sin caret change no deshace el pan"
        );

        // Home cambia el caret al inicio de la última línea visual: arma reveal.
        assert!(tree.invoke_on_key(container, &key_named(EngineKey::Home)));
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let offset = tree.scroll_offset(container)[1];
        assert_ne!(offset, 40.0, "el movimiento de caret arma y revela");
        let cursor = area.state().borrow().cursor();
        let layout = area_layout(&mut tree, &area);
        let caret = layout.caret_rect(cursor);
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let viewport_height = tree
            .layout(container)
            .expect("layout del viewport")
            .content_box_height();
        assert!(offset <= top + 0.5, "caret no por encima del scroll");
        assert!(
            bottom <= offset + viewport_height + 0.5,
            "caret revelado dentro del viewport"
        );
    }

    /// 5o0. Viewport FRACCIONARIO: tras `compute_layout`, `layout_is_dirty`
    ///      es false y el foco consume el reveal en el acto (no depende de que
    ///      el tamaño redondeado de la raíz coincida con el viewport).
    #[test]
    fn focus_reveals_immediately_with_fractional_viewport() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let fractional = crate::taffy::prelude::Size {
            width: 800.8,
            height: 600.0,
        };
        area.set_value(&mut tree, &format!("{}final", "línea\n".repeat(29)));
        assert!(tree.compute_layout(root, fractional));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert!(!tree.layout_is_dirty(), "layout fresco tras compute");
        let container = area.widget();
        tree.set_scroll_offset(container, [0.0, 0.0]);
        assert_eq!(tree.scroll_offset(container)[1], 0.0);

        tree.set_focus(Some(container));
        assert!(
            tree.scroll_offset(container)[1] > 0.0,
            "el foco consume con layout fresco fraccionario"
        );
        assert!(!area.reveal_pending.get());
    }

    /// 5o. El foco consume su reveal en el acto si ya hay layout/viewport, sin
    ///     esperar a un hook que un frame paint-only no ejecutará.
    #[test]
    fn focus_reveals_immediately_on_paint_only_frame() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, &format!("{}final", "línea\n".repeat(29)));
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let container = area.widget();
        tree.set_scroll_offset(container, [0.0, 0.0]);
        assert_eq!(tree.scroll_offset(container)[1], 0.0);

        tree.set_focus(Some(container));
        // Sin ningún compute/hook posterior:
        assert!(
            tree.scroll_offset(container)[1] > 0.0,
            "el foco revela con el layout vigente"
        );
        assert!(
            !area.reveal_pending.get(),
            "el reveal se consumió en el acto"
        );
    }

    /// 5p. Foco ANTES de layout: no hay geometría válida, el reveal queda
    ///     pendiente y el primer hook post-layout lo consume.
    #[test]
    fn focus_before_layout_leaves_reveal_for_first_post_layout() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, &format!("{}final", "línea\n".repeat(29)));
        area.reveal_pending.set(false);
        let container = area.widget();
        tree.set_focus(Some(container));
        assert!(
            area.reveal_pending.get(),
            "sin layout el reveal de foco queda pendiente"
        );
        assert_eq!(tree.scroll_offset(container)[1], 0.0);

        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert!(!area.reveal_pending.get(), "el primer hook lo consume");
        assert!(tree.scroll_offset(container)[1] > 0.0);
    }

    /// 5q. Tras consumir el reveal de foco, un pan explícito sobrevive a un
    ///     layout no relacionado (sin cambio de caret).
    #[test]
    fn focus_reveal_then_pan_survives_unrelated_layout() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, &format!("{}final", "línea\n".repeat(29)));
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let container = area.widget();
        tree.set_scroll_offset(container, [0.0, 0.0]);
        tree.set_focus(Some(container));
        assert!(tree.scroll_offset(container)[1] > 0.0);
        assert!(!area.reveal_pending.get());

        let applied = tree.set_scroll_offset(container, [0.0, 40.0]);
        assert_eq!(applied[1], 40.0);
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert_eq!(
            tree.scroll_offset(container)[1],
            40.0,
            "sin caret change el layout no pisa el pan"
        );
    }

    /// 5r. Foco con layout SUCIO (set_value largo sin compute): no consume ni
    ///     mueve scroll; el primer compute+hook revela con el layout nuevo.
    #[test]
    fn focus_with_dirty_layout_defers_reveal_until_post_layout() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, "corto");
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert!(!area.reveal_pending.get());
        let container = area.widget();
        assert_eq!(tree.scroll_offset(container)[1], 0.0);

        // Texto largo sin compute: el paint de texto deja layout_dirty.
        area.set_value(&mut tree, &format!("{}final", "línea\n".repeat(29)));
        assert!(
            tree.layout_is_dirty(),
            "fixture: layout sucio tras set_value sin compute"
        );

        tree.set_focus(Some(container));
        assert!(
            area.reveal_pending.get(),
            "con layout sucio el foco no consume el reveal"
        );
        assert_eq!(
            tree.scroll_offset(container)[1],
            0.0,
            "no se mueve scroll contra el layout viejo"
        );

        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert!(!area.reveal_pending.get(), "el hook lo consume");
        let offset = tree.scroll_offset(container)[1];
        assert!(offset > 0.0, "el caret largo se revela tras layout");
        let cursor = area.state().borrow().cursor();
        let layout = area_layout(&mut tree, &area);
        let caret = layout.caret_rect(cursor);
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let viewport_height = tree
            .layout(container)
            .expect("layout del viewport")
            .content_box_height();
        assert!(offset <= top + 0.5, "caret no por encima del scroll");
        assert!(
            bottom <= offset + viewport_height + 0.5,
            "caret revelado dentro del viewport"
        );
    }

    /// 6. Camino `compute_layout` → `sync_visuals` (paints + reveal armado) →
    ///    `run_post_layout_hooks`: el content desborda, `scroll_max` lo refleja
    ///    y el hook deja el caret dentro del viewport. `sync_visuals` por sí
    ///    solo NO mueve el scroll.
    #[test]
    fn autoscroll_after_layout_only_path() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, &"línea\n".repeat(20));
        assert!(tree.compute_layout(root, viewport()));
        assert!(
            tree.scroll_max(area.widget())[1] > 0.0,
            "el contenido largo debe desbordar verticalmente"
        );
        area.sync_visuals(&mut tree);
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let offset = tree.scroll_offset(area.widget())[1];
        assert!(offset > 0.0, "el caret al final obliga a scrollear");

        let layout = area_layout(&mut tree, &area);
        let caret = layout.caret_rect(area.state().borrow().cursor());
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let viewport_height = tree
            .layout(area.widget())
            .expect("layout del viewport")
            .content_box_height();
        assert!(
            offset <= top + 0.5,
            "el caret no queda por encima del scroll"
        );
        assert!(
            bottom <= offset + viewport_height + 0.5,
            "el caret no queda por debajo del viewport"
        );
    }

    /// 6b. Regresión de scroll X: el `TextArea` desactiva el eje X y activa
    ///     `overflow-wrap: anywhere`, así que palabras largas sin espacios
    ///     envuelven de verdad. `scroll_max[0]` es 0 y ni siquiera un
    ///     `set_scroll_offset` explícito puede aplicar un pan horizontal
    ///     transitorio. Y sigue scrolleando verticalmente en modo `Fixed`.
    #[test]
    fn text_area_has_no_horizontal_scroll_and_long_words_wrap() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 90.0,
                height: 60.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        // Veinte líneas de una palabra SIN espacios: con wrap normal el caret
        // y los glifos desbordaban X. Ahora el wrap es real por grafema.
        let long_line = "X".repeat(240);
        let text = (0..20)
            .map(|_| long_line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(
            tree.scroll_max(area.widget())[0],
            0.0,
            "el eje X del TextArea está enmascarado"
        );
        assert!(
            tree.scroll_max(area.widget())[1] > 0.0,
            "Fixed conserva el scroll vertical con 20 líneas"
        );

        let layout = area_layout(&mut tree, &area);
        assert!(
            layout.line_count() > 20,
            "Anywhere añade cortes dentro de la palabra larga"
        );
        let measured_width = text_width(&tree, &area.ids, &area.visuals);
        assert!(
            layout.width() <= measured_width + 0.5,
            "ninguna línea envuelta supera el ancho del nodo de texto ({} > {measured_width})",
            layout.width()
        );

        // Aunque un evento pida un pan X, el punto único lo clampa a 0 en la
        // MISMA llamada: no hay offset transitorio que resetear después.
        let applied = tree.set_scroll_offset(area.widget(), [7.0, 0.0]);
        assert_eq!(applied[0], 0.0, "X clampeado a 0");
        assert_eq!(tree.scroll_offset(area.widget())[0], 0.0);

        area.sync_visuals(&mut tree);
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let offset = tree.scroll_offset(area.widget());
        assert_eq!(offset[0], 0.0, "sync/hook tampoco reintroducen pan X");
        assert!(offset[1] > 0.0, "el reveal vertical sí se aplica");
    }

    /// 6b2. En `Content` tampoco hay scroll X ni Y: el alto mide el texto
    ///      envuelto, el offset queda `[0, 0]` y un pan explícito X se clampa.
    #[test]
    fn content_mode_has_no_scroll_in_either_axis() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 110.0,
                height: 60.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        area.set_value(
            &mut tree,
            "https://example.com/una/ruta/muy/larga/sin/espacios/para/wrap",
        );
        // Antes de re-computar layout ya no hay scroll transitorio: Content
        // deshabilita también Y (el alto auto contendrá el texto).
        let applied_before_compute = tree.set_scroll_offset(area.widget(), [5.0, 9.0]);
        assert_eq!(applied_before_compute, [0.0, 0.0]);
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert_eq!(tree.scroll_max(area.widget()), [0.0, 0.0]);
        let applied = tree.set_scroll_offset(area.widget(), [5.0, 9.0]);
        assert_eq!(applied, [0.0, 0.0]);
        assert_eq!(tree.scroll_offset(area.widget()), [0.0, 0.0]);
    }

    /// 6b3. Límite legítimo: un grafema individual más ancho que el viewport
    ///      NO se divide ni se convierte en saltos duros inventados. El texto
    ///      no cambia, no hay scroll X y el caret se clampa al ancho.
    #[test]
    fn grapheme_wider_than_viewport_is_clipped_not_split() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 10.0,
                height: 80.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let text = "MMMM";
        area.set_value(&mut tree, text);
        assert_eq!(area.text(), text, "el wrap no altera el contenido");
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(
            tree.scroll_max(area.widget())[0],
            0.0,
            "sin pan X aunque un átomo no quepa"
        );

        let layout = area_layout(&mut tree, &area);
        let measured_width = text_width(&tree, &area.ids, &area.visuals);
        assert!(
            layout.width() > measured_width,
            "fixture: el grafema no cabe en el ancho disponible"
        );

        area.sync_visuals(&mut tree);
        let caret = absolute_origin(&tree, area.ids.caret).expect("caret con layout");
        let caret_width = tree
            .layout(area.ids.caret)
            .expect("layout del caret")
            .size
            .width;
        let content = absolute_origin(&tree, area.ids.content).expect("content con layout");
        let content_width = tree
            .layout(area.ids.content)
            .expect("layout del content")
            .size
            .width;
        assert!(
            caret[0] + caret_width <= content[0] + content_width + 0.5,
            "el caret pintado no desborda el content"
        );
        assert_eq!(tree.scroll_offset(area.widget())[0], 0.0);
    }

    /// 6c. Pipeline REAL simulado sin `sync` manual: editar → compute_layout →
    ///     run_post_layout_hooks deja el caret visible y clampa el offset. Borrar
    ///     deja el offset dentro de `0..=max`. Un segundo dispatch asentado no
    ///     dirtya layout.
    #[test]
    fn post_layout_hook_autoscrolls_and_clamps_without_manual_sync() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        // U2c-1: el hook del `TextArea` vive ahora en un listener INTERNAL
        // (no en el slot primario), así que `post_layout_hook_count` es 0; el
        // contador de listeners post-layout refleja el hook interno vivo.
        assert_eq!(tree.post_layout_hook_count(), 0);
        assert_eq!(
            tree.post_layout_listener_count(),
            1,
            "el hook interno es un listener PostLayout vivo"
        );
        area.set_value(&mut tree, &"línea\n".repeat(20));
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let offset = tree.scroll_offset(area.widget())[1];
        assert!(offset > 0.0, "el hook autoscrolla sin sync manual");
        let layout = area_layout(&mut tree, &area);
        let caret = layout.caret_rect(area.state().borrow().cursor());
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let viewport_height = tree
            .layout(area.widget())
            .expect("layout del viewport")
            .content_box_height();
        assert!(offset <= top + 0.5);
        assert!(bottom <= offset + viewport_height + 0.5);

        // Borrar deja el offset viejo por encima del nuevo max: el hook lo
        // clampa AMBOS ejes tras el compute.
        area.set_value(&mut tree, "corto");
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let max = tree.scroll_max(area.widget());
        let offset = tree.scroll_offset(area.widget());
        assert!(offset[0] >= 0.0 && offset[0] <= max[0] + 0.01);
        assert!(offset[1] >= 0.0 && offset[1] <= max[1] + 0.01);

        // Convergencia: si el primer hook dirtyó layout (caret/pool), un
        // segundo compute+hook lo asienta y YA no dirtya más.
        if tree.needs_layout(viewport()) {
            assert!(tree.compute_layout(root, viewport()));
            assert_eq!(tree.run_post_layout_hooks(), 1);
        }
        assert!(
            !tree.needs_layout(viewport()),
            "asentado: el hook no entra en bucle de layout"
        );
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert!(
            !tree.needs_layout(viewport()),
            "segundo dispatch asentado sigue paint-only"
        );
    }

    /// 6d. Si el pool de selección crece DENTRO del hook (mutación externa sin
    ///     sync), dirtya layout una vez y converge: el dispatch siguiente ya no
    ///     crea nodos ni dirtya.
    #[test]
    fn post_layout_pool_growth_converges_without_loop() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "a\nb\nc");
        assert!(tree.compute_layout(root, viewport()));
        let baseline = tree.children(area.ids.content).len();

        // Cambio de selección SIN sync_visuals (simula mutación externa).
        area.state().borrow_mut().select_all();
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        let grown = tree.children(area.ids.content).len();
        assert!(
            grown > baseline,
            "el hook crea el pool de selección bajo demanda"
        );
        assert!(
            tree.needs_layout(viewport()),
            "crear nodos post-layout dirtya el siguiente frame (contrato)"
        );

        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert_eq!(
            tree.children(area.ids.content).len(),
            grown,
            "no crea más nodos en el dispatch siguiente"
        );
        assert!(
            !tree.needs_layout(viewport()),
            "convergencia: una vez asentado no hay bucle layout→hook"
        );
    }

    /// 7. El pool de selección crece bajo demanda y NO se destruye al reducir
    ///    la selección: el conteo de hijos no baja.
    #[test]
    fn selection_pool_is_reused_and_not_recreated() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "a\nb\nc");
        area.state().borrow_mut().select_all();
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let after_select = tree.children(area.ids.content).len();
        assert!(
            after_select >= 5,
            "texto + caret + al menos 3 rects de selección (obtuve {after_select})"
        );
        for child in tree.children(area.ids.content).to_vec() {
            assert!(
                !tree.widget_data(child).focusable(),
                "los rects de selección son decorativos"
            );
        }

        area.state().borrow_mut().deselect();
        area.sync_visuals(&mut tree);
        let after_deselect = tree.children(area.ids.content).len();
        assert_eq!(
            after_deselect, after_select,
            "desmarcar la selección solo oculta el pool: no borra widgets"
        );
        assert!(
            tree.children(area.ids.content)
                .iter()
                .filter(|&&child| matches!(tree.paint(child), Paint::Solid { .. }))
                .count()
                <= 1,
            "sin selección solo puede quedar el caret (si tiene foco)"
        );

        area.state().borrow_mut().select_all();
        area.sync_visuals(&mut tree);
        assert_eq!(
            tree.children(area.ids.content).len(),
            after_select,
            "volver a seleccionar reutiliza el pool"
        );
    }

    /// 8. `set_value` normaliza y notifica; un valor idéntico no notifica
    ///    (pero deja el cursor al final y re-sincroniza).
    #[test]
    fn set_value_normalizes_and_notifies_only_on_change() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&seen);
        area.set_on_change(Some(Box::new(move |text: &str| {
            sink.borrow_mut().push(text.to_string());
        })));

        area.set_value(&mut tree, "a\r\nb\rc");
        assert_eq!(area.text(), "a\nb\nc");
        assert_eq!(*seen.borrow(), vec!["a\nb\nc".to_string()]);

        area.state().borrow_mut().set_cursor_at_char(1);
        area.set_value(&mut tree, "a\nb\nc");
        assert_eq!(area.state().borrow().cursor(), 5, "cursor al final");
        assert_eq!(seen.borrow().len(), 1, "mismo texto: sin on_change");

        // `set_value` es una edición nueva: descarta el preedit IME en curso.
        area.state().borrow_mut().set_preedit("ñ".to_string(), None);
        area.set_value(&mut tree, "a\nb\nc");
        assert!(
            area.state().borrow().preedit().is_none(),
            "set_value limpia el preedit"
        );
        assert_eq!(seen.borrow().len(), 1);
    }

    /// 8b. El snapshot del protocolo usa el tipo MultiLine, acción None,
    ///     `cursor_rect = None` y el texto de PRESENTACIÓN con el preedit.
    #[test]
    fn text_input_snapshot_is_multiline_with_presentation_preedit() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "uno\ndos");
        area.state()
            .borrow_mut()
            .set_composition((4, 4), "ñ\n".to_string(), Some((0, 3)));
        area.sync_visuals(&mut tree);

        let snapshot = tree.text_input_snapshot().expect("snapshot válido");
        assert_eq!(snapshot.editor.kind, TextInputKind::MultiLine);
        assert_eq!(snapshot.editor.action, TextInputAction::None);
        assert_eq!(snapshot.editor.cursor_rect, None);
        assert_eq!(snapshot.editor.text, "uno\nñ\ndos");
        assert_eq!(snapshot.editor.composing, Some(Utf16Range::new(4, 6)));
        assert_eq!(snapshot.editor.selection, Utf16Selection::new(4, 6));
        assert_eq!(snapshot.session, session(&tree));
        assert_eq!(area.text(), "uno\ndos", "el modelo confirmado no cambia");
    }

    /// 8c. El preedit legacy es VISIBLE: el nodo de texto pinta la
    ///     presentación y el subrayado tiene un Solid por línea visual, con
    ///     geometría dentro del content (padding incluido).
    #[test]
    fn preedit_is_painted_and_underlined_per_visual_line() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "aa\nbb");
        tree.set_focus(Some(area.widget()));
        assert!(tree.compute_layout(root, viewport()));
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "PR\nEDIT".to_string(),
                cursor: None,
            }
        ));
        assert_eq!(area.text(), "aa\nbb", "el preedit no se confirma");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, viewport()));

        let presentation = {
            let state_rc = area.state();
            let state = state_rc.borrow();
            state
                .composition_presentation()
                .expect("composición activa")
                .text()
                .to_string()
        };
        match tree.paint(area.ids.text) {
            Paint::Text { content, .. } => assert_eq!(content.as_str(), presentation.as_str()),
            other => panic!("el nodo de texto debe ser Paint::Text: {other:?}"),
        }

        let visible: Vec<WidgetId> = area
            .underline_pool
            .borrow()
            .iter()
            .copied()
            .filter(|&id| tree.contains(id) && matches!(tree.paint(id), Paint::Solid { .. }))
            .collect();
        assert!(
            visible.len() >= 2,
            "el preedit con \\n debe subrayar al menos dos líneas (obtuve {})",
            visible.len()
        );
        let mut ys = Vec::new();
        for id in visible {
            assert!(
                !tree.widget_data(id).focusable(),
                "el subrayado es decorativo y no compite por Tab/foco"
            );
            let layout = tree.layout(id).expect("layout del subrayado");
            assert!(layout.size.width > 0.0, "subrayado con ancho real");
            assert!(
                layout.size.height > 0.0 && layout.size.height <= 1.01,
                "franja inferior de 1px (obtuve {})",
                layout.size.height
            );
            match tree.paint(id) {
                Paint::Solid { color, .. } => assert_eq!(*color, area.visuals.text_color.get()),
                other => panic!("el subrayado debe ser Solid: {other:?}"),
            }
            ys.push(layout.location.y);
        }
        ys.sort_by(f32::total_cmp);
        assert!(
            ys.windows(2).any(|pair| (pair[1] - pair[0]).abs() > 1.0),
            "los subrayados deben repartirse por líneas visuales distintas: {ys:?}"
        );

        // Al descartar la composición el pool se conserva y solo se oculta.
        let capacity = area.underline_pool.borrow().len();
        assert!(capacity >= 2);
        assert!(area.handle_ime_event(&mut tree, &ImeEvent::Disabled));
        assert_eq!(
            area.underline_pool.borrow().len(),
            capacity,
            "el pool de subrayado no se destruye"
        );
        assert!(
            area.underline_pool
                .borrow()
                .iter()
                .all(|&id| matches!(tree.paint(id), Paint::None)),
            "los subrayados sobrantes quedan ocultos"
        );
        match tree.paint(area.ids.text) {
            Paint::Text { content, .. } => assert_eq!(content, "aa\nbb"),
            other => panic!("el nodo de texto debe volver al confirmado: {other:?}"),
        }
    }

    /// 8d. El autoscroll usa el caret de PRESENTACIÓN: un preedit multilínea
    ///     que desborda el viewport scrollea aunque el texto confirmado quepa,
    ///     mantiene el caret visible y sigue sin pan X.
    #[test]
    fn preedit_autoscroll_uses_presentation_caret_and_keeps_x_masked() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 140.0,
                height: 42.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        area.set_value(&mut tree, "short");
        tree.set_focus(Some(area.widget()));
        let preedit = "\n".repeat(20);
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: preedit.clone(),
                cursor: Some((preedit.len(), preedit.len())),
            }
        ));
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);
        assert_eq!(area.text(), "short");

        let offset = tree.scroll_offset(area.widget());
        assert_eq!(
            tree.scroll_max(area.widget())[0],
            0.0,
            "el scroll sigue siendo solo vertical con composición"
        );
        assert!(
            tree.scroll_max(area.widget())[1] > 0.0,
            "el preedit debe desbordar verticalmente"
        );
        assert!(offset[1] > 0.0, "el caret de presentación autoscrolla");

        let (view, layout) = presentation_layout(&mut tree, &area);
        let affinity = layout.default_caret_affinity(view.caret_char);
        let caret = layout.caret_rect_with_affinity(view.caret_char, affinity);
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let viewport_height = tree
            .layout(area.widget())
            .expect("layout del viewport")
            .content_box_height();
        assert!(offset[1] <= top + 0.5, "caret no por encima del scroll");
        assert!(
            bottom <= offset[1] + viewport_height + 0.5,
            "caret de presentación dentro del viewport"
        );

        let applied = tree.set_scroll_offset(area.widget(), [7.0, offset[1]]);
        assert_eq!(applied[0], 0.0, "el eje X sigue enmascarado");
        assert_eq!(tree.scroll_offset(area.widget())[0], 0.0);
    }

    /// 8e. CommitText con CRLF: se normaliza a LF y `on_change` corre UNA sola
    ///     vez con el texto confirmado; la sesión queda sin composición.
    #[test]
    fn protocol_commit_normalizes_crlf_and_notifies_once() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |text: &str| {
            sink.borrow_mut().push(text.to_string());
        })));

        let event = command_event(
            session(&tree),
            1,
            TextInputOp::CommitText {
                text: "a\r\nb".to_string(),
            },
            shadow("a\nb", 3, 3),
        );
        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(area.text(), "a\nb");
        assert_eq!(*changes.borrow(), vec!["a\nb".to_string()]);
        assert!(!tree.text_input_composing());

        let snapshot = tree.text_input_snapshot().expect("snapshot post-apply");
        assert_eq!(snapshot.ack_seq, 1);
        assert_eq!(snapshot.editor.text, "a\nb");
        assert_eq!(snapshot.editor.composing, None);
    }

    #[test]
    fn protocol_newline_and_delete_at_start_use_editor_block_handlers() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let enter_calls = Rc::new(Cell::new(0));
        let enter_sink = Rc::clone(&enter_calls);
        area.set_on_enter_intercept(Some(Box::new(move |_tree, snapshot| {
            assert_eq!(snapshot.text, "");
            assert_eq!(snapshot.caret, 0);
            assert_eq!(snapshot.selection, None);
            enter_sink.set(enter_sink.get() + 1);
            true
        })));
        let active = session(&tree);

        assert_eq!(
            tree.apply_text_input(&command_event(
                active,
                1,
                TextInputOp::CommitText {
                    text: "\n".to_string(),
                },
                shadow("\n", 1, 1),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(enter_calls.get(), 1);
        assert_eq!(area.text(), "", "Enter consumido no agrega un salto");

        let backspace_calls = Rc::new(Cell::new(0));
        let backspace_sink = Rc::clone(&backspace_calls);
        area.set_on_backspace_at_start(Some(Box::new(move |_tree, snapshot| {
            assert_eq!(snapshot.text, "");
            assert_eq!(snapshot.caret, 0);
            assert_eq!(snapshot.selection, None);
            backspace_sink.set(backspace_sink.get() + 1);
        })));
        assert_eq!(
            tree.apply_text_input(&command_event(
                active,
                2,
                TextInputOp::DeleteSurrounding {
                    before: 1,
                    after: 0,
                    code_points: false,
                },
                shadow("", 0, 0),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(backspace_calls.get(), 1);
        assert_eq!(area.text(), "", "Backspace en cero no cambia el texto");
    }

    #[test]
    fn protocol_terminal_newline_commits_prefix_before_enter_interceptor() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let enter_calls = Rc::new(RefCell::new(Vec::<(String, usize)>::new()));
        let enter_sink = Rc::clone(&enter_calls);
        area.set_on_enter_intercept(Some(Box::new(move |_tree, snapshot| {
            enter_sink
                .borrow_mut()
                .push((snapshot.text.clone(), snapshot.caret));
            true
        })));

        assert_eq!(
            tree.apply_text_input(&command_event(
                session(&tree),
                1,
                TextInputOp::CommitText {
                    text: "hola\r\n".to_string(),
                },
                shadow("hola\r\n", 6, 6),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(*enter_calls.borrow(), vec![("hola".to_string(), 4)]);
        assert_eq!(area.text(), "hola", "el interceptor consume el salto final");
    }

    #[test]
    fn protocol_soft_enter_commits_preedit_before_block_interceptor() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let change_sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |text: &str| {
            change_sink.borrow_mut().push(text.to_string());
        })));
        let enter_calls = Rc::new(Cell::new(0));
        let enter_sink = Rc::clone(&enter_calls);
        area.set_on_enter_intercept(Some(Box::new(move |_tree, snapshot| {
            assert_eq!(snapshot.text, "ñ");
            assert_eq!(snapshot.caret, 1);
            assert_eq!(snapshot.selection, None);
            enter_sink.set(enter_sink.get() + 1);
            true
        })));
        let active = session(&tree);

        assert!(matches!(
            tree.apply_text_input(&command_event(
                active,
                1,
                TextInputOp::SetComposingText {
                    text: "ñ".to_string(),
                },
                shadow_composing("ñ", 1, 1, Some(Utf16Range::new(0, 1))),
            )),
            Disposition::Applied {
                text_changed: false,
                ..
            }
        ));
        assert!(tree.text_input_composing());

        assert_eq!(
            tree.apply_text_input(&command_event(
                active,
                2,
                TextInputOp::CommitText {
                    text: "\n".to_string(),
                },
                shadow("\n", 1, 1),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(enter_calls.get(), 1);
        assert_eq!(area.text(), "ñ", "Enter consume el salto, no el preedit");
        assert_eq!(*changes.borrow(), vec!["ñ".to_string()]);
        assert!(!tree.text_input_composing());
    }

    #[test]
    fn protocol_block_shortcut_rejects_divergent_shadow_before_callback() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let enter_calls = Rc::new(Cell::new(0));
        let enter_sink = Rc::clone(&enter_calls);
        area.set_on_enter_intercept(Some(Box::new(move |_tree, _snapshot| {
            enter_sink.set(enter_sink.get() + 1);
            true
        })));

        assert_eq!(
            tree.apply_text_input(&command_event(
                session(&tree),
                1,
                TextInputOp::CommitText {
                    text: "\n".to_string(),
                },
                shadow("divergente", 10, 10),
            )),
            Disposition::ResyncRequired
        );
        assert_eq!(enter_calls.get(), 0, "un shadow divergente no llama app");
        assert_eq!(area.text(), "");
    }

    #[test]
    fn protocol_editor_action_false_falls_back_to_text_area_enter() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let enter_calls = Rc::new(Cell::new(0));
        let enter_sink = Rc::clone(&enter_calls);
        area.set_on_enter_intercept(Some(Box::new(move |_tree, _snapshot| {
            enter_sink.set(enter_sink.get() + 1);
            false
        })));

        assert_eq!(
            tree.apply_text_input(&command_event(
                session(&tree),
                1,
                TextInputOp::PerformEditorAction {
                    action: TextInputAction::Done,
                },
                shadow("", 0, 0),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(enter_calls.get(), 1);
        assert_eq!(area.text(), "\n", "false mantiene Enter multilínea");
    }

    /// U6d: el setter público NO reemplaza la registración INTERNA del editor.
    #[test]
    fn text_input_1d_consumer_cannot_replace_editor_registration() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());

        let consumer_applies = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&consumer_applies);
        let snapshot = Box::new(|_tree: &WidgetTree| TextInputEditorSnapshot {
            text: String::new(),
            selection: Utf16Selection::new(0, 0),
            composing: None,
            kind: TextInputKind::MultiLine,
            keyboard: KeyboardType::Text,
            action: TextInputAction::None,
            cursor_rect: None,
        });
        let apply = Box::new(move |_tree: &mut WidgetTree, _event: &TextInputEvent| {
            sink.set(sink.get() + 1);
            Disposition::StaleSession
        });
        tree.set_text_input(area.widget(), TextInputRegistration::new(snapshot, apply));
        assert!(
            tree.text_input_session().is_some(),
            "la sesión interna sigue viva tras el intento del consumidor"
        );

        let event = command_event(
            session(&tree),
            1,
            TextInputOp::CommitText {
                text: "x".to_string(),
            },
            shadow("x", 1, 1),
        );
        assert!(matches!(
            tree.apply_text_input(&event),
            Disposition::Applied { .. }
        ));
        assert_eq!(area.text(), "x", "el editor sigue recibiendo comandos");
        assert_eq!(
            consumer_applies.get(),
            0,
            "el registro del consumidor nunca se invocó"
        );
        drain_updates(&mut tree);
    }

    /// U6d: sin editor, el setter público funciona como antes.
    #[test]
    fn text_input_1d_public_registration_on_plain_node_still_works() {
        let (mut tree, root) = tree_with_root();
        let node = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(node, true);

        let applies = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&applies);
        let snapshot = Box::new(|_tree: &WidgetTree| TextInputEditorSnapshot {
            text: String::new(),
            selection: Utf16Selection::new(0, 0),
            composing: None,
            kind: TextInputKind::MultiLine,
            keyboard: KeyboardType::Text,
            action: TextInputAction::None,
            cursor_rect: None,
        });
        let apply = Box::new(move |_tree: &mut WidgetTree, _event: &TextInputEvent| {
            sink.set(sink.get() + 1);
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        });
        tree.set_text_input(node, TextInputRegistration::new(snapshot, apply));
        tree.set_focus(Some(node));
        let event = command_event(
            session(&tree),
            1,
            TextInputOp::CommitText {
                text: "x".to_string(),
            },
            shadow("x", 1, 1),
        );
        let _ = tree.apply_text_input(&event);
        assert_eq!(
            applies.get(),
            1,
            "el registro público se instaló y recibió el comando"
        );
        drain_updates(&mut tree);
    }

    /// U6d: destruir el editor retira también su registración INTERNA.
    #[test]
    fn text_input_1d_destroying_editor_clears_internal_registration() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let id = area.widget();
        assert!(
            tree.text_input_session().is_some(),
            "el editor interno abrió sesión"
        );

        tree.remove(id);
        assert!(!tree.contains(id));
        assert_eq!(
            tree.text_input_session(),
            None,
            "el registro interno desaparece con el editor"
        );
        assert_eq!(tree.text_input_snapshot(), None);
    }

    /// 8e1. Un subárbol visual incompleto en `apply` NO se reporta como
    ///      `StaleSession`: retira el registro/sesión con `Removed` y devuelve
    ///      `ResyncRequired` sin dejar una sesión reabrible que reintente el
    ///      comando en bucle.
    #[test]
    fn broken_visual_subtree_closes_registration_without_resend() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "abc");
        tree.remove(area.ids.text);
        assert!(!tree.contains(area.ids.text));
        assert!(tree.contains(area.widget()), "el contenedor sigue vivo");

        let before = area.text();
        let event = command_event(
            session(&tree),
            1,
            TextInputOp::CommitText {
                text: "x".to_string(),
            },
            shadow("abcx", 4, 4),
        );
        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::ResyncRequired,
            "editor roto exige resync, no un StaleSession falso"
        );
        assert_eq!(area.text(), before, "el comando no se aplica a medias");
        assert_eq!(tree.text_input_session(), None);
        assert_eq!(tree.text_input_focused(), None);
        assert_eq!(
            tree.refresh_text_input_session(),
            None,
            "el registro quedó retirado: no se reabre ni reintenta en bucle"
        );
    }

    /// 8e2. `FinishComposing` sí materializa el preedit UNA vez (a diferencia
    ///      de `EndSession`) y desactiva el flag de composición.
    #[test]
    fn protocol_finish_composing_materializes_once() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |text: &str| {
            sink.borrow_mut().push(text.to_string());
        })));

        let composing = command_event(
            session(&tree),
            1,
            TextInputOp::SetComposingText {
                text: "ñ".to_string(),
            },
            shadow_composing("ñ", 1, 1, Some(Utf16Range::new(0, 1))),
        );
        assert_eq!(
            tree.apply_text_input(&composing),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert!(tree.text_input_composing());

        let finish = command_event(
            session(&tree),
            2,
            TextInputOp::FinishComposing,
            shadow("ñ", 1, 1),
        );
        assert_eq!(
            tree.apply_text_input(&finish),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(area.text(), "ñ");
        assert_eq!(*changes.borrow(), vec!["ñ".to_string()]);
        assert!(!tree.text_input_composing());
        assert!(area.state().borrow().preedit().is_none());
    }

    /// 8f. `SetComposingRegion` ancla una región existente con una selección
    ///     INVERSA fuera del preedit: no cambia el texto confirmado, activa el
    ///     flag de composición y no dispara `on_change`.
    #[test]
    fn protocol_composing_region_keeps_reverse_selection_without_change() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "hello");
        let changes = Rc::new(RefCell::new(0u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            *sink.borrow_mut() += 1;
        })));

        let event = command_event(
            session(&tree),
            1,
            TextInputOp::SetComposingRegion {
                range: Utf16Range::new(1, 3),
            },
            shadow_composing("hello", 5, 4, Some(Utf16Range::new(1, 3))),
        );
        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(area.text(), "hello");
        assert_eq!(*changes.borrow(), 0, "composición/selección no notifican");
        assert!(tree.text_input_composing());

        let state_rc = area.state();
        let state = state_rc.borrow();
        assert_eq!(state.composition_range(), Some((1, 3)));
        assert_eq!(
            state.preedit().map(|preedit| preedit.text.as_str()),
            Some("el")
        );
        assert_eq!(
            state.anchored_selection(),
            (5, 4),
            "dirección inversa conservada"
        );
        assert_eq!(state.selection(), Some((4, 5)), "rango ordenado del modelo");
        let view = EditorView::from_state(&state);
        drop(state);
        assert_eq!(view.preedit, Some((1, 3)));
        assert_eq!(view.selection, Some((5, 4)));

        let snapshot = tree
            .text_input_snapshot()
            .expect("snapshot con composición");
        assert_eq!(snapshot.editor.text, "hello");
        assert_eq!(snapshot.editor.composing, Some(Utf16Range::new(1, 3)));
        assert_eq!(snapshot.editor.selection, Utf16Selection::new(5, 4));
    }

    /// 8f2. Con un long-press de palabra pendiente (presenter nativo), los
    ///      comandos puramente de estado IME NO desactivan el gesto ni aplican
    ///      su shadow: selección, tiradores y pending sobreviven hasta el
    ///      `Ended`, que abre el ActionMode una sola vez. El snapshot canónico
    ///      se reafirma con el `ack` avanzado y sin bucle.
    #[test]
    fn pending_word_survives_state_only_ime_commands_until_ended() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let (area, point) = protocol_area_with_pending_word(&mut tree, root);
        let changes = Rc::new(Cell::new(0u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let session = session(&tree);
        let word = area
            .state()
            .borrow()
            .selection()
            .expect("Started selecciona la palabra");
        assert!(
            area.touch_selection.borrow().pending_long_press().is_some(),
            "pending de palabra"
        );
        assert!(
            area.touch_selection.borrow().handles().is_some(),
            "tiradores creados"
        );

        let collapsed = Utf16Selection::new(12, 12);
        let events = [
            command_event(
                session,
                1,
                TextInputOp::SetSelection {
                    selection: collapsed,
                },
                shadow("uno dos tres", collapsed.anchor, collapsed.caret),
            ),
            command_event(
                session,
                2,
                TextInputOp::SetComposingText {
                    text: String::new(),
                },
                shadow("uno dos tres", collapsed.anchor, collapsed.caret),
            ),
            command_event(
                session,
                3,
                TextInputOp::SetComposingRegion {
                    range: Utf16Range::new(0, 3),
                },
                shadow_composing(
                    "uno dos tres",
                    collapsed.anchor,
                    collapsed.caret,
                    Some(Utf16Range::new(0, 3)),
                ),
            ),
            command_event(
                session,
                4,
                TextInputOp::FinishComposing,
                shadow("uno dos tres", collapsed.anchor, collapsed.caret),
            ),
        ];
        for event in events {
            assert_eq!(
                tree.apply_text_input(&event),
                Disposition::Applied {
                    repaint: false,
                    text_changed: false,
                },
                "un comando de estado IME no cierra el pending"
            );
            assert_eq!(
                area.state().borrow().selection(),
                Some(word),
                "la selección de palabra no se pisa"
            );
            let selection = area.touch_selection.borrow();
            assert!(selection.pending_long_press().is_some(), "pending intacto");
            assert!(selection.handles().is_some(), "tiradores intactos");
            drop(selection);
            assert_eq!(changes.get(), 0, "no hay on_change");
        }

        let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
        assert_eq!(snapshot.ack_seq, 4, "el ack avanza sin reaplicar");
        assert_eq!(
            snapshot.editor.selection,
            Utf16Selection::new(
                u32::try_from(word.0).expect("índice host"),
                u32::try_from(word.1).expect("índice host"),
            ),
            "el snapshot reafirma la selección de palabra"
        );
        let duplicate = command_event(
            session,
            4,
            TextInputOp::FinishComposing,
            shadow("uno dos tres", collapsed.anchor, collapsed.caret),
        );
        assert_eq!(
            tree.apply_text_input(&duplicate),
            Disposition::StaleSession,
            "un seq ya aplicado no reabre bucle"
        );

        long_press(&mut tree, &area, LongPressPhase::Ended, point);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "Ended abre el ActionMode una sola vez"
        );
        assert!(
            area.touch_selection.borrow().pending_long_press().is_none(),
            "el Ended consume el pending"
        );
    }

    /// 8f3. Un `CommitText` real con pending sigue desactivando la UI táctil
    ///      y aplicando el comando (texto y `on_change` una vez).
    #[test]
    fn pending_word_is_closed_by_real_commit() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let (area, _point) = protocol_area_with_pending_word(&mut tree, root);
        let changes = Rc::new(Cell::new(0u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let session = session(&tree);
        let word = area
            .state()
            .borrow()
            .selection()
            .expect("Started selecciona la palabra");
        let (expected, caret) = {
            let chars: Vec<char> = "uno dos tres".chars().collect();
            let mut expected = String::new();
            expected.extend(chars[..word.0].iter());
            expected.push('Z');
            expected.extend(chars[word.1..].iter());
            let caret = u32::try_from(word.0 + 1).expect("índice host");
            (expected, caret)
        };

        let event = command_event(
            session,
            1,
            TextInputOp::CommitText {
                text: "Z".to_string(),
            },
            shadow(&expected, caret, caret),
        );
        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            },
            "un commit real no se ignora"
        );
        assert_eq!(area.text(), expected);
        assert_eq!(changes.get(), 1, "el commit notifica una vez");
        let selection = area.touch_selection.borrow();
        assert!(selection.pending_long_press().is_none());
        assert!(selection.handles().is_none(), "el gesto se desactivó");
        assert!(!selection.is_active());
        drop(selection);
        assert_eq!(area.state().borrow().selection(), None);
    }

    /// 8f4. Sin pending, `SetSelection` conserva su comportamiento actual: se
    ///      aplica y mueve el caret aunque no haya `on_change`.
    #[test]
    fn set_selection_without_pending_still_applies() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "abc");
        dispatch(&mut tree, root);
        let changes = Rc::new(Cell::new(0u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let session = session(&tree);

        let selection = Utf16Selection::new(2, 2);
        assert_eq!(
            tree.apply_text_input(&command_event(
                session,
                1,
                TextInputOp::SetSelection { selection },
                shadow("abc", selection.anchor, selection.caret),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(area.state().borrow().cursor(), 2);
        assert_eq!(area.state().borrow().selection(), None);
        assert_eq!(changes.get(), 0, "mover la selección no notifica");
    }

    /// 8g. `set_value` es una edición nueva: descarta el preedit, limpia el
    ///     flag de composición del árbol y notifica EXACTAMENTE una vez.
    #[test]
    fn set_value_clears_preedit_and_composing_flag_once() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |text: &str| {
            sink.borrow_mut().push(text.to_string());
        })));

        let composing = command_event(
            session(&tree),
            1,
            TextInputOp::SetComposingText {
                text: "ñ".to_string(),
            },
            shadow_composing("ñ", 1, 1, Some(Utf16Range::new(0, 1))),
        );
        assert_eq!(
            tree.apply_text_input(&composing),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert!(tree.text_input_composing());
        assert_eq!(*changes.borrow(), Vec::<String>::new());

        area.set_value(&mut tree, "nuevo");
        assert_eq!(area.text(), "nuevo");
        assert_eq!(*changes.borrow(), vec!["nuevo".to_string()]);
        assert!(area.state().borrow().preedit().is_none());
        assert!(!tree.text_input_composing(), "set_value limpia el flag");

        let snapshot = tree.text_input_snapshot().expect("snapshot tras set_value");
        assert_eq!(snapshot.editor.text, "nuevo");
        assert_eq!(snapshot.editor.composing, None);
        assert_eq!(snapshot.editor.selection, Utf16Selection::new(5, 5));
    }

    /// 8h. `FocusLost` conserva el preedit hasta que el blur distinga menú
    ///     (preserva) de pérdida real de foco (confirma).
    #[test]
    fn focus_lost_end_session_preserves_preedit_for_blur_policy() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let changes = Rc::new(RefCell::new(0u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            *sink.borrow_mut() += 1;
        })));

        let composing = command_event(
            session(&tree),
            1,
            TextInputOp::SetComposingText {
                text: "ñ".to_string(),
            },
            shadow_composing("ñ", 1, 1, Some(Utf16Range::new(0, 1))),
        );
        assert_eq!(
            tree.apply_text_input(&composing),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert!(tree.text_input_composing());

        let end = TextInputEvent::EndSession {
            session: session(&tree),
            reason: EndReason::FocusLost,
        };
        assert_eq!(
            tree.apply_text_input(&end),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        );
        assert_eq!(area.text(), "", "EndSession no confirma prematuramente");
        assert_eq!(*changes.borrow(), 0);
        assert!(area.state().borrow().preedit().is_some());
        assert!(!tree.text_input_composing());
        assert_eq!(tree.text_input_session(), None);

        tree.set_focus(None);
        area.handle_blur(&mut tree);
        assert_eq!(area.text(), "ñ");
        assert_eq!(*changes.borrow(), 1);
        assert!(area.state().borrow().preedit().is_none());
    }

    /// 8h2. `PerformEditorAction` no muta texto ni finge un submit: se acepta
    ///      sin repintar y sin `on_change`.
    #[test]
    fn protocol_editor_action_is_not_a_submit() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "linea");
        assert_eq!(
            tree.text_input_snapshot()
                .expect("snapshot de TextArea")
                .editor
                .action,
            TextInputAction::None,
            "TextArea no anuncia un botón Done/Next"
        );
        let changes = Rc::new(Cell::new(0u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        let event = command_event(
            session(&tree),
            1,
            TextInputOp::PerformEditorAction {
                action: TextInputAction::Done,
            },
            shadow("linea", 5, 5),
        );
        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        );
        assert_eq!(area.text(), "linea");
        assert_eq!(changes.get(), 0, "Done no es un commit ni un submit");
    }

    #[test]
    fn protocol_editor_action_can_be_consumed_by_on_enter() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let calls = Rc::new(Cell::new(0));
        let sink = Rc::clone(&calls);
        area.set_on_enter_intercept(Some(Box::new(move |_tree, snapshot| {
            assert_eq!(snapshot.text, "");
            assert_eq!(snapshot.caret, 0);
            sink.set(sink.get() + 1);
            true
        })));
        let event = command_event(
            session(&tree),
            1,
            TextInputOp::PerformEditorAction {
                action: TextInputAction::Done,
            },
            shadow("", 0, 0),
        );

        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(area.text(), "", "la acción consumida no inserta newline");
    }

    /// 8h3. Regresión host/pura: con `TextInputRegistration` activo, un
    ///      `ImeEvent` legacy recibido NO se suprime. `Preedit` se aplica sin
    ///      notificar; `Commit` se aplica y notifica UNA vez. La autoridad
    ///      puente-vs-legacy pertenece a `App`/routing, no al widget.
    #[test]
    fn legacy_ime_is_applied_with_registration_active_and_notifies_once() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        drain_updates(&mut tree);

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        let key_update = tree.take_text_input_update().expect("snapshot de tecla");
        match key_update {
            TextInputUpdate::Snapshot(snapshot) => {
                assert_eq!(snapshot.editor.text, "a");
                assert_eq!(snapshot.editor.composing, None);
            }
            other => panic!("se esperaba Snapshot de tecla: {other:?}"),
        }

        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: None,
            }
        ));
        assert!(tree.text_input_composing());
        let preedit_update = tree.take_text_input_update().expect("snapshot de preedit");
        match preedit_update {
            TextInputUpdate::Snapshot(snapshot) => {
                assert_eq!(snapshot.editor.text, "añ");
                assert_eq!(snapshot.editor.composing, Some(Utf16Range::new(1, 2)));
            }
            other => panic!("se esperaba Snapshot de preedit: {other:?}"),
        }
        assert_eq!(changes.get(), 0, "el preedit no notifica");

        assert!(area.handle_ime_event(&mut tree, &ImeEvent::Commit("ñ".to_string())));
        assert_eq!(
            area.text(),
            "añ",
            "el Commit legacy se aplica con registro activo"
        );
        assert_eq!(
            changes.get(),
            1,
            "el Commit legacy notifica exactamente una vez"
        );
        assert!(!tree.text_input_composing());
        let commit_update = tree
            .take_text_input_update()
            .expect("snapshot de commit legacy");
        // 1G: el texto PRESENTADO ("añ", antes como preedit) no cambia al
        // confirmar; solo se limpia la composición, así que el puente recibe
        // `SelectionOnly` (sin re-enviar el texto) o, si cambió, `Snapshot`.
        match commit_update {
            TextInputUpdate::Snapshot(snapshot) => {
                assert_eq!(snapshot.editor.text, "añ");
                assert_eq!(snapshot.editor.composing, None);
            }
            TextInputUpdate::SelectionOnly { composing, .. } => {
                assert_eq!(composing, None);
                assert_eq!(
                    tree.text_input_snapshot()
                        .expect("snapshot canónico")
                        .editor
                        .text,
                    "añ"
                );
            }
            other => panic!("se esperaba Snapshot/SelectionOnly de commit legacy: {other:?}"),
        }
    }

    /// 8i. El registro automático está gateado a Android: en host, enfocar no
    ///     abre sesión; instalar el helper sí (y abre con el foco vigente).
    #[cfg(not(target_os = "android"))]
    #[test]
    fn automatic_registration_is_android_only_and_helper_opens_session() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        tree.set_focus(Some(area.widget()));
        assert_eq!(
            tree.text_input_session(),
            None,
            "host sin registro conserva el camino legacy"
        );
        area.install_text_input_registration(&mut tree);
        assert!(
            tree.text_input_session().is_some(),
            "el helper instala el registro y abre sesión con el foco ya puesto"
        );
    }

    /// 8j. Default de clipboard: `None` en desktop; handle de plataforma en
    ///     Android. Construir con `None` explícito es opt-out en ambos.
    #[cfg(not(target_os = "android"))]
    #[test]
    fn default_clipboard_is_none_on_desktop() {
        assert!(TextAreaOpts::default().clipboard.is_none());
    }

    #[cfg(target_os = "android")]
    #[test]
    fn default_clipboard_is_platform_on_android() {
        assert!(TextAreaOpts::default().clipboard.is_some());
    }

    #[test]
    fn explicit_none_clipboard_is_opt_out() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                clipboard: None,
                ..TextAreaOpts::default()
            },
        );
        assert!(area.visuals.clipboard.is_none());
    }

    // ------------------------------------------------------------------
    // Selección táctil (S1): long press, menú, tiradores, blur y pan
    // ------------------------------------------------------------------

    /// Punto local dentro de una línea visual: borde izquierdo + `x` y centro
    /// vertical de la línea.
    fn line_point(layout: &TextLayout, line: usize, x: f32) -> [f32; 2] {
        let bounds = layout.line_bounds(line).expect("línea visual");
        [bounds.rect.x + x, bounds.rect.y + bounds.rect.height * 0.5]
    }

    /// Punto de VENTANA en el centro del rect de caret actual del área (la
    /// MISMA geometría multilínea que usa la heurística near-caret).
    fn caret_window_point(tree: &mut WidgetTree, area: &TextArea) -> [f32; 2] {
        let rect = area
            .selection_menu_rect(tree)
            .expect("layout del área para el caret");
        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
    }

    /// Rects de selección del pool vivos y pintados con el color del highlight.
    fn painted_selection_count(tree: &WidgetTree, area: &TextArea) -> usize {
        let highlight = area.visuals.selection_color;
        area.selection_pool
            .borrow()
            .iter()
            .filter(|&&id| {
                if !tree.contains(id) {
                    return false;
                }
                matches!(tree.paint(id), Paint::Solid { color, .. } if *color == highlight)
            })
            .count()
    }

    /// 9a. Deadline determinista: a 499 ms NO hay selección/foco/IME; a 500 ms
    ///     se selecciona la PALABRA de la segunda línea visual, se abre el menú
    ///     y se adjuntan tiradores, todo sin `on_change` y con `ime_active`
    ///     apagado.
    #[test]
    fn long_press_500ms_selects_word_on_second_visual_line() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 110.0,
                height: 140.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..opts()
            },
        );
        let text = "palabras que envuelven en varias lineas visuales sin saltos";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        assert!(
            layout.line_count() > 1,
            "fixture con varias líneas visuales"
        );
        let local = line_point(&layout, 1, 3.0);
        let index = layout.index_at_point(local[0], local[1]);
        let expected = word_selection(text, index).expect("palabra en la línea 1");
        let point = window_point(&tree, &area, local);
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        let mut input = InputState::new();
        let started = Instant::now();
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Started,
            7,
            point,
            started,
        );
        assert!(!poll_long_press(
            &mut input,
            &mut tree,
            started + LONG_PRESS_DELAY - Duration::from_millis(1)
        ));
        assert_eq!(area.state().borrow().selection(), None);
        assert_eq!(tree.focused(), None, "antes del deadline no hay foco");
        assert_eq!(tree.ime_active(), None);
        assert!(area.touch_selection.borrow().menu().is_none());

        assert!(poll_long_press(
            &mut input,
            &mut tree,
            started + LONG_PRESS_DELAY
        ));
        assert_eq!(area.state().borrow().selection(), Some(expected));
        assert_eq!(tree.focused(), Some(area.widget()), "el owner recibe foco");
        assert_eq!(tree.ime_active(), None, "selección táctil no abre IME");
        assert!(area.touch_selection.borrow().menu().is_some());
        let handles = area
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores adjuntos");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(
            tree.touch_drag_ancestor_or_self(area.ids.text),
            None,
            "el texto/contenedor NO capturan touch drag"
        );
        assert_eq!(
            tree.touch_drag_ancestor_or_self(handles.start),
            Some(handles.start),
            "solo el tirador captura arrastre"
        );
        assert_eq!(
            tree.long_press_ancestor_or_self(area.ids.text),
            Some(area.widget()),
            "el long press se resuelve en el contenedor"
        );
        assert_eq!(changes.get(), 0, "seleccionar no es cambiar el texto");
    }

    /// 9a2. Tras la activación, un `Moved` del long press extiende la selección
    ///      por PALABRAS conservando el ancla inicial; no hay pan ni
    ///      `on_change`.
    #[test]
    fn long_press_moved_extends_words_keeping_anchor() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        let line = layout.line_bounds(0).expect("línea 0");
        let y = line.rect.y + line.rect.height * 0.5;
        let base_local = [layout.caret_rect(4).x + 1.0, y];
        let target_local = [layout.caret_rect(10).x + 1.0, y];
        let base_index = layout.index_at_point(base_local[0], base_local[1]);
        let target_index = layout.index_at_point(target_local[0], target_local[1]);
        let base = word_selection(text, base_index).expect("palabra inicial");
        let target = word_selection(text, target_index).expect("palabra destino");
        assert!(target.1 > base.1, "fixture hacia delante");
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        let mut input = InputState::new();
        let now = Instant::now();
        let start = window_point(&tree, &area, base_local);
        send_touch(&mut input, &mut tree, TouchPhase::Started, 51, start, now);
        assert!(poll_long_press(
            &mut input,
            &mut tree,
            now + LONG_PRESS_DELAY
        ));
        assert_eq!(area.state().borrow().selection(), Some(base));
        let target = window_point(&tree, &area, target_local);
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Moved,
            51,
            target,
            now + LONG_PRESS_DELAY,
        );
        assert_eq!(
            area.state().borrow().selection(),
            Some((base.0, target_index)),
            "ancla de la primera palabra + índice confirmado bajo el dedo"
        );
        assert_eq!(changes.get(), 0);
    }

    /// 9a3. Long press JUNTO al caret colapsado en multilínea: conserva el
    ///      caret/`None`, no adjunta tiradores y abre el menú con la máscara
    ///      colapsada actual (sin clipboard: solo SelectAll). El IME apagado
    ///      del fixture sigue apagado y no hay `on_change`.
    #[test]
    fn long_press_near_collapsed_caret_preserves_cursor_and_offers_select_all() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno\ndos\ntres";
        area.set_value(&mut tree, text);
        area.state().borrow_mut().set_cursor_at_char(12);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let point = caret_window_point(&mut tree, &area);

        area.start_touch_selection(&mut tree, point);

        assert_eq!(
            area.state().borrow().cursor(),
            12,
            "el press junto al caret no lo mueve"
        );
        assert_eq!(
            area.state().borrow().selection(),
            None,
            "no se selecciona palabra ni se inventa rango"
        );
        assert_eq!(tree.focused(), Some(area.widget()), "el owner recibe foco");
        assert_eq!(tree.ime_active(), None, "el IME apagado sigue apagado");
        let selection = area.touch_selection.borrow();
        assert!(
            selection.handles().is_none(),
            "sin rango no se adjuntan tiradores"
        );
        let menu = selection.menu().expect("menú del caret colapsado");
        drop(selection);
        let copy_index = MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::Copy)
            .expect("Copy");
        let cut_index = MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::Cut)
            .expect("Cut");
        let paste_index = MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::Paste)
            .expect("Paste");
        let all_index = MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::SelectAll)
            .expect("SelectAll");
        assert!(menu.items[copy_index].is_none());
        assert!(menu.items[cut_index].is_none());
        assert!(
            menu.items[paste_index].is_none(),
            "sin clipboard no hay Paste"
        );
        assert!(
            menu.items[all_index].is_some(),
            "SelectAll presente con texto"
        );
        assert_eq!(changes.get(), 0, "abrir el menú no emite on_change");
    }

    /// 9a4. Junto al caret con IME ENCENDIDO: la apertura y la acción elegida
    ///      conservan la intención exacta (`Some(owner)`), sin tiradores en la
    ///      apertura ni `on_change`.
    #[test]
    fn long_press_near_caret_preserves_active_ime_for_action() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        area.state().borrow_mut().set_cursor_at_char(3);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let point = caret_window_point(&mut tree, &area);

        area.start_touch_selection(&mut tree, point);

        assert_eq!(area.state().borrow().cursor(), 3);
        assert_eq!(area.state().borrow().selection(), None);
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "la apertura conserva la intención de IME exacta"
        );
        let selection = area.touch_selection.borrow();
        assert!(selection.handles().is_none());
        let menu = selection.menu().expect("menú");
        drop(selection);
        let all_index = MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::SelectAll)
            .expect("SelectAll");
        let all_item = menu.items[all_index].expect("SelectAll presente");

        tree.invoke_on_click(all_item);

        assert_eq!(
            area.state().borrow().selection(),
            Some((0, text.chars().count())),
            "SelectAll opera sobre todo el texto"
        );
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "la acción conserva la intención de IME exacta"
        );
        assert_eq!(changes.get(), 0, "SelectAll no cambia el texto");
    }

    /// 9a5. Lejos del caret colapsado el flujo NO cambia: se selecciona la
    ///      palabra bajo el dedo, se adjuntan tiradores y el gesto conserva la
    ///      intención de IME INACTIVA, marcando el flujo `preserve_ime`, sin
    ///      `on_change`.
    #[test]
    fn long_press_far_from_collapsed_caret_still_selects_word_and_handles() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        area.state().borrow_mut().set_cursor_at_char(0);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let layout = area_layout(&mut tree, &area);
        let line = layout.line_bounds(0).expect("línea 0");
        let y = line.rect.y + line.rect.height * 0.5;
        let local = [layout.caret_rect(9).x + 1.0, y];
        let index = layout.index_at_point(local[0], local[1]);
        let expected = word_selection(text, index).expect("palabra bajo el dedo");
        let point = window_point(&tree, &area, local);

        area.start_touch_selection(&mut tree, point);

        assert_eq!(
            area.state().borrow().selection(),
            Some(expected),
            "lejos del caret se selecciona la palabra"
        );
        let (has_handles, has_menu, flags) = {
            let selection = area.touch_selection.borrow();
            (
                selection.handles().is_some(),
                selection.menu().is_some(),
                selection.menu_flags(),
            )
        };
        assert!(has_handles, "la selección de palabra adjunta tiradores");
        assert!(has_menu);
        assert_eq!(
            flags,
            (true, true),
            "la sesión de palabra queda marcada preserve_ime"
        );
        assert_eq!(
            tree.ime_active(),
            None,
            "el IME inactivo sigue inactivo: el gesto no abre el teclado"
        );
        assert_eq!(changes.get(), 0);
    }

    /// 9a5b. Long press de PALABRA con IME ENCENDIDO: la apertura conserva la
    ///       intención exacta (`Some(owner)`), marca el flujo `preserve_ime` y
    ///       la acción elegida tampoco apaga el teclado.
    #[test]
    fn long_press_word_selection_preserves_active_ime_and_flag() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        area.state().borrow_mut().set_cursor_at_char(0);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let point = {
            let layout = area_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            let local = [
                layout.caret_rect(9).x + 1.0,
                line.rect.y + line.rect.height * 0.5,
            ];
            window_point(&tree, &area, local)
        };

        area.start_touch_selection(&mut tree, point);

        assert!(
            area.state().borrow().selection().is_some(),
            "lejos del caret se selecciona la palabra"
        );
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "la apertura conserva la intención de IME activa"
        );
        let (has_handles, has_menu, flags) = {
            let selection = area.touch_selection.borrow();
            (
                selection.handles().is_some(),
                selection.menu().is_some(),
                selection.menu_flags(),
            )
        };
        assert!(has_handles, "la selección de palabra adjunta tiradores");
        assert!(has_menu);
        assert_eq!(
            flags,
            (true, true),
            "la sesión de palabra queda marcada preserve_ime"
        );

        let menu = area.touch_selection.borrow().menu().expect("menú");
        let all_item = menu.items[MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::SelectAll)
            .expect("SelectAll")]
        .expect("SelectAll presente");
        tree.invoke_on_click(all_item);

        assert_eq!(
            area.state().borrow().selection(),
            Some((0, text.chars().count())),
            "SelectAll opera sobre todo el texto"
        );
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "la acción conserva la intención de IME activa"
        );
        assert_eq!(changes.get(), 0, "SelectAll no cambia el texto");
    }

    /// 9a5c. Semántica de CELDA: la mitad derecha de la última letra antes de
    ///       un separador selecciona la palabra real ("hola"), no la coma.
    #[test]
    fn long_press_right_half_of_last_letter_selects_real_word() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "hola, mundo";
        area.set_value(&mut tree, text);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        let line = layout.line_bounds(0).expect("línea 0");
        let cell_left = layout.caret_x(3);
        let cell_right = layout.caret_x(4);
        let local = [
            line.rect.x + cell_left + (cell_right - cell_left) * 0.75,
            line.rect.y + line.rect.height * 0.5,
        ];
        let point = window_point(&tree, &area, local);

        area.start_touch_selection(&mut tree, point);

        assert_eq!(
            area.state().borrow().selection(),
            Some((0, 4)),
            "la celda de la 'a' selecciona 'hola', no la coma posterior"
        );
        assert_eq!(area.state().borrow().selected_str(), Some("hola"));
        assert!(
            area.touch_selection.borrow().handles().is_some(),
            "la palabra adjunta tiradores"
        );
    }

    /// 9a5d. La palabra bajo el dedo GANA a la banda near-caret: pulsar la
    ///       mitad derecha de la última letra a < slop del caret selecciona la
    ///       palabra en lugar de colapsar al caret.
    #[test]
    fn long_press_word_under_finger_wins_over_near_caret() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        area.state().borrow_mut().set_cursor_at_char(4);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        let line = layout.line_bounds(0).expect("línea 0");
        let cell_left = layout.caret_x(2);
        let cell_right = layout.caret_x(3);
        let local = [
            line.rect.x + cell_left + (cell_right - cell_left) * 0.75,
            line.rect.y + line.rect.height * 0.5,
        ];
        let point = window_point(&tree, &area, local);

        area.start_touch_selection(&mut tree, point);

        assert_eq!(
            area.state().borrow().selection(),
            Some((0, 3)),
            "la palabra 'uno' gana aunque esté junto al caret"
        );
        assert!(
            area.touch_selection.borrow().handles().is_some(),
            "la selección de palabra adjunta tiradores"
        );
    }

    /// 9a5e. Padding fuera del texto y LEJOS del caret: con layout presente no
    ///       selecciona la palabra del cursor; colapsa al caret.
    #[test]
    fn long_press_padding_far_from_caret_stays_collapsed() {
        for left_side in [true, false] {
            let (mut tree, root) = tree_with_root();
            let area = TextArea::new(&mut tree, root, opts());
            let text = "hola mundo";
            area.set_value(&mut tree, text);
            area.state().borrow_mut().set_cursor_at_char(4);
            area.sync_visuals(&mut tree);
            dispatch(&mut tree, root);
            let layout = area_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            let x = if left_side {
                line.rect.x - 40.0
            } else {
                layout.width() + 60.0
            };
            let local = [x, line.rect.y + line.rect.height * 0.5];
            let point = window_point(&tree, &area, local);
            let cursor_before = area.state().borrow().cursor();

            area.start_touch_selection(&mut tree, point);

            assert_eq!(area.state().borrow().cursor(), cursor_before);
            assert_eq!(
                area.state().borrow().selection(),
                None,
                "padding no selecciona la palabra del cursor"
            );
            assert!(area.touch_selection.borrow().handles().is_none());
            assert!(area.touch_selection.borrow().menu().is_some());
        }
    }

    // ------------------------------------------------------------------
    // DT-05: doble tap táctil sobre el MISMO pipeline de selección del long
    // press (palabra en línea visual, preedit, foco/IME, padding y menú).
    // ------------------------------------------------------------------

    /// 10a. El doble tap selecciona la palabra de la SEGUNDA línea visual,
    /// adjunta tiradores y abre el menú, sin `on_change`.
    #[test]
    fn double_tap_selects_word_on_second_visual_line_and_opens_handles_and_menu() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 110.0,
                height: 140.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..opts()
            },
        );
        let text = "palabras que envuelven en varias lineas visuales sin saltos";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        assert!(
            layout.line_count() > 1,
            "fixture con varias líneas visuales"
        );
        let local = line_point(&layout, 1, 3.0);
        let index = layout.index_at_point(local[0], local[1]);
        let expected = word_selection(text, index).expect("palabra en la línea 1");
        let point = window_point(&tree, &area, local);
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        double_tap(&mut tree, &area, point);

        assert_eq!(area.state().borrow().selection(), Some(expected));
        let handles = area
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores adjuntos");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(
            area.touch_selection.borrow().menu().is_some(),
            "menú engine abierto una sola vez"
        );
        assert_eq!(
            tree.ime_active(),
            None,
            "el gesto no enciende el IME si estaba apagado"
        );
        assert!(!selection_gesture_pending(&tree));
        assert_eq!(changes.get(), 0, "la selección no cambia el texto");
    }

    /// 10b. Preedit intersectante: el doble tap CONFIRMA una vez (mismo
    /// pipeline que el long press), selecciona la palabra confirmada y deja
    /// la composición en `None`.
    #[test]
    fn double_tap_commits_intersecting_preedit_once_and_clears_composing() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "jo");
        dispatch(&mut tree, root);
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "se".to_string(),
                cursor: None,
            }
        ));
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        // Punto sobre la 'e' de la PRESENTACIÓN ("jose").
        let point = {
            let (view, layout) = presentation_layout(&mut tree, &area);
            assert_eq!(view.text, "jose");
            assert_eq!(view.preedit, Some((2, 4)));
            let caret = layout.caret_rect(3);
            let line = layout.line_bounds(0).expect("línea 0");
            window_point(
                &tree,
                &area,
                [caret.x + 1.0, line.rect.y + line.rect.height * 0.5],
            )
        };

        double_tap(&mut tree, &area, point);

        assert_eq!(area.text(), "jose");
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(area.state().borrow().selection(), Some((0, 4)));
        assert_eq!(changes.get(), 1, "el commit notifica exactamente una vez");
        drain_updates(&mut tree);
        let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
        assert_eq!(snapshot.editor.text, "jose");
        assert_eq!(snapshot.editor.composing, None);
        assert_eq!(snapshot.editor.selection, Utf16Selection::new(0, 4));
    }

    /// 10c. El doble tap conserva EXACTA la intención de foco/IME previa y
    /// marca el flujo como `preserve_ime`, igual que el long press de palabra.
    #[test]
    fn double_tap_preserves_focus_and_active_ime_intent() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        area.state().borrow_mut().set_cursor_at_char(0);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let point = {
            let layout = area_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            let local = [
                layout.caret_rect(9).x + 1.0,
                line.rect.y + line.rect.height * 0.5,
            ];
            window_point(&tree, &area, local)
        };

        double_tap(&mut tree, &area, point);

        assert!(area.state().borrow().selection().is_some());
        assert_eq!(tree.focused(), Some(area.widget()), "foco del owner");
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "la intención de IME activa se conserva"
        );
        let (flags, has_handles, has_menu) = {
            let selection = area.touch_selection.borrow();
            (
                selection.menu_flags(),
                selection.handles().is_some(),
                selection.menu().is_some(),
            )
        };
        assert!(has_handles && has_menu);
        assert_eq!(flags, (true, true), "flujo de palabra preserve_ime");
        assert_eq!(changes.get(), 0);
    }

    /// 10d. Padding/zona vacía: el doble tap colapsa al caret SIN seleccionar
    /// palabra ni crear tiradores, y abre el menú colapsado. Paridad exacta
    /// con `long_press_padding_far_from_caret_stays_collapsed`.
    #[test]
    fn double_tap_padding_matches_long_press_collapsed_path() {
        for left_side in [true, false] {
            let (mut tree, root) = tree_with_root();
            let area = TextArea::new(&mut tree, root, opts());
            let text = "hola mundo";
            area.set_value(&mut tree, text);
            area.state().borrow_mut().set_cursor_at_char(4);
            area.sync_visuals(&mut tree);
            dispatch(&mut tree, root);
            let layout = area_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            let x = if left_side {
                line.rect.x - 40.0
            } else {
                layout.width() + 60.0
            };
            let local = [x, line.rect.y + line.rect.height * 0.5];
            let point = window_point(&tree, &area, local);
            let cursor_before = area.state().borrow().cursor();

            double_tap(&mut tree, &area, point);

            assert_eq!(area.state().borrow().cursor(), cursor_before);
            assert_eq!(
                area.state().borrow().selection(),
                None,
                "padding no selecciona la palabra del cursor"
            );
            assert!(area.touch_selection.borrow().handles().is_none());
            assert!(area.touch_selection.borrow().menu().is_some());
        }
    }

    /// 10e. El slot de doble tap es ADITIVO: click (`on_click` +
    /// `on_click_at`) y long press siguen vivos en el mismo contenedor.
    #[test]
    fn double_tap_does_not_replace_click_or_long_press() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        assert_eq!(
            tree.click_ancestor_or_self(area.ids.text),
            Some(area.widget()),
            "el click posicional sigue instalado"
        );
        assert_eq!(
            tree.long_press_ancestor_or_self(area.ids.text),
            Some(area.widget()),
            "el long press sigue instalado"
        );
        assert_eq!(
            tree.double_tap_ancestor_or_self(area.ids.text),
            Some(area.widget()),
            "el doble tap comparte contenedor"
        );

        let clicks = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&clicks);
        tree.set_on_click(
            area.widget(),
            Box::new(move |_tree, _id| sink.set(sink.get() + 1)),
        );
        let point = {
            let layout = area_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            [layout.caret_x(9), line.rect.y + line.rect.height * 0.5]
        };
        let point = window_point(&tree, &area, point);
        let cursor_before = area.state().borrow().cursor();
        tree.invoke_on_click(area.widget());
        tree.invoke_on_click_at(area.widget(), point);
        assert_eq!(clicks.get(), 1, "on_click no fue reemplazado");
        assert_ne!(
            area.state().borrow().cursor(),
            cursor_before,
            "on_click_at sigue moviendo el caret"
        );

        long_press(&mut tree, &area, LongPressPhase::Started, point);
        assert!(
            area.state().borrow().selection().is_some(),
            "el long press sigue seleccionando palabra"
        );
    }

    /// 10f. Tras remover el subárbol (o el contenedor) el handler es un no-op
    /// silencioso, sin panics ni mutaciones.
    #[test]
    fn double_tap_after_removal_is_a_silent_noop() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let info = DoubleTapInfo {
            position: [10.0, 10.0],
            target: area.ids.text,
        };

        tree.remove(area.ids.content);
        assert!(!area.contains_all(&tree));
        area.handle_double_tap(&mut tree, &info);
        assert_eq!(area.state().borrow().selection(), None);
        assert_eq!(area.text(), "uno dos tres");

        tree.remove(area.widget());
        assert!(!tree.contains(area.widget()));
        area.handle_double_tap(&mut tree, &info);
        tree.invoke_on_double_tap(area.widget(), &info);
        assert_eq!(area.text(), "uno dos tres");
    }

    /// 10g. E2E con `InputState`: dos taps cortos (Started/Ended + reloj) sobre
    /// la misma palabra disparan click, click y DESPUÉS el doble tap; la
    /// selección final es la palabra y el ActionMode se abre UNA vez.
    #[test]
    fn double_tap_input_e2e_orders_clicks_then_word_selection_and_menu() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 110.0,
                height: 140.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..opts()
            },
        );
        let text = "palabras que envuelven en varias lineas visuales sin saltos";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        assert!(layout.line_count() > 1, "fixture con varias líneas");
        let local = line_point(&layout, 1, 3.0);
        let index = layout.index_at_point(local[0], local[1]);
        let expected = word_selection(text, index).expect("palabra en la línea 1");
        let point = window_point(&tree, &area, local);
        let order = Rc::new(RefCell::new(Vec::<&'static str>::new()));
        let order_in = Rc::clone(&order);
        tree.set_on_click(
            area.widget(),
            Box::new(move |_tree, _id| order_in.borrow_mut().push("click")),
        );
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        let mut input = InputState::new();
        let first_start = Instant::now();
        let first_end = first_start + Duration::from_millis(1);
        let second_start = first_end + DOUBLE_TAP_MAX_DELAY / 2;
        let second_end = second_start + Duration::from_millis(1);
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Started,
            1,
            point,
            first_start,
        );
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Ended,
            1,
            point,
            first_end,
        );
        assert_eq!(*order.borrow(), vec!["click"], "un tap = un click");
        assert_eq!(
            area.state().borrow().selection(),
            None,
            "el click del primer tap colapsa la selección"
        );
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Started,
            2,
            point,
            second_start,
        );
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Ended,
            2,
            point,
            second_end,
        );

        assert_eq!(
            *order.borrow(),
            vec!["click", "click"],
            "los DOS clicks se despachan antes que el doble tap"
        );
        assert_eq!(
            area.state().borrow().selection(),
            Some(expected),
            "la selección final sobrevive a los clicks"
        );
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "el ActionMode se abre exactamente una vez"
        );
        let (handles, native, menu, pending) = {
            let selection = area.touch_selection.borrow();
            (
                selection.handles(),
                selection.native_token().is_some(),
                selection.menu().is_some(),
                selection.pending_long_press().is_some(),
            )
        };
        let handles = handles.expect("tiradores del doble tap");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(native, "sesión nativa abierta");
        assert!(!menu, "con presenter no se monta el menú custom");
        assert!(!pending, "el Ended sintético consumió el pending");
        assert!(!selection_gesture_pending(&tree));
        assert_eq!(tree.focused(), Some(area.widget()));
        assert_eq!(changes.get(), 0, "selección/menú no emiten on_change");
    }

    /// 9a5f. Los tiradores del área crean pads de 48 y el drag arranca desde el
    ///       pad, no solo desde el círculo visual. La palabra es larga y el
    ///       área ancha para que los dos centros queden a más de 48 px: así los
    ///       pads conservan el tamaño COMPLETO (no se reparten el span).
    #[test]
    fn long_press_attaches_touch_targets_and_pad_starts_drag() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 600.0,
                ..opts()
            },
        );
        let text = "abcdefghijklmnopqrstuvwxyz";
        area.set_value(&mut tree, text);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        let line = layout.line_bounds(0).expect("línea 0");
        let local = [
            line.rect.x + layout.caret_x(1) + 1.0,
            line.rect.y + line.rect.height * 0.5,
        ];
        let point = window_point(&tree, &area, local);

        area.start_touch_selection(&mut tree, point);
        assert_eq!(
            area.state().borrow().selection(),
            Some((0, text.chars().count())),
            "el long press hittea y selecciona la palabra separada"
        );
        dispatch(&mut tree, root);

        let handles = area.touch_selection.borrow().handles().expect("handles");
        let touch_end = handles.touch_end.expect("pad del extremo final");
        for (label, id) in [
            ("start", handles.touch_start.expect("pad start")),
            ("end", touch_end),
        ] {
            let style = tree.style(id).clone();
            assert_eq!(style.size.width, length(48.0), "{label}: ancho del pad");
            assert_eq!(style.size.height, length(48.0), "{label}: alto del pad");
        }
        let started = DragInfo {
            phase: DragPhase::Started,
            position: point,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        tree.invoke_on_touch_drag(touch_end, &started);
        assert_eq!(
            area.touch_selection.borrow().dragging(),
            Some(HandleKind::End),
            "el drag del extremo arranca desde el pad"
        );
    }

    /// 9a6. Frontera de wrap blando: la heurística near usa la afinidad
    ///      GUARDADA/PINTADA, no la default. Con `Upstream` el caret pintado
    ///      está al FIN de la línea 0; el press sobre ese caret es near (no
    ///      mueve cursor ni selecciona), mientras el press sobre el caret
    ///      `Downstream` (la línea 1) sigue siendo far y selecciona palabra.
    #[test]
    fn long_press_near_uses_saved_affinity_at_soft_wrap_boundary() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 100.0,
                height: 160.0,
                font_size: 14.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..TextAreaOpts::default()
            },
        );
        let text = "palabras que envuelven en varias líneas visuales sin saltos";
        area.set_value(&mut tree, text);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let layout = area_layout(&mut tree, &area);
        let line0 = layout.line_bounds(0).expect("línea 0");
        let line1 = layout.line_bounds(1).expect("línea 1");
        assert!(!line0.hard_break, "fixture de wrap blando");
        let boundary = line0.end_char;
        assert_eq!(boundary, line1.start_char);
        assert_eq!(
            layout.default_caret_affinity(boundary),
            CaretAffinity::Downstream,
            "la default pinta el índice en la línea 1"
        );

        // Afinidad guardada Upstream: el caret PINTADO queda al final de la
        // línea 0 aunque el índice puro pertenezca a la línea 1.
        area.set_cursor_with_affinity(boundary, CaretAffinity::Upstream, false);
        area.sync_visuals(&mut tree);
        let painted = layout.caret_rect_with_affinity(boundary, CaretAffinity::Upstream);
        let painted_point = window_point(
            &tree,
            &area,
            [painted.x + 1.0, painted.y + painted.height * 0.5],
        );

        area.start_touch_selection(&mut tree, painted_point);

        assert_eq!(
            area.state().borrow().cursor(),
            boundary,
            "el press sobre el caret pintado no lo mueve"
        );
        assert_eq!(
            area.state().borrow().selection(),
            None,
            "near no selecciona palabra ni inventa rango"
        );
        {
            let selection = area.touch_selection.borrow();
            assert!(
                selection.handles().is_none(),
                "sin rango no se adjuntan tiradores"
            );
            assert!(
                selection.menu().is_some(),
                "el caret colapsado ofrece su menú"
            );
        }

        // La OTRA afinidad del mismo índice cae en la línea 1: el press allí
        // no es near y conserva el flujo far de selección de palabra.
        let downstream = layout.caret_rect_with_affinity(boundary, CaretAffinity::Downstream);
        let far_local = [downstream.x + 1.0, downstream.y + downstream.height * 0.5];
        let (index, _) = layout.index_at_point_with_affinity(far_local[0], far_local[1]);
        let expected = word_selection(text, index).expect("palabra bajo la línea 1");
        let far_point = window_point(&tree, &area, far_local);

        area.start_touch_selection(&mut tree, far_point);

        assert_eq!(
            area.state().borrow().selection(),
            Some(expected),
            "lejos del caret pintado se selecciona la palabra"
        );
        assert!(
            area.touch_selection.borrow().handles().is_some(),
            "la selección de palabra adjunta tiradores"
        );
    }

    /// 9b. Pan normal ANTES del deadline: un Moved > 8 px cancela el long
    ///     press pendiente, scrollea el viewport y NO toca foco, IME, caret ni
    ///     selección.
    #[test]
    fn pan_before_deadline_scrolls_without_focus_ime_or_caret() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 180.0,
                height: 60.0,
                ..opts()
            },
        );
        let text = (0..20)
            .map(|i| format!("linea {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);
        assert!(tree.scroll_max(area.widget())[1] > 0.0, "hay scroll Y");
        let layout = area_layout(&mut tree, &area);
        let local = line_point(&layout, 0, 4.0);
        let start = window_point(&tree, &area, local);
        let up = [start[0], start[1] - 20.0];

        let mut input = InputState::new();
        let now = Instant::now();
        let cursor_before = area.state().borrow().cursor();
        send_touch(&mut input, &mut tree, TouchPhase::Started, 21, start, now);
        send_touch(&mut input, &mut tree, TouchPhase::Moved, 21, up, now);
        assert!(
            tree.scroll_offset(area.widget())[1] > 0.0,
            "el pan mueve el scroll del viewport"
        );
        assert!(!poll_long_press(
            &mut input,
            &mut tree,
            now + LONG_PRESS_DELAY
        ));
        assert_eq!(tree.focused(), None, "un pan no enfoca el editor");
        assert_eq!(tree.ime_active(), None, "un pan no pide IME");
        assert_eq!(area.state().borrow().selection(), None);
        assert_eq!(
            area.state().borrow().cursor(),
            cursor_before,
            "un pan no mueve el caret"
        );
        assert!(area.touch_selection.borrow().menu().is_none());
        assert!(
            matches!(tree.paint(area.ids.caret), Paint::None),
            "sin foco no se pinta caret"
        );
    }

    /// 9c. Un segundo dedo cancela el long press ya activo: limpia menú y
    ///     tiradores, deselecciona, publica el snapshot final y NO emite
    ///     `on_change`.
    #[test]
    fn second_finger_cancels_selection_and_publishes_without_change() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        let local = line_point(&layout, 0, 5.0);
        let index = layout.index_at_point(local[0], local[1]);
        let expected = word_selection(text, index).expect("palabra");
        let point = window_point(&tree, &area, local);
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        let mut input = InputState::new();
        let now = Instant::now();
        send_touch(&mut input, &mut tree, TouchPhase::Started, 31, point, now);
        assert!(poll_long_press(
            &mut input,
            &mut tree,
            now + LONG_PRESS_DELAY
        ));
        assert_eq!(area.state().borrow().selection(), Some(expected));
        assert!(area.touch_selection.borrow().menu().is_some());

        // Segundo dedo: la máquina táctil cancela la captura del primero.
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Started,
            32,
            [1.0, 1.0],
            now + LONG_PRESS_DELAY,
        );
        assert_eq!(area.state().borrow().selection(), None, "deselect");
        assert!(area.touch_selection.borrow().menu().is_none());
        assert!(area.touch_selection.borrow().handles().is_none());
        assert_eq!(changes.get(), 0, "cancelar no es editar");
        let cursor = area.state().borrow().cursor();
        let snapshot = tree
            .text_input_snapshot()
            .expect("snapshot final del protocolo");
        assert_eq!(
            snapshot.editor.selection,
            Utf16Selection::new(cursor as u32, cursor as u32),
            "la publicación final coincide con el caret colapsado"
        );
    }

    /// 9d. Tirador End a través de wrap/líneas y con scroll distinto de 0:
    ///     usa las coordenadas REALES (padding + scroll) para mapear el dedo,
    ///     no mueve el scroll (sin autoscroll) y al terminar reabre el menú.
    #[test]
    fn handle_drag_maps_across_wrap_and_scroll_without_autoscroll() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 110.0,
                height: 50.0,
                horizontal_padding: 4.0,
                vertical_padding: 4.0,
                ..opts()
            },
        );
        let text = "palabras que envuelven en varias lineas visuales sin saltos y siguen";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);
        assert!(tree.scroll_max(area.widget())[1] >= 20.0);
        tree.set_scroll_offset(area.widget(), [0.0, 20.0]);
        assert_eq!(tree.scroll_offset(area.widget()), [0.0, 20.0]);
        let layout = area_layout(&mut tree, &area);
        assert!(layout.line_count() >= 4);
        let local = line_point(&layout, 1, 3.0);
        let index = layout.index_at_point(local[0], local[1]);
        let base = word_selection(text, index).expect("palabra inicial");
        let point = window_point(&tree, &area, local);

        let mut input = InputState::new();
        let now = Instant::now();
        send_touch(&mut input, &mut tree, TouchPhase::Started, 41, point, now);
        assert!(poll_long_press(
            &mut input,
            &mut tree,
            now + LONG_PRESS_DELAY
        ));
        dispatch(&mut tree, root);
        let menu = area.touch_selection.borrow().menu().expect("menú abierto");
        let handles = area.touch_selection.borrow().handles().expect("handles");
        let offset_after_press = tree.scroll_offset(area.widget());

        // Cierra el long press con el dedo 41: el dedo 42 debe iniciar el drag
        // del tirador con el gesto táctil libre (si no, se cancela por segundo
        // dedo).
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Ended,
            41,
            point,
            now + LONG_PRESS_DELAY,
        );

        let handle_start_point = {
            let origin = absolute_origin(&tree, handles.end).expect("origen del tirador");
            let size = tree.layout(handles.end).expect("layout del tirador").size;
            // El tirador nace DEBAJO del caret y el menú engine se abre bajo el
            // dedo: se arranca el drag desde la franja superior del círculo,
            // que queda por encima del menú y sigue siendo hittable.
            [origin[0] + size.width * 0.5, origin[1] + 2.0]
        };
        // El menú se abre DEBAJO del dedo: no tapa el punto de agarre.
        assert!(
            handle_start_point[1] < tree.layout(menu.root).expect("menú").location.y
                || handle_start_point[1]
                    > tree.layout(menu.root).expect("menú").location.y
                        + tree.layout(menu.root).expect("menú").size.height,
            "fixture: el tirador no queda bajo el menú"
        );

        let target_local = line_point(&layout, 3, layout.line_bounds(3).unwrap().rect.width * 0.5);
        let target_index = layout.index_at_point(target_local[0], target_local[1]);
        assert!(
            target_index > base.1,
            "el fixture mueve el tirador hacia delante"
        );
        let target = window_point(&tree, &area, target_local);

        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Started,
            42,
            handle_start_point,
            now + LONG_PRESS_DELAY,
        );
        // Primer Moved: activa el drag táctil (Started) y cierra el menú.
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Moved,
            42,
            target,
            now + LONG_PRESS_DELAY,
        );
        assert!(
            area.touch_selection.borrow().menu().is_none(),
            "el arrastre cierra el menú"
        );
        assert_eq!(
            tree.ime_active(),
            None,
            "el arrastre no enciende el IME si estaba inactivo"
        );
        // Segundo Moved: aplica set_selection con el índice del hit-test.
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Moved,
            42,
            target,
            now + LONG_PRESS_DELAY,
        );
        let selection = area
            .state()
            .borrow()
            .selection()
            .expect("selección extendida");
        assert_eq!(selection, (base.0, target_index));
        assert_eq!(
            layout.line_of_char(selection.1),
            Some(3),
            "el extremo cae en la línea 3 visual (wrap) con scroll aplicado"
        );
        assert_eq!(
            tree.scroll_offset(area.widget()),
            offset_after_press,
            "arrastrar el tirador no autoscrollea"
        );
        assert!(
            !area.reveal_pending.get(),
            "el arrastre de tirador no arma reveal"
        );

        // Ended: conserva la selección y reabre el menú one-shot.
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Ended,
            42,
            target,
            now + LONG_PRESS_DELAY,
        );
        assert_eq!(area.state().borrow().selection(), Some(selection));
        assert!(
            area.touch_selection.borrow().menu().is_some(),
            "menú reabierto"
        );
        assert_eq!(tree.ime_active(), None);
    }

    /// 9d2. Drag de tirador con IME ENCENDIDO: `Started` no apaga el teclado y
    ///      `Ended` reabre el menú conservando la intención activa exacta.
    #[test]
    fn handle_drag_started_and_ended_preserve_active_ime_intent() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        area.state().borrow_mut().set_cursor_at_char(0);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        tree.set_focus(Some(area.widget()));
        let point = {
            let layout = area_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            let local = [
                layout.caret_rect(9).x + 1.0,
                line.rect.y + line.rect.height * 0.5,
            ];
            window_point(&tree, &area, local)
        };

        area.start_touch_selection(&mut tree, point);
        assert!(
            area.touch_selection.borrow().handles().is_some(),
            "fixture con tiradores"
        );
        assert_eq!(tree.ime_active(), Some(area.widget()));

        let drag_info = |phase: DragPhase| DragInfo {
            phase,
            position: point,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };

        area.handle_touch_drag(&mut tree, HandleKind::End, &drag_info(DragPhase::Started));
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "Started conserva la intención de IME activa"
        );

        area.handle_touch_drag(&mut tree, HandleKind::End, &drag_info(DragPhase::Ended));
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "Ended reabre conservando la intención de IME activa"
        );
        let (has_menu, flags) = {
            let selection = area.touch_selection.borrow();
            (selection.menu().is_some(), selection.menu_flags())
        };
        assert!(has_menu, "Ended reabre el menú");
        assert_eq!(flags, (true, true), "el flujo sigue marcado preserve_ime");
    }

    /// 9e. Cancelar un arrastre de tirador restaura la selección CON DIRECCIÓN
    ///     (snapshot), conserva gesto/owner/tiradores sin reabrir el menú y no
    ///     emite `on_change`.
    #[test]
    fn handle_drag_cancel_restores_anchored_selection_without_change() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        {
            let state_rc = area.state();
            let mut state = state_rc.borrow_mut();
            state.set_selection(7, 2);
        }
        assert!(area.begin_touch_selection());
        area.attach_touch_handles(&mut tree);
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        let started = DragInfo {
            phase: DragPhase::Started,
            position: [10.0, 10.0],
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::End, &started);
        let moved = DragInfo {
            phase: DragPhase::Moved,
            position: [10.0, 10.0],
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        // El handler resuelve el índice con el árbol; no importa la geometría
        // exacta del punto para probar el restore.
        area.handle_touch_drag(&mut tree, HandleKind::End, &moved);
        let cancelled = DragInfo {
            phase: DragPhase::Cancelled,
            position: [10.0, 10.0],
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::End, &cancelled);

        assert_eq!(
            area.state().borrow().anchored_selection(),
            (7, 2),
            "se restaura anchor/caret originales, no solo el rango ordenado"
        );
        let selection = area.touch_selection.borrow();
        assert!(
            selection.handles().is_some(),
            "los tiradores se conservan vivos"
        );
        assert!(selection.is_active(), "el gesto no se desactiva");
        assert!(selection.dragging().is_none(), "drag limpiado");
        assert!(selection.menu().is_none(), "Cancelled no reabre el menú");
        drop(selection);
        assert_eq!(changes.get(), 0, "cancelar no edita ni notifica");
    }

    /// 9e2. `Moved` recoloca los tiradores desde el layout final; el cruce
    ///      colapsa y los oculta SIN teardown ni intercambio de handle, y el
    ///      `Ended` tardío tras `Cancelled` no reabre el menú.
    #[test]
    fn handle_drag_moved_geometry_crossing_and_late_ended() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        let start_local = line_point(&layout, 0, 3.0);
        let start_point = window_point(&tree, &area, start_local);
        long_press(&mut tree, &area, LongPressPhase::Started, start_point);
        let handles = area.touch_selection.borrow().handles().expect("handles");
        assert_eq!(area.state().borrow().selection(), Some((0, 3)));

        // Índices de destino en la MISMA línea.
        let line = layout.line_bounds(0).expect("línea 0");
        let x_for = |index: usize| {
            let rect = layout.caret_rect_with_affinity(index, CaretAffinity::Upstream);
            window_point(
                &tree,
                &area,
                [rect.x + 1.0, line.rect.y + line.rect.height * 0.5],
            )
        };
        let crossing = x_for(3);
        let past = x_for(8);

        let started = DragInfo {
            phase: DragPhase::Started,
            position: start_point,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::Start, &started);
        assert!(
            selection_gesture_pending(&tree),
            "Started del drag registra la interacción"
        );
        let moved_cross = DragInfo {
            phase: DragPhase::Moved,
            position: crossing,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::Start, &moved_cross);
        assert_eq!(area.state().borrow().selection(), None, "cruce colapsa");
        {
            let selection = area.touch_selection.borrow();
            assert_eq!(selection.dragging(), Some(HandleKind::Start));
            assert!(selection.is_active(), "sin teardown al colapsar");
            assert_eq!(selection.handles(), Some(handles), "ids sin intercambio");
        }
        assert!(tree.contains(handles.start) && tree.contains(handles.end));

        let moved_past = DragInfo {
            phase: DragPhase::Moved,
            position: past,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::Start, &moved_past);
        assert_eq!(area.state().borrow().selection(), Some((3, 8)));
        let layout = area_layout(&mut tree, &area);
        let expected_start = handle_origin(
            &area.visuals,
            layout.caret_rect_with_affinity(3, layout.default_caret_affinity(3)),
        );
        let expected_end = handle_origin(
            &area.visuals,
            layout.caret_rect_with_affinity(8, CaretAffinity::Upstream),
        );
        assert_eq!(
            tree.style(handles.start).inset.left,
            length(expected_start[0]),
            "start handle recolocado con la geometría del Moved"
        );
        assert_eq!(
            tree.style(handles.end).inset.left,
            length(expected_end[0]),
            "end handle recolocado con la geometría del Moved"
        );

        // Cancelled restaura la base, mantiene handles y NO reabre el menú.
        let cancelled = DragInfo {
            phase: DragPhase::Cancelled,
            position: past,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::Start, &cancelled);
        assert_eq!(area.state().borrow().selection(), Some((0, 3)));
        {
            let selection = area.touch_selection.borrow();
            assert_eq!(selection.handles(), Some(handles));
            assert!(selection.is_active());
            assert!(selection.menu().is_none());
            assert!(selection.dragging().is_none());
        }
        assert!(!selection_gesture_pending(&tree));

        let late_ended = DragInfo {
            phase: DragPhase::Ended,
            position: past,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::Start, &late_ended);
        assert!(
            area.touch_selection.borrow().menu().is_none(),
            "Ended tardío tras Cancelled no reabre"
        );
        assert_eq!(area.state().borrow().selection(), Some((0, 3)));
    }

    /// 9e3. Con IME abierto, un comando state-only durante el arrastre no
    ///      desactiva la UI táctil; uno real sí aplica y desactiva.
    #[test]
    fn ime_state_only_command_during_handle_drag_preserves_handles() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let (area, point) = protocol_area_with_pending_word(&mut tree, root);
        long_press(&mut tree, &area, LongPressPhase::Ended, point);
        drain_updates(&mut tree);
        let handles = area.touch_selection.borrow().handles().expect("handles");
        let session = session(&tree);
        let layout = area_layout(&mut tree, &area);
        let line = layout.line_bounds(0).expect("línea 0");
        let target_rect = layout.caret_rect_with_affinity(12, CaretAffinity::Upstream);
        let target = window_point(
            &tree,
            &area,
            [target_rect.x + 1.0, line.rect.y + line.rect.height * 0.5],
        );
        let started = DragInfo {
            phase: DragPhase::Started,
            position: point,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::End, &started);
        let moved = DragInfo {
            phase: DragPhase::Moved,
            position: target,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::End, &moved);
        let selection_before = area
            .state()
            .borrow()
            .selection()
            .expect("el drag deja selección");
        assert_eq!(
            area.touch_selection.borrow().dragging(),
            Some(HandleKind::End)
        );
        assert!(
            area.touch_selection.borrow().pending_long_press().is_none(),
            "fixture: sin pending, protege dragging"
        );

        let collapsed = Utf16Selection::new(12, 12);
        assert_eq!(
            tree.apply_text_input(&command_event(
                session,
                1,
                TextInputOp::SetSelection {
                    selection: collapsed,
                },
                shadow("uno dos tres", collapsed.anchor, collapsed.caret),
            )),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        );
        {
            let selection = area.touch_selection.borrow();
            assert!(selection.is_active(), "sin cierre del gesto");
            assert_eq!(selection.dragging(), Some(HandleKind::End));
            assert_eq!(selection.handles(), Some(handles));
        }
        assert_eq!(
            area.state().borrow().selection(),
            Some(selection_before),
            "el shadow colapsado no pisa la selección"
        );
        assert!(tree.contains(handles.start) && tree.contains(handles.end));

        assert_eq!(
            tree.apply_text_input(&command_event(
                session,
                2,
                TextInputOp::CommitText {
                    text: "X".to_string(),
                },
                shadow("X", 1, 1),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            },
            "un comando real sigue aplicando"
        );
        assert!(!area.touch_selection.borrow().is_active());
        assert!(area.touch_selection.borrow().handles().is_none());
        assert!(!selection_gesture_pending(&tree));
    }

    /// 9f. Acciones del menú: Copy no notifica ni cambia texto; Cut borra la
    ///     selección y notifica UNA vez; SelectAll extiende sin notificar;
    ///     Paste sin portapapeles no cambia texto (solo un click explícito
    ///     llega a `handle_key`). El foco vuelve al owner y el gesto conserva la
    ///     intención de IME INACTIVA del fixture.
    #[test]
    fn menu_actions_dispatch_one_shot_without_spurious_change() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        // Copy
        area.start_touch_selection(&mut tree, point);
        let menu = area.touch_selection.borrow().menu().expect("menú");
        let copy_item = menu.items[MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::Copy)
            .expect("Copy")]
        .expect("Copy presente");
        tree.invoke_on_click(copy_item);
        assert_eq!(area.text(), "uno dos tres");
        assert_eq!(changes.get(), 0);
        assert!(area.state().borrow().selection().is_some());
        assert!(area.touch_selection.borrow().menu().is_none());

        // Cut
        area.start_touch_selection(&mut tree, point);
        let menu = area.touch_selection.borrow().menu().expect("menú");
        let cut_item = menu.items[MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::Cut)
            .expect("Cut")]
        .expect("Cut presente");
        tree.invoke_on_click(cut_item);
        assert_eq!(changes.get(), 1, "Cut notifica una vez");
        assert_ne!(area.text(), "uno dos tres");

        // SelectAll
        area.start_touch_selection(&mut tree, point);
        let menu = area.touch_selection.borrow().menu().expect("menú");
        let all_item = menu.items[MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::SelectAll)
            .expect("SelectAll")]
        .expect("SelectAll presente");
        tree.invoke_on_click(all_item);
        assert_eq!(changes.get(), 1, "SelectAll no cambia texto");
        let len = area.text().chars().count();
        assert_eq!(area.state().borrow().selection(), Some((0, len)));

        // Paste sin portapapeles: la máscara lo oculta; no hay item/label.
        let before_paste = area.text();
        area.start_touch_selection(&mut tree, point);
        let menu = area.touch_selection.borrow().menu().expect("menú");
        let paste_index = MENU_ACTIONS
            .iter()
            .position(|action| *action == SelectionAction::Paste)
            .expect("Paste");
        assert!(
            menu.items[paste_index].is_none(),
            "sin clipboard Paste no tiene item"
        );
        let has_paste_label = tree.children(menu.root).iter().any(|item| {
            let label = tree.children(*item)[0];
            matches!(tree.paint(label), Paint::Text { content, .. } if content == "Pegar")
        });
        assert!(!has_paste_label, "sin clipboard no se pinta Pegar");
        assert_eq!(area.text(), before_paste);
        assert_eq!(changes.get(), 1);
        assert_eq!(
            tree.ime_active(),
            None,
            "toda acción conserva la intención de IME inactiva"
        );
    }

    /// 9g. Blur H2: enfocar el MENÚ preserva selección/menú/tiradores; un blur
    ///     real desactiva la UI, deselecciona, descarta preedit y apaga IME.
    #[test]
    fn blur_inside_menu_preserves_and_real_blur_cleans() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };
        area.start_touch_selection(&mut tree, point);
        let menu = area.touch_selection.borrow().menu().expect("menú");
        let selection = area.state().borrow().selection().expect("selección");
        area.state().borrow_mut().set_preedit("ñ".to_string(), None);
        area.sync_visuals(&mut tree);

        // El tap táctil de un item enfoca el contenedor del menú ANTES del
        // click: ese blur NO debe destruir la selección.
        tree.set_focus(Some(menu.root));
        assert!(tree.contains(menu.root));
        assert!(area.touch_selection.borrow().is_active());
        assert_eq!(area.state().borrow().selection(), Some(selection));
        assert!(area.state().borrow().preedit().is_some());
        assert!(area.touch_selection.borrow().handles().is_some());

        // Volver al owner y perder el foco de verdad sí limpia todo.
        tree.set_focus(Some(area.widget()));
        assert!(area.state().borrow().preedit().is_some());
        tree.set_focus(None);
        assert_eq!(area.state().borrow().selection(), None);
        assert!(area.state().borrow().preedit().is_none());
        assert!(area.touch_selection.borrow().menu().is_none());
        assert!(area.touch_selection.borrow().handles().is_none());
        assert!(!area.touch_selection.borrow().is_active());
        assert_eq!(tree.ime_active(), None);
    }

    /// 9h. El long press cancela el preedit ANTES de seleccionar; un Preedit
    ///     posterior cierra la UI táctil antes de editar la composición. Ni la
    ///     selección por palabra ni el preedit emiten `on_change`.
    #[test]
    fn long_press_clears_preedit_and_preedit_closes_selection_ui() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        area.focus(&mut tree);
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: None,
            }
        ));
        assert!(area.state().borrow().preedit().is_some());
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };

        area.start_touch_selection(&mut tree, point);
        assert!(
            area.state().borrow().preedit().is_none(),
            "preedit cancelado"
        );
        assert!(area.state().borrow().selection().is_some());
        assert!(area.touch_selection.borrow().menu().is_some());

        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "x".to_string(),
                cursor: None,
            }
        ));
        assert!(area.touch_selection.borrow().menu().is_none());
        assert!(area.touch_selection.borrow().handles().is_none());
        assert!(area.state().borrow().preedit().is_some());
        assert_eq!(changes.get(), 0, "ni selección ni preedit cambian el texto");
    }

    /// S1 (commit condicionado). Un long press sobre la palabra del preedit
    /// CONFIRMA la composición en su ruta multilínea: notifica `on_change` UNA
    /// vez, selecciona la palabra ya confirmada y deja el snapshot canónico
    /// sin composición.
    #[test]
    fn long_press_commits_preedit_and_selects_visible_word() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "jo");
        dispatch(&mut tree, root);
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "se".to_string(),
                cursor: None,
            }
        ));
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        // Punto sobre la 'e' de la PRESENTACIÓN ("jose").
        let point = {
            let (view, layout) = presentation_layout(&mut tree, &area);
            assert_eq!(view.text, "jose");
            assert_eq!(view.preedit, Some((2, 4)));
            let caret = layout.caret_rect(3);
            let line = layout.line_bounds(0).expect("línea 0");
            window_point(
                &tree,
                &area,
                [caret.x + 1.0, line.rect.y + line.rect.height * 0.5],
            )
        };

        area.start_touch_selection(&mut tree, point);

        assert_eq!(area.text(), "jose");
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(area.state().borrow().selection(), Some((0, 4)));
        assert_eq!(changes.get(), 1, "el commit notifica exactamente una vez");
        assert!(
            area.touch_selection.borrow().menu().is_some(),
            "menú abierto"
        );
        assert!(
            area.touch_selection.borrow().handles().is_some(),
            "tiradores de la palabra visible"
        );
        drain_updates(&mut tree);
        let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
        assert_eq!(snapshot.editor.text, "jose");
        assert_eq!(snapshot.editor.composing, None);
        assert_eq!(snapshot.editor.selection, Utf16Selection::new(0, 4));
    }

    /// S1 (commit condicionado). El preedit puede ser toda la palabra sobre un
    /// texto confirmado VACÍO: el commit materializa y selecciona la palabra.
    #[test]
    fn long_press_commits_preedit_over_empty_confirmed_and_selects_word() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        assert_eq!(area.text(), "");
        dispatch(&mut tree, root);
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "hola".to_string(),
                cursor: None,
            }
        ));
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let point = {
            let (view, layout) = presentation_layout(&mut tree, &area);
            assert_eq!(view.text, "hola");
            assert_eq!(view.preedit, Some((0, 4)));
            let caret = layout.caret_rect(1);
            let line = layout.line_bounds(0).expect("línea 0");
            window_point(
                &tree,
                &area,
                [caret.x + 1.0, line.rect.y + line.rect.height * 0.5],
            )
        };

        area.start_touch_selection(&mut tree, point);

        assert_eq!(area.text(), "hola");
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(area.state().borrow().selection(), Some((0, 4)));
        assert_eq!(changes.get(), 1);
        drain_updates(&mut tree);
        let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
        assert_eq!(snapshot.editor.text, "hola");
        assert_eq!(snapshot.editor.composing, None);
    }

    /// S1 (commit condicionado). Pulsar una palabra CONFIRMADA que no
    /// intersecta el preedit conserva el `clear` previo: texto intacto, preedit
    /// descartado, selección de la palabra pulsada y sin `on_change`.
    #[test]
    fn long_press_on_non_intersecting_word_clears_preedit_without_commit() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "hola ");
        dispatch(&mut tree, root);
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "adios".to_string(),
                cursor: None,
            }
        ));
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        // Punto sobre "hola" en la presentación "hola adios".
        let point = {
            let (view, layout) = presentation_layout(&mut tree, &area);
            assert_eq!(view.text, "hola adios");
            assert_eq!(view.preedit, Some((5, 10)));
            let caret = layout.caret_rect(1);
            let line = layout.line_bounds(0).expect("línea 0");
            window_point(
                &tree,
                &area,
                [caret.x + 1.0, line.rect.y + line.rect.height * 0.5],
            )
        };

        area.start_touch_selection(&mut tree, point);

        assert_eq!(area.text(), "hola ", "el confirmado no se materializa");
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(area.state().borrow().selection(), Some((0, 4)));
        assert_eq!(changes.get(), 0, "un preedit ajeno no emite on_change");
    }

    /// S1 (commit condicionado). Padding/fuera de palabra descarta el preedit
    /// sin seleccionar ni notificar.
    #[test]
    fn long_press_outside_word_clears_preedit_without_selection() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "hola");
        dispatch(&mut tree, root);
        assert!(area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "adios".to_string(),
                cursor: None,
            }
        ));
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        // Fuera del bloque de texto de la PRESENTACIÓN ("holaadios").
        let point = {
            let (_view, layout) = presentation_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            window_point(
                &tree,
                &area,
                [
                    line.rect.x + line.rect.width + 40.0,
                    line.rect.y + line.rect.height * 0.5,
                ],
            )
        };

        area.start_touch_selection(&mut tree, point);

        assert_eq!(area.text(), "hola");
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(area.state().borrow().selection(), None, "sin selección");
        assert!(
            area.touch_selection.borrow().handles().is_none(),
            "sin rango no hay tiradores"
        );
        assert_eq!(changes.get(), 0);
    }

    /// S1 (commit condicionado) + normalización. El preedit CRUDO con CRLF
    /// reemplaza un rango; el commit normaliza a LF y la selección se recalcula
    /// sobre el confirmado. `Cancelled` y un drag posterior no reutilizan
    /// coordenadas presentacionales ni dejan índices fuera de rango.
    #[test]
    fn cancelled_after_preedit_commit_keeps_gesture_coordinates_valid() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "ab\ncd");
        dispatch(&mut tree, root);
        // Sustituye "b\nc" por el preedit crudo "x\r\ny": la presentación mide
        // 7 chars, el confirmado final 5 tras normalizar el salto.
        area.state()
            .borrow_mut()
            .set_composition((1, 4), "x\r\ny".to_string(), None);
        area.sync_visuals(&mut tree);
        let point = {
            let (view, layout) = presentation_layout(&mut tree, &area);
            assert_eq!(view.text, "ax\r\nyd");
            assert_eq!(view.preedit, Some((1, 5)));
            let caret = layout.caret_rect(1);
            let line = layout.line_bounds(0).expect("línea 0");
            window_point(
                &tree,
                &area,
                [caret.x + 1.0, line.rect.y + line.rect.height * 0.5],
            )
        };
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        area.start_touch_selection(&mut tree, point);

        assert_eq!(area.text(), "ax\nyd", "el commit normaliza CRLF a LF");
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(
            area.state().borrow().selection(),
            Some((0, 2)),
            "selección recalculada con el índice confirmado (palabra \"ax\")"
        );
        assert_eq!(changes.get(), 1);
        assert_eq!(area.state().borrow().char_len(), 5);

        long_press(&mut tree, &area, LongPressPhase::Cancelled, point);
        assert_eq!(area.state().borrow().selection(), None);
        assert!(!area.touch_selection.borrow().is_active());
        {
            let state_rc = area.state();
            let state = state_rc.borrow();
            let len = state.char_len();
            assert!(state.cursor() <= len);
            let (anchor, caret) = state.anchored_selection();
            assert!(anchor <= len && caret <= len);
        }

        // Un gesto nuevo y un drag muy fuera de rango: clampa sin pánico.
        area.start_touch_selection(&mut tree, point);
        let far = [point[0] + 800.0, point[1] + 400.0];
        let drag = |phase: DragPhase| DragInfo {
            phase,
            position: far,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        area.handle_touch_drag(&mut tree, HandleKind::End, &drag(DragPhase::Started));
        area.handle_touch_drag(&mut tree, HandleKind::End, &drag(DragPhase::Moved));
        {
            let state_rc = area.state();
            let state = state_rc.borrow();
            let len = state.char_len();
            let (anchor, caret) = state.anchored_selection();
            assert!(anchor <= len && caret <= len);
        }
        area.handle_touch_drag(&mut tree, HandleKind::End, &drag(DragPhase::Cancelled));
        {
            let state_rc = area.state();
            let state = state_rc.borrow();
            let len = state.char_len();
            let (anchor, caret) = state.anchored_selection();
            assert!(anchor <= len && caret <= len);
        }
    }

    /// D5 (gesto activo). Tras `Ended` el gesto sigue VIVO con menú/tiradores:
    /// los comandos de estado IME se absorben con `Applied` sin repintado ni
    /// `on_change`, conservando selección/ids y avanzando el `ack`.
    #[test]
    fn ended_active_touch_ui_survives_state_only_ime_commands() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };
        area.start_touch_selection(&mut tree, point);
        let menu = area.touch_selection.borrow().menu().expect("menú abierto");
        let handles = area.touch_selection.borrow().handles().expect("handles");
        let word = area
            .state()
            .borrow()
            .selection()
            .expect("palabra seleccionada");
        // `Ended` sin pending del presenter: no altera la UI ya desplegada.
        long_press(&mut tree, &area, LongPressPhase::Ended, point);
        assert!(area.touch_selection.borrow().is_active());
        assert_eq!(area.touch_selection.borrow().menu(), Some(menu));
        assert_eq!(area.touch_selection.borrow().handles(), Some(handles));

        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let session = session(&tree);
        let collapsed = Utf16Selection::new(12, 12);
        let events = [
            command_event(
                session,
                1,
                TextInputOp::SetSelection {
                    selection: collapsed,
                },
                shadow("uno dos tres", collapsed.anchor, collapsed.caret),
            ),
            command_event(
                session,
                2,
                TextInputOp::SetComposingRegion {
                    range: Utf16Range::new(0, 3),
                },
                shadow_composing(
                    "uno dos tres",
                    collapsed.anchor,
                    collapsed.caret,
                    Some(Utf16Range::new(0, 3)),
                ),
            ),
            command_event(
                session,
                3,
                TextInputOp::FinishComposing,
                shadow("uno dos tres", collapsed.anchor, collapsed.caret),
            ),
            command_event(
                session,
                4,
                TextInputOp::SetComposingText {
                    text: String::new(),
                },
                shadow("uno dos tres", collapsed.anchor, collapsed.caret),
            ),
        ];
        for event in events {
            assert_eq!(
                tree.apply_text_input(&event),
                Disposition::Applied {
                    repaint: false,
                    text_changed: false,
                },
                "un comando de estado IME conserva el gesto activo"
            );
            assert_eq!(area.state().borrow().selection(), Some(word));
            assert!(tree.contains(menu.root));
            assert!(tree.contains(handles.start) && tree.contains(handles.end));
            assert_eq!(area.touch_selection.borrow().menu(), Some(menu));
            assert_eq!(area.touch_selection.borrow().handles(), Some(handles));
            assert!(area.touch_selection.borrow().is_active());
            assert_eq!(changes.get(), 0, "no hay on_change");
        }
        let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
        assert_eq!(snapshot.ack_seq, 4, "el ack avanza sin reaplicar");
        assert_eq!(
            snapshot.editor.selection,
            Utf16Selection::new(
                u32::try_from(word.0).expect("índice host"),
                u32::try_from(word.1).expect("índice host"),
            )
        );
    }

    /// D5 (gesto activo). Tras TRES arrastres de tirador la UI sigue viva; un
    /// comando de estado IME no la cierra ni pisa la selección, y un
    /// `CommitText` real sí desactiva y aplica.
    #[test]
    fn state_only_ime_after_three_handle_drags_preserves_selection_and_handles() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        let line = layout.line_bounds(0).expect("línea 0");
        let start_point = {
            // Dentro de "dos" (char 4 = 'd').
            let caret = layout.caret_rect(4);
            window_point(
                &tree,
                &area,
                [caret.x + 1.0, line.rect.y + line.rect.height * 0.5],
            )
        };
        area.start_touch_selection(&mut tree, start_point);
        let handles = area.touch_selection.borrow().handles().expect("handles");
        assert!(area.touch_selection.borrow().menu().is_some());
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let session = session(&tree);
        let drag = |phase: DragPhase, position: [f32; 2]| DragInfo {
            phase,
            position,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };

        for index in [12_usize, 8, 10] {
            let caret = layout.caret_rect(index);
            let target = window_point(
                &tree,
                &area,
                [caret.x + 1.0, line.rect.y + line.rect.height * 0.5],
            );
            area.handle_touch_drag(
                &mut tree,
                HandleKind::End,
                &drag(DragPhase::Started, start_point),
            );
            area.handle_touch_drag(&mut tree, HandleKind::End, &drag(DragPhase::Moved, target));
            area.handle_touch_drag(&mut tree, HandleKind::End, &drag(DragPhase::Ended, target));
            assert_eq!(
                area.touch_selection.borrow().handles(),
                Some(handles),
                "los ids de tiradores se conservan entre drags"
            );
            assert!(area.touch_selection.borrow().is_active());
        }
        let selection = area
            .state()
            .borrow()
            .selection()
            .expect("el drag deja selección");
        let menu = area
            .touch_selection
            .borrow()
            .menu()
            .expect("menú reabierto");
        assert!(tree.contains(menu.root));

        let collapsed = Utf16Selection::new(12, 12);
        assert_eq!(
            tree.apply_text_input(&command_event(
                session,
                1,
                TextInputOp::SetSelection {
                    selection: collapsed,
                },
                shadow("uno dos tres", collapsed.anchor, collapsed.caret),
            )),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            },
            "el estado IME no cierra tres drags"
        );
        assert_eq!(area.state().borrow().selection(), Some(selection));
        assert_eq!(area.touch_selection.borrow().menu(), Some(menu));
        assert_eq!(area.touch_selection.borrow().handles(), Some(handles));
        assert!(area.touch_selection.borrow().is_active());
        assert_eq!(changes.get(), 0);

        let chars: Vec<char> = "uno dos tres".chars().collect();
        let mut expected = String::new();
        expected.extend(chars[..selection.0].iter());
        expected.push('X');
        expected.extend(chars[selection.1..].iter());
        let caret = u32::try_from(selection.0 + 1).expect("índice host");
        assert_eq!(
            tree.apply_text_input(&command_event(
                session,
                2,
                TextInputOp::CommitText {
                    text: "X".to_string(),
                },
                shadow(&expected, caret, caret),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            },
            "un commit real sí desactiva y aplica"
        );
        assert_eq!(area.text(), expected);
        assert_eq!(changes.get(), 1);
        assert!(!area.touch_selection.borrow().is_active());
        assert!(area.touch_selection.borrow().handles().is_none());
        assert!(area.touch_selection.borrow().menu().is_none());
    }

    /// 9h2. `ImeEvent::Disabled` cancela la composición y publica snapshot,
    ///      pero NO desactiva la UI táctil ni la intención de IME del gesto:
    ///      selección, menú y tiradores sobreviven; `on_change` no corre.
    #[test]
    fn disabled_ime_preserves_menu_and_handles_while_cancelling_preedit() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };
        area.start_touch_selection(&mut tree, point);
        let menu = area.touch_selection.borrow().menu().expect("menú abierto");
        let handles = area.touch_selection.borrow().handles().expect("handles");
        let selection = area.state().borrow().selection().expect("selección");
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "el gesto conserva la intención de IME activa"
        );
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        // La composición pudo quedar registrada antes del Disabled; el evento
        // posterior debe limpiarla sin destruir el menú.
        area.state().borrow_mut().set_preedit("ñ".to_string(), None);
        area.sync_visuals(&mut tree);
        assert!(area.state().borrow().preedit().is_some());

        assert!(area.handle_ime_event(&mut tree, &ImeEvent::Disabled));
        assert!(
            area.state().borrow().preedit().is_none(),
            "preedit cancelado"
        );
        assert_eq!(
            area.state().borrow().selection(),
            Some(selection),
            "la selección táctil se conserva"
        );
        assert_eq!(area.touch_selection.borrow().menu(), Some(menu));
        assert_eq!(area.touch_selection.borrow().handles(), Some(handles));
        assert!(tree.contains(menu.root));
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "el Disabled no reescribe la intención del gesto"
        );
        assert_eq!(changes.get(), 0, "cancelar composición no cambia el texto");
        let snapshot = tree
            .text_input_snapshot()
            .expect("snapshot publicado del protocolo");
        assert_eq!(snapshot.editor.composing, None);
    }

    /// 9. Un id desmontado no provoca pánicos ni muta el estado huérfano:
    ///    todos los métodos con árbol llevan guard `contains`.
    #[test]
    fn stale_widget_operations_are_silent_noops() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let id = area.widget();
        tree.remove(id);
        assert!(!tree.contains(id));

        area.set_value(&mut tree, "x");
        area.focus(&mut tree);
        area.sync_visuals(&mut tree);
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        assert_eq!(
            area.height_mode(),
            TextAreaHeightMode::Fixed,
            "el setter es no-op tras el dismount (no muta el modo huérfano)"
        );
        assert!(!area.handle_ime_event(&mut tree, &ImeEvent::Commit("x".to_string())));
        assert_eq!(area.text(), "", "el estado no se muta tras el dismount");
    }

    // ------------------------------------------------------------------
    // W1: menú nativo neutral (presenter falso)
    // ------------------------------------------------------------------

    #[test]
    fn open_context_menu_area_attach_false_preserves_caret_selection_and_ime() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        area.state().borrow_mut().set_selection(0, 3);
        area.sync_visuals(&mut tree);
        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None);
        let selection_before = area.state().borrow().selection();
        let cursor_before = area.state().borrow().cursor();

        assert!(area.open_context_menu(&mut tree, [40.0, 12.0], false, true));
        assert_eq!(area.state().borrow().selection(), selection_before);
        assert_eq!(area.state().borrow().cursor(), cursor_before);
        assert_eq!(tree.focused(), None, "preserve_ime no mueve foco");
        assert_eq!(tree.ime_active(), None, "IME exacto se conserva apagado");
        assert!(area.touch_selection.borrow().handles().is_none());
        assert!(area.touch_selection.borrow().native_token().is_some());
    }

    // ------------------------------------------------------------------
    // U6a: el slot `set_on_*` del consumidor convive con el listener
    // INTERNAL del editor (misma política que Click: corren todas las capas).
    // ------------------------------------------------------------------

    #[test]
    fn gesture_1d_text_area_long_press_slot_keeps_selection() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);

        let layout = area_layout(&mut tree, &area);
        let local = line_point(&layout, 0, 5.0);
        let index = layout.index_at_point(local[0], local[1]);
        let expected = word_selection(text, index).expect("palabra bajo el dedo");
        let point = window_point(&tree, &area, local);

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_long_press(
            area.widget(),
            Box::new(move |_tree: &mut WidgetTree, _info: &LongPressInfo| {
                sink.set(sink.get() + 1);
            }),
        );

        long_press(&mut tree, &area, LongPressPhase::Started, point);

        assert_eq!(
            area.state().borrow().selection(),
            Some(expected),
            "el long press interno sigue seleccionando su palabra"
        );
        assert_eq!(
            calls.get(),
            1,
            "el slot del consumidor también corre una vez"
        );
    }

    #[test]
    fn gesture_1d_text_area_double_tap_slot_keeps_selection() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);

        let layout = area_layout(&mut tree, &area);
        let local = line_point(&layout, 0, 5.0);
        let index = layout.index_at_point(local[0], local[1]);
        let expected = word_selection(text, index).expect("palabra bajo el dedo");
        let point = window_point(&tree, &area, local);

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_double_tap(
            area.widget(),
            Box::new(move |_tree: &mut WidgetTree, _info: &DoubleTapInfo| {
                sink.set(sink.get() + 1);
            }),
        );

        double_tap(&mut tree, &area, point);

        assert_eq!(
            area.state().borrow().selection(),
            Some(expected),
            "el doble tap interno sigue seleccionando su palabra"
        );
        assert_eq!(
            calls.get(),
            1,
            "el slot del consumidor también corre una vez"
        );
    }

    #[test]
    fn gesture_1d_text_area_context_menu_slot_opens_menu() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        area.state().borrow_mut().set_selection(0, 3);
        area.sync_visuals(&mut tree);
        tree.set_focus(None);
        let selection_before = area.state().borrow().selection();

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_context_menu(
            area.widget(),
            Box::new(
                move |_tree: &mut WidgetTree, _id: WidgetId, _pos: [f32; 2]| {
                    sink.set(sink.get() + 1);
                },
            ),
        );

        assert!(tree.try_invoke_on_context_menu(area.widget(), [40.0, 12.0]));
        assert_eq!(
            area.state().borrow().selection(),
            selection_before,
            "el menú interno se abre sin mover la selección"
        );
        assert!(
            area.touch_selection.borrow().native_token().is_some(),
            "el menú contextual se abrió"
        );
        assert_eq!(
            calls.get(),
            1,
            "el slot del consumidor también corre una vez"
        );
    }

    #[test]
    fn gesture_1d_text_area_drag_slot_keeps_selection() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "aaa\nbbb");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let layout = area_layout(&mut tree, &area);
        let first = layout.line_bounds(0).expect("línea 0");
        let second = layout.line_bounds(1).expect("línea 1");
        let press_local = [2.0, first.rect.y + first.rect.height * 0.5];
        let target_local = [2.0, second.rect.y + second.rect.height * 0.5];
        let (start_index, _) = layout.index_at_point_with_affinity(press_local[0], press_local[1]);
        let (end_index, _) = layout.index_at_point_with_affinity(target_local[0], target_local[1]);
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        let press = [origin[0] + press_local[0], origin[1] + press_local[1]];
        let target = [origin[0] + target_local[0], origin[1] + target_local[1]];
        let total = [target[0] - press[0], target[1] - press[1]];

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_drag(
            area.widget(),
            Box::new(move |_tree: &mut WidgetTree, _info: &DragInfo| {
                sink.set(sink.get() + 1);
            }),
        );

        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Started, press, [0.0, 0.0]),
        );
        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Moved, target, total),
        );

        assert_eq!(
            area.state().borrow().selection(),
            Some((start_index, end_index)),
            "el arrastre interno sigue seleccionando el rango"
        );
        assert_eq!(
            calls.get(),
            2,
            "el slot del consumidor corre una vez por fase"
        );
    }

    #[test]
    fn gesture_1d_text_area_touch_drag_slot_keeps_handle_selection() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "aaa\nbbb");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        area.state().borrow_mut().set_selection(0, 1);
        assert!(area.begin_touch_selection());
        area.attach_touch_handles(&mut tree);
        let handles = area.touch_selection.borrow().handles().expect("handles");

        let layout = area_layout(&mut tree, &area);
        let second = layout.line_bounds(1).expect("línea 1");
        let target_local = [2.0, second.rect.y + second.rect.height * 0.5];
        let (target_index, _) =
            layout.index_at_point_with_affinity(target_local[0], target_local[1]);
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        let target = [origin[0] + target_local[0], origin[1] + target_local[1]];

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_touch_drag(
            handles.start,
            Box::new(move |_tree: &mut WidgetTree, _info: &DragInfo| {
                sink.set(sink.get() + 1);
            }),
        );

        tree.invoke_on_touch_drag(
            handles.start,
            &mouse_drag_info(DragPhase::Started, target, [0.0, 0.0]),
        );
        tree.invoke_on_touch_drag(
            handles.start,
            &mouse_drag_info(DragPhase::Moved, target, [0.0, 0.0]),
        );

        assert_eq!(
            area.state().borrow().selection(),
            Some((1, target_index)),
            "el drag del tirador sigue moviendo la selección"
        );
        assert_eq!(
            calls.get(),
            2,
            "el slot del consumidor corre una vez por fase"
        );
    }

    #[test]
    fn gesture_1d_text_area_touch_drag_internal_does_not_accumulate() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "aaa\nbbb");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        area.state().borrow_mut().set_selection(0, 1);
        assert!(area.begin_touch_selection());
        area.attach_touch_handles(&mut tree);

        let count_all = |tree: &WidgetTree, area: &TextArea| {
            let handles = area.touch_selection.borrow().handles().expect("handles");
            [
                handles.start,
                handles.end,
                handles.touch_start.expect("pad start"),
                handles.touch_end.expect("pad end"),
            ]
            .map(|id| tree.listener_count(id, crate::listeners::EventKind::TouchDrag))
        };

        assert_eq!(
            count_all(&tree, &area),
            [1, 1, 1, 1],
            "un listener interno por nodo de tirador"
        );

        for _ in 0..3 {
            area.attach_touch_handles(&mut tree);
        }
        assert_eq!(
            count_all(&tree, &area),
            [1, 1, 1, 1],
            "reattach no acumula listeners internos"
        );

        for _ in 0..3 {
            area.set_editable(&mut tree, false);
            area.set_enabled(&mut tree, false);
            area.set_enabled(&mut tree, true);
            area.set_editable(&mut tree, true);
        }
        area.attach_touch_handles(&mut tree);
        assert_eq!(
            count_all(&tree, &area),
            [1, 1, 1, 1],
            "estado editable/enabled no acumula listeners internos"
        );
    }

    #[test]
    fn area_empty_mask_long_press_cleans_gesture_without_handles_or_watcher() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        dispatch(&mut tree, root);
        assert!(area.menu_mask().is_empty());
        let hooks_before = tree.post_layout_hook_count();

        area.start_touch_selection(&mut tree, [12.0, 10.0]);
        let selection = area.touch_selection.borrow();
        assert!(!selection.is_active(), "mask0 no deja gesto activo");
        assert!(selection.menu().is_none());
        assert!(selection.watcher().is_none());
        assert!(selection.handles().is_none());
        assert_eq!(
            tree.post_layout_hook_count(),
            hooks_before,
            "mask0 no añade hooks de watcher"
        );
    }

    #[test]
    fn area_context_fallback_menu_is_mask_limited() {
        let _guard = install_fake(FakeShowMode::Unavailable);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        area.state().borrow_mut().set_selection(0, 3);
        area.sync_visuals(&mut tree);
        assert!(area.open_context_menu(&mut tree, [40.0, 12.0], false, true));
        let menu = area.touch_selection.borrow().menu().expect("fallback");
        let labels: Vec<String> = tree
            .children(menu.root)
            .iter()
            .map(|item| {
                let label = tree.children(*item)[0];
                match tree.paint(label) {
                    Paint::Text { content, .. } => content.clone(),
                    other => panic!("label no texto: {other:?}"),
                }
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                "Copiar".to_string(),
                "Cortar".to_string(),
                "Seleccionar todo".to_string()
            ],
            "sin clipboard no hay Paste"
        );
        assert!(menu.items[0].is_some());
        assert!(menu.items[1].is_some());
        assert!(menu.items[2].is_none(), "Paste ausente");
        assert!(menu.items[3].is_some());
    }

    #[test]
    fn native_rect_is_finite_for_multiline_selection() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(
            &mut tree,
            "uno dos tres\ncuatro cinco seis\nsiete ocho nueve",
        );
        dispatch(&mut tree, root);
        let len = area.text().chars().count();
        area.state().borrow_mut().set_selection(0, len);

        let rect = area
            .selection_menu_rect(&mut tree)
            .expect("layout disponible");
        assert!(rect.x.is_finite() && rect.y.is_finite());
        assert!(rect.width.is_finite() && rect.height.is_finite());
        assert!(rect.width > 0.0);
        assert!(
            rect.height > area.visuals.font_size.get(),
            "la unión multilínea cubre más de una línea"
        );
    }

    #[test]
    fn native_long_press_defers_show_until_ended_but_keeps_handles() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };

        long_press(&mut tree, &area, LongPressPhase::Started, point);
        assert!(area.state().borrow().selection().is_some());
        assert_eq!(
            tree.ime_active(),
            None,
            "el gesto conserva el IME inactivo del fixture"
        );
        assert_eq!(
            guard.fake().borrow().shows.len(),
            0,
            "Started no abre el ActionMode nativo"
        );
        assert!(
            area.touch_selection.borrow().native_token().is_none(),
            "sin sesión nativa todavía"
        );
        assert!(
            area.touch_selection.borrow().menu().is_none(),
            "con presenter no se monta el menú custom"
        );
        let (pending, flags, handles) = {
            let selection = area.touch_selection.borrow();
            (
                *selection
                    .pending_long_press()
                    .expect("pending D0 del long press"),
                selection.menu_flags(),
                selection.handles().expect("tiradores conservados"),
            )
        };
        assert_eq!(pending.branch, PendingLongPressBranch::Word);
        assert_eq!(pending.start_position, point);
        assert_eq!(pending.ime_intent, Some(None));
        assert_eq!(flags, (true, true), "flags del flujo diferido");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(
            tree.children(root).len(),
            1,
            "sin menú/watcher en Started; solo el contenedor"
        );
        assert!(
            selection_gesture_pending(&tree),
            "D4: el Started diferido registra el gesto"
        );

        long_press(&mut tree, &area, LongPressPhase::Ended, point);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "Ended abre el ActionMode exactamente una vez"
        );
        assert!(
            !selection_gesture_pending(&tree),
            "D4: Ended consume el pending"
        );
        let selection = area.touch_selection.borrow();
        assert!(
            selection.pending_long_press().is_none(),
            "pending consumido"
        );
        assert!(selection.native_token().is_some(), "sesión nativa abierta");
        assert!(selection.menu().is_none(), "sin menú custom");
        drop(selection);
        assert_eq!(tree.ime_active(), None, "IME inactivo sigue inactivo");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(
            tree.children(root).len(),
            2,
            "contenedor + watcher; sin widgets de menú custom"
        );
    }

    /// D2: un `Moved` multilínea conserva el pending y el `Ended` recalcula el
    /// rect de la sesión nativa desde la selección FINAL (no desde `Started`).
    #[test]
    fn native_long_press_moved_preserves_pending_and_ended_uses_final_rect() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres\ncuatro cinco seis";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);
        let layout = area_layout(&mut tree, &area);
        let start_local = line_point(&layout, 0, 5.0);
        let target_local = line_point(&layout, 1, 5.0);
        let start_index = layout.index_at_point(start_local[0], start_local[1]);
        let target_index = layout.index_at_point(target_local[0], target_local[1]);
        let base = word_selection(text, start_index).expect("palabra inicial");
        let start_point = window_point(&tree, &area, start_local);
        let target_point = window_point(&tree, &area, target_local);

        long_press(&mut tree, &area, LongPressPhase::Started, start_point);
        assert_eq!(guard.fake().borrow().shows.len(), 0);
        assert!(area.touch_selection.borrow().pending_long_press().is_some());

        long_press(&mut tree, &area, LongPressPhase::Moved, target_point);
        assert_eq!(guard.fake().borrow().shows.len(), 0, "Moved no muestra");
        assert_eq!(
            area.touch_selection
                .borrow()
                .pending_long_press()
                .map(|pending| pending.branch),
            Some(PendingLongPressBranch::Word),
            "Moved conserva el pending"
        );
        assert_eq!(
            area.state().borrow().selection(),
            Some((base.0, target_index)),
            "la selección final usa el ancla de la palabra inicial"
        );
        let expected_rect = area
            .selection_menu_rect(&mut tree)
            .expect("rect de la selección final");

        long_press(&mut tree, &area, LongPressPhase::Ended, target_point);
        let fake_cell = guard.fake();
        let fake = fake_cell.borrow();
        assert_eq!(fake.shows.len(), 1, "Ended abre una vez");
        assert_eq!(
            fake.shows[0].rect, expected_rect,
            "el rect nativo se recalcula desde la selección final"
        );
        drop(fake);
        assert!(area.touch_selection.borrow().pending_long_press().is_none());
    }

    /// D2: `Cancelled` descarta el pending sin mostrar nada; contrato táctil
    /// actual (deselecciona, limpia tiradores y publica sin `on_change`).
    #[test]
    fn native_long_press_cancelled_never_shows_and_clears_pending() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };

        long_press(&mut tree, &area, LongPressPhase::Started, point);
        assert_eq!(guard.fake().borrow().shows.len(), 0);
        assert!(area.touch_selection.borrow().pending_long_press().is_some());
        assert!(
            selection_gesture_pending(&tree),
            "D4: Started diferido registra el gesto"
        );

        long_press(&mut tree, &area, LongPressPhase::Cancelled, point);
        assert!(
            !selection_gesture_pending(&tree),
            "D4: Cancelled descarta la protección"
        );
        assert_eq!(guard.fake().borrow().shows.len(), 0, "Cancelled no muestra");
        let selection = area.touch_selection.borrow();
        assert!(!selection.is_active());
        assert!(selection.pending_long_press().is_none());
        assert!(selection.menu().is_none());
        assert!(selection.native_token().is_none());
        assert!(selection.handles().is_none());
        drop(selection);
        assert_eq!(area.state().borrow().selection(), None);
        assert_eq!(tree.ime_active(), None);
    }

    /// D2: la rama junto al caret difiere el show, conserva caret/`None`, no
    /// adjunta tiradores y usa `start_position` + intención de IME exactas.
    #[test]
    fn native_caret_long_press_uses_start_position_and_ended_shows_once() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno\ndos\ntres");
        area.state().borrow_mut().set_cursor_at_char(12);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        let point = caret_window_point(&mut tree, &area);

        long_press(&mut tree, &area, LongPressPhase::Started, point);
        assert_eq!(guard.fake().borrow().shows.len(), 0);
        assert_eq!(area.state().borrow().cursor(), 12);
        assert_eq!(area.state().borrow().selection(), None);
        let (pending, handles, flags) = {
            let selection = area.touch_selection.borrow();
            (
                *selection
                    .pending_long_press()
                    .expect("pending de la rama caret"),
                selection.handles(),
                selection.menu_flags(),
            )
        };
        assert_eq!(pending.branch, PendingLongPressBranch::Caret);
        assert_eq!(pending.start_position, point);
        assert_eq!(pending.ime_intent, Some(None));
        assert!(handles.is_none(), "la rama caret no crea tiradores");
        assert_eq!(
            flags,
            (false, true),
            "la rama caret no adjunta tiradores ni cambia preserve_ime"
        );
        assert!(
            selection_gesture_pending(&tree),
            "D4: la rama caret registra el gesto diferido"
        );
        let expected_rect = area
            .selection_menu_rect(&mut tree)
            .expect("rect del caret colapsado");

        long_press(
            &mut tree,
            &area,
            LongPressPhase::Ended,
            [point[0] + 40.0, point[1]],
        );
        assert!(
            !selection_gesture_pending(&tree),
            "D4: Ended consumió el pending"
        );
        let fake_cell = guard.fake();
        let fake = fake_cell.borrow();
        assert_eq!(fake.shows.len(), 1, "Ended abre el ActionMode del caret");
        assert_eq!(fake.shows[0].rect, expected_rect);
        drop(fake);
        let selection = area.touch_selection.borrow();
        assert!(selection.pending_long_press().is_none());
        assert!(selection.native_token().is_some());
        drop(selection);
        assert_eq!(area.state().borrow().cursor(), 12, "el caret no se mueve");
        assert_eq!(area.state().borrow().selection(), None);
        assert_eq!(tree.ime_active(), None);
    }

    /// D2 robustez: sin geometría final, el `Ended` diferido de palabra usa
    /// `pending.start_position` (posición below) como rect point y solicita
    /// exactamente un `show` sin perder máscara/selección/IME.
    #[test]
    fn native_deferred_word_ended_without_layout_uses_start_position_for_one_show() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.state().borrow_mut().insert_str("uno dos tres");
        // Sin `dispatch`: no hay layout, así que la geometría final es `None`.
        let start = [31.0, 19.0];
        assert!(area.touch_selection.borrow_mut().begin(area.ids.container));
        {
            let mut selection = area.touch_selection.borrow_mut();
            selection.set_menu_flags(true, true);
            selection.set_pending_long_press(PendingLongPress {
                start_position: start,
                ime_intent: Some(None),
                branch: PendingLongPressBranch::Word,
            });
        }
        register_pending_selection_gesture(&tree, area.ids.container, &area.touch_selection);

        area.finish_pending_long_press(&mut tree);

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(
            shows.len(),
            1,
            "sin geometría, el Ended diferido intenta un único show"
        );
        assert_eq!(
            shows[0].rect,
            SelectionMenuRect::point(menu_position_below(start)),
            "el rect fallback nace de pending.start_position"
        );
        assert!(
            shows[0].mask.contains(SelectionAction::SelectAll),
            "la máscara se mantiene con la selección/modelo vivos"
        );
        assert!(
            !selection_gesture_pending(&tree),
            "el pending se consume aunque falte geometría"
        );
    }

    /// D2: ciclos encadenados de long press muestran una sola vez por `Ended`
    /// y consumen su pending sin arrastrar estado al gesto siguiente.
    #[test]
    fn native_long_press_chained_cycles_show_once_each() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };

        for expected in 1..=2 {
            long_press(&mut tree, &area, LongPressPhase::Started, point);
            assert_eq!(
                guard.fake().borrow().shows.len(),
                expected - 1,
                "Started no muestra en el ciclo {expected}"
            );
            assert!(area.touch_selection.borrow().pending_long_press().is_some());
            long_press(&mut tree, &area, LongPressPhase::Ended, point);
            assert_eq!(
                guard.fake().borrow().shows.len(),
                expected,
                "Ended muestra una vez en el ciclo {expected}"
            );
            let selection = area.touch_selection.borrow();
            assert!(selection.pending_long_press().is_none());
            assert!(selection.menu().is_none());
            drop(selection);
        }
    }

    /// 9d3. Presenter nativo: `Action` y `Dismiss` conservan la intención de
    ///      IME activa exacta del long press de palabra (no la reescriben).
    #[test]
    fn native_action_and_dismiss_preserve_active_ime_intent() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        area.state().borrow_mut().set_cursor_at_char(0);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        let point = {
            let layout = area_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            let local = [
                layout.caret_rect(9).x + 1.0,
                line.rect.y + line.rect.height * 0.5,
            ];
            window_point(&tree, &area, local)
        };

        area.start_touch_selection(&mut tree, point);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            0,
            "Started difiere el ActionMode"
        );
        assert_eq!(
            area.touch_selection
                .borrow()
                .pending_long_press()
                .expect("pending D0")
                .ime_intent,
            Some(Some(area.widget())),
            "el pending captura la intención de IME activa EXACTA"
        );
        long_press(&mut tree, &area, LongPressPhase::Ended, point);
        let token = area
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa");
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "la apertura nativa conserva la intención activa"
        );

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Copy,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "Action conserva la intención de IME activa"
        );
        assert_eq!(area.text(), "uno dos tres", "Copy no edita");
        assert!(area.touch_selection.borrow().menu().is_none());
        assert!(area.touch_selection.borrow().handles().is_none());

        // Cierre sin acción: Dismiss tampoco apaga el teclado.
        area.start_touch_selection(&mut tree, point);
        long_press(&mut tree, &area, LongPressPhase::Ended, point);
        let token = area
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa reabierta");
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "Dismiss conserva la intención de IME activa"
        );
        assert!(area.touch_selection.borrow().menu().is_none());
        assert!(area.touch_selection.borrow().handles().is_none());
    }

    /// CP-1 multilínea: el `Dismiss` del presenter nativo causado por tocar un
    /// tirador conserva el gesto completo (owner, watcher, tiradores/pads,
    /// flags y `active`) y la selección resaltada; el arrastre posterior
    /// `Started`/`Moved`/`Ended` extiende la selección y reabre el ActionMode
    /// UNA sola vez con token nuevo, sin `on_change` espurio.
    ///
    /// Ejercita el fix compartido del pump a través de los handles REALES del
    /// `TextArea` multilínea (no reproduce los unit tests del core).
    #[test]
    fn native_drag_dismiss_keeps_multiline_gesture_and_ended_reopens_once() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = "uno dos tres\ncuatro cinco seis";
        area.set_value(&mut tree, text);
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };
        long_press(&mut tree, &area, LongPressPhase::Started, point);
        long_press(&mut tree, &area, LongPressPhase::Ended, point);

        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        let first_token = area
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa tras el long press");
        let handles = area.touch_selection.borrow().handles().expect("tiradores");
        let touch_start = handles.touch_start.expect("pad inicial");
        let touch_end = handles.touch_end.expect("pad final");
        let watcher = area.touch_selection.borrow().watcher().expect("watcher");
        let selection_before = area
            .state()
            .borrow()
            .selection()
            .expect("palabra seleccionada");
        let shows_after_press = guard.fake().borrow().shows.len();
        let hides_before = guard.fake().borrow().hides;
        assert_eq!(shows_after_press, 1, "el Ended abrió el ActionMode");
        assert!(
            painted_selection_count(&tree, &area) > 0,
            "el long press pinta la selección"
        );

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: first_token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(77),
            Some(touch_end)
        ));

        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_press,
            "el Dismiss del tirador no reabre el ActionMode"
        );
        assert_eq!(
            guard.fake().borrow().hides,
            hides_before + 1,
            "el Dismiss oculta el presenter una vez para liberar su sesión"
        );
        {
            let selection = area.touch_selection.borrow();
            assert!(selection.is_active(), "el gesto sigue vivo para el drag");
            assert_eq!(selection.owner(), Some(area.widget()));
            assert_eq!(selection.handles(), Some(handles), "pareja intacta");
            assert!(
                selection.native_token().is_none(),
                "solo se cierra la sesión nativa"
            );
            assert_eq!(selection.menu_flags(), (true, true));
            assert!(selection.dragging().is_none());
        }
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(tree.contains(touch_start));
        assert!(tree.contains(touch_end));
        assert!(tree.contains(watcher), "el watcher se conserva en el drag");
        assert_eq!(area.state().borrow().selection(), Some(selection_before));
        assert!(
            painted_selection_count(&tree, &area) > 0,
            "la selección sigue resaltada tras el Dismiss"
        );
        for id in [handles.start, handles.end, touch_start, touch_end] {
            assert!(tree.contains(id), "id de tirador/pad vivo tras el Dismiss");
            assert_eq!(
                tree.style(id).display,
                crate::taffy::Display::Flex,
                "tirador/pad visible tras el Dismiss"
            );
        }

        // Arrastre desde el extremo final: `Moved` extiende la selección.
        let layout = area_layout(&mut tree, &area);
        let target_local = line_point(&layout, 1, 5.0);
        let target_index = layout.index_at_point(target_local[0], target_local[1]);
        assert!(
            target_index > selection_before.1,
            "el fixture extiende la selección hacia delante"
        );
        let target = window_point(&tree, &area, target_local);
        let drag = |phase: DragPhase, position: [f32; 2]| DragInfo {
            phase,
            position,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };

        area.handle_touch_drag(&mut tree, HandleKind::End, &drag(DragPhase::Started, point));
        assert_eq!(
            area.touch_selection.borrow().dragging(),
            Some(HandleKind::End),
            "Started marca el tirador activo"
        );
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_press,
            "Started no reabre el ActionMode"
        );

        area.handle_touch_drag(&mut tree, HandleKind::End, &drag(DragPhase::Moved, target));
        assert_eq!(
            area.state().borrow().selection(),
            Some((selection_before.0, target_index)),
            "Moved extiende desde el ancla fija de la palabra"
        );
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_press,
            "Moved no muestra"
        );

        area.handle_touch_drag(&mut tree, HandleKind::End, &drag(DragPhase::Ended, target));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_press + 1,
            "Ended reabre el ActionMode exactamente una vez"
        );
        let second_token = area
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa reabierta");
        assert_ne!(
            second_token, first_token,
            "la reapertura usa un token nuevo"
        );
        {
            let selection = area.touch_selection.borrow();
            assert!(selection.is_active(), "el gesto sigue activo tras Ended");
            assert_eq!(selection.handles(), Some(handles), "tiradores conservados");
            assert!(
                selection.dragging().is_none(),
                "dragging limpio al terminar"
            );
            assert!(
                selection.base_selection().is_none(),
                "base del arrastre limpia al terminar"
            );
            assert!(selection.pending_long_press().is_none());
        }
        assert_eq!(
            area.state().borrow().selection(),
            Some((selection_before.0, target_index)),
            "Ended conserva la selección final"
        );
        assert!(
            painted_selection_count(&tree, &area) > 0,
            "la selección final sigue resaltada"
        );
        for id in [handles.start, handles.end, touch_start, touch_end] {
            assert!(tree.contains(id), "id de tirador/pad vivo tras Ended");
            assert_eq!(
                tree.style(id).display,
                crate::taffy::Display::Flex,
                "tirador/pad visible tras Ended"
            );
        }
        assert_eq!(
            changes.get(),
            0,
            "dismiss y drag de selección no emiten on_change"
        );
    }

    /// CP-1b (tap SIN slop sobre el handle): tocar un pad/tirador cierra el
    /// ActionMode con `Dismiss`, pero el gesto, la selección y sus ids
    /// sobreviven; el `touch_capture_end` REAL de `InputState` (`started =
    /// false`, sin fases de drag) reabre la sesión nativa UNA vez con token
    /// nuevo, conservando tiradores/highlight y sin `on_change` espurio.
    ///
    /// El long press se dirige con el helper determinista del harness; el tap
    /// sobre el pad se envía como `WindowEvent::Touch` y la señal de cierre se
    /// toma de la misma máquina táctil que usa la app (no se construye un
    /// `TouchCaptureEnd` a mano). Limitación del harness: no expone el serial
    /// del gesto de la app, así que el pump recibe `gesture_serial = None`; la
    /// rama `DismissForDrag` no lo usa y la correlación va por widget capturado.
    #[test]
    fn native_drag_dismiss_tap_without_slop_reopens_once_with_new_token() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                width: 600.0,
                ..opts()
            },
        );
        let text = "abcdefghijklmnopqrstuvwxyz";
        area.set_value(&mut tree, text);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);
        let press = {
            let layout = area_layout(&mut tree, &area);
            let line = layout.line_bounds(0).expect("línea 0");
            let local = [
                line.rect.x + layout.caret_x(1) + 1.0,
                line.rect.y + line.rect.height * 0.5,
            ];
            window_point(&tree, &area, local)
        };
        long_press(&mut tree, &area, LongPressPhase::Started, press);
        long_press(&mut tree, &area, LongPressPhase::Ended, press);
        // Los tiradores nacen en `Started` y el hook post-layout los coloca;
        // como con un solo compute se lee la colocación previa al hook, se
        // repite el ciclo para que `tree.layout` refleje la geometría final.
        let _ = tree.compute_layout(root, viewport());
        let _ = tree.run_post_layout_hooks();
        let _ = tree.compute_layout(root, viewport());
        let _ = tree.run_post_layout_hooks();

        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));

        let first_token = area
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa tras el long press");
        let handles = area.touch_selection.borrow().handles().expect("tiradores");
        let touch_start = handles.touch_start.expect("pad inicial");
        let touch_end = handles.touch_end.expect("pad final");
        let watcher = area.touch_selection.borrow().watcher().expect("watcher");
        let selection_before = area
            .state()
            .borrow()
            .selection()
            .expect("palabra seleccionada");
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "el long press abrió el ActionMode una vez"
        );
        assert!(
            painted_selection_count(&tree, &area) > 0,
            "el long press pinta la selección"
        );

        // Banda SUPERIOR del pad: estrictamente interior y por encima de los
        // círculos visuales (z mayor), así el hit-test resuelve la caja táctil
        // aunque un círculo cubra su centro.
        let pad_point = {
            let origin = absolute_origin(&tree, touch_end).expect("origen del pad");
            let size = tree.layout(touch_end).expect("layout del pad").size;
            [origin[0] + size.width * 0.5, origin[1] + HANDLE_SIZE * 0.25]
        };
        let drag_target =
            hit_test(&tree, TOUCH_VIEWPORT, pad_point).expect("hit-test del tap sobre el pad");
        assert!(
            drag_target == touch_end || drag_target == handles.end,
            "el tap cae en el extremo final, no en el texto"
        );

        let mut input = InputState::new();
        let now = Instant::now();
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Started,
            77,
            pad_point,
            now,
        );
        assert!(
            input.touch_capture_end().is_none(),
            "el dedo sigue abajo: aún no hay cierre de captura"
        );

        // El presenter nativo cierra el ActionMode porque el dedo tocó el
        // handle; el pump conserva el gesto y deja un pending correlacionado.
        let hides_before = guard.fake().borrow().hides;
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: first_token });
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            Some(drag_target),
            input.touch_capture_end(),
        ));

        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "el Dismiss del tap no reabre el ActionMode"
        );
        assert_eq!(
            guard.fake().borrow().hides,
            hides_before + 1,
            "el Dismiss oculta el presenter una vez para liberar su sesión"
        );
        {
            let selection = area.touch_selection.borrow();
            assert!(selection.is_active(), "el gesto sobrevive al Dismiss");
            assert_eq!(selection.owner(), Some(area.widget()));
            assert_eq!(selection.handles(), Some(handles), "pareja intacta");
            assert!(
                selection.native_token().is_none(),
                "solo se oculta la sesión nativa"
            );
            assert_eq!(selection.menu_flags(), (true, true));
            assert!(
                selection.dragging().is_none(),
                "el tap sin slop no arrancó un drag"
            );
        }
        assert!(tree.contains(watcher), "el watcher se conserva");
        assert_eq!(area.state().borrow().selection(), Some(selection_before));
        assert!(
            painted_selection_count(&tree, &area) > 0,
            "la selección sigue resaltada tras el Dismiss"
        );
        for id in [handles.start, handles.end, touch_start, touch_end] {
            assert!(tree.contains(id), "id de tirador/pad vivo tras el Dismiss");
            assert_eq!(
                tree.style(id).display,
                crate::taffy::Display::Flex,
                "tirador/pad visible tras el Dismiss"
            );
        }

        // Tap sin slop: `Ended` registra el cierre con `started = false` y NO
        // despacha fases de drag, así que el handler nunca observa `Started`.
        send_touch(
            &mut input,
            &mut tree,
            TouchPhase::Ended,
            77,
            pad_point,
            now + Duration::from_millis(16),
        );
        let capture = input
            .touch_capture_end()
            .expect("cierre de captura del tap sin slop");
        assert!(!capture.started, "el tap no superó el slop");
        assert!(
            !capture.cancelled,
            "fue un Ended normal, no una cancelación"
        );
        assert_eq!(
            capture.widget, drag_target,
            "la captura cierra sobre el handle tocado"
        );
        assert!(
            area.touch_selection.borrow().dragging().is_none(),
            "sin fases de drag el handler no marcó dragging"
        );

        // Dedo ya arriba: el pump resuelve el pending con el cierre real.
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            None,
            Some(capture),
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            2,
            "el cierre sin slop reabre EXACTAMENTE una vez"
        );
        let second_token = area
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa reabierta");
        assert_ne!(
            second_token, first_token,
            "la reapertura usa un token nuevo"
        );
        {
            let selection = area.touch_selection.borrow();
            assert!(selection.is_active(), "el gesto sigue activo tras reabrir");
            assert_eq!(selection.handles(), Some(handles), "ids conservados");
            assert!(
                selection.dragging().is_none(),
                "el tap no deja dragging pendiente"
            );
            assert!(selection.pending_long_press().is_none());
        }
        assert_eq!(
            area.state().borrow().selection(),
            Some(selection_before),
            "la reapertura no mueve la selección"
        );
        assert!(
            painted_selection_count(&tree, &area) > 0,
            "highlight vivo tras la reapertura"
        );
        for id in [handles.start, handles.end, touch_start, touch_end] {
            assert!(tree.contains(id), "id de tirador/pad vivo tras reabrir");
            assert_eq!(
                tree.style(id).display,
                crate::taffy::Display::Flex,
                "tirador/pad visible tras reabrir"
            );
        }

        // La misma señal repetida ya no reabre otra vez.
        assert!(!poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            None,
            Some(capture),
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            2,
            "una sola reapertura por cierre de captura"
        );
        assert_eq!(changes.get(), 0, "tap y Dismiss no editan ni notifican");
    }

    #[test]
    fn native_show_failed_area_falls_back_once_and_keeps_handles() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };
        area.start_touch_selection(&mut tree, point);
        long_press(&mut tree, &area, LongPressPhase::Ended, point);
        let token = area
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa");
        let handles = area.touch_selection.borrow().handles().expect("tiradores");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(poll_platform_selection_menu(&mut tree));
        let menu = area
            .touch_selection
            .borrow()
            .menu()
            .expect("fallback engine una vez");
        assert!(tree.contains(menu.root));
        assert!(area.touch_selection.borrow().native_token().is_none());
        assert!(tree.contains(handles.start));
        assert_eq!(tree.ime_active(), None);

        // El mismo evento/token ya no vuelve a abrir otro menú.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(!poll_platform_selection_menu(&mut tree));
        assert_eq!(area.touch_selection.borrow().menu(), Some(menu));
    }

    #[test]
    fn touch_handles_sit_below_caret_and_visible_endpoint_escapes_clip() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);
        let point = {
            let layout = area_layout(&mut tree, &area);
            let local = line_point(&layout, 0, 5.0);
            window_point(&tree, &area, local)
        };
        area.start_touch_selection(&mut tree, point);
        dispatch(&mut tree, root);
        let handles = area.touch_selection.borrow().handles().expect("tiradores");
        let layout = area_layout(&mut tree, &area);
        let start_rect = layout.caret_rect_with_affinity(0, layout.default_caret_affinity(0));
        let end_rect = layout.caret_rect_with_affinity(3, CaretAffinity::Upstream);

        for (label, id, caret) in [
            ("inicio", handles.start, start_rect),
            ("fin", handles.end, end_rect),
        ] {
            let origin = handle_origin(&area.visuals, caret);
            let location = tree.layout(id).expect("layout del tirador").location;
            // `WidgetTree::layout` devuelve el layout final con snap a píxel
            // entero: normaliza la expectativa analítica fraccionaria al mismo
            // grid sin relajar la tolerancia (detecta fórmulas incorrectas).
            let expected = [origin[0].round(), origin[1].round()];
            assert!(
                (location.x - expected[0]).abs() <= 1.0e-3,
                "{label}: X centrada (x={}, esperado={})",
                location.x,
                expected[0]
            );
            assert!(
                (location.y - expected[1]).abs() <= 1.0e-3,
                "{label}: top = caret_bottom + HANDLE_TEXT_GAP (y={}, esperado={})",
                location.y,
                expected[1]
            );
            let expected_gap =
                (area.visuals.vertical_padding.get() + caret.y + caret.height + HANDLE_TEXT_GAP)
                    .round();
            assert!(
                (location.y - expected_gap).abs() <= 1.0e-3,
                "{label}: gap exacto del helper"
            );
            assert_eq!(tree.style(id).display, crate::taffy::Display::Flex);
            assert!(
                tree.widget_data(id).scroll_clip_escape(),
                "{label}: el endpoint visible escapa del clip inmediato"
            );
        }
    }

    /// CP-1: una selección de UN carácter cuyo inicio cae en el borde
    /// izquierdo del `content` no debe empujar los pads fuera del owner. El
    /// límite `min_left = 0` los desplaza hacia dentro sin mover los círculos:
    /// ambos centros siguen siendo alcanzables, los anchos son positivos, no
    /// hay solape y el drag desde el pad inicial arranca `HandleKind::Start`.
    #[test]
    fn short_selection_touch_targets_stay_inside_left_edge_and_start_is_reachable() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "abcdefghij");
        area.state().borrow_mut().set_selection(0, 1);
        // Igual que el gesto real: adjunta pads e instala el `on_touch_drag`
        // de cada extremo (círculo + pad) antes del sync de layout.
        area.attach_touch_handles(&mut tree);
        let handles = area.touch_selection.borrow().handles().expect("tiradores");
        let touch_start = handles.touch_start.expect("pad start");
        let touch_end = handles.touch_end.expect("pad end");
        dispatch(&mut tree, root);
        // El hook post-layout coloca los pads DESPUÉS del compute: hace falta
        // un segundo dispatch para que `tree.layout` refleje su geometría final
        // (con un solo compute se lee la colocación previa a la del hook).
        dispatch(&mut tree, root);

        let start_layout = *tree.layout(touch_start).expect("layout del pad start");
        let end_layout = *tree.layout(touch_end).expect("layout del pad end");
        // `WidgetTree::layout` aplica snap a píxel entero: 1 px de tolerancia
        // sobre los bordes teóricos (no se relajan las invariantes).
        const SNAP: f32 = 1.0;
        assert!(
            start_layout.location.x >= -SNAP,
            "el pad inicial no sale por la izquierda (x={})",
            start_layout.location.x
        );
        assert!(
            end_layout.location.x >= -SNAP,
            "el pad final no sale por la izquierda (x={})",
            end_layout.location.x
        );
        let content_layout = tree.layout(area.ids.content).expect("layout del content");
        let content_width = content_layout.size.width;
        for (label, layout) in [("start", start_layout), ("end", end_layout)] {
            assert!(layout.size.width > 0.0, "{label}: ancho positivo");
            // Contrato A1: máximo 48. Los pads cercanos se reparten el span
            // (siempre <= 48) y los amplios conservan los 48 completos.
            assert!(
                layout.size.width <= crate::text_selection::HANDLE_TOUCH_TARGET,
                "{label}: el clamp desplaza, no agranda (w={})",
                layout.size.width
            );
            assert!(
                layout.location.x + layout.size.width <= content_width + SNAP,
                "{label}: dentro del borde derecho (right={}, content={content_width})",
                layout.location.x + layout.size.width
            );
        }
        let start_right = start_layout.location.x + start_layout.size.width;
        assert!(
            start_right <= end_layout.location.x + SNAP,
            "los pads no se solapan (start.right={start_right}, end.x={})",
            end_layout.location.x
        );

        let start_origin = absolute_origin(&tree, touch_start).expect("origen del pad start");
        let end_origin = absolute_origin(&tree, touch_end).expect("origen del pad end");
        // Los círculos son el widget topmost (z-index 9000) y en una selección
        // de UN carácter el del extremo final puede cubrir el CENTRO del pad
        // inicial. Se sondea la banda superior de cada pad —como el test de
        // `TextField`—: si un círculo de `HANDLE_SIZE` alcanza ese centro, su
        // borde superior cae más abajo de `HANDLE_SIZE / 4` desde el borde
        // superior del pad, y ambos extremos comparten renglón. Una sonda a
        // `HANDLE_SIZE / 4` es estrictamente interior y queda por encima de
        // los dos círculos: solo puede resolver al pad sondeado, nunca al ajeno.
        let top_band_probe = |origin: [f32; 2], width: f32| {
            [origin[0] + width * 0.5, origin[1] + HANDLE_SIZE * 0.25]
        };
        let start_probe = top_band_probe(start_origin, start_layout.size.width);
        let end_probe = top_band_probe(end_origin, end_layout.size.width);
        for (label, origin, layout, probe) in [
            ("start", start_origin, start_layout, start_probe),
            ("end", end_origin, end_layout, end_probe),
        ] {
            assert!(
                probe[0] > origin[0] && probe[0] < origin[0] + layout.size.width,
                "{label}: la sonda es estrictamente interior en X (probe={probe:?}, x={}, w={})",
                origin[0],
                layout.size.width
            );
            assert!(
                probe[1] > origin[1] && probe[1] < origin[1] + layout.size.height,
                "{label}: la sonda es estrictamente interior en Y (probe={probe:?}, y={}, h={})",
                origin[1],
                layout.size.height
            );
        }
        let hit_start = crate::input::hit_test(&tree, TOUCH_VIEWPORT, start_probe);
        let hit_end = crate::input::hit_test(&tree, TOUCH_VIEWPORT, end_probe);
        assert!(
            matches!(hit_start, Some(id) if id == handles.start || id == touch_start),
            "el pad inicial es alcanzable fuera del círculo ajeno (hit={hit_start:?})"
        );
        assert!(
            matches!(hit_end, Some(id) if id == handles.end || id == touch_end),
            "el pad final es alcanzable fuera del círculo ajeno (hit={hit_end:?})"
        );
        assert!(!tree.widget_data(touch_start).scroll_clip_escape());
        assert!(!tree.widget_data(touch_end).scroll_clip_escape());

        let started = DragInfo {
            phase: DragPhase::Started,
            position: start_probe,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        };
        tree.invoke_on_touch_drag(touch_start, &started);
        assert_eq!(
            area.touch_selection.borrow().dragging(),
            Some(HandleKind::Start),
            "el drag arranca desde el pad del extremo inicial"
        );
    }

    #[test]
    fn offscreen_touch_endpoint_is_hidden_without_clip_escape() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text: String = (0..14).map(|line| format!("linea {line}\n")).collect();
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);
        // El set_value previo reveló el caret final (viewport al fondo). El
        // fixture fija el viewport al inicio para que el extremo 0 esté
        // visible y el final (14 líneas) quede fuera.
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);
        let len = area.text().chars().count();
        area.state().borrow_mut().set_selection(0, len);
        let handles = area
            .touch_selection
            .borrow_mut()
            .attach_handles(&mut tree, area.ids.content)
            .expect("tiradores bajo content");
        dispatch(&mut tree, root);

        let start_style = tree.style(handles.start).display;
        let end_style = tree.style(handles.end).display;
        assert_eq!(
            start_style,
            crate::taffy::Display::Flex,
            "el caret inicial está en el viewport"
        );
        assert!(
            tree.widget_data(handles.start).scroll_clip_escape(),
            "el endpoint visible escapa"
        );
        assert_eq!(
            end_style,
            crate::taffy::Display::None,
            "el endpoint fuera del viewport no se pinta ni hittea"
        );
        assert!(
            !tree.widget_data(handles.end).scroll_clip_escape(),
            "un endpoint oculto no deja un handle flotante escapado"
        );
    }

    /// S5/H4: con UN tirador eliminado, `sync_touch_handles` sigue actualizando
    /// al superviviente (ocultarlo y limpiar su escape al colapsar/offscreen)
    /// en vez de retornar por el id muerto. Sin pánico.
    #[test]
    fn sync_touch_handles_with_one_dead_handle_updates_survivor() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos tres");
        dispatch(&mut tree, root);

        // Fase 1: colapso de selección con el tirador inicial muerto.
        area.state().borrow_mut().set_selection(0, 3);
        let handles = area
            .touch_selection
            .borrow_mut()
            .attach_handles(&mut tree, area.ids.content)
            .expect("tiradores bajo content");
        dispatch(&mut tree, root);
        assert_eq!(
            tree.style(handles.start).display,
            crate::taffy::Display::Flex,
            "fixture: ambos tiradores visibles"
        );
        assert_eq!(tree.style(handles.end).display, crate::taffy::Display::Flex);

        tree.remove(handles.start);
        area.state().borrow_mut().deselect();
        dispatch(&mut tree, root);
        assert!(tree.contains(handles.end), "el superviviente sigue vivo");
        assert_eq!(
            tree.style(handles.end).display,
            crate::taffy::Display::None,
            "sin selección el superviviente se oculta aunque el otro muriera"
        );
        assert!(
            !tree.widget_data(handles.end).scroll_clip_escape(),
            "el superviviente oculto no conserva el escape"
        );

        // Fase 2: endpoint fuera del viewport con el tirador inicial muerto.
        let text: String = (0..14).map(|line| format!("linea {line}\n")).collect();
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);
        area.state().borrow_mut().set_selection(0, 3);
        let handles = area
            .touch_selection
            .borrow_mut()
            .attach_handles(&mut tree, area.ids.content)
            .expect("tiradores bajo content");
        dispatch(&mut tree, root);
        assert_eq!(
            tree.style(handles.end).display,
            crate::taffy::Display::Flex,
            "fixture: el extremo final empieza visible (primera línea)"
        );
        assert!(tree.widget_data(handles.end).scroll_clip_escape());

        tree.remove(handles.start);
        // Desplaza la primera línea fuera del viewport superior.
        let max = tree.scroll_max(area.widget())[1];
        assert!(max > 0.0, "el texto multilínea debe poder scrollear");
        tree.set_scroll_offset(area.widget(), [0.0, max]);
        dispatch(&mut tree, root);
        assert!(
            tree.contains(handles.end),
            "el superviviente final sigue vivo"
        );
        assert_eq!(
            tree.style(handles.end).display,
            crate::taffy::Display::None,
            "fuera del viewport el superviviente se oculta"
        );
        assert!(
            !tree.widget_data(handles.end).scroll_clip_escape(),
            "fuera del viewport el superviviente no deja escape flotante"
        );
    }

    // ------------------------------------------------------------------
    // W4/ime-area-auto: reveal de selección con teclado virtual visible
    // ------------------------------------------------------------------

    /// Construcción: el margen de revelado se registra en el MISMO widget que
    /// recibe foco/`ime_active` (el contenedor), no en decoraciones.
    #[test]
    fn ime_reveal_margin_registered_on_focus_owner() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        assert_eq!(SELECTION_REVEAL_MARGIN, 37.0);
        assert_eq!(
            tree.ime_reveal_bottom(area.widget()),
            SELECTION_REVEAL_MARGIN,
            "el owner de foco/IME pide el margen de los tiradores"
        );
        for id in [area.ids.content, area.ids.text, area.ids.caret] {
            assert_eq!(
                tree.ime_reveal_bottom(id),
                0.0,
                "las decoraciones no piden margen de revelado"
            );
        }
        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
    }

    /// Con IME visible y selección entre líneas, el reveal interno deja ambos
    /// carets en el viewport y el borde inferior activo + margen; los
    /// tiradores quedan visibles.
    #[test]
    fn ime_visible_selection_reveals_both_endpoints_and_margin() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = (0..20)
            .map(|line| format!("linea {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);
        tree.set_ime_keyboard_inset(200.0);
        assert!(tree.ime_keyboard_visible(), "fixture con teclado visible");
        dispatch(&mut tree, root);

        let layout = area_layout(&mut tree, &area);
        let start_index = layout.line_bounds(5).expect("linea 5").start_char;
        let end_index = layout.line_bounds(7).expect("linea 7").start_char + 2;
        area.state()
            .borrow_mut()
            .set_selection(start_index, end_index);
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);
        area.sync_visuals(&mut tree);
        let handles = area
            .touch_selection
            .borrow_mut()
            .attach_handles(&mut tree, area.ids.content)
            .expect("tiradores bajo content");
        dispatch(&mut tree, root);

        let layout = area_layout(&mut tree, &area);
        let start_rect = layout
            .caret_rect_with_affinity(start_index, layout.default_caret_affinity(start_index));
        let end_rect = layout.caret_rect_with_affinity(end_index, CaretAffinity::Upstream);
        let start_top = area.visuals.vertical_padding.get() + start_rect.y;
        let start_bottom = start_top + caret_height(&area.visuals, start_rect);
        let end_top = area.visuals.vertical_padding.get() + end_rect.y;
        let end_bottom = end_top + caret_height(&area.visuals, end_rect);
        let offset = tree.scroll_offset(area.widget())[1];
        let viewport_height = tree
            .layout(area.widget())
            .expect("layout del viewport")
            .content_box_height();
        assert!(offset > 0.0, "el fixture exige scroll para revelar");
        assert!(
            start_top >= offset - 0.5 && start_bottom <= offset + viewport_height + 0.5,
            "extremo inicial visible (top={start_top}, bottom={start_bottom}, offset={offset})"
        );
        assert!(
            end_top >= offset - 0.5 && end_bottom <= offset + viewport_height + 0.5,
            "extremo final visible (top={end_top}, bottom={end_bottom}, offset={offset})"
        );
        assert!(
            end_bottom + SELECTION_REVEAL_MARGIN <= offset + viewport_height + 0.5,
            "el extremo activo deja el margen de los tiradores dentro del viewport"
        );
        assert_eq!(
            tree.style(handles.start).display,
            crate::taffy::Display::Flex,
            "el tirador inicial queda visible tras el reveal"
        );
        assert_eq!(
            tree.style(handles.end).display,
            crate::taffy::Display::Flex,
            "el tirador final queda visible tras el reveal"
        );
        assert!(tree.widget_data(handles.start).scroll_clip_escape());
        assert!(tree.widget_data(handles.end).scroll_clip_escape());
    }

    /// Con IME visible y sin selección, el caret activo se revela con el mismo
    /// margen inferior (espacio de tirador), no con el mínimo de teclado
    /// cerrado.
    #[test]
    fn ime_visible_caret_reveals_with_selection_margin() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = (0..20)
            .map(|line| format!("linea {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);
        tree.set_ime_keyboard_inset(200.0);
        dispatch(&mut tree, root);
        // Caret en una línea intermedia: hay contenido suficiente debajo para
        // poder dejar el margen completo (en la última línea el clamp al
        // `scroll_max` no puede reservarlo).
        let layout = area_layout(&mut tree, &area);
        let cursor_index = layout.line_bounds(10).expect("linea 10").start_char;
        area.state().borrow_mut().set_cursor_at_char(cursor_index);
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);

        tree.set_focus(Some(area.widget()));
        assert!(area.state().borrow().selection().is_none());
        // El foco arma el reveal, pero mover el caret a su nueva línea ensucia
        // el layout (estilo del caret): el consumo inmediato solo aplica a
        // frames con layout limpio, así que lo consume el hook post-layout.
        assert!(
            area.reveal_pending.get(),
            "el foco arma el reveal del caret"
        );
        dispatch(&mut tree, root);
        assert!(!area.reveal_pending.get(), "el hook consume el reveal");
        let layout = area_layout(&mut tree, &area);
        let cursor = area.state().borrow().cursor();
        let affinity = area.affinity_for(&layout, cursor);
        let caret = layout.caret_rect_with_affinity(cursor, affinity);
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let offset = tree.scroll_offset(area.widget())[1];
        let viewport_height = tree
            .layout(area.widget())
            .expect("layout del viewport")
            .content_box_height();
        assert!(offset > 0.0, "el caret intermedio exige scroll");
        assert!(
            top >= offset - 0.5,
            "el caret activo queda dentro del viewport"
        );
        assert!(
            bottom + SELECTION_REVEAL_MARGIN <= offset + viewport_height + 0.5,
            "el caret deja el margen de los tiradores debajo"
        );
    }

    /// Teclado cerrado: se conserva EXACTAMENTE el reveal previo (margen 2 px
    /// alrededor del caret activo) y una selección larga NO introduce
    /// autoscroll nuevo.
    #[test]
    fn keyboard_closed_keeps_exact_caret_margin_and_ignores_selection() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = (0..20)
            .map(|line| format!("linea {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);
        assert!(!tree.ime_keyboard_visible());

        let layout = area_layout(&mut tree, &area);
        let anchor = layout.line_bounds(19).expect("linea 19").start_char;
        let caret_index = layout.line_bounds(15).expect("linea 15").start_char;
        area.state().borrow_mut().set_selection(anchor, caret_index);
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);

        let layout = area_layout(&mut tree, &area);
        let cursor = area.state().borrow().cursor();
        assert_eq!(cursor, caret_index, "el cursor activo es el extremo menor");
        let affinity = area.affinity_for(&layout, cursor);
        let caret = layout.caret_rect_with_affinity(cursor, affinity);
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let viewport_height = tree
            .layout(area.widget())
            .expect("layout del viewport")
            .content_box_height();
        let max_y = tree.scroll_max(area.widget())[1];
        let margin = 2.0_f32.min(viewport_height * 0.25);
        let mut expected = 0.0_f32;
        if top - margin < expected {
            expected = top - margin;
        } else if bottom + margin > expected + viewport_height {
            expected = bottom + margin - viewport_height;
        }
        expected = expected.max(0.0).min(max_y);
        let offset = tree.scroll_offset(area.widget())[1];
        assert!(
            (offset - expected).abs() <= 0.5,
            "offset exacto baseline (esperado={expected}, real={offset})"
        );

        let anchor_rect = layout.caret_rect_with_affinity(anchor, CaretAffinity::Upstream);
        let anchor_bottom = area.visuals.vertical_padding.get()
            + anchor_rect.y
            + caret_height(&area.visuals, anchor_rect);
        assert!(
            anchor_bottom > offset + viewport_height + 0.5,
            "la selección fuera de vista no autoscrollea con el teclado cerrado"
        );
    }

    /// `Content`: el offset interno sigue `[0, 0]`; un scroller ANCESTRO puede
    /// resolver la caja con el margen registrado (evitación del core).
    #[test]
    fn content_mode_keeps_zero_offset_and_external_scroller_resolves_box() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                padding: Rect {
                    left: length(0.0),
                    right: length(0.0),
                    top: length(16.0),
                    bottom: length(0.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(root, true);
        let _spacer = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: percent(1.0),
                    height: length(380.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        area.set_value(&mut tree, "hola");
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
        tree.set_ime_keyboard_inset(200.0);
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();

        tree.set_focus(Some(area.widget()));
        tree.run_ime_avoidance_post_layout([600.0, 400.0]);
        assert_eq!(
            tree.scroll_offset(area.widget()),
            [0.0, 0.0],
            "Content no tiene scroll interno"
        );
        assert!(
            tree.scroll_offset(root)[1] > 0.0,
            "el scroller ancestro resuelve la caja del foco"
        );
        assert_eq!(
            tree.ime_reveal_bottom(area.widget()),
            SELECTION_REVEAL_MARGIN
        );
    }

    /// Con IME abierto, extender la selección consume el reveal en el acto si
    /// el layout está limpio y lo deja pendiente si está sucio; el hook lo
    /// consume después. No se duplican snapshots ni `on_change`.
    #[test]
    fn ime_visible_selection_change_reveals_now_or_defers_when_dirty() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let changes = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let text = (0..20)
            .map(|line| format!("linea {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);

        // Pre-crecer el pool de selección para que los cambios posteriores no
        // dirtyen layout por creación de widgets.
        area.state().borrow_mut().select_all();
        area.sync_visuals(&mut tree);
        dispatch(&mut tree, root);

        tree.set_ime_keyboard_inset(200.0);
        assert!(tree.ime_keyboard_visible());
        dispatch(&mut tree, root);
        tree.set_focus(Some(area.widget()));
        dispatch(&mut tree, root);
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);

        let layout = area_layout(&mut tree, &area);
        let start_point = {
            let local = line_point(&layout, 1, 5.0);
            window_point(&tree, &area, local)
        };
        area.start_touch_selection(&mut tree, start_point);
        dispatch(&mut tree, root);
        assert!(
            !area.reveal_pending.get(),
            "el hook consume el reveal pendiente del gesto"
        );
        let offset_before = tree.scroll_offset(area.widget())[1];

        let layout = area_layout(&mut tree, &area);
        let moved_point = {
            let local = line_point(&layout, 12, 5.0);
            window_point(&tree, &area, local)
        };
        area.extend_touch_selection(&mut tree, moved_point);
        assert!(
            !area.reveal_pending.get(),
            "layout limpio consume el reveal en el acto"
        );
        let offset_after = tree.scroll_offset(area.widget())[1];
        assert!(
            offset_after > offset_before,
            "la selección extendida se revela con IME visible"
        );
        let layout = area_layout(&mut tree, &area);
        let cursor = area.state().borrow().cursor();
        let affinity = area.affinity_for(&layout, cursor);
        let caret = layout.caret_rect_with_affinity(cursor, affinity);
        let top = area.visuals.vertical_padding.get() + caret.y;
        let bottom = top + caret_height(&area.visuals, caret);
        let viewport_height = tree
            .layout(area.widget())
            .expect("layout del viewport")
            .content_box_height();
        assert!(top >= offset_after - 0.5);
        assert!(bottom + SELECTION_REVEAL_MARGIN <= offset_after + viewport_height + 0.5);

        // Layout sucio: extender deja el reveal pendiente sin mover scroll.
        set_area_width(&mut tree, &area, 180.0);
        assert!(tree.layout_is_dirty(), "fixture: layout sucio");
        let layout = area_layout(&mut tree, &area);
        let dirty_point = {
            let local = line_point(&layout, 13, 5.0);
            window_point(&tree, &area, local)
        };
        let offset_dirty = tree.scroll_offset(area.widget())[1];
        area.extend_touch_selection(&mut tree, dirty_point);
        assert!(
            area.reveal_pending.get(),
            "layout sucio deja el reveal pendiente"
        );
        assert_eq!(
            tree.scroll_offset(area.widget())[1],
            offset_dirty,
            "no se mueve scroll contra layout sucio"
        );
        dispatch(&mut tree, root);
        assert!(!area.reveal_pending.get(), "el hook lo consume");
        assert_eq!(changes.get(), 1, "solo set_value notifica; el gesto no");
    }

    /// Raíz centrada SIN scroller ancestro: el margen registrado activa el
    /// fallback `2 × margen`, que sube el área exactamente `37` px.
    #[test]
    fn centered_root_fallback_raises_area_by_selection_margin() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                justify_content: crate::taffy::JustifyContent::CENTER,
                align_items: AlignItems::CENTER,
                ..Style::default()
            },
            Paint::None,
        );
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                height: 60.0,
                ..opts()
            },
        );
        area.set_value(&mut tree, "hola\nmundo");
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();
        tree.set_focus(Some(area.widget()));
        assert!(tree.compute_layout(root, viewport()));
        let _ = tree.run_post_layout_hooks();

        // Aislar el fallback: sin margen propio, solo reserva el teclado.
        tree.set_ime_reveal_bottom(area.widget(), 0.0);
        tree.set_ime_keyboard_inset(200.0);
        assert!(tree.compute_layout(root, viewport()));
        let top_without_margin = tree
            .layout(area.widget())
            .expect("layout del área")
            .location
            .y;

        tree.set_ime_reveal_bottom(area.widget(), SELECTION_REVEAL_MARGIN);
        tree.set_ime_keyboard_inset(200.0);
        assert!(tree.compute_layout(root, viewport()));
        let top_with_margin = tree
            .layout(area.widget())
            .expect("layout del área")
            .location
            .y;
        assert!(tree.ime_keyboard_visible());
        assert!(
            (top_without_margin - top_with_margin - SELECTION_REVEAL_MARGIN).abs() <= 0.5,
            "el fallback sube el área por el margen (sin={top_without_margin}, con={top_with_margin})"
        );
    }

    /// `on_scroll` puede eliminar el contenedor durante el reveal con IME
    /// visible: no se tocan ids muertos ni se paniquea.
    #[test]
    fn ime_selection_reveal_survives_on_scroll_removing_container() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = (0..20)
            .map(|line| format!("linea {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);
        tree.set_ime_keyboard_inset(200.0);
        dispatch(&mut tree, root);
        tree.set_scroll_offset(area.widget(), [0.0, 0.0]);

        let last = area.text().chars().count();
        area.state().borrow_mut().set_cursor_at_char(last);
        area.sync_visuals(&mut tree);
        assert!(area.reveal_pending.get());

        let container = area.widget();
        tree.set_on_scroll(
            container,
            Box::new(move |tree: &mut WidgetTree, _offset: [f32; 2]| {
                tree.remove(container);
            }),
        );
        dispatch(&mut tree, root);
        assert!(!tree.contains(container), "el callback removió el subárbol");

        // Rutas posteriores: guards de liveness, sin pánico.
        area.sync_after_layout(&mut tree);
        area.sync_visuals(&mut tree);
        area.set_value(&mut tree, "x");
        assert_eq!(area.text(), text, "el estado no se muta tras el dismount");
    }

    /// U2c-1: los slots públicos `set_on_focus`/`set_on_blur` del usuario
    /// conviven con el comportamiento INTERNO del editor: el foco activa el
    /// IME y el blur lo apaga y limpia la selección, además de correr los
    /// handlers de usuario.
    #[test]
    fn text_area_listener_user_focus_blur_keep_ime_and_clear_selection() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno dos");

        let focus_calls = Rc::new(Cell::new(0_u32));
        let blur_calls = Rc::new(Cell::new(0_u32));
        let focus_sink = Rc::clone(&focus_calls);
        let blur_sink = Rc::clone(&blur_calls);
        tree.set_on_focus(
            area.widget(),
            Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                focus_sink.set(focus_sink.get() + 1);
            }),
        );
        tree.set_on_blur(
            area.widget(),
            Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                blur_sink.set(blur_sink.get() + 1);
            }),
        );

        tree.set_focus(Some(area.widget()));
        assert_eq!(
            tree.ime_active(),
            Some(area.widget()),
            "el foco interno sigue activando el IME"
        );
        assert_eq!(focus_calls.get(), 1, "el slot de usuario corre");

        area.state().borrow_mut().select_all();
        assert!(area.state().borrow().selection().is_some());

        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None, "el blur interno apaga el IME");
        assert_eq!(
            area.state().borrow().selection(),
            None,
            "el blur interno limpia la selección"
        );
        assert_eq!(blur_calls.get(), 1, "el slot de usuario corre");
    }

    /// U2c-1: listeners aditivos de foco/blur que pintan OTRO nodo no pisan
    /// el editor: insertar texto sigue funcionando y el caret avanza.
    #[test]
    fn text_area_listener_focus_blur_listeners_do_not_break_editing() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);

        let green = [0.0, 1.0, 0.0, 1.0];
        let blue = [0.0, 0.0, 1.0, 1.0];
        let focus_other = other;
        let _ = tree.add_focus_listener(
            area.widget(),
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                tree.set_paint(focus_other, Paint::Solid { color: green });
            }),
        );
        let blur_other = other;
        let _ = tree.add_blur_listener(
            area.widget(),
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                tree.set_paint(blur_other, Paint::Solid { color: blue });
            }),
        );

        tree.set_focus(Some(area.widget()));
        assert!(
            matches!(tree.paint(other), Paint::Solid { color, .. } if *color == green),
            "el listener de foco pinta el otro nodo"
        );

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert_eq!(area.text(), "ab");
        assert_eq!(area.state().borrow().cursor(), 2);

        tree.set_focus(None);
        assert!(
            matches!(tree.paint(other), Paint::Solid { color, .. } if *color == blue),
            "el listener de blur pinta el otro nodo"
        );

        tree.set_focus(Some(area.widget()));
        assert!(tree.invoke_on_key(area.widget(), &key_char('c')));
        assert_eq!(area.text(), "abc");
        assert_eq!(area.state().borrow().cursor(), 3);
    }

    /// U2c-1: el slot `set_on_key` del usuario queda libre y solo ve las
    /// teclas NO consumidas por el handler interno del editor.
    #[test]
    fn text_area_listener_user_key_slot_only_sees_unconsumed_keys() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let seen = Rc::new(RefCell::new(Vec::<EngineKey>::new()));
        let sink = Rc::clone(&seen);
        tree.set_on_key(
            area.widget(),
            Box::new(move |_tree: &mut WidgetTree, info: &KeyInfo| {
                sink.borrow_mut().push(info.key);
                false
            }),
        );

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert_eq!(area.text(), "a");
        assert!(
            seen.borrow().is_empty(),
            "una tecla consumida por el editor no llega al slot de usuario"
        );

        let unmodified_home = key_with(
            EngineKey::Home,
            KeyModifiers {
                cmd: true,
                ..KeyModifiers::default()
            },
        );
        assert!(
            !tree.invoke_on_key(area.widget(), &unmodified_home),
            "Cmd+Home no lo consume el editor"
        );
        assert_eq!(
            *seen.borrow(),
            vec![EngineKey::Home],
            "la tecla no consumida sí llega al slot de usuario"
        );
    }

    /// U2c-1: un `set_post_layout_hook` del usuario es aditivo: el hook
    /// INTERNO sigue corriendo (revela el caret al final) y el de usuario
    /// también.
    #[test]
    fn text_area_listener_user_post_layout_hook_keeps_internal_hook() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_post_layout_hook(
            area.widget(),
            Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                sink.set(sink.get() + 1);
            }),
        );

        area.set_value(&mut tree, &"linea\n".repeat(20));
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(
            tree.run_post_layout_hooks(),
            2,
            "interno + usuario corren en el mismo pase"
        );
        assert_eq!(calls.get(), 1, "el hook de usuario corre");
        assert!(
            tree.scroll_offset(area.widget())[1] > 0.0,
            "el hook interno sigue revelando el caret al final"
        );
    }

    /// U2c-1: un `set_on_click_at` del usuario es aditivo: el click sigue
    /// posicionando el caret con el hit-test interno.
    #[test]
    fn text_area_listener_user_click_at_slot_keeps_caret_positioning() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "aaa\nbbb");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let clicks = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&clicks);
        tree.set_on_click_at(
            area.widget(),
            Box::new(
                move |_tree: &mut WidgetTree, _id: WidgetId, _position: [f32; 2]| {
                    sink.set(sink.get() + 1);
                },
            ),
        );

        let layout = area_layout(&mut tree, &area);
        let second = layout.line_bounds(1).expect("segunda línea visual");
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        let local_x = 2.0;
        let local_y = second.rect.y + second.rect.height * 0.5;
        tree.invoke_on_click_at(area.widget(), [origin[0] + local_x, origin[1] + local_y]);

        assert_eq!(clicks.get(), 1, "el slot de usuario corre");
        let cursor = area.state().borrow().cursor();
        assert_eq!(
            cursor,
            layout.index_at_point(local_x, local_y),
            "el click interno sigue posicionando el caret"
        );
        assert_eq!(layout.line_of_char(cursor), Some(1));
    }

    // ------------------------------------------------------------------
    // Fase 1B / U2b: estados ReadOnly (editable=false) y Disabled
    // (enabled=false), espejo del contrato de TextField.
    // ------------------------------------------------------------------

    fn change_counter(area: &TextArea) -> Rc<Cell<u32>> {
        let changes = Rc::new(Cell::new(0));
        let sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        changes
    }

    #[test]
    fn on_change_not_fired_when_selection_replaced_by_same_text() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let changes = change_counter(&area);
        tree.set_focus(Some(area.widget()));
        area.state().borrow_mut().insert_str("a");

        assert!(tree.invoke_on_key(area.widget(), &key_cmd('a')));
        assert_eq!(area.state().borrow().selection(), Some((0, 1)));
        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert_eq!(area.text(), "a");
        assert_eq!(changes.get(), 0, "reemplazo idéntico no notifica");
    }

    #[test]
    fn on_change_fired_once_per_real_edit() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let changes = change_counter(&area);
        tree.set_focus(Some(area.widget()));

        assert!(tree.invoke_on_key(area.widget(), &key_char('a')));
        assert!(tree.invoke_on_key(area.widget(), &key_char('b')));
        assert_eq!(changes.get(), 2);
        assert!(tree.invoke_on_key(area.widget(), &key_named(EngineKey::ArrowLeft)));
        assert_eq!(changes.get(), 2, "mover el caret no notifica");
        assert!(tree.invoke_on_key(area.widget(), &key_char('x')));
        assert_eq!(area.text(), "axb");
        assert_eq!(changes.get(), 3);
    }

    /// ReadOnly conserva foco/Tab, permite selección y copia, y rechaza
    /// edición, pegar/cortar, IME y Enter (que no inserta salto).
    #[test]
    fn editor_state_readonly_keeps_focus_tab_selection_copy_and_rejects_editing_ime() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        area.install_text_input_registration(&mut tree);
        area.set_value(&mut tree, "Ana\nB");
        tree.set_focus(Some(area.widget()));
        let changes = change_counter(&area);
        assert!(tree.text_input_session().is_some());
        assert_eq!(tree.ime_active(), Some(area.widget()));

        area.set_editable(&mut tree, false);
        assert_eq!(
            tree.focused(),
            Some(area.widget()),
            "ReadOnly conserva el foco"
        );
        assert_eq!(tree.focus_policy(area.widget()), FocusPolicy::ALL);
        assert_eq!(tree.ime_active(), None, "ReadOnly no pide IME");
        assert_eq!(tree.text_input_session(), None);
        assert_eq!(
            tree.focus_next(crate::tree::FocusDirection::Forward, Some(root)),
            Some(other),
            "Tab sigue avanzando desde ReadOnly"
        );

        // Shift+flecha selecciona; no muta el texto.
        area.state().borrow_mut().set_cursor_at_char(0);
        let shift_right = KeyInfo {
            key: EngineKey::ArrowRight,
            text: None,
            modifiers: KeyModifiers {
                shift: true,
                ..KeyModifiers::default()
            },
        };
        assert!(tree.invoke_on_key(area.widget(), &shift_right));
        assert_eq!(area.state().borrow().selection(), Some((0, 1)));
        assert!(tree.invoke_on_key(area.widget(), &key_cmd('c')), "copiar");
        assert!(tree.invoke_on_key(area.widget(), &key_cmd('a')), "cmd+a");
        assert_eq!(area.state().borrow().selection(), Some((0, 5)));

        // Edición, borrado, pegar, cortar y Enter: rechazados.
        for key in [
            key_char('z'),
            key_named(EngineKey::Backspace),
            key_named(EngineKey::Delete),
            key_cmd('x'),
            key_cmd('v'),
            key_named(EngineKey::Enter),
        ] {
            assert!(
                !tree.invoke_on_key(area.widget(), &key),
                "ReadOnly rechaza {key:?}"
            );
        }
        assert_eq!(area.text(), "Ana\nB", "Enter no inserta salto en ReadOnly");

        // IME preedit/commit rechazados sin tocar el modelo.
        assert!(!area.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: Some((0, 2)),
            }
        ));
        assert!(!area.handle_ime_event(&mut tree, &ImeEvent::Commit("x".to_string())));
        assert_eq!(area.text(), "Ana\nB");
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(changes.get(), 0);
        assert_eq!(tree.ime_active(), None);
    }

    /// Enter en ReadOnly NO inserta salto ni notifica.
    #[test]
    fn editor_state_readonly_enter_does_not_insert_newline() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "a");
        tree.set_focus(Some(area.widget()));
        let changes = change_counter(&area);

        area.set_editable(&mut tree, false);
        assert!(!tree.invoke_on_key(area.widget(), &key_named(EngineKey::Enter)));
        assert_eq!(area.text(), "a", "ReadOnly no inserta salto");
        assert_eq!(changes.get(), 0);
    }

    /// ReadOnly durante composición: cancela el preedit y termina la sesión
    /// sin `on_change`.
    #[test]
    fn editor_state_readonly_during_composition_cancels_and_ends_session() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let changes = change_counter(&area);
        let composing = command_event(
            session(&tree),
            1,
            TextInputOp::SetComposingText {
                text: "k".to_string(),
            },
            shadow_composing("k", 1, 1, Some(Utf16Range::new(0, 1))),
        );
        assert!(matches!(
            tree.apply_text_input(&composing),
            Disposition::Applied { .. }
        ));
        assert!(area.state().borrow().preedit().is_some());

        area.set_editable(&mut tree, false);

        assert_eq!(tree.text_input_session(), None, "la sesión termina");
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(area.text(), "");
        assert_eq!(changes.get(), 0, "cancelar no emite on_change");
        assert!(!tree.text_input_composing());
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.focused(), Some(area.widget()), "conserva el foco");
    }

    /// Disabled libera el foco, deja la política NONE, Tab lo salta y el click
    /// no enfoca ni mueve el caret.
    #[test]
    fn editor_state_disabled_releases_focus_policy_tab_and_click() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        area.set_value(&mut tree, "Ana\nB");
        area.state().borrow_mut().set_cursor_at_char(1);
        area.install_text_input_registration(&mut tree);
        tree.set_focus(Some(area.widget()));

        area.set_enabled(&mut tree, false);

        assert_eq!(tree.focused(), None, "Disabled libera el foco");
        assert_eq!(tree.focus_policy(area.widget()), FocusPolicy::NONE);
        assert!(!tree.can_focus(area.widget()));
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.text_input_session(), None);
        assert_eq!(
            tree.focus_next(crate::tree::FocusDirection::Forward, Some(root)),
            Some(other),
            "Tab salta el área Disabled"
        );

        tree.invoke_on_click_at(area.widget(), [5.0, 5.0]);
        assert_eq!(tree.focused(), None, "el click no enfoca un Disabled");
        assert!(area.state().borrow().selection().is_none());
        assert_eq!(area.state().borrow().cursor(), 1, "el caret no se mueve");
    }

    /// Disabled durante composición: cancela y termina la sesión.
    #[test]
    fn editor_state_disabled_during_composition_cancels_and_ends_session() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let changes = change_counter(&area);
        let composing = command_event(
            session(&tree),
            1,
            TextInputOp::SetComposingText {
                text: "k".to_string(),
            },
            shadow_composing("k", 1, 1, Some(Utf16Range::new(0, 1))),
        );
        assert!(matches!(
            tree.apply_text_input(&composing),
            Disposition::Applied { .. }
        ));
        area.set_enabled(&mut tree, false);

        assert_eq!(tree.focused(), None);
        assert_eq!(tree.text_input_session(), None);
        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(area.text(), "");
        assert_eq!(changes.get(), 0);
        assert_eq!(tree.ime_active(), None);
    }

    /// Re-enable restaura FocusPolicy::ALL pero no re-enfoca; un foco
    /// programático posterior reabre sesión/IME.
    #[test]
    fn editor_state_reenable_restores_policy_without_refocus() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());

        area.set_enabled(&mut tree, false);
        area.set_enabled(&mut tree, true);

        assert_eq!(tree.focus_policy(area.widget()), FocusPolicy::ALL);
        assert_eq!(tree.focused(), None, "re-enable NO re-enfoca");
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.text_input_session(), None);

        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.focused(), Some(area.widget()));
        assert!(tree.text_input_session().is_some());
        assert_eq!(tree.ime_active(), Some(area.widget()));
    }

    fn border_area_opts() -> TextAreaOpts {
        TextAreaOpts {
            border: Some(Border {
                width: 3.0,
                color: [0.2, 0.3, 0.4, 1.0],
            }),
            ..opts()
        }
    }

    /// U4: el ancho de wrap es exterior − 2·borde − 2·padding, también en el
    /// fallback sin layout.
    #[test]
    fn text_area_border_wrap_width_excludes_border() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, border_area_opts());
        let expected = 220.0 - 2.0 * 3.0 - 2.0 * area.visuals.horizontal_padding.get();
        assert!(
            (text_width(&tree, &area.ids, &area.visuals) - expected).abs() <= 0.01,
            "el fallback sin layout descuenta el borde"
        );

        area.set_value(
            &mut tree,
            "uno dos tres cuatro cinco seis siete ocho nueve diez once doce",
        );
        assert!(tree.compute_layout(root, viewport()));
        let text = tree.layout(area.ids.text).expect("nodo de texto");
        assert!(
            (text.size.width - expected).abs() <= 0.5,
            "wrap = ancho exterior − 2·borde − 2·padding ({} vs {expected})",
            text.size.width
        );
        let layout = area_layout(&mut tree, &area);
        assert!(
            layout.width() <= expected + 0.5,
            "ninguna línea excede el ancho interior"
        );
    }

    /// U4: el hit-test multilínea descuenta borde + padding vía el origen real
    /// del nodo de texto.
    #[test]
    fn text_area_border_click_hit_tests_correct_index() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, border_area_opts());
        area.set_value(&mut tree, "abcdef");
        tree.set_focus(Some(area.widget()));
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let layout = area_layout(&mut tree, &area);
        // Centro de la celda del char 3 (fronteras 3→4). `index_at_point`
        // resuelve empates hacia la frontera izquierda, igual que un click real.
        let local_x = (layout.caret_x(3) + layout.caret_x(4)) * 0.5;
        let caret = layout.caret_rect(0);
        let local_y = caret.y + caret.height * 0.5;
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        tree.invoke_on_click_at(area.widget(), [origin[0] + local_x, origin[1] + local_y]);
        assert_eq!(
            area.state().borrow().cursor(),
            3,
            "el click en la celda del char 3 mueve el caret a ese índice"
        );
    }

    /// U4: cambiar el color del borde no invalida layout ni toca caret,
    /// selección, foco/IME ni ids.
    #[test]
    fn text_area_border_color_change_keeps_layout_caret_ime() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, border_area_opts());
        area.set_value(&mut tree, "abcdef");
        tree.set_focus(Some(area.widget()));
        area.state().borrow_mut().set_selection(1, 3);
        area.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, viewport()));
        let caret_id = area.ids.caret;
        let caret_location = tree.layout(caret_id).expect("caret").location;

        let new_color = [1.0, 0.0, 0.0, 1.0];
        tree.set_border_color(area.widget(), new_color);

        assert!(!tree.layout_is_dirty(), "cambiar color no invalida layout");
        assert_eq!(tree.border_color(area.widget()), Some(new_color));
        assert_eq!(tree.focused(), Some(area.widget()));
        assert_eq!(tree.ime_active(), Some(area.widget()));
        assert_eq!(area.state().borrow().selection(), Some((1, 3)));
        assert!(tree.contains(caret_id), "el caret conserva su WidgetId");
        let after = tree.layout(caret_id).expect("caret").location;
        assert_eq!((after.x, after.y), (caret_location.x, caret_location.y));
    }

    /// U4: ReadOnly y Disabled siguen funcionando con borde y lo conservan.
    #[test]
    fn text_area_border_readonly_and_disabled_still_work() {
        let (mut tree, root) = tree_with_root();
        let readonly = TextArea::new(&mut tree, root, border_area_opts());
        readonly.set_value(&mut tree, "abc");
        tree.set_focus(Some(readonly.widget()));
        readonly.set_editable(&mut tree, false);
        let _ = tree.invoke_on_key(readonly.widget(), &key_char('x'));
        assert_eq!(readonly.text(), "abc", "ReadOnly no edita");
        assert_eq!(
            tree.focused(),
            Some(readonly.widget()),
            "ReadOnly conserva el foco"
        );
        assert_eq!(tree.border_width(readonly.widget()), Some(3.0));

        let disabled = TextArea::new(&mut tree, root, border_area_opts());
        tree.set_focus(Some(disabled.widget()));
        disabled.set_enabled(&mut tree, false);
        let _ = tree.invoke_on_key(disabled.widget(), &key_char('y'));
        assert_eq!(disabled.text(), "", "Disabled no edita");
        assert_eq!(tree.focused(), None, "Disabled libera el foco");
        assert_eq!(tree.border_width(disabled.widget()), Some(3.0));
    }

    /// La escritura programática (`set_value`) sigue funcionando en ReadOnly y
    /// Disabled.
    #[test]
    fn editor_state_programmatic_set_value_works_in_readonly_and_disabled() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let changes = change_counter(&area);

        area.set_editable(&mut tree, false);
        area.set_value(&mut tree, "uno");
        assert_eq!(area.text(), "uno");
        assert_eq!(changes.get(), 1);

        area.set_enabled(&mut tree, false);
        area.set_value(&mut tree, "dos");
        assert_eq!(area.text(), "dos");
        assert_eq!(changes.get(), 2);
        assert_eq!(area.state().borrow().cursor(), 3);
    }

    // ------------------------------------------------------------------
    // Fase 1D / U3: estados ReadOnly/Disabled, getters y FocusPolicy.
    // ------------------------------------------------------------------

    fn custom_policy() -> FocusPolicy {
        FocusPolicy {
            programmatic: true,
            pointer: false,
            tab_navigation: false,
        }
    }

    fn host_clipboard() -> Option<(
        std::sync::MutexGuard<'static, ()>,
        Rc<std::cell::RefCell<crate::clipboard::Clipboard>>,
    )> {
        if !crate::clipboard::Clipboard::is_supported() {
            return None;
        }
        // El guard serializa el acceso al backend REAL del host: `arboard` no
        // soporta uso concurrente y la suite completa corre en paralelo.
        let guard = crate::clipboard::host_clipboard_test_lock();
        let clipboard = crate::clipboard::Clipboard::new()
            .ok()
            .map(|clipboard| Rc::new(std::cell::RefCell::new(clipboard)))?;
        Some((guard, clipboard))
    }

    #[test]
    fn editor_state_1d_transitions_and_getters() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        assert!(area.is_editable() && area.is_enabled());

        // Editable → ReadOnly.
        area.set_editable(&mut tree, false);
        assert!(!area.is_editable(), "ReadOnly baja editable");
        assert!(area.is_enabled(), "ReadOnly no toca enabled");

        // Editable → Disabled.
        area.set_editable(&mut tree, true);
        area.set_enabled(&mut tree, false);
        assert!(area.is_editable(), "Disabled no toca editable");
        assert!(!area.is_enabled());
        assert_eq!(tree.focus_policy(area.widget()), FocusPolicy::NONE);

        area.set_enabled(&mut tree, true);
        assert!(area.is_editable() && area.is_enabled());
        assert_eq!(tree.focus_policy(area.widget()), FocusPolicy::ALL);
    }

    #[test]
    fn editor_state_1d_readonly_survives_disable_enable() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());

        area.set_editable(&mut tree, false);
        area.set_enabled(&mut tree, false);
        area.set_enabled(&mut tree, true);

        assert!(!area.is_editable(), "rehabilitar conserva ReadOnly");
        assert!(area.is_enabled());
        assert_eq!(tree.focus_policy(area.widget()), FocusPolicy::ALL);
    }

    #[test]
    fn editor_state_1d_disable_twice_restores_original_policy() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let custom = custom_policy();
        area.set_focus_policy(&mut tree, custom);
        assert_eq!(tree.focus_policy(area.widget()), custom);

        area.set_enabled(&mut tree, false);
        area.set_enabled(&mut tree, false);
        area.set_enabled(&mut tree, true);

        assert_eq!(
            tree.focus_policy(area.widget()),
            custom,
            "la segunda deshabilitación no pisa la política original"
        );
        assert_eq!(tree.focused(), None, "rehabilitar no enfoca");
    }

    #[test]
    fn editor_state_1d_set_focus_policy_while_disabled_applies_on_enable() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let custom = custom_policy();

        area.set_enabled(&mut tree, false);
        area.set_focus_policy(&mut tree, custom);
        assert_eq!(
            tree.focus_policy(area.widget()),
            FocusPolicy::NONE,
            "mientras está Disabled no se aplica ya"
        );

        area.set_enabled(&mut tree, true);
        assert_eq!(tree.focus_policy(area.widget()), custom);
        assert_eq!(tree.focused(), None);
    }

    /// Cierre 1D: con el área Disabled, un `set_focus_policy(ALL)` directo no
    /// devuelve foco por set_focus, Tab ni click real; sin sesión/IME y sin
    /// edición. Al rehabilitar se aplica la política elegida durante Disabled.
    #[test]
    fn disabled_1d_area_direct_policy_lock_blocks_all_focus_paths_and_restores() {
        let (mut tree, root) = tree_with_root();
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        let area = protocol_area(&mut tree, root, opts());
        area.set_value(&mut tree, "Ana\nB");
        area.state().borrow_mut().set_cursor_at_char(1);
        assert!(tree.text_input_session().is_some());

        area.set_enabled(&mut tree, false);
        tree.set_focus_policy(area.widget(), FocusPolicy::ALL);
        assert_eq!(
            tree.focus_policy(area.widget()),
            FocusPolicy::NONE,
            "la efectiva sigue NONE mientras está bloqueado"
        );
        assert!(!tree.can_focus(area.widget()));

        tree.set_focus(Some(area.widget()));
        assert_eq!(tree.focused(), None, "set_focus no enfoca un Disabled");
        assert_eq!(
            tree.focus_next(crate::tree::FocusDirection::Forward, Some(root)),
            Some(other),
            "Tab salta el área Disabled"
        );
        assert_eq!(tree.text_input_session(), None);
        assert_eq!(tree.ime_active(), None);

        tree.invoke_on_click_at(area.widget(), [5.0, 5.0]);
        assert_eq!(tree.focused(), None, "el click real no enfoca un Disabled");
        assert!(area.state().borrow().selection().is_none());
        assert_eq!(area.state().borrow().cursor(), 1);

        let _ = tree.invoke_on_key(area.widget(), &key_char('z'));
        assert_eq!(area.text(), "Ana\nB", "las teclas no editan un Disabled");
        assert_eq!(area.state().borrow().cursor(), 1);

        area.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(area.widget()),
            FocusPolicy::ALL,
            "se aplica la política seteada durante Disabled"
        );
        assert_eq!(tree.focused(), None, "rehabilitar no enfoca");
    }

    /// `set_focusable` durante Disabled actualiza la política guardada; el
    /// doble disable no pisa la original.
    #[test]
    fn disabled_1d_area_set_focusable_and_double_disable_keep_saved_policy() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let custom = custom_policy();
        area.set_focus_policy(&mut tree, custom);

        area.set_enabled(&mut tree, false);
        area.set_enabled(&mut tree, false);
        area.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(area.widget()),
            custom,
            "el doble disable no pisa la política original"
        );

        area.set_enabled(&mut tree, false);
        tree.set_focusable(area.widget(), true);
        assert_eq!(tree.focus_policy(area.widget()), FocusPolicy::NONE);
        area.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(area.widget()),
            FocusPolicy::ALL,
            "set_focusable durante Disabled se aplica al rehabilitar"
        );

        area.set_enabled(&mut tree, false);
        tree.set_focusable(area.widget(), false);
        area.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(area.widget()),
            FocusPolicy::NONE,
            "set_focusable(false) durante Disabled también se guarda"
        );
    }

    #[test]
    fn editor_state_1d_disabled_cancels_composition_and_session() {
        let (mut tree, root) = tree_with_root();
        let area = protocol_area(&mut tree, root, opts());
        let changes = change_counter(&area);
        let composing = command_event(
            session(&tree),
            1,
            TextInputOp::SetComposingText {
                text: "k".to_string(),
            },
            shadow_composing("k", 1, 1, Some(Utf16Range::new(0, 1))),
        );
        assert!(matches!(
            tree.apply_text_input(&composing),
            Disposition::Applied { .. }
        ));
        assert!(area.state().borrow().preedit().is_some());

        area.set_enabled(&mut tree, false);

        assert!(area.state().borrow().preedit().is_none());
        assert_eq!(tree.text_input_session(), None, "la sesión termina");
        assert_eq!(area.text(), "");
        assert_eq!(changes.get(), 0);
        assert_eq!(tree.ime_active(), None);
    }

    #[test]
    fn editor_state_1d_programmatic_set_value_works_in_readonly_and_disabled() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());

        area.set_editable(&mut tree, false);
        area.set_value(&mut tree, "uno");
        assert_eq!(area.text(), "uno");

        area.set_enabled(&mut tree, false);
        area.set_value(&mut tree, "dos");
        assert_eq!(area.text(), "dos");
    }

    #[test]
    fn editor_state_1d_interactive_editing_blocked() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "Ana");
        tree.set_focus(Some(area.widget()));

        area.set_editable(&mut tree, false);
        for key in [
            key_char('z'),
            key_named(EngineKey::Backspace),
            key_named(EngineKey::Delete),
            key_named(EngineKey::Enter),
        ] {
            assert!(
                !tree.invoke_on_key(area.widget(), &key),
                "ReadOnly rechaza {key:?}"
            );
        }
        assert_eq!(area.text(), "Ana");

        area.set_enabled(&mut tree, false);
        for key in [key_char('y'), key_named(EngineKey::Backspace)] {
            assert!(
                !tree.invoke_on_key(area.widget(), &key),
                "Disabled rechaza {key:?}"
            );
        }
        assert_eq!(area.text(), "Ana");
    }

    #[test]
    fn editor_state_1d_clipboard_readonly_copies_disabled_does_not() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                clipboard: Some(Rc::clone(&clipboard)),
                ..opts()
            },
        );
        area.set_value(&mut tree, "Ana");
        tree.set_focus(Some(area.widget()));
        area.set_editable(&mut tree, false);
        // `set_editable(false)` deselecciona: la selección debe crearse ya en
        // ReadOnly (mismo patrón que el test 1B de copia).
        area.state().borrow_mut().select_all();

        if clipboard.borrow_mut().set_text("PREV".to_string()).is_err() {
            return;
        }
        assert!(tree.invoke_on_key(area.widget(), &key_cmd('c')), "copiar");
        assert_eq!(
            clipboard.borrow_mut().get_text().ok().as_deref(),
            Some("Ana")
        );
        assert!(!tree.invoke_on_key(area.widget(), &key_cmd('x')), "cortar");
        assert_eq!(area.text(), "Ana");
        if clipboard.borrow_mut().set_text("Z".to_string()).is_err() {
            return;
        }
        assert!(!tree.invoke_on_key(area.widget(), &key_cmd('v')), "pegar");
        assert_eq!(area.text(), "Ana");

        area.set_enabled(&mut tree, false);
        if clipboard.borrow_mut().set_text("KEEP".to_string()).is_err() {
            return;
        }
        assert!(!tree.invoke_on_key(area.widget(), &key_cmd('c')));
        assert_eq!(
            clipboard.borrow_mut().get_text().ok().as_deref(),
            Some("KEEP"),
            "Disabled no copia"
        );
    }

    /// Texto largo para que el área desborde verticalmente.
    fn autoscroll_long_text() -> String {
        (0..60)
            .map(|index| format!("línea {index}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Arranca un drag con el puntero fuera del viewport (debajo) y devuelve
    /// el `Moved` que dejó el autoscroll activo.
    fn begin_autoscroll_drag(tree: &mut WidgetTree, root: WidgetId, area: &TextArea) -> DragInfo {
        area.set_value(tree, &autoscroll_long_text());
        // Fixture: caret en 0 como tras el click previo al drag, no al final
        // (el reveal de foco del `Started` volvería a llevar el scroll al
        // final y el puntero "fuera" caería más allá del texto).
        area.set_caret(tree, 0);
        assert!(tree.compute_layout(root, viewport()));
        tree.run_post_layout_hooks();
        tree.scroll_to_start(area.widget(), Axis::Y);
        assert_eq!(
            tree.scroll_offset(area.widget())[1],
            0.0,
            "fixture: scroll inicial en 0"
        );

        let layout = area_layout(tree, area);
        let first = layout.line_bounds(0).expect("línea 0");
        let text_origin = absolute_origin(tree, area.ids.text).expect("origen del texto");
        let press = [
            text_origin[0] + 2.0,
            text_origin[1] + first.rect.y + first.rect.height * 0.5,
        ];
        let container_origin =
            absolute_origin(tree, area.ids.container).expect("origen del contenedor");
        let container_layout = tree
            .layout(area.ids.container)
            .expect("layout del contenedor");
        let content_bottom = container_origin[1]
            + container_layout.border.top
            + container_layout.padding.top
            + container_layout.content_box_height();
        let target = [press[0], content_bottom + 100.0];
        let total = [target[0] - press[0], target[1] - press[1]];
        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Started, press, [0.0, 0.0]),
        );
        assert_eq!(
            tree.scroll_offset(area.widget())[1],
            0.0,
            "fixture: el Started no mueve el scroll"
        );
        let moved = mouse_drag_info(DragPhase::Moved, target, total);
        tree.invoke_on_drag(area.widget(), &moved);
        assert!(
            tree.next_autoscroll_deadline().is_some(),
            "salir por debajo arranca el autoscroll"
        );
        moved
    }

    #[test]
    fn autoscroll_1e_text_area_ticks_extend_selection_without_new_moved() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let _moved = begin_autoscroll_drag(&mut tree, root, &area);
        let end_before = area.state().borrow().selection().expect("selección").1;
        let offset_before = tree.scroll_offset(area.widget())[1];

        let tick = Instant::now() + Duration::from_millis(200);
        assert!(tree.poll_autoscroll(tick), "el tick mueve el scroll");
        let offset_after = tree.scroll_offset(area.widget())[1];
        assert!(
            offset_after > offset_before,
            "el offset avanza con el puntero inmóvil"
        );
        let end_after = area.state().borrow().selection().expect("selección").1;
        assert!(
            end_after > end_before,
            "la selección se extiende sin nuevos Moved"
        );

        let second = tick + crate::tree::AUTOSCROLL_TICK;
        assert!(tree.poll_autoscroll(second));
        let end_second = area.state().borrow().selection().expect("selección").1;
        assert!(end_second >= end_after, "los ticks siguen extendiendo");
        assert!(tree.next_autoscroll_deadline().is_some());
    }

    #[test]
    fn autoscroll_1e_text_area_stops_on_ended_and_cancelled() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let moved = begin_autoscroll_drag(&mut tree, root, &area);
        tree.invoke_on_drag(
            area.widget(),
            &DragInfo {
                phase: DragPhase::Ended,
                ..moved
            },
        );
        assert_eq!(
            tree.next_autoscroll_deadline(),
            None,
            "Ended no pide más ticks"
        );

        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let moved = begin_autoscroll_drag(&mut tree, root, &area);
        tree.invoke_on_drag(
            area.widget(),
            &DragInfo {
                phase: DragPhase::Cancelled,
                ..moved
            },
        );
        assert_eq!(
            tree.next_autoscroll_deadline(),
            None,
            "Cancelled no pide más ticks"
        );
    }

    #[test]
    fn autoscroll_1e_text_area_stops_when_disabled_or_pointer_returns() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let _moved = begin_autoscroll_drag(&mut tree, root, &area);
        area.set_enabled(&mut tree, false);
        let _ = tree.poll_autoscroll(Instant::now() + Duration::from_millis(200));
        assert_eq!(
            tree.next_autoscroll_deadline(),
            None,
            "el editor deshabilitado se detiene en on_tick"
        );

        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let _moved = begin_autoscroll_drag(&mut tree, root, &area);
        let container_origin =
            absolute_origin(&tree, area.ids.container).expect("origen del contenedor");
        let container_layout = tree
            .layout(area.ids.container)
            .expect("layout del contenedor");
        let inside = [
            container_origin[0]
                + container_layout.border.left
                + container_layout.padding.left
                + container_layout.content_box_width() * 0.5,
            container_origin[1]
                + container_layout.border.top
                + container_layout.padding.top
                + container_layout.content_box_height() * 0.5,
        ];
        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Moved, inside, [0.0, 0.0]),
        );
        assert_eq!(
            tree.next_autoscroll_deadline(),
            None,
            "volver dentro del viewport detiene el autoscroll"
        );
    }

    #[test]
    fn autoscroll_1e_text_area_stops_on_destroy_and_limit() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let _moved = begin_autoscroll_drag(&mut tree, root, &area);
        tree.remove(area.widget());
        assert_eq!(
            tree.next_autoscroll_deadline(),
            None,
            "nodo destruido: sin deadline"
        );

        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let _moved = begin_autoscroll_drag(&mut tree, root, &area);
        let max = tree.scroll_max(area.widget());
        tree.set_scroll_offset(area.widget(), max);
        assert!(
            !tree.poll_autoscroll(Instant::now() + Duration::from_millis(200)),
            "en el límite no se aplica nada"
        );
        assert_eq!(
            tree.next_autoscroll_deadline(),
            None,
            "sin movimiento no pide más ticks"
        );
    }

    /// `DragInfo` de ratón: `total` acumula desde el press real (el `Started`
    /// del motor llega con total cero y el primer `Moved` reconstruye el
    /// origen con `position - total`).
    fn mouse_drag_info(phase: DragPhase, position: [f32; 2], total: [f32; 2]) -> DragInfo {
        DragInfo {
            phase,
            position,
            delta: total,
            total,
            modifiers: KeyModifiers::default(),
        }
    }

    /// MD-1: arrastre multilínea de la primera a la segunda línea selecciona
    /// el rango press→puntero y `Ended` lo conserva.
    #[test]
    fn mouse_drag_multiline_selects_range_between_lines() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "aaa\nbbb");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let layout = area_layout(&mut tree, &area);
        let first = layout.line_bounds(0).expect("línea 0");
        let second = layout.line_bounds(1).expect("línea 1");
        let start = [2.0, first.rect.y + first.rect.height * 0.5];
        let end = [2.0, second.rect.y + second.rect.height * 0.5];
        let (start_index, _) = layout.index_at_point_with_affinity(start[0], start[1]);
        let (end_index, _) = layout.index_at_point_with_affinity(end[0], end[1]);
        assert_eq!(start_index, 0, "fixture: press al inicio de la línea 0");
        assert!(
            end_index >= second.start_char,
            "fixture: el puntero cae en la línea 1"
        );
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        let press = [origin[0] + start[0], origin[1] + start[1]];
        let target = [origin[0] + end[0], origin[1] + end[1]];
        let total = [target[0] - press[0], target[1] - press[1]];

        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Started, press, [0.0, 0.0]),
        );
        assert_eq!(tree.focused(), Some(area.widget()), "Started enfoca");
        assert!(area.mouse_pending.get(), "gesto pendiente");
        assert_eq!(
            area.state().borrow().selection(),
            None,
            "Started deselecciona el gesto previo"
        );

        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Moved, target, total),
        );
        assert_eq!(
            area.state().borrow().selection(),
            Some((start_index, end_index)),
            "arrastre entre líneas selecciona el rango"
        );
        assert_eq!(
            area.state().borrow().cursor(),
            end_index,
            "el extremo activo es el puntero"
        );
        assert_eq!(
            layout.line_of_char(area.state().borrow().cursor()),
            Some(1),
            "el caret queda en la segunda línea visual"
        );

        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Ended, target, total),
        );
        assert_eq!(
            area.state().borrow().selection(),
            Some((start_index, end_index)),
            "Ended CONSERVA la selección"
        );
        assert!(!area.mouse_pending.get(), "Ended limpia pending");
    }

    /// MD-2: arrastre hacia ARRIBA deja una selección inversa (ancla mayor
    /// que el caret); `selection()` sigue ordenando el rango.
    #[test]
    fn mouse_drag_upward_keeps_inverted_selection() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "aaa\nbbb");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);

        let layout = area_layout(&mut tree, &area);
        let first = layout.line_bounds(0).expect("línea 0");
        let second = layout.line_bounds(1).expect("línea 1");
        let press_local = [2.0, second.rect.y + second.rect.height * 0.5];
        let target_local = [2.0, first.rect.y + first.rect.height * 0.5];
        let (press_index, _) = layout.index_at_point_with_affinity(press_local[0], press_local[1]);
        let (target_index, _) =
            layout.index_at_point_with_affinity(target_local[0], target_local[1]);
        assert!(
            press_index > target_index,
            "fixture: el press está más a la derecha en el texto"
        );
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        let press = [origin[0] + press_local[0], origin[1] + press_local[1]];
        let target = [origin[0] + target_local[0], origin[1] + target_local[1]];
        let total = [target[0] - press[0], target[1] - press[1]];

        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Started, press, [0.0, 0.0]),
        );
        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Moved, target, total),
        );

        let state_rc = area.state();
        let state = state_rc.borrow();
        assert_eq!(
            state.selection(),
            Some((target_index, press_index)),
            "el rango ordenado va de la línea 0 a la 1"
        );
        assert_eq!(
            state.cursor(),
            target_index,
            "el caret activo queda arriba (índice menor)"
        );
        assert!(
            state.cursor() < press_index,
            "selección inversa: ancla > caret"
        );
    }

    /// MD-3: arrastrar por DEBAJO del viewport auto-scrollea en vertical
    /// (`scroll_offset.y > 0`) y el caret queda visible en el viewport.
    #[test]
    fn mouse_drag_below_viewport_autoscrolls_and_keeps_caret_visible() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = (0..20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        assert!(
            tree.scroll_max(area.widget())[1] > 0.0,
            "fixture: el contenido desborda el viewport"
        );

        let layout = area_layout(&mut tree, &area);
        let first = layout.line_bounds(0).expect("línea 0");
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        let press = [
            origin[0] + 2.0,
            origin[1] + first.rect.y + first.rect.height * 0.5,
        ];
        let target = [origin[0] + 2.0, origin[1] + 10_000.0];
        let total = [0.0, target[1] - press[1]];

        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Started, press, [0.0, 0.0]),
        );
        tree.invoke_on_drag(
            area.widget(),
            &mouse_drag_info(DragPhase::Moved, target, total),
        );

        let offset = tree.scroll_offset(area.widget())[1];
        assert!(offset > 0.0, "el arrastre bajo el viewport desplaza scroll");
        let cursor = area.state().borrow().cursor();
        assert_eq!(
            layout.line_of_char(cursor),
            Some(19),
            "el caret va a la última línea"
        );

        let caret = layout.caret_rect_with_affinity(cursor, area.affinity_for(&layout, cursor));
        let caret_top = area.visuals.vertical_padding.get() + caret.y;
        let caret_bottom = caret_top + caret_height(&area.visuals, caret);
        let viewport_h = tree
            .layout(area.widget())
            .expect("layout del contenedor")
            .content_box_height();
        assert!(
            caret_top >= offset - 0.5,
            "el caret queda dentro del viewport (arriba)"
        );
        assert!(
            caret_bottom <= offset + viewport_h + 0.5,
            "el caret queda dentro del viewport (abajo)"
        );
    }

    // ==================================================================
    // Mouse double/triple click (desktop): `pointer_click_count` lo fija el
    // input alrededor de click_at. Doble = palabra; triple = línea LÓGICA.
    // ==================================================================

    /// Punto de ventana dentro de la celda del char `index` de la línea
    /// visual `line`, con el layout ya computado.
    fn area_click_point(
        tree: &mut WidgetTree,
        area: &TextArea,
        index: usize,
        line: usize,
    ) -> [f32; 2] {
        let layout = area_layout(tree, area);
        let bounds = layout.line_bounds(line).expect("línea visual");
        let left = layout.caret_rect(index).x;
        let right = layout.caret_rect(index + 1).x;
        let local_x = (left + right) * 0.5;
        let local_y = bounds.rect.y + bounds.rect.height * 0.5;
        let origin = absolute_origin(tree, area.ids.text).expect("origen del texto");
        [origin[0] + local_x, origin[1] + local_y]
    }

    #[test]
    fn mouse_double_click_selects_word_under_pointer() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno\ndos tres\ncuatro");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        // Char 5 está dentro de "dos" (4..7) en la línea 1.
        let point = area_click_point(&mut tree, &area, 4, 1);

        tree.set_pointer_click_count(2);
        tree.invoke_on_click_at(area.widget(), point);
        assert_eq!(
            area.state().borrow().selection(),
            Some((4, 7)),
            "doble click selecciona la palabra bajo el puntero"
        );
        assert_eq!(area.state().borrow().cursor(), 7);
    }

    #[test]
    fn mouse_triple_click_selects_logical_line_without_newline() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno\ndos tres\ncuatro");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let point = area_click_point(&mut tree, &area, 4, 1);

        tree.set_pointer_click_count(3);
        tree.invoke_on_click_at(area.widget(), point);
        assert_eq!(
            area.state().borrow().selection(),
            Some((4, 12)),
            "triple click selecciona la línea lógica SIN el '\\n' final"
        );
        assert_eq!(area.state().borrow().cursor(), 12);
    }

    #[test]
    fn mouse_double_click_simple_click_still_positions_caret() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "uno\ndos tres\ncuatro");
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        let layout = area_layout(&mut tree, &area);
        let bounds = layout.line_bounds(1).expect("línea visual");
        let local_x = (layout.caret_rect(4).x + layout.caret_rect(5).x) * 0.5;
        let local_y = bounds.rect.y + bounds.rect.height * 0.5;
        let expected = layout.index_at_point(local_x, local_y);
        let origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");

        assert_eq!(tree.pointer_click_count(), 1);
        tree.invoke_on_click_at(area.widget(), [origin[0] + local_x, origin[1] + local_y]);
        assert_eq!(
            area.state().borrow().cursor(),
            expected,
            "el click simple sigue colocando el caret"
        );
        assert_eq!(
            area.state().borrow().selection(),
            None,
            "sin multi-click no hay selección"
        );
    }

    // ------------------------------------------------------------------
    // Fase 1D / U2: placeholder (nodo interno del editor).
    // ------------------------------------------------------------------

    fn placeholder_text_area(tree: &WidgetTree, area: &TextArea) -> String {
        match tree.paint(area.ids.placeholder) {
            Paint::Text { content, .. } => content.clone(),
            _ => String::new(),
        }
    }

    fn placeholder_color_area(tree: &WidgetTree, area: &TextArea) -> Option<[f32; 4]> {
        match tree.paint(area.ids.placeholder) {
            Paint::Text { color, .. } => Some(*color),
            _ => None,
        }
    }

    fn placeholder_area_opts() -> TextAreaOpts {
        TextAreaOpts {
            placeholder: "Escribe".to_string(),
            ..opts()
        }
    }

    #[test]
    fn placeholder_area_visible_empty_focused_hidden_with_text_and_preedit() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, placeholder_area_opts());
        assert_eq!(
            placeholder_text_area(&tree, &area),
            "Escribe",
            "visible con el texto confirmado vacío"
        );

        tree.set_focus(Some(area.widget()));
        area.sync_visuals(&mut tree);
        assert_eq!(
            placeholder_text_area(&tree, &area),
            "Escribe",
            "sigue visible con foco y sin texto"
        );

        area.set_value(&mut tree, "hola");
        assert_eq!(placeholder_text_area(&tree, &area), "", "oculto con texto");

        area.set_value(&mut tree, "");
        assert_eq!(
            placeholder_text_area(&tree, &area),
            "Escribe",
            "vuelve al borrar todo"
        );

        area.state().borrow_mut().set_preedit("k".to_string(), None);
        area.sync_visuals(&mut tree);
        assert_eq!(
            placeholder_text_area(&tree, &area),
            "",
            "oculto durante el preedit"
        );
        assert_eq!(area.text(), "", "el preedit no toca el confirmado");

        area.state().borrow_mut().clear_preedit();
        area.sync_visuals(&mut tree);
        assert_eq!(
            placeholder_text_area(&tree, &area),
            "Escribe",
            "visible al cancelar la composición vacía"
        );
    }

    #[test]
    fn placeholder_area_dynamic_and_empty_hides_without_value_change_caret_or_on_change() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let changes = change_counter(&area);

        assert_eq!(area.placeholder(), "");
        area.set_placeholder(&mut tree, "Hola");
        assert_eq!(area.placeholder(), "Hola");
        assert_eq!(placeholder_text_area(&tree, &area), "Hola");
        assert_eq!(area.text(), "", "el placeholder no forma parte del valor");
        assert_eq!(changes.get(), 0, "set_placeholder no emite on_change");

        area.set_placeholder(&mut tree, "");
        assert_eq!(placeholder_text_area(&tree, &area), "", "vacío = oculto");
        assert_eq!(changes.get(), 0);

        area.set_value(&mut tree, "abc");
        assert_eq!(changes.get(), 1, "solo set_value notifica");
        let cursor_before = area.state().borrow().cursor();
        let selection_before = area.state().borrow().selection();

        area.set_placeholder(&mut tree, "Ignorado");
        assert_eq!(
            placeholder_text_area(&tree, &area),
            "",
            "sin texto vacío permanece oculto"
        );
        assert_eq!(area.text(), "abc", "el valor no cambia");
        assert_eq!(
            area.state().borrow().cursor(),
            cursor_before,
            "el caret no se mueve"
        );
        assert_eq!(
            area.state().borrow().selection(),
            selection_before,
            "la selección no cambia"
        );
        assert_eq!(changes.get(), 1, "no se emite on_change");

        let color = [1.0, 0.0, 0.0, 1.0];
        area.set_placeholder_color(&mut tree, color);
        assert_eq!(placeholder_color_area(&tree, &area), Some(color));
    }

    #[test]
    fn placeholder_area_select_all_with_empty_text_keeps_empty_range() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, placeholder_area_opts());
        area.state().borrow_mut().select_all();
        assert_eq!(area.state().borrow().selection(), None);
        assert_eq!(area.state().borrow().cursor(), 0);
        assert_eq!(area.text(), "");
        assert_eq!(
            placeholder_text_area(&tree, &area),
            "Escribe",
            "el placeholder sigue visible"
        );
    }

    #[test]
    fn placeholder_area_is_anchored_to_content_box_with_border_and_padding() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                placeholder: "Escribe".to_string(),
                ..border_area_opts()
            },
        );
        assert!(tree.compute_layout(root, viewport()));

        let text = absolute_origin(&tree, area.ids.text).expect("nodo de texto");
        let placeholder = absolute_origin(&tree, area.ids.placeholder).expect("placeholder");
        assert!(
            (placeholder[0] - text[0]).abs() <= 0.5,
            "x del placeholder = x del texto ({} vs {})",
            placeholder[0],
            text[0]
        );
        assert!(
            (placeholder[1] - text[1]).abs() <= 0.5,
            "y del placeholder = y del texto ({} vs {})",
            placeholder[1],
            text[1]
        );

        let text_layout = tree.layout(area.ids.text).expect("layout del texto");
        let placeholder_layout = tree.layout(area.ids.placeholder).expect("layout");
        assert!(
            (placeholder_layout.size.width - text_layout.size.width).abs() <= 0.5,
            "ancho = ancho del nodo de texto ({} vs {})",
            placeholder_layout.size.width,
            text_layout.size.width
        );
    }

    #[test]
    fn placeholder_area_long_does_not_change_editor_height() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                placeholder: "palabra ".repeat(80),
                ..opts()
            },
        );
        assert!(tree.compute_layout(root, viewport()));
        let height_with_placeholder = area_height(&tree, &area);
        assert_eq!(
            tree.scroll_max(area.widget())[1],
            0.0,
            "el placeholder no agrega scroll vertical"
        );

        area.set_placeholder(&mut tree, "");
        let _ = tree.compute_layout(root, viewport());
        assert_eq!(
            area_height(&tree, &area),
            height_with_placeholder,
            "la altura no depende del placeholder"
        );
        assert_eq!(height_with_placeholder, 140.0);
    }

    // ------------------------------------------------------------------
    // Fase 1D / U4: operaciones programáticas (ops_1d_).
    // ------------------------------------------------------------------

    fn ops_family_text() -> String {
        format!("A{}B", "👨\u{200D}👩\u{200D}👧")
    }

    #[test]
    fn ops_1d_set_selection_clamps_and_snaps_to_grapheme_boundary() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, &ops_family_text());
        assert_eq!(area.text().chars().count(), 7);

        area.set_selection(&mut tree, 999, 999);
        assert_eq!(area.selection(), None, "clamp al final colapsa");
        assert_eq!(area.caret(), 7);

        area.set_selection(&mut tree, 3, 4);
        assert_eq!(
            area.selection(),
            None,
            "ambos índices retroceden al inicio del clúster"
        );

        area.set_selection(&mut tree, 6, 3);
        assert_eq!(
            area.selection(),
            Some((6, 1)),
            "conserva la dirección inversa"
        );
        assert_eq!(area.selection_range(), Some(1..6));

        area.set_value(&mut tree, "xe\u{301}y");
        area.set_selection(&mut tree, 2, 3);
        assert_eq!(area.selection(), Some((1, 3)), "é combinada no se parte");
        assert_eq!(area.selection_range(), Some(1..3));
    }

    #[test]
    fn ops_1d_set_caret_clears_selection_without_notification() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "Ana");
        let changes = change_counter(&area);
        tree.set_focus(Some(area.widget()));

        area.select_all(&mut tree);
        assert_eq!(area.selection(), Some((0, 3)));
        area.set_caret(&mut tree, 999);
        assert_eq!(area.caret(), 3, "clamp a len");
        assert_eq!(area.selection(), None, "set_caret limpia la selección");
        assert_eq!(changes.get(), 0, "set_caret no notifica");
    }

    #[test]
    fn ops_1d_insert_text_replaces_selection_notifies_once_and_works_in_readonly_disabled() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "Ana");
        let changes = change_counter(&area);

        area.set_selection(&mut tree, 0, 3);
        area.insert_text(&mut tree, "B");
        assert_eq!(area.text(), "B", "reemplaza la selección");
        assert_eq!(changes.get(), 1, "una sola notificación");

        area.insert_text(&mut tree, "a\nb");
        assert_eq!(area.text(), "Ba\nb", "multilínea conserva \\n");
        assert_eq!(changes.get(), 2);

        area.set_editable(&mut tree, false);
        changes.set(0);
        area.select_all(&mut tree);
        area.insert_text(&mut tree, "Ro");
        assert_eq!(area.text(), "Ro", "funciona en ReadOnly");
        assert_eq!(changes.get(), 1);

        area.set_enabled(&mut tree, false);
        changes.set(0);
        area.select_all(&mut tree);
        area.insert_text(&mut tree, "D");
        assert_eq!(area.text(), "D", "funciona en Disabled");
        assert_eq!(changes.get(), 1);
    }

    #[test]
    fn ops_1d_copy_cut_paste_respect_states() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                clipboard: Some(Rc::clone(&clipboard)),
                ..opts()
            },
        );
        area.set_value(&mut tree, "Ana");
        tree.set_focus(Some(area.widget()));
        let changes = change_counter(&area);

        area.select_all(&mut tree);
        assert!(area.copy(&mut tree), "Editable copia");
        assert_eq!(
            clipboard.borrow_mut().get_text().ok().as_deref(),
            Some("Ana")
        );
        assert_eq!(changes.get(), 0, "copiar no notifica");

        assert!(area.cut(&mut tree), "Editable corta");
        assert_eq!(area.text(), "");
        assert_eq!(changes.get(), 1, "cortar notifica una vez");

        area.set_value(&mut tree, "Ana");
        changes.set(0);
        area.set_editable(&mut tree, false);
        area.select_all(&mut tree);
        assert!(area.copy(&mut tree), "ReadOnly copia");
        assert_eq!(
            clipboard.borrow_mut().get_text().ok().as_deref(),
            Some("Ana")
        );
        assert!(!area.cut(&mut tree), "ReadOnly no corta");
        assert!(!area.paste(&mut tree), "ReadOnly no pega");
        assert_eq!(area.text(), "Ana");

        area.set_enabled(&mut tree, false);
        assert!(!area.copy(&mut tree), "Disabled no copia");
        assert!(!area.cut(&mut tree), "Disabled no corta");
        assert!(!area.paste(&mut tree), "Disabled no pega");
        assert_eq!(area.text(), "Ana");
    }

    #[test]
    fn ops_1d_paste_replaces_selection_with_unicode_and_notifies_once() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                clipboard: Some(Rc::clone(&clipboard)),
                ..opts()
            },
        );
        area.set_value(&mut tree, "abc");
        tree.set_focus(Some(area.widget()));
        let changes = change_counter(&area);

        let pasted = "ñ👨\u{200D}👩\u{200D}👧".to_string();
        if clipboard.borrow_mut().set_text(pasted.clone()).is_err() {
            return;
        }
        area.set_selection(&mut tree, 1, 2);
        assert!(area.paste(&mut tree));
        assert_eq!(area.text(), format!("a{pasted}c"), "Unicode intacto");
        assert_eq!(changes.get(), 1, "pegar notifica una vez");
    }

    #[test]
    fn ops_1d_operations_keep_widget_id_and_focus() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, "Ana");
        tree.set_focus(Some(area.widget()));
        let id = area.widget();

        area.set_selection(&mut tree, 0, 3);
        assert_eq!(tree.focused(), Some(id));
        area.set_caret(&mut tree, 1);
        assert_eq!(tree.focused(), Some(id));
        area.select_all(&mut tree);
        assert_eq!(tree.focused(), Some(id));
        area.clear_selection(&mut tree);
        assert_eq!(tree.focused(), Some(id));
        area.insert_text(&mut tree, "x");
        assert_eq!(tree.focused(), Some(id));
        area.focus(&mut tree);
        assert_eq!(tree.focused(), Some(id));

        assert_eq!(area.widget(), id, "el WidgetId no cambia");
    }

    // ------------------------------------------------------------------
    // Fase 1E / E1 (D7): `TextAreaHeightMode::Auto` con scroll interno.
    // ------------------------------------------------------------------

    #[test]
    fn text_area_auto_1e_empty_height_is_one_real_line() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let line_min = area.auto_one_line_height(&mut tree);
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: None,
            },
        );
        assert!(tree.compute_layout(root, viewport()));

        let height = area_height(&tree, &area);
        assert!(
            (height - line_min).abs() < 1.0,
            "vacío = una línea real ({height} vs {line_min})"
        );
        assert!(
            height >= 2.0 * area.visuals.vertical_padding.get() + area.visuals.font_size.get(),
            "el mínimo incluye padding vertical"
        );
        assert_eq!(
            tree.scroll_metrics(area.widget())
                .expect("métricas")
                .max_offset[1],
            0.0,
            "sin contenido no hay scroll interno"
        );
    }

    #[test]
    fn text_area_auto_1e_grows_line_by_line() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: None,
            },
        );
        let line = area.measured_line_height(&mut tree);
        let mut previous = 0.0;
        for count in 1..=5 {
            let text = (0..count)
                .map(|index| format!("linea {index}"))
                .collect::<Vec<_>>()
                .join("\n");
            area.set_value(&mut tree, &text);
            assert!(tree.compute_layout(root, viewport()));
            let height = area_height(&tree, &area);
            if count > 1 {
                assert!(
                    height >= previous + line * 0.75,
                    "cada línea crece el alto (count={count}, {height} vs {previous}, línea {line})"
                );
            }
            previous = height;
        }
    }

    #[test]
    fn text_area_auto_1e_max_caps_and_scrolls_internally() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let line = area.auto_one_line_height(&mut tree);
        let max = line * 4.0;
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: Some(max),
            },
        );
        area.set_value(&mut tree, &"linea\n".repeat(20));
        dispatch(&mut tree, root);

        let height = area_height(&tree, &area);
        assert!(
            (height - max).abs() < 1.5,
            "el alto se topa en max ({height} vs {max})"
        );
        let metrics = tree.scroll_metrics(area.widget()).expect("métricas");
        assert!(
            metrics.max_offset[1] > 0.0,
            "el exceso habilita scroll interno"
        );
        let applied = tree.set_scroll_offset(area.widget(), [0.0, metrics.max_offset[1]]);
        assert!(applied[1] > 0.0, "el offset interno se aplica");
        assert_eq!(
            tree.scroll_policy(area.widget())
                .expect("política")
                .vertical,
            crate::tree::ScrollMode::Auto,
            "Auto deja Y desplazable"
        );
    }

    #[test]
    fn text_area_auto_1e_shrink_reconciles_offset_and_fits() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let line = area.auto_one_line_height(&mut tree);
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: Some(line * 3.0),
            },
        );
        area.set_value(&mut tree, &"linea\n".repeat(10));
        dispatch(&mut tree, root);
        let id = area.widget();
        let max = tree.scroll_max(id)[1];
        assert!(max > 0.0, "fixture con overflow");
        tree.set_scroll_offset(id, [0.0, max]);
        assert!(tree.scroll_offset(id)[1] > 0.0);

        area.set_value(&mut tree, "una");
        dispatch(&mut tree, root);
        assert_eq!(
            tree.scroll_offset(id)[1],
            0.0,
            "al volver a caber el offset se reconcilia a 0"
        );
        assert!(
            (area_height(&tree, &area) - line).abs() < 1.5,
            "una línea recupera el mínimo"
        );
    }

    #[test]
    fn text_area_auto_1e_width_change_rewraps_height() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: None,
            },
        );
        let line = area.measured_line_height(&mut tree);
        area.set_value(&mut tree, &"palabra ".repeat(40));
        dispatch(&mut tree, root);
        let wide = area_height(&tree, &area);

        set_area_width(&mut tree, &area, 80.0);
        dispatch(&mut tree, root);
        let narrow = area_height(&tree, &area);
        assert!(
            narrow > wide + line * 0.5,
            "el ancho estrecho envuelve y crece ({narrow} vs {wide})"
        );

        set_area_width(&mut tree, &area, 220.0);
        dispatch(&mut tree, root);
        assert!(
            area_height(&tree, &area) < narrow,
            "recuperar el ancho reduce el alto"
        );
    }

    #[test]
    fn text_area_auto_1e_parent_limit_shorter_than_max_scrolls() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                ..Style::default()
            },
            Paint::None,
        );
        let parent = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: percent(1.0),
                    height: length(90.0),
                },
                flex_direction: FlexDirection::Column,
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let area = TextArea::new(&mut tree, parent, opts());
        // Permitir que el padre acote el alto auto por debajo de `max`.
        {
            let mut style = tree.style(area.widget()).clone();
            style.flex_shrink = 1.0;
            tree.set_style(area.widget(), style);
        }
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: Some(10_000.0),
            },
        );
        area.set_value(&mut tree, &"linea\n".repeat(30));
        dispatch(&mut tree, root);

        let height = area_height(&tree, &area);
        assert!(height <= 90.5, "el padre acota el alto ({height})");
        assert!(
            tree.scroll_metrics(area.widget())
                .expect("métricas")
                .max_offset[1]
                > 0.0,
            "el padre acotado deja scroll interno"
        );
        assert!(
            tree.scroll_metrics(area.widget())
                .expect("métricas")
                .max_offset[1]
                > tree
                    .scroll_metrics(area.widget())
                    .expect("métricas")
                    .viewport[1],
            "el contenido excede el viewport acotado"
        );
    }

    #[test]
    fn text_area_auto_1e_border_and_padding_are_border_box() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, border_area_opts());
        let line_min = area.auto_one_line_height(&mut tree);
        assert!(
            line_min
                >= 2.0 * 3.0
                    + 2.0 * area.visuals.vertical_padding.get()
                    + area.visuals.font_size.get(),
            "la línea mínima incluye borde y padding"
        );
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: None,
            },
        );
        assert!(tree.compute_layout(root, viewport()));
        assert!(
            (area_height(&tree, &area) - line_min).abs() < 1.0,
            "BorderBox de una línea"
        );

        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 120.0,
                max_height: Some(160.0),
            },
        );
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - 120.0).abs() < 1.0,
            "vacío respeta el min exterior"
        );
        area.set_value(&mut tree, &"linea\n".repeat(30));
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - 160.0).abs() < 1.0,
            "el max exterior se respeta"
        );
        assert!(
            tree.scroll_metrics(area.widget())
                .expect("métricas")
                .max_offset[1]
                > 0.0
        );
    }

    #[test]
    fn text_area_auto_1e_long_placeholder_does_not_grow() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(
            &mut tree,
            root,
            TextAreaOpts {
                placeholder: "palabra ".repeat(80),
                ..opts()
            },
        );
        let line_min = area.auto_one_line_height(&mut tree);
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: None,
            },
        );
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - line_min).abs() < 1.0,
            "el placeholder no aporta altura"
        );
        assert_eq!(
            tree.scroll_metrics(area.widget())
                .expect("métricas")
                .max_offset[1],
            0.0
        );

        area.set_placeholder(&mut tree, "");
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - line_min).abs() < 1.0,
            "quitar el placeholder no cambia la geometría"
        );
    }

    #[test]
    fn text_area_auto_1e_preedit_grows_and_cancel_restores() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: None,
            },
        );
        dispatch(&mut tree, root);
        let empty = area_height(&tree, &area);
        let line = area.measured_line_height(&mut tree);

        tree.set_focus(Some(area.widget()));
        assert!(tree.dispatch_ime(&ImeEvent::Preedit {
            text: "aa\nbb\ncc".to_string(),
            cursor: None,
        }));
        dispatch(&mut tree, root);
        let with_preedit = area_height(&tree, &area);
        assert!(
            with_preedit > empty + line * 1.5,
            "el preedit multilínea crece ({with_preedit} vs {empty})"
        );

        area.cancel_composition(&mut tree);
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - empty).abs() < 1.0,
            "cancelar la composición recupera la geometría"
        );
    }

    #[test]
    fn text_area_auto_1e_programmatic_set_value_tracks_height() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: None,
            },
        );

        area.set_value(&mut tree, "uno");
        dispatch(&mut tree, root);
        let one = area_height(&tree, &area);

        area.set_value(&mut tree, "uno\ndos\ntres\ncuatro");
        dispatch(&mut tree, root);
        let four = area_height(&tree, &area);
        assert!(four > one + 20.0, "set_value crece el alto");

        area.set_value(&mut tree, "uno");
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - one).abs() < 1.0,
            "set_value encoge el alto"
        );
    }

    #[test]
    fn text_area_auto_1e_read_only_and_disabled_keep_height() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: None,
            },
        );
        area.set_value(&mut tree, &"linea\n".repeat(5));
        dispatch(&mut tree, root);
        let baseline = area_height(&tree, &area);

        area.set_editable(&mut tree, false);
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - baseline).abs() < 0.01,
            "ReadOnly no cambia el alto"
        );

        area.set_enabled(&mut tree, false);
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - baseline).abs() < 0.01,
            "Disabled no cambia el alto"
        );

        area.set_enabled(&mut tree, true);
        area.set_editable(&mut tree, true);
        dispatch(&mut tree, root);
        assert!(
            (area_height(&tree, &area) - baseline).abs() < 0.01,
            "rehabilitar tampoco cambia el alto"
        );
    }

    #[test]
    fn text_area_auto_1e_widget_id_and_listeners_survive_scroll() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        area.set_value(&mut tree, &"linea\n".repeat(20));
        let id = area.widget();

        let changes = Rc::new(Cell::new(0_u32));
        let change_sink = Rc::clone(&changes);
        area.set_on_change(Some(Box::new(move |_text: &str| {
            change_sink.set(change_sink.get() + 1);
        })));
        let scrolls = Rc::new(Cell::new(0_u32));
        let scroll_sink = Rc::clone(&scrolls);
        tree.set_on_scroll(
            id,
            Box::new(move |_tree: &mut WidgetTree, _offset: [f32; 2]| {
                scroll_sink.set(scroll_sink.get() + 1);
            }),
        );

        let line = area.auto_one_line_height(&mut tree);
        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 0.0,
                max_height: Some(line * 2.0),
            },
        );
        dispatch(&mut tree, root);
        assert!(tree.contains(id), "el contenedor sigue vivo");
        assert_eq!(area.widget(), id, "el WidgetId no cambia");
        assert!(tree.scroll_max(id)[1] > 0.0, "pasa a scroll interno");

        assert!(tree.invoke_on_key(id, &key_char('x')));
        assert_eq!(changes.get(), 1, "on_change sigue operativo");

        let _ = tree.set_scroll_offset(id, [0.0, 0.0]);
        let before = scrolls.get();
        let applied = tree.set_scroll_offset(id, [0.0, tree.scroll_max(id)[1]]);
        assert!(applied[1] > 0.0);
        assert!(scrolls.get() > before, "on_scroll sigue operativo");
        assert_eq!(area.widget(), id);
    }

    #[test]
    fn text_area_auto_1e_normalizes_bounds() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());

        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: f32::NAN,
                max_height: Some(f32::INFINITY),
            },
        );
        match area.height_mode() {
            TextAreaHeightMode::Auto {
                min_height,
                max_height,
            } => {
                assert!(
                    min_height.is_finite() && min_height > 0.0,
                    "NaN → mínimo real"
                );
                assert_eq!(max_height, None, "+inf → sin tope");
            }
            other => panic!("modo inesperado: {other:?}"),
        }

        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: -5.0,
                max_height: Some(-1.0),
            },
        );
        match area.height_mode() {
            TextAreaHeightMode::Auto {
                min_height,
                max_height,
            } => {
                assert!(min_height > 0.0, "negativo → mínimo real");
                assert_eq!(max_height, Some(min_height), "max negativo → min");
            }
            other => panic!("modo inesperado: {other:?}"),
        }

        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 200.0,
                max_height: Some(100.0),
            },
        );
        match area.height_mode() {
            TextAreaHeightMode::Auto {
                min_height,
                max_height,
            } => {
                assert_eq!(min_height, 200.0);
                assert_eq!(max_height, Some(200.0), "min > max ⇒ max = min");
            }
            other => panic!("modo inesperado: {other:?}"),
        }

        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 50.0,
                max_height: Some(200.0),
            },
        );
        match area.height_mode() {
            TextAreaHeightMode::Auto {
                min_height,
                max_height,
            } => {
                assert_eq!(min_height, 50.0);
                assert_eq!(max_height, Some(200.0));
            }
            other => panic!("modo inesperado: {other:?}"),
        }
    }

    #[test]
    fn text_area_auto_1e_fixed_auto_content_fixed_restores_styles() {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let original = tree.style(area.widget()).clone();

        area.set_height_mode(
            &mut tree,
            TextAreaHeightMode::Auto {
                min_height: 100.0,
                max_height: Some(180.0),
            },
        );
        area.set_height_mode(&mut tree, TextAreaHeightMode::Content);
        area.set_height_mode(&mut tree, TextAreaHeightMode::Fixed);

        let restored = tree.style(area.widget());
        assert_eq!(restored.size.height, original.size.height);
        assert_eq!(restored.min_size.height, original.min_size.height);
        assert_eq!(restored.max_size.height, original.max_size.height);
        assert_eq!(restored.align_self, original.align_self);

        assert!(tree.compute_layout(root, viewport()));
        assert!(
            (area_height(&tree, &area) - 140.0).abs() < 0.01,
            "Fixed recupera el alto de las opts"
        );
    }

    /// SelectAll del menú en 2000 líneas dentro de un viewport pequeño:
    /// conserva tiradores, pide mostrar el menú con rect finito dentro de la
    /// ventana y cada extremo se muestra solo si su caret es visible.
    #[test]
    fn select_all_from_menu_keeps_handles_and_clamps_rect_to_viewport() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, opts());
        let text = (0..2000)
            .map(|i| format!("linea {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        area.set_value(&mut tree, &text);
        dispatch(&mut tree, root);

        area.select_all_from_menu(&mut tree, Some(None));

        let handles = area
            .touch_selection
            .borrow()
            .handles()
            .expect("SelectAll del menú conserva tiradores");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 1, "SelectAll reabre el menú UNA vez");
        let rect = shows[0].rect;
        assert!(
            rect.x.is_finite()
                && rect.y.is_finite()
                && rect.width.is_finite()
                && rect.height.is_finite()
        );
        assert!(rect.x >= 0.0 && rect.y >= 0.0);
        assert!(rect.x + rect.width <= 600.0 + 0.01);
        assert!(rect.y + rect.height <= 400.0 + 0.01);
        assert_eq!(
            tree.style(handles.start).display,
            taffy::Display::Flex,
            "inicio visible al tope del documento"
        );
        assert_eq!(
            tree.style(handles.end).display,
            taffy::Display::None,
            "fin fuera del viewport interno"
        );

        let max = tree.scroll_max(area.widget())[1];
        assert!(max > 0.0, "fixture: el área scrollea");
        tree.set_scroll_offset(area.widget(), [0.0, max]);
        dispatch(&mut tree, root);

        assert_eq!(
            tree.style(handles.start).display,
            taffy::Display::None,
            "inicio oculto tras scroll al final"
        );
        assert_eq!(
            tree.style(handles.end).display,
            taffy::Display::Flex,
            "fin visible tras scroll al final"
        );
        let updated = guard.fake().borrow().shows.last().copied().expect("show");
        assert!(updated.rect.width.is_finite() && updated.rect.height.is_finite());
        assert!(updated.rect.y >= 0.0 && updated.rect.y + updated.rect.height <= 400.0 + 0.01);
    }

    // ------------------------------------------------------------------
    // Parpadeo del caret en TextArea: one-shot interno, fase, reinicios y
    // cancelación (espejo de los blink_* de TextField).
    // ------------------------------------------------------------------

    const BLINK_HALF_MS: u64 = 530;
    const BLINK_FULL_MS: u64 = 1060;

    /// Área enfocada con reloj controlado en `t0`: el listener de foco
    /// sincroniza las visuales y arma el one-shot del blink.
    fn focused_blink_area() -> (WidgetTree, WidgetId, TextArea, Instant) {
        let (mut tree, root) = tree_with_root();
        let area = TextArea::new(&mut tree, root, TextAreaOpts::default());
        let t0 = Instant::now();
        tree.set_clock_now(t0);
        tree.set_focus(Some(area.widget()));
        (tree, root, area, t0)
    }

    #[test]
    fn area_blink_foco_arma_wake() {
        let (tree, _root, area, _t0) = focused_blink_area();

        assert!(matches!(tree.paint(area.ids.caret), Paint::Solid { .. }));
        assert_eq!(tree.pending_wakes(), 1, "el foco arma un único one-shot");
    }

    #[test]
    fn area_blink_alterna_530_y_1060() {
        let (mut tree, _root, area, t0) = focused_blink_area();

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(area.ids.caret), Paint::None));

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_FULL_MS));
        assert!(matches!(tree.paint(area.ids.caret), Paint::Solid { .. }));
    }

    #[test]
    fn area_blink_entrega_tardia() {
        let (mut tree, _root, area, t0) = focused_blink_area();

        tree.deliver_due_wakes(t0 + Duration::from_millis(1700));
        assert!(matches!(tree.paint(area.ids.caret), Paint::None));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(2120)),
            "la entrega tardía salta a la siguiente mitad del período"
        );
    }

    #[test]
    fn area_blink_edicion_reinicia() {
        let (mut tree, _root, area, t0) = focused_blink_area();

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(area.ids.caret), Paint::None));

        tree.set_clock_now(t0 + Duration::from_millis(600));
        area.insert_text(&mut tree, "x");

        assert!(matches!(tree.paint(area.ids.caret), Paint::Solid { .. }));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(600 + BLINK_HALF_MS))
        );
    }

    #[test]
    fn area_blink_mover_caret_reinicia() {
        let (mut tree, _root, area, t0) = focused_blink_area();
        area.set_value(&mut tree, "ab");

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(area.ids.caret), Paint::None));

        tree.set_clock_now(t0 + Duration::from_millis(700));
        area.set_caret(&mut tree, 0);
        assert_eq!(area.state().borrow().cursor(), 0);

        assert!(matches!(tree.paint(area.ids.caret), Paint::Solid { .. }));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(700 + BLINK_HALF_MS))
        );
    }

    #[test]
    fn area_blink_sync_sin_cambios_no_reinicia() {
        let (mut tree, _root, area, t0) = focused_blink_area();
        let expected = Some(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert_eq!(tree.next_wake_deadline(), expected);

        tree.set_clock_now(t0 + Duration::from_millis(200));
        area.sync_visuals(&mut tree);

        assert_eq!(
            tree.next_wake_deadline(),
            expected,
            "una sincronización sin cambios de instantánea no reinicia la fase"
        );
        assert_eq!(tree.pending_wakes(), 1);
    }

    #[test]
    fn area_blink_blur_cancela() {
        let (mut tree, _root, area, _t0) = focused_blink_area();
        assert_eq!(tree.pending_wakes(), 1);

        tree.set_focus(None);

        assert_eq!(tree.pending_wakes(), 0, "sin foco no queda one-shot");
        assert!(
            matches!(tree.paint(area.ids.caret), Paint::None),
            "sin foco el caret no se pinta"
        );
    }

    #[test]
    fn area_blink_ventana_inactiva() {
        let (mut tree, _root, area, t0) = focused_blink_area();
        assert_eq!(tree.pending_wakes(), 1);

        tree.set_clock_now(t0 + Duration::from_millis(100));
        tree.set_window_active(false, t0 + Duration::from_millis(100));
        assert_eq!(tree.pending_wakes(), 0, "ventana inactiva detiene el blink");
        assert!(matches!(tree.paint(area.ids.caret), Paint::Solid { .. }));

        tree.set_clock_now(t0 + Duration::from_millis(200));
        tree.set_window_active(true, t0 + Duration::from_millis(200));
        assert_eq!(tree.pending_wakes(), 1, "reactivar rearma el one-shot");
        assert!(matches!(tree.paint(area.ids.caret), Paint::Solid { .. }));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(200 + BLINK_HALF_MS))
        );
    }

    #[test]
    fn area_blink_no_invalida_layout() {
        let (mut tree, root, area, t0) = focused_blink_area();
        assert!(
            tree.compute_layout(root, viewport()),
            "el layout del área debe computar"
        );
        assert!(
            !tree.needs_layout(viewport()),
            "el compute deja el layout limpio"
        );

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(area.ids.caret), Paint::None));
        assert!(
            !tree.needs_layout(viewport()),
            "el tick de blink solo repinta el caret, no ensucia el layout"
        );
    }

    // ------------------------------------------------------------------
    // U3-E1: coordenadas de editores bajo un ancestro `Position::Fixed`.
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
                    height: length(200.0),
                },
                ..Style::default()
            },
            Paint::None,
        )
    }

    #[test]
    fn e1_text_area_hit_test_under_fixed_ignores_ancestor_scroll() {
        let (mut tree, root) = tree_with_root();
        let (scroller, _content) = e1_scroller(&mut tree, root);
        let fixed = e1_fixed_node(&mut tree, scroller);
        let area = TextArea::new(&mut tree, fixed, opts());
        area.set_value(&mut tree, "abcdef");
        area.set_caret(&mut tree, 3);
        tree.set_focus(Some(area.widget()));
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, viewport()));

        assert_eq!(
            tree.set_scroll_offset(scroller, [0.0, 20.0]),
            [0.0, 20.0],
            "fixture: el scroller ancestro admite offset"
        );

        let container_abs = tree.absolute_rect(area.widget()).expect("rect del área");
        assert!(
            (container_abs[1] - 15.0).abs() <= 0.5,
            "el área cuelga del nodo fijo anclado a la raíz: {}",
            container_abs[1]
        );
        let text_abs = tree.absolute_rect(area.ids.text).expect("rect del texto");
        let text_origin = absolute_origin(&tree, area.ids.text).expect("origen del texto");
        assert!(
            (text_origin[0] - text_abs[0]).abs() <= 0.5
                && (text_origin[1] - text_abs[1]).abs() <= 0.5,
            "absolute_origin del texto coincide con absolute_rect: {text_origin:?} vs {text_abs:?}"
        );

        let layout = area_layout(&mut tree, &area);
        let local_x = (layout.caret_x(3) + layout.caret_x(4)) * 0.5;
        let caret = layout.caret_rect(0);
        let local_y = caret.y + caret.height * 0.5;
        let hit = area.touch_index_at(&mut tree, [text_abs[0] + local_x, text_abs[1] + local_y]);
        assert_eq!(
            hit.map(|(index, _)| index),
            Some(3),
            "el click en la celda 3 bajo Fixed coincide con el layout absoluto"
        );
    }

    #[test]
    fn e1_text_area_scroll_without_fixed_keeps_previous_geometry() {
        let (mut tree, root) = tree_with_root();
        let (scroller, content) = e1_scroller(&mut tree, root);
        let area = TextArea::new(&mut tree, content, opts());
        area.set_value(&mut tree, "abcdef");
        area.set_caret(&mut tree, 3);
        tree.set_focus(Some(area.widget()));
        assert!(tree.compute_layout(root, viewport()));
        area.sync_visuals(&mut tree);
        assert!(tree.compute_layout(root, viewport()));

        let before = tree.absolute_rect(area.ids.text).expect("rect sin scroll")[1];
        assert_eq!(
            tree.set_scroll_offset(scroller, [0.0, 20.0]),
            [0.0, 20.0],
            "fixture: scroll aplicado"
        );
        let after = tree.absolute_rect(area.ids.text).expect("rect con scroll");
        assert!(
            (after[1] - (before - 20.0)).abs() <= 0.5,
            "sin Fixed el scroll ancestro resta 20 px: {before} → {}",
            after[1]
        );
        let origin = absolute_origin(&tree, area.ids.text).expect("origen con scroll");
        assert!(
            (origin[0] - after[0]).abs() <= 0.5 && (origin[1] - after[1]).abs() <= 0.5,
            "sin Fixed absolute_origin conserva la semántica previa: {origin:?} vs {after:?}"
        );
    }
}
