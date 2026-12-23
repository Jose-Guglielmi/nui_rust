//! Campo de texto single-line (Fase 7).
//!
//! [`TextField`] es un componente retained-mode construido sobre
//! [`WidgetTree`]: crea un subárbol pequeño y registra los handlers de click,
//! tecla, foco y blur. El estado de edición (texto, cursor y selección en
//! índices de char) vive en un [`TextEditState`] compartido vía
//! `Rc<RefCell<_>>`; el portapapeles es opcional y se comparte entre campos
//! con `Rc<RefCell<Clipboard>>`.
//!
//! # Subárbol
//!
//! ```text
//! container (Solid, posición Relative, padding-h, fila, align-items center)
//! ├── selection_rect (absoluto, Solid, DEBAJO del texto)
//! ├── label          (Paint::Text: presentación; preedit crudo si lo hay)
//! ├── placeholder    (Paint::Text: placeholder si el confirmado está vacío)
//! ├── caret          (absoluto, Solid: solo con foco)
//! └── underline pool (Solid absoluto, creado bajo demanda por preedit;
//!                     `Paint::None` cuando no hay composición)
//! ```
//!
//! El `selection_rect` y el `caret` son hijos absolutos: no participan en el
//! flujo flexbox y se posicionan con `inset` relativo al **border box** del
//! contenedor (taffy resuelve el origen absoluto ahí), por eso a la x del
//! caret/selección se le suma `horizontal_padding`.
//!
//! # Fuente única de verdad visual
//!
//! [`TextField::sync_visuals`] recalcula TODOS los paints y geometrías a
//! partir del estado y del foco del árbol:
//!
//! * `label` = texto del estado (o vacío).
//! * `placeholder` visible solo si el texto confirmado está vacío y no hay
//!   preedit, con o sin foco.
//! * `caret` visible solo con foco, en `caret_x + horizontal_padding`.
//! * `selection_rect` visible solo con selección, con el `selection_span`
//!   del layout y el mismo offset de padding.
//! * fondo del contenedor según foco.
//!
//! Los handlers llaman a esta sincronización después de cada cambio; los
//! textos y colores se escriben con [`WidgetTree::set_paint`] y la geometría
//! del caret/selección con [`WidgetTree::set_style`].
//!
//! # Teclado y portapapeles
//!
//! * `Enter` dispara [`TextFieldOpts::on_enter`] (si existe) y consume la
//!   tecla siempre.
//! * El resto de teclas se delega en [`TextEditState::apply_key`]:
//!   [`EditAction::None`] no consume, [`EditAction::Changed`] sincroniza y
//!   consume, `Copy`/`Cut` escriben al portapapeles y `Paste` lee e inserta.
//! * Sin portapapeles disponible (desktop default o `None` explícito),
//!   copiar/cortar/pegar siguen consumiendo la tecla pero no hacen nada
//!   (no-op). En Android el default es el handle perezoso de plataforma.
//!
//! # Limitaciones v1
//!
//! * El click usa el handler CON POSICIÓN ([`crate::tree::WidgetTree::set_on_click_at`]):
//!   la x de ventana se pasa a x local (origen absoluto del contenedor +
//!   padding izquierdo) y [`crate::text::TextLayout::index_at_x`] devuelve el
//!   índice de char, que se aplica con
//!   [`TextEditState::set_cursor_at_char`]. Si el layout aún no se computó no
//!   hay origen absoluto y se DEGRADA al comportamiento v1 (caret al final),
//!   documentado en el handler.
//! * Para obtener `caret_x`/`selection_span` la sincronización vuelve a
//!   shapear el texto con el [`crate::text::TextSystem`] público: el cache de
//!   measure del árbol sigue siendo el que usa el layout, pero esta métrica
//!   concreta no es accesible desde fuera de [`crate::tree`].
//! * Blink del caret: hay blink automático por wakes one-shot (2B-D4,
//!   `text_editor_common.rs`), armado mientras el campo tiene foco y la
//!   ventana está activa. [`TextField::blink_phase`] +
//!   [`TextField::set_caret_visible`] quedan disponibles para conducirlo a mano.
//! * IME: el preedit se pinta como texto de PRESENTACIÓN (crudo) con su
//!   subrayado y el caret de composición; el texto confirmado NO se toca hasta
//!   el `Commit`/`FinishComposing`. Ver [`TextField::handle_ime_event`].
//!
//! # Selección táctil (long press, doble tap, menú y tiradores)
//!
//! El campo instala un listener INTERNO de long press SOLO en el contenedor
//! (`add_internal_long_press_listener`; el slot `set_on_long_press` queda libre
//! para el consumidor). Al vencer el
//! deadline del `InputState` (500 ms, sin duplicar timers aquí):
//!
//! * `Started` cierra el gesto previo, hace hit-test de CELDA sobre la
//!   PRESENTACIÓN (preedit crudo incluido) ANTES de tocar la composición y
//!   selecciona la palabra UAX #29 ([`TextEditState::select_word_at`]). Si el
//!   press cae sobre una palabra visible que INTERSECTA el rango presentacional
//!   del preedit y hay composición activa, la CONFIRMA con
//!   [`TextEditState::commit_preedit`] (no la descarta): la palabra completa
//!   —prefijo confirmado + preedit— queda seleccionada, `on_change` corre UNA
//!   vez si el confirmado cambió y el snapshot canónico `composing = false` se
//!   publica UNA vez. Fuera de palabra/padding, o sobre otra palabra confirmada
//!   que no intersecta el preedit, se conserva el `clear_preedit` previo (sin
//!   materializar texto). La base de `Cancelled` se captura antes y se
//!   remapea/clampa al texto confirmado nuevo para no restaurar índices stale.
//!   Enfoca el owner vía `open_menu` y crea perezosamente menú + dos tiradores
//!   visuales de 18×18
//!   con una caja táctil transparente de 48×48 centrada en cada uno. La
//!   intención de IME (`ime_active`) previa se conserva EXACTA: encendida
//!   sigue encendida y apagada sigue apagada. Solo los tiradores llevan
//!   listener interno de drag táctil (`add_internal_touch_drag_listener`): el
//!   contenedor conserva pan/tap normales.
//!   Con un presenter nativo instalado el `Started` NO muestra el ActionMode:
//!   deja foco, intención de IME, selección, base/ancla, reveal, tiradores y
//!   el pending D0 listos, y el `show` ocurre una única vez en `Ended` (nunca
//!   con el dedo DOWN). Sin presenter se conserva la apertura engine inmediata.
//!   Si la selección PREVIA es colapsada/`None`, una PALABRA bajo el dedo
//!   gana SIEMPRE: el rect EXACTO del caret ya NO la suprime (long press
//!   táctil = selección) y basta con caer sobre una celda con palabra. Sin
//!   palabra, un press dentro del rect exacto del caret o de la banda
//!   `TOUCH_TAP_MAX_DISTANCE` (8 px) conserva la conducta colapsada: NO se
//!   llama a `select_word_at`, NO se inventa ancla/rango, NO se crean
//!   tiradores y se abre el menú con la máscara colapsada actual (Paste +
//!   SelectAll si aplican), conservando caret e intención de IME exactos.
//!   `OutsideText` (padding/zona vacía CON layout y texto) colapsa aunque esté
//!   lejos del caret. Sin
//!   layout se degrada al flujo de palabra (conservador: no se clasifica near
//!   sin geometría). El índice de palabra usa la CELDA visual bajo el dedo (no
//!   la frontera de caret de la derecha), para que la mitad derecha de una
//!   letra seguida de coma/espacio seleccione la palabra.
//!   Sin texto NO se inventa rango ni se crean tiradores: si la máscara
//!   resultante tiene acciones (editable con clipboard) se abre un menú
//!   Paste-only junto al caret; si está vacía solo se enfoca el owner,
//!   conservando la intención de IME previa.
//! * `Moved` extiende desde el ancla de palabra con ajuste de grafema.
//!   `Ended` consume el pending D1 (si existe) y abre el menú nativo UNA sola
//!   vez con la selección/geometría actuales: rama palabra vía
//!   `reopen_touch_menu`, rama caret reutilizando `open_collapsed_caret_menu`
//!   con el `start_position` y la intención de IME exacta capturados. Sin
//!   pending conserva el comportamiento engine (no-op). `Cancelled` (sistema,
//!   blur de ventana o segundo dedo) descarta el pending sin abrir, restaura la
//!   selección base (o deselecciona), elimina menú/tiradores y publica snapshot
//!   sin `on_change`.
//!
//! El **doble tap táctil** (300 ms / 24 px, W2/DT-04) comparte ese mismo
//! pipeline: se instala un listener INTERNO de doble tap SOLO en el contenedor
//! (`add_internal_double_tap_listener`; el slot `set_on_double_tap` queda libre
//! para el consumidor; aditivo, sin
//! reemplazar click/foco/long press) y su handler ejecuta el `Started` descrito
//! arriba y, acto seguido, el `Ended` equivalente. Así el commit del preedit
//! intersectante, la selección de palabra, los tiradores, el menú y la
//! intención de IME tienen UNA sola implementación. Con presenter nativo el
//! `Started` difiere el ActionMode y el `end` inmediato lo muestra una única
//! vez (no queda un pending que un click posterior pueda reabrir); sin
//! presenter el menú engine ya está abierto y el `end` es no-op. Como el
//! `InputState` despacha el doble tap DESPUÉS del click del segundo tap, la
//! selección/menú finales sobreviven al click que normalmente desactiva la UI.
//! La captura de long press PENDIENTE del mismo widget no rompe la pareja: solo
//! su activación real, un pan, un segundo dedo o una cancelación la descartan.
//! Padding/separadores, `disabled` y ids removidos se comportan EXACTAMENTE
//! como el long press (misma paridad; sin inventar selección).
//!
//! El drag de un tirador fija el extremo opuesto y aplica
//! `set_selection(fixed, nuevo)` (dirección y grafemas preservados);
//! `Cancelled` restaura la base y `Ended` conserva/reabre el menú junto a la
//! selección. Las acciones del menú se despachan como sus atajos
//! `cmd+c/x/v/a` por [`TextField::handle_key`], de modo que `on_change` y el
//! snapshot siguen teniendo UNA sola ruta; Action/Dismiss conservan la
//! intención de IME exacta del gesto.
//!
//! # Notificación de cambios (`on_change`)
//!
//! [`TextField::set_on_change`] instala UN callback que corre exactamente una
//! vez por cada mutación del **texto confirmado** (tecla física, pegar/cortar,
//! [`TextField::set_value`], `ImeEvent::Commit` y las operaciones Android
//! `CommitText`/`FinishComposing`). Mover el cursor, cambiar la selección, el
//! foco o la composición NO lo dispara. La ranura usa epoch: si el propio
//! callback reemplaza/limpia `on_change`, el cambio es explícito y no se
//! restaura el callback viejo. Las ediciones anidadas no re-emiten de forma
//! inmediata (la ranura está tomada), igual que en
//! [`crate::text_area::TextArea`].
//!
//! # Entrada de texto Android (`TextInputRegistration`, automática)
//!
//! En builds `target_os = "android"` el campo instala su
//! [`crate::text_input::TextInputRegistration`] al construirse. El snapshot es
//! `SingleLine`, `cursor_rect: None` y deriva su acción de editor de la política
//! de `Enter`: `Done` cuando hay `on_enter` (y, por tanto, submit por defecto),
//! `Next` si el consumidor la configura, o `None` sin handler. También deriva
//! la vista de composición compartida (texto de presentación con el preedit
//! crudo). El callback `apply` traduce cada [`crate::text_input::TextInputOp`]
//! con `apply_text_input_op` y mapea el resultado a
//! [`crate::text_input::Disposition`] SIN revalidar sesión/seq/ack (lo hace el
//! árbol); el snapshot de cambio lo encola el árbol al salir del `apply`, salvo
//! el gate D5, que reafirma explícitamente el snapshot canónico.
//! Tras un `Applied` re-sincroniza visuales SOLO si `repaint`, pero rearma
//! SIEMPRE el auto-reveal del caret con la geometría de presentación fresca
//! (también un `SetSelection` redundante sin repintado puede recentrar el caret
//! fuera de viewport; el reveal es no-op si ya está visible).
//!
//! Durante un gesto táctil ACTIVO (`selection.is_active()`: long-press
//! pendiente, arrastre de tirador o menú/tiradores ya abiertos tras el
//! `Ended`), un
//! comando puramente de estado IME (`SetSelection`, `SetComposingRegion`,
//! `FinishComposing`, `SetComposingText` vacío) NO desactiva el gesto ni aplica
//! su shadow: se reafirma el snapshot canónico Rust→Java y se responde
//! `Applied` sin repintado ni `on_change`, conservando selección, tiradores,
//! menú y pending. `CommitText`, `DeleteSurrounding`,
//! `SetComposingText` no vacío y `PerformEditorAction` siguen siendo comandos
//! reales y desactivan el gesto como antes.
//!
//! `EndSession(FocusLost)` conserva el preedit hasta el listener de blur, que lo
//! confirma en blur real o lo preserva al enfocar el menú. Otras terminaciones
//! descartan; `FinishComposing` materializa dentro de una sesión activa.
//! `PerformEditorAction(Done|Next|None)` confirma primero cualquier preedit
//! activo y luego sigue la misma ruta que `Enter` físico, una sola vez al
//! handler configurado. `None` se acepta como fallback para IMEs que entreguen
//! la acción aunque el snapshot anterior aún no anuncie botón de acción.
//! `CommitText`/`ImeEvent::Commit` terminado en salto confirma primero el
//! prefijo (o el preedit vigente si el payload solo trae el salto) y después
//! enruta ese salto por la misma ruta de Enter; los saltos interiores siguen
//! siendo texto y se sanea a espacio en single-line.
//! `Go`/`Search`/`Send` no se reinterpretan como `Enter`.
//! En Android, Enter físico con preedit también confirma el estado Rust y
//! publica un snapshot sin composición antes de invocar el handler; en desktop
//! se conserva el preedit y Enter no envía hasta que el IME lo cierre.
//! [`crate::text_area::TextArea`] conserva su contrato: no despacha acciones
//! de editor y `Enter` multilínea no se convierte en submit.
//!
//! La ruta LEGADA [`crate::config::ImeEvent`] de
//! [`TextField::handle_ime_event`] se conserva y aplica **cualquier** evento que
//! reciba (con o sin `TextInputRegistration` activo): la autoridad la decide el
//! `App`. Si `AndroidImeBridge::install` funcionó, el `App` no entrega la ruta
//! legacy para evitar el commit duplicado; si falló, la conserva. Este
//! componente no consulta bridge global ni infiere autoridad del registro. El
//! teclado físico (`KeyInfo`) tampoco se gatea.
//!
//! # IME y teclado virtual (B5.4)
//!
//! [`TextField::new`] instala un [`WidgetTree::set_ime_receiver`] en el
//! contenedor en TODAS las plataformas. `App` entrega cada `ImeEvent` con
//! [`WidgetTree::dispatch_ime`] y el árbol lo enruta al campo enfocado con
//! receptor y `text_input_enabled`, descartando preedit/commit tardíos. La
//! ruta manual (`EngineConfig::with_ime_handler`) sigue disponible y puede
//! delegar en [`TextField::handle_ime_event`].
//!
//! La intención de teclado la sincroniza el ÁRBOL con el foco: al enfocar un
//! editor capaz marca [`WidgetTree::ime_active`] y al salir lo limpia;
//! `set_text_input_enabled` lo apaga o reenciende. El campo ya no llama a
//! `set_ime_active` en foco/blur.
//!
//! ```text
//! foco → sync_ime_active_to_focus (ime_active automático)
//!        ↓
//! App::sync_ime_state (poll por frame) → should_allow_ime(ime_active, focused)
//!        ↓
//! Window::set_ime_allowed(true/false) → teclado virtual de Android
//!        ↓
//! ImeEvent → tree.dispatch_ime → receptor del TextField → handle_ime_event
//! ```
//!
//! `ime_active == focused` es la condición que enciende el teclado. Al
//! desmontar el campo no hace falta limpiar nada: `delete_subtree_hooked`
//! (interno del árbol) borra `ime_active` si el widget eliminado era el que lo
//! pedía y libera el receptor IME de la ranura del nodo.
//!
//! Además, cada click en el campo (`WidgetTree::request_ime`) registra una
//! re-petición: si el campo ya estaba enfocado, `ime_active`/`focused` no
//! cambian y el motor no vería ninguna transición. El serial permite una
//! llamada extra a `set_ime_allowed(true)` por toque. Es *best effort*: en
//! Android depende de que el runtime acepte re-mostrar el teclado
//! (`SHOW_IMPLICIT` en android-activity 0.6.1), comportamiento pendiente de
//! QA en dispositivo; el motor no reabre solo tras `Ime::Disabled` para que
//! "atrás" pueda ocultar el teclado. El click NO emite `on_enter`/`on_change`
//! ni altera el texto.
//!
//! # Evitación automática del teclado (CP-1)
//!
//! Al construirse, el campo registra en su contenedor (el widget que recibe
//! foco e intención de IME) el margen
//! [`crate::text_selection::SELECTION_REVEAL_MARGIN`] para que la evitación del
//! IME del motor deje visible el envelope de los tiradores de selección. Con la
//! evitación automática activa y el teclado visible, un foco con scroller
//! ancestro se revela inflando el borde inferior del target con ese margen, sin
//! reserva extra en la raíz. Sin scroller ancestro el core recurre al fallback de
//! raíz (`2 × margen`), que es *best effort*: solo produce el desplazamiento
//! esperado cuando la raíz centra el campo; con una raíz `flex-start` o contenido
//! más alto que el viewport hace falta un scroller real para garantizar el
//! reveal. Con el teclado cerrado (inset `0`) o la evitación desactivada no hay
//! efecto alguno sobre el layout.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};

use taffy::prelude::{AlignItems, Display, FlexDirection, Position, Rect, Size, auto, length};
use taffy::{Layout, Style};

use crate::WakeSignal;
use crate::clipboard::Clipboard;
use crate::color::srgb_rgba_from_hex;
use crate::config::ImeEvent;
use crate::double_tap::DoubleTapInfo;
use crate::drag::{DragInfo, DragPhase};
#[cfg(any(target_os = "android", test))]
use crate::keyboard::KeyModifiers;
use crate::keyboard::{EngineKey, KeyInfo};
use crate::listeners::{ListenerId, ListenerPhase};
use crate::long_press::{LongPressInfo, LongPressPhase};
use crate::text::{TextLayout, TextLayoutOptions, TextPointHit, TextStyle};
use crate::text_composition::{
    EditorLayoutCache, EditorView, ShapingText, layout_cached, layout_cached_with_options,
    new_editor_layout_cache,
};
use crate::text_edit::{EditAction, TextEditSnapshot, TextEditState, word_range_at};
use crate::text_editor_common::{
    CaretBlink, CaretSnapshot, ChangeSlot, EditorFlags, absolute_origin, absolute_style,
    default_clipboard, ime_commit_prefix, notify_change_if_net, placeholder_visible,
    read_clipboard, read_only_allows_key, restore_ime_intent, split_terminal_line_break,
    text_paint, write_clipboard,
};
use crate::text_selection::{
    HANDLE_SIZE, HANDLE_TEXT_GAP, HandleKind, MenuActionHandler, PendingLongPress,
    PendingLongPressBranch, SELECTION_REVEAL_MARGIN, SelectionAction, SelectionEndpoints,
    SelectionHandles, SelectionMenuContext, SelectionMenuMask, SelectionMenuOptions,
    SelectionMenuRect, TouchSelection, action_handler, clamp_menu_rect_to_visible,
    handle_origin_below, open_menu_with_context, point_near_caret,
    register_pending_selection_gesture, selection_menu_presenter_installed,
    unregister_pending_selection_gesture, update_selection_menu_rect,
};
use crate::tree::{
    Border, ChangeListener, FocusOrigin, FocusPolicy, OverflowContribution, Paint, WidgetId,
    WidgetTree,
};

#[cfg(any(target_os = "android", test))]
use crate::text_input::{
    ApplyOutcome, Disposition, EndReason, TextInputEditorSnapshot, TextInputEvent, TextInputKind,
    TextInputOp, TextInputRegistration, TextInputShadow, Utf16Selection, apply_text_input_op,
    char_to_utf16_clamped, editor_snapshot_from_edit,
};
use crate::text_input::{InputFilter, KeyboardType, TextInputAction};

/// Mitad del periodo del parpadeo del caret, en milisegundos.
///
/// El caret se muestra durante `CARET_BLINK_HALF_PERIOD_MS` y se oculta
/// durante otro tanto (periodo completo 1060 ms ≈ el blink estándar de los
/// editores). Ver [`TextField::blink_phase`].
pub const CARET_BLINK_HALF_PERIOD_MS: u64 = 530;

/// Margen horizontal (px lógicos) que el autoscroll deja entre el caret y el
/// borde del content box.
const REVEAL_MARGIN: f32 = 2.0;

/// Margen vertical (px lógicos) entre el bottom del tirador y el fallback del
/// menú: `handle_top + HANDLE_SIZE + MENU_HANDLE_MARGIN`.
const MENU_HANDLE_MARGIN: f32 = 2.0;

/// Callback que se invoca al pulsar `Enter` con el campo enfocado.
///
/// Recibe el árbol completo mutable: el handler puede mover el foco, abrir un
/// diálogo, validar el valor, etc. La tecla `Enter` se consume siempre, tenga
/// o no handler.
pub type EnterHandler = Box<dyn FnMut(&mut WidgetTree)>;

/// Interceptor de Enter. `true` consume la tecla sin insertar salto; `false`
/// deja continuar el comportamiento vigente del editor.
pub type EnterInterceptor = Box<dyn FnMut(&mut WidgetTree, &TextEditSnapshot) -> bool>;

/// Callback para Backspace con caret en cero y sin selección. Su presencia
/// consume esa tecla (incluido cuando el texto está vacío).
pub type BackspaceAtStartHandler = Box<dyn FnMut(&mut WidgetTree, &TextEditSnapshot)>;

/// Callback invocado cuando el **texto confirmado** del campo cambia.
///
/// No recibe el árbol. El orden respecto a `sync_visuals` depende de la ruta:
/// en `apply` de protocolo (Android) el callback corre ANTES del sync para que
/// un validador/tinte de capas superiores vea el estado nuevo en el hook
/// visual; en tecla física, `set_value` y `ImeEvent::Commit` legacy corre
/// DESPUÉS del sync (la `ui` reaplica su paint tras esas rutas). En todos los
/// casos el motor suelta cualquier préstamo del estado antes de invocarlo, así
/// que el consumidor puede leer el valor sin `BorrowMutError`. Mover el
/// cursor, cambiar la selección o la composición NO lo dispara.
pub type ChangeHandler = Box<dyn FnMut(&str)>;

/// Hook invocado al FINAL de cada sincronización visual del campo.
///
/// Recibe el árbol completo mutable y NO se ejecuta con ningún `Ref`/`RefMut`
/// del campo prestado. Sirve a consumidores (p. ej. `ui`) para repintar un
/// tinte/apariencia propia encima del paint del engine sin capturar el árbol
/// desde `on_change`. Puede llamar a `sync_visuals` de forma reentrante: la
/// ranura ya está tomada, así que la sincronización anidada no reentra en el
/// hook.
///
/// Orden relativo a `on_change`: en `apply` de protocolo con texto cambiado,
/// `on_change` corre antes del sync, así que el hook ve la validación/tinte
/// nuevos. En tecla física, `set_value` e `ImeEvent::Commit` legacy, el sync
/// (y por tanto el hook) corre antes de `on_change`; la `ui` reaplica
/// `apply_state_paint` después de esas rutas no-protocolo. En click, foco,
/// blur real puede emitir `on_change` al confirmar un preedit; los demás
/// cambios visuales/de composición y `EndSession` no lo emiten.
///
/// Un pánico del hook se propaga y el hook queda perdido hasta reinstalarlo
/// (misma política que los handlers del motor); no se captura ni se reintenta.
pub type VisualSyncHandler = Box<dyn FnMut(&mut WidgetTree)>;

/// Ranura del hook visual con epoch para respetar reemplazos/limpiezas hechos
/// desde el propio callback.
struct VisualSyncSlot {
    handler: RefCell<Option<VisualSyncHandler>>,
    epoch: Cell<u64>,
}

impl VisualSyncSlot {
    fn new() -> Self {
        Self {
            handler: RefCell::new(None),
            epoch: Cell::new(0),
        }
    }

    fn set(&self, handler: Option<VisualSyncHandler>) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        *self.handler.borrow_mut() = handler;
    }

    fn epoch(&self) -> u64 {
        self.epoch.get()
    }

    fn take(&self) -> Option<VisualSyncHandler> {
        self.handler.borrow_mut().take()
    }

    fn restore_if_unchanged(&self, epoch: u64, handler: Option<VisualSyncHandler>) {
        if self.epoch.get() == epoch {
            *self.handler.borrow_mut() = handler;
        }
    }
}

/// Ejecuta el hook visual fuera de cualquier préstamo del `RefCell`.
fn notify_visual_sync(slot: &VisualSyncSlot, tree: &mut WidgetTree) {
    let epoch = slot.epoch();
    let mut callback = slot.take();
    if let Some(callback) = callback.as_mut() {
        callback(tree);
    }
    slot.restore_if_unchanged(epoch, callback);
}

/// Reveal pendiente del caret/extremo activo dentro del viewport horizontal.
///
/// El flag se arma en las rutas de edición/click/IME y lo consume el hook
/// post-layout (o el camino inmediato si el layout ya está limpio). No retiene
/// el árbol ni callbacks: solo el booleano compartido por los clones.
#[derive(Default)]
struct RevealState {
    pending: Cell<bool>,
    /// Listener PostLayout one-shot (fase Internal) que consume `pending`.
    /// Se guarda para poder quitarlo al re-armar y desde el propio hook.
    listener: Cell<Option<ListenerId>>,
    /// Orden de los scrolls pedidos al recibir el foco con el layout pendiente:
    /// uno posterior sobre un scroll que contiene al campo gana, igual que con
    /// el layout limpio. `None` = lo armó una edición, que siempre revela.
    since: Cell<Option<u64>>,
    /// Un foco con el layout limpio ya se mostró; solo falta repetirlo si la app
    /// cambia el layout antes de que se pinte ([`WidgetTree::settled_frames`]).
    /// `None` = `pending` vale para el próximo layout, sea cuando sea.
    settle: Cell<Option<u64>>,
    /// El pedido viene de la app o de Tab: mostrar el campo entero, no solo su
    /// cursor.
    whole: Cell<bool>,
    /// Listener PostLayout one-shot (fase Internal) INDEPENDIENTE que
    /// recoloca el tirador arrastrado tras el reveal. Antes ambos one-shot
    /// usaban `set_post_layout_hook` (slot por widget): el de reveal en el
    /// contenedor y el de geometría en el tirador, así que no se pisaban entre
    /// sí; ahora siguen siendo dos listeners separados y coexisten en el mismo
    /// pase post-layout.
    handle_listener: Cell<Option<ListenerId>>,
}

/// Opciones de construcción de un [`TextField`].
///
/// Todos los colores son RGBA **sRGB** `0.0..=1.0` (el mismo espacio que
/// [`Paint::Solid`] y [`Paint::Text`]). Los valores por defecto forman un
/// campo neutro oscuro coherente con la paleta de la demo.
///
/// `Clone` se implementa a mano: el handler `on_enter` no es clonable, así que
/// el clon lo deja en `None` (el resto de opciones, incluido el
/// `Rc<RefCell<Clipboard>>`, se comparte).
pub struct TextFieldOpts {
    /// Ancho del campo en px lógicos. Por defecto `220.0`.
    pub width: f32,
    /// Alto del campo en px lógicos. Por defecto `36.0`.
    pub height: f32,
    /// Tamaño de fuente del texto y del placeholder, px lógicos. Por defecto
    /// `14.0`.
    pub font_size: f32,
    /// Padding horizontal interior, px lógicos. Se aplica a ambos lados y es
    /// el offset que se suma a la x del caret y de la selección. Por defecto
    /// `10.0`.
    pub horizontal_padding: f32,
    /// Texto mostrado cuando el campo está vacío (y sin preedit), con o sin
    /// foco. Por defecto vacío.
    pub placeholder: String,
    /// Tipo de teclado solicitado al IME Android. Por defecto
    /// [`KeyboardType::Text`]. Se puede cambiar en vivo con
    /// [`TextField::set_keyboard_type`].
    ///
    /// Si queda en [`KeyboardType::Text`] y [`Self::filter`] es
    /// [`InputFilter::Digits`] o [`InputFilter::Decimal`], el teclado efectivo
    /// se deriva a `Number`/`Decimal`. Un teclado explícito distinto de `Text`
    /// se respeta.
    pub keyboard: KeyboardType,
    /// Filtro aplicado a cada inserción de texto. Por defecto
    /// [`InputFilter::None`]. Se puede cambiar en vivo con
    /// [`TextField::set_input_filter`].
    pub filter: InputFilter,
    /// Radio de las esquinas del fondo, px lógicos. Por defecto `8.0`.
    pub corner_radius: f32,
    /// Borde del contenedor. `None` (default) deja el grosor en 0 y el color
    /// transparente: no altera layout ni apariencia. `Some` aplica grosor y
    /// color vía [`WidgetTree::set_border`] una sola vez en [`TextField::new`];
    /// el borde ocupa layout y desplaza el content box.
    pub border: Option<Border>,
    /// Ancho del caret en px lógicos. Por defecto `2.0`.
    pub caret_width: f32,
    /// Color de fondo del campo SIN foco. Por defecto `#1A1A2E`.
    pub background: [f32; 4],
    /// Color de fondo del campo CON foco. Por defecto `#0F3460`.
    pub background_focused: [f32; 4],
    /// Color del texto escrito. Por defecto `#E8E8F0`.
    pub text_color: [f32; 4],
    /// Color del placeholder. Por defecto `#9AA0B5`.
    pub placeholder_color: [f32; 4],
    /// Color del caret. Por defecto `#4EA8DE`.
    pub caret_color: [f32; 4],
    /// Color del rectángulo de selección (RGBA, con alpha). Por defecto
    /// `#4EA8DE` al 30 %.
    pub selection_color: [f32; 4],
    /// Portapapeles compartido; `None` desactiva copiar/cortar/pegar (las
    /// teclas se siguen consumiendo).
    ///
    /// Default: en Android, `Clipboard::platform_default()` (handle perezoso,
    /// no lee el portapapeles al construir); funciona cuando
    /// `run_android_with_options` ya instaló el backend. En desktop de
    /// producción, handle perezoso del sistema: `arboard` se abre en el primer
    /// copy/cut/paste/menú y, si falla, la operación falla cerrada. Bajo
    /// `cfg(test)` el default desktop es `None` (suite hermética). Los
    /// consumidores directos del engine pueden pasar `None` explícito
    /// (opt-out) o su propio handle.
    pub clipboard: Option<Rc<RefCell<Clipboard>>>,
    /// Callback de `Enter`; `None` solo consume la tecla.
    pub on_enter: Option<EnterHandler>,
}

impl Default for TextFieldOpts {
    fn default() -> Self {
        Self {
            width: 220.0,
            height: 36.0,
            font_size: 14.0,
            horizontal_padding: 10.0,
            placeholder: String::new(),
            keyboard: KeyboardType::Text,
            filter: InputFilter::None,
            corner_radius: 8.0,
            border: None,
            caret_width: 2.0,
            background: srgb_rgba_from_hex(0x1A_1A_2E, 1.0),
            background_focused: srgb_rgba_from_hex(0x0F_34_60, 1.0),
            text_color: srgb_rgba_from_hex(0xE8_E8_F0, 1.0),
            placeholder_color: srgb_rgba_from_hex(0x9A_A0_B5, 1.0),
            caret_color: srgb_rgba_from_hex(0x4E_A8_DE, 1.0),
            selection_color: srgb_rgba_from_hex(0x4E_A8_DE, 0.30),
            clipboard: default_clipboard(),
            on_enter: None,
        }
    }
}

impl Clone for TextFieldOpts {
    fn clone(&self) -> Self {
        Self {
            width: self.width,
            height: self.height,
            font_size: self.font_size,
            horizontal_padding: self.horizontal_padding,
            placeholder: self.placeholder.clone(),
            keyboard: self.keyboard,
            filter: self.filter,
            corner_radius: self.corner_radius,
            border: self.border,
            caret_width: self.caret_width,
            background: self.background,
            background_focused: self.background_focused,
            text_color: self.text_color,
            placeholder_color: self.placeholder_color,
            caret_color: self.caret_color,
            selection_color: self.selection_color,
            clipboard: self.clipboard.clone(),
            // `EnterHandler` es `Box<dyn FnMut>` (no clonable): el clon nace
            // sin callback.
            on_enter: None,
        }
    }
}

/// Ids de los widgets que forman el subárbol del campo.
#[derive(Debug, Clone, Copy)]
struct Ids {
    container: WidgetId,
    selection: WidgetId,
    label: WidgetId,
    placeholder: WidgetId,
    caret: WidgetId,
}

/// Datos visuales inmutables compartidos por todos los handlers.
struct Visuals {
    placeholder: RefCell<String>,
    width: f32,
    font_size: Cell<f32>,
    default_font_size: f32,
    font_weight: Cell<Option<f32>>,
    text_options: Cell<TextLayoutOptions>,
    placeholder_top: f32,
    placeholder_shown: Cell<bool>,
    horizontal_padding: Cell<f32>,
    default_horizontal_padding: f32,
    height: f32,
    caret_width: f32,
    caret_height: f32,
    background: Cell<[f32; 4]>,
    background_focused: Cell<[f32; 4]>,
    default_background: [f32; 4],
    default_background_focused: [f32; 4],
    text_color: Cell<[f32; 4]>,
    default_text_color: [f32; 4],
    placeholder_color: Cell<[f32; 4]>,
    caret_color: [f32; 4],
    selection_color: [f32; 4],
    clipboard: Option<Rc<RefCell<Clipboard>>>,
}

/// Campo de texto single-line retained-mode.
///
/// Construir con [`TextField::new`] sobre un [`WidgetTree`] ya existente; el
/// widget devuelto por [`TextField::widget`] es el contenedor y es el que
/// recibe el foco (`tree.set_focus(Some(campo.widget()))`).
///
/// `Clone` es barato y comparte TODO el estado (todos los campos son `Rc` o
/// `Copy`): el clon es otra asa al mismo campo, útil para mover una copia al
/// handler IME (`EngineConfig::with_ime_handler`) mientras el llamador
/// conserva la suya.
///
/// El caret parpadea con un período de 1060 ms (visible/oculto cada 530 ms)
/// usando un wake INTERNO one-shot del contenedor: se reinicia con cada
/// edición o movimiento del caret y se detiene (caret visible) cuando el campo
/// pierde el foco o la ventana queda inactiva.
#[derive(Clone)]
pub struct TextField {
    ids: Ids,
    state: Rc<RefCell<TextEditState>>,
    visuals: Rc<Visuals>,
    on_enter: Rc<RefCell<Option<EnterHandler>>>,
    on_enter_intercept: Rc<RefCell<Option<EnterInterceptor>>>,
    on_backspace_at_start: Rc<RefCell<Option<BackspaceAtStartHandler>>>,
    /// Acción anunciada al IME para Enter; se comparte con el snapshot.
    text_input_action: Rc<Cell<TextInputAction>>,
    on_change: Rc<ChangeSlot>,
    visual_sync: Rc<VisualSyncSlot>,
    /// Estado editable/enabled compartido y política de foco guardada al
    /// deshabilitar (Fase 1D, U3). En `editable == false`, el `apply` del
    /// protocolo devuelve `ResyncRequired` sin editar. En `enabled == false`,
    /// el foco Internal no pide IME y el key Internal no edita ni consume. La
    /// capa `ui` sincroniza ambos desde su estado `disabled`.
    flags: Rc<EditorFlags>,
    /// Tipo de teclado vigente, compartido con el proveedor de snapshot.
    keyboard: Rc<Cell<KeyboardType>>,
    /// Pool de subrayados de composición (Solid): crece bajo demanda, nunca se
    /// destruye por frame y queda con `Paint::None` cuando no hay preedit.
    underline_pool: Rc<RefCell<Vec<WidgetId>>>,
    /// Estado compartido del gesto táctil (selección por long press, menú y
    /// tiradores). Los clones del campo comparten el MISMO gesto: los handlers
    /// viven en el árbol y deben ver/cerrar el menú que abrió cualquiera de
    /// ellos.
    touch_selection: Rc<RefCell<TouchSelection>>,
    /// Weak al `TouchSelection` REAL en el clon dispatcher del menú (que usa un
    /// estado propio para no crear un ciclo). Permite recrear el gesto tras
    /// SelectAll. `None` en el campo original.
    selection_weak: Option<Weak<RefCell<TouchSelection>>>,
    /// Ancla del arrastre de ratón (índice CONFIRMADO). `None` hasta el primer
    /// `Moved`, que reconstruye el punto de press con `position - total`.
    mouse_anchor: Rc<Cell<Option<usize>>>,
    /// ¿Hay un gesto de ratón vigente? Un `Moved` sin `Started` es tardío y no
    /// debe resucitar la selección.
    mouse_pending: Rc<Cell<bool>>,
    /// Reveal horizontal pendiente (caret/extremo activo) y hook perezoso.
    reveal: Rc<RevealState>,
    /// Layout de presentación cacheado (texto + estilo + wrap + ancho +
    /// generación de fuentes). Mover caret/selección no re-shapea.
    layout_cache: EditorLayoutCache,
    /// Parpadeo del caret (530 ms): one-shot propio en el árbol que se
    /// reinicia al editar/mover el caret y se detiene sin foco o con la
    /// ventana inactiva.
    caret_blink: Rc<RefCell<CaretBlink>>,
}

impl TextField {
    /// Crea el subárbol del campo como último hijo de `parent` y registra sus
    /// handlers de click, tecla, foco y blur.
    ///
    /// No computa layout: el motor lo hará en el siguiente frame (o el test
    /// puede llamar a `compute_layout` cuando lo necesite).
    ///
    /// El contenedor registra su selección por arrastre de ratón como
    /// listener INTERNO de `Drag` (Fase 1D): el slot `set_on_drag` del
    /// consumidor queda libre y corre además del comportamiento del editor.
    ///
    /// # Panics
    /// Si `parent` es un id obsoleto (contrato de [`WidgetTree`]).
    pub fn new(tree: &mut WidgetTree, parent: WidgetId, opts: TextFieldOpts) -> Self {
        let TextFieldOpts {
            width,
            height,
            font_size,
            horizontal_padding,
            placeholder,
            keyboard,
            filter,
            corner_radius,
            border,
            caret_width,
            background,
            background_focused,
            text_color,
            placeholder_color,
            caret_color,
            selection_color,
            clipboard,
            on_enter,
        } = opts;
        let text_input_action = Rc::new(Cell::new(if on_enter.is_some() {
            TextInputAction::Done
        } else {
            TextInputAction::None
        }));

        // El caret ocupa algo más que la fuente (20 px con 14 px de fuente,
        // como la receta visual del proyecto) y nunca excede el alto del campo.
        let caret_height = (font_size + 6.0).max(0.0).min(height.max(0.0));

        let container = tree.create_widget(
            Some(parent),
            Style {
                // En este motor todo nodo es containing block de sus hijos
                // absolutos (también con el `Static` por defecto): la posición
                // explícita NO es un requisito. Se deja `Relative` como valor
                // explícito inocuo, sin efecto sobre el containing block.
                position: Position::Relative,
                size: Size {
                    width: length(width),
                    height: length(height),
                },
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::CENTER,
                padding: Rect {
                    left: length(horizontal_padding),
                    right: length(horizontal_padding),
                    top: length(0.0),
                    bottom: length(0.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::Solid { color: background },
        );
        tree.set_corner_radius(container, corner_radius);
        if let Some(border) = border {
            tree.set_border(container, border);
        }
        // El CONTENEDOR es el único widget enfocable del campo: recibe foco
        // programático, por click/tap y por Tab. Los hijos decorativos
        // conservan el default `FocusPolicy::NONE`.
        tree.set_focus_policy(container, FocusPolicy::ALL);

        // ORDEN de emisión = z-order: selección debajo del texto, caret
        // encima. Ambos son absolutos y no alteran el flujo flexbox.
        // El contenedor es el VIEWPORT horizontal: scrollea SOLO en X (el eje
        // Y queda enmascarado) y recorta el texto/caret/selección a su content
        // box. No se añade ningún hijo wrapper: la estructura conserva sus
        // hijos directos y los tiradores escapan del clip con
        // `SelectionHandles::set_scroll_clip_escape`.
        tree.set_scrollable(container, true);
        tree.set_scroll_axes(container, [true, false]);
        let selection = tree.create_widget(
            Some(container),
            absolute_style(horizontal_padding, 0.0, 0.0, caret_height),
            Paint::None,
        );
        // Radio de la selección: propiedad del NODO, aplicada una vez; los
        // frames posteriores solo escriben `Paint::Solid { color }`.
        tree.set_corner_radius(selection, 2.0);
        // Decorativo absoluto: no contribuye al overflow scrolleable del
        // contenedor (evita scroll espurio con selecciones/caret grandes).
        tree.set_overflow_contribution(selection, OverflowContribution::Exclude);
        let label = tree.create_widget(
            Some(container),
            Style {
                flex_shrink: 0.0,
                ..Style::default()
            },
            text_paint(String::new(), font_size, text_color),
        );
        let placeholder_border_width = border.as_ref().map_or(0.0, |border| border.width);
        let placeholder_top =
            ((height - 2.0 * placeholder_border_width - caret_height) * 0.5).max(0.0);
        let placeholder_widget = tree.create_widget(
            Some(container),
            Style {
                display: Display::Flex,
                position: Position::Absolute,
                // left/right con `width: auto` estiran EXACTAMENTE el content
                // box; top y alto salen de opts/constantes, no del layout del
                // frame, para que foco/blur sigan siendo paint-only.
                inset: Rect {
                    left: length(horizontal_padding),
                    right: length(horizontal_padding),
                    top: length(placeholder_top),
                    bottom: auto(),
                },
                size: Size {
                    width: auto(),
                    height: length(caret_height),
                },
                ..Style::default()
            },
            text_paint(placeholder.clone(), font_size, placeholder_color),
        );
        // El placeholder se pinta con su bloque real, pero no aporta
        // `content_size` ni extensión de scroll (su measure es 0×0).
        tree.set_text_measure_zero(placeholder_widget, true);
        // Decorativo absoluto: tampoco contribuye al overflow scrolleable.
        tree.set_overflow_contribution(placeholder_widget, OverflowContribution::Exclude);
        let caret = tree.create_widget(
            Some(container),
            absolute_style(horizontal_padding, 0.0, caret_width, caret_height),
            Paint::None,
        );
        // El caret es decorativo y absoluto: fuera del overflow del scroller.
        tree.set_overflow_contribution(caret, OverflowContribution::Exclude);

        let visuals = Rc::new(Visuals {
            placeholder: RefCell::new(placeholder),
            width,
            font_size: Cell::new(font_size),
            default_font_size: font_size,
            font_weight: Cell::new(None),
            text_options: Cell::new(TextLayoutOptions {
                wrap: false,
                ..TextLayoutOptions::default()
            }),
            placeholder_top,
            placeholder_shown: Cell::new(true),
            horizontal_padding: Cell::new(horizontal_padding),
            default_horizontal_padding: horizontal_padding,
            height,
            caret_width,
            caret_height,
            background: Cell::new(background),
            background_focused: Cell::new(background_focused),
            default_background: background,
            default_background_focused: background_focused,
            text_color: Cell::new(text_color),
            default_text_color: text_color,
            placeholder_color: Cell::new(placeholder_color),
            caret_color,
            selection_color,
            clipboard,
        });

        let ids = Ids {
            container,
            selection,
            label,
            placeholder: placeholder_widget,
            caret,
        };

        // Los hijos decorativos conservan el default `FocusPolicy::NONE`: un
        // click sobre el texto/placeholder resuelve al contenedor también
        // cuando el campo se usa directamente desde `engine`, sin la capa
        // `ui`.

        // CP-1: opt-in al margen de revelado del IME. Se registra en el
        // CONTENEDOR, que es exactamente el widget de `focused`/`ime_active`
        // (y por tanto el `focus` que recibe `reveal_focus`): con la evitación
        // automática activa y el teclado visible, el core reserva el envelope
        // de los tiradores de selección. Sin scroller ancestro el fallback de
        // raíz sube el campo media reserva; con el teclado cerrado no hay
        // efecto. El margen es metadato de routing: no altera layout, clip,
        // padding ni hit-test.
        tree.set_ime_reveal_bottom(container, SELECTION_REVEAL_MARGIN);
        tree.set_ime_caret_widget(container, caret, true);

        let state = Rc::new(RefCell::new(TextEditState::new()));
        state.borrow_mut().set_input_filter(filter);

        let field = Self {
            ids,
            state,
            visuals,
            on_enter: Rc::new(RefCell::new(on_enter)),
            on_enter_intercept: Rc::new(RefCell::new(None)),
            on_backspace_at_start: Rc::new(RefCell::new(None)),
            text_input_action,
            on_change: Rc::new(ChangeSlot::new()),
            visual_sync: Rc::new(VisualSyncSlot::new()),
            flags: Rc::new(EditorFlags::new()),
            keyboard: Rc::new(Cell::new(keyboard)),
            underline_pool: Rc::new(RefCell::new(Vec::new())),
            touch_selection: Rc::new(RefCell::new(TouchSelection::new())),
            selection_weak: None,
            mouse_anchor: Rc::new(Cell::new(None)),
            mouse_pending: Rc::new(Cell::new(false)),
            reveal: Rc::new(RevealState::default()),
            layout_cache: new_editor_layout_cache(),
            caret_blink: Rc::new(RefCell::new(CaretBlink::default())),
        };

        // Estado visual inicial (placeholder visible si corresponde, caret y
        // selección ocultos, fondo sin foco).
        field.sync_visuals(tree);

        // Slot primario de cambio de texto (Fase 1D): la API histórica
        // `set_on_change` conserva su firma y sigue apuntando a la ranura
        // compartida; el árbol despacha en la capa del slot primario.
        {
            let on_change = Rc::clone(&field.on_change);
            tree.set_change_slot(
                field.ids.container,
                Box::new(move |_tree, _id, value| on_change.dispatch(value)),
            );
        }

        // Click CON POSICIÓN: convierte la x de ventana a x local del shaping
        // (origen absoluto del contenedor + padding izquierdo) y coloca el
        // caret en el índice de char del punto pulsado. Durante composición el
        // hit se mapea a índice CONFIRMADO (nunca se aplica uno de
        // presentación).
        // Fase INTERNAL: el `set_on_click_at` público del usuario queda libre
        // sin pisar el posicionamiento de caret del editor.
        let click_field = field.clone();
        let _ = tree.add_internal_click_at_listener(
            field.ids.container,
            Box::new(
                move |tree: &mut WidgetTree, _target: WidgetId, position: [f32; 2]| {
                    click_field.handle_click(tree, position);
                },
            ),
        );

        // Selección por arrastre de ratón (SOLO mouse: el touch usa los
        // listeners internos de drag táctil de los tiradores). `Started` llega
        // tras el slop y con `total = [0, 0]`: el primer `Moved` reconstruye el
        // punto de press con `position - total`. No abre menú ni tiradores.
        // Fase INTERNAL (Fase 1D): el slot `set_on_drag` del consumidor queda
        // libre.
        {
            let drag_field = field.clone();
            let _ = tree.add_internal_drag_listener(
                field.ids.container,
                Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                    drag_field.handle_mouse_drag(tree, info);
                }),
            );
        }

        // Right click de macOS (W5b): abre el menú neutral SIN mover
        // caret/selección, sin crear tiradores (`attach_handles = false`) y
        // conservando la intención de IME (`preserve_ime = true`). El handler
        // usa un clon barato del campo (estado compartido) y la ruta W1
        // `open_context_menu`; se registra en la fase INTERNAL (Fase 1D) para
        // dejar libre el slot `set_on_context_menu` del consumidor.
        #[cfg(any(target_os = "macos", test))]
        {
            let context_field = field.clone();
            let _ = tree.add_internal_context_menu_listener(
                field.ids.container,
                Box::new(
                    move |tree: &mut WidgetTree, _target: WidgetId, position: [f32; 2]| {
                        let _ = context_field.open_context_menu(tree, position, false, true);
                    },
                ),
            );
        }

        // Long press SOLO en el contenedor: el gesto nace sobre cualquier
        // hijo decorativo y resuelve al ancestro con handler. NO se instala
        // `on_touch_drag` aquí: los únicos tiradores táctiles son los handles
        // creados por el gesto (un drag táctil en el contenedor robaría el
        // pan/tap normal del editor). Fase INTERNAL (Fase 1D): el slot
        // `set_on_long_press` del consumidor queda libre.
        let long_press_field = field.clone();
        let _ = tree.add_internal_long_press_listener(
            field.ids.container,
            Box::new(move |tree: &mut WidgetTree, info: &LongPressInfo| {
                long_press_field.handle_long_press(tree, info);
            }),
        );

        // Doble tap táctil SOLO en el contenedor (W2/DT-04): el gesto nace
        // sobre cualquier hijo decorativo y resuelve al ancestro con handler.
        // Es ADITIVO: no reemplaza el click, el foco ni el long press. El
        // handler reutiliza el MISMO pipeline de selección táctil y finaliza
        // el gesto en el acto para consumir el pending nativo (un `show`).
        // Fase INTERNAL (Fase 1D): el slot `set_on_double_tap` queda libre.
        let double_tap_field = field.clone();
        let _ = tree.add_internal_double_tap_listener(
            field.ids.container,
            Box::new(move |tree: &mut WidgetTree, info: &DoubleTapInfo| {
                double_tap_field.handle_double_tap(tree, info);
            }),
        );

        // Teclado: Enter → on_enter; resto → TextEditState::apply_key. La
        // edición y `on_change` viven en el método público `handle_key`. Fase
        // INTERNAL: el `set_on_key` del usuario solo ve teclas no consumidas.
        let key_field = field.clone();
        let _ = tree.add_internal_key_handler(
            field.ids.container,
            Box::new(move |tree: &mut WidgetTree, info: &KeyInfo| {
                if !key_field.flags.enabled.get() {
                    // Deshabilitado: la tecla NO se edita ni se consume; la
                    // cadena sigue hacia Component/slot y el consumo final es
                    // `false` (misma política que ejercía la capa `ui`).
                    return false;
                }
                key_field.handle_key(tree, info)
            }),
        );

        // Foco/blur: cambian la visibilidad del caret, del placeholder y el
        // color de fondo. La intención de IME NO se declara aquí: el árbol la
        // sincroniza automáticamente con el foco (1B.5). Fase INTERNAL: los
        // `set_on_focus`/`set_on_blur` del usuario quedan libres y corren
        // además del comportamiento esencial del editor.
        let focus_field = field.clone();
        let _ = tree.add_internal_focus_listener(
            field.ids.container,
            Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                focus_field.refresh_visuals(tree);
                // Quien toca el campo ya ve lo que tocó: basta el cursor.
                let touched = tree.focus_origin() == Some(FocusOrigin::Pointer);
                focus_field.reveal_on_focus(tree, !touched);
            }),
        );
        // La app puede pedir el foco para el campo que ya lo tiene: no hay
        // evento de foco, pero sí hay que mostrarlo.
        let reveal_field = field.clone();
        tree.set_focus_reveal(
            field.ids.container,
            Rc::new(move |tree: &mut WidgetTree| reveal_field.reveal_on_focus(tree, true)),
        );

        let blur_field = field.clone();
        let _ = tree.add_internal_blur_listener(
            field.ids.container,
            Box::new(move |tree: &mut WidgetTree, _target: WidgetId| {
                // Toda la política de blur vive en la API pública aditiva:
                // preserva selección/menú si el foco se fue al menú (el tap
                // del item está por llegar), o desactiva el gesto y cancela
                // la composición en un blur real. La `ui` reemplaza este
                // handler y llama a la misma API para no duplicar reglas.
                blur_field.handle_blur(tree);
            }),
        );

        // Parpadeo del caret: wake INTERNO del contenedor. `Due` repinta SOLO
        // el caret (sin tocar estilo) y `WindowActivity` re-sincroniza para
        // detener o reanudar el blink al ganar/perder actividad la ventana.
        let wake_field = field.clone();
        tree.set_on_wake_internal(
            field.ids.container,
            Some(Box::new(move |tree, _owner, signal| {
                wake_field.on_caret_wake(tree, signal);
            })),
        );

        // 1B.3: receptor IME automático en TODAS las plataformas. `App` llama
        // a `tree.dispatch_ime` sin handler externo y el árbol entrega al
        // campo enfocado. El clon no crea ciclo con el árbol: `TextField` no
        // guarda el `WidgetTree`.
        let ime_field = field.clone();
        tree.set_ime_receiver(
            field.ids.container,
            Box::new(move |tree: &mut WidgetTree, event: &ImeEvent| {
                ime_field.handle_ime_event(tree, event)
            }),
        );

        // Registro automático SOLO en Android: el adaptador Java es el dueño
        // de la sesión; en desktop se conserva la ruta ImeEvent legacy. Los
        // tests host pueden llamar al helper privado sin depender de cfg.
        #[cfg(target_os = "android")]
        field.attach_text_input(tree);

        field
    }

    /// Id del contenedor del campo (el widget que recibe foco y teclas).
    #[must_use]
    pub fn widget(&self) -> WidgetId {
        self.ids.container
    }

    /// Estado de edición compartido (texto, cursor y selección en chars).
    #[must_use]
    pub fn state(&self) -> Rc<RefCell<TextEditState>> {
        Rc::clone(&self.state)
    }

    /// Texto actual del campo.
    #[must_use]
    pub fn text(&self) -> String {
        self.state.borrow().text().to_owned()
    }

    /// Placeholder vigente (vacío = sin placeholder).
    #[must_use]
    pub fn placeholder(&self) -> String {
        self.visuals.placeholder.borrow().clone()
    }

    /// Cambia el tipo de teclado solicitado al IME Android.
    ///
    /// Actualiza el snapshot del editor activo (si el campo tiene sesión y
    /// foco) sin tocar el texto, la selección ni `on_change`. Un cambio de
    /// `keyboard` no reinicia la sesión: Java decide si debe pedir un
    /// `InputConnection` nuevo comparando el `inputType` efectivo.
    pub fn set_keyboard_type(&self, tree: &mut WidgetTree, keyboard: KeyboardType) {
        if self.keyboard.get() == keyboard {
            return;
        }
        self.keyboard.set(keyboard);
        tree.mark_text_input_changed(self.ids.container);
    }

    /// Cambia la acción de editor que anuncia el snapshot del IME.
    ///
    /// Esta variante actualiza el valor leído por futuros snapshots. Si hay
    /// una sesión Android activa, usa [`Self::set_text_input_action_with_tree`]
    /// para encolar el snapshot nuevo y hacer que Java refresque `EditorInfo`.
    pub fn set_text_input_action(&self, action: TextInputAction) {
        self.text_input_action.set(action);
    }

    /// Cambia y publica la acción de editor de la sesión activa.
    ///
    /// `Done` y `Next` se traducen a `IME_ACTION_DONE` y `IME_ACTION_NEXT`.
    /// Java reinicia la conexión solo si cambió `inputType` o `imeOptions`;
    /// no se edita texto ni se emite `on_change`.
    pub fn set_text_input_action_with_tree(&self, tree: &mut WidgetTree, action: TextInputAction) {
        if self.text_input_action.get() == action {
            return;
        }
        self.text_input_action.set(action);
        tree.mark_text_input_changed(self.ids.container);
    }

    /// Cambia el filtro de entrada aplicado a las inserciones posteriores.
    ///
    /// No muta el texto ya existente. Si el teclado sigue en
    /// [`KeyboardType::Text`], un filtro `Digits`/`Decimal` deriva el teclado
    /// efectivo a `Number`/`Decimal` en el snapshot del IME.
    pub fn set_input_filter(&self, tree: &mut WidgetTree, filter: InputFilter) {
        if self.state.borrow().input_filter() == filter {
            return;
        }
        self.state.borrow_mut().set_input_filter(filter);
        tree.mark_text_input_changed(self.ids.container);
    }

    /// Sustituye el placeholder y refresca las visuales. No emite
    /// `on_change`, no toca el caret ni la revisión.
    pub fn set_placeholder(&self, tree: &mut WidgetTree, placeholder: &str) {
        *self.visuals.placeholder.borrow_mut() = placeholder.to_owned();
        self.refresh_visuals(tree);
    }

    /// Sustituye el color del placeholder y refresca las visuales.
    pub fn set_placeholder_color(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        self.visuals.placeholder_color.set(color);
        self.refresh_visuals(tree);
    }

    /// Fija peso, interlineado y alineación horizontal del texto y el
    /// placeholder. `TextLayoutOptions::wrap` se fuerza a `false`: el campo es
    /// single-line y conserva su scroll horizontal.
    pub fn set_text_style(
        &self,
        tree: &mut WidgetTree,
        weight: Option<f32>,
        mut options: TextLayoutOptions,
    ) {
        options.wrap = false;
        options = options.sanitized();
        if self.visuals.font_weight.get() == weight && self.visuals.text_options.get() == options {
            return;
        }
        let had_extended_style = has_extended_layout_options(self.visuals.text_options.get());
        let has_extended_style = has_extended_layout_options(options);
        self.visuals.font_weight.set(weight);
        self.visuals.text_options.set(options);
        if has_extended_style || had_extended_style {
            let tree_options = if has_extended_style {
                options
            } else {
                TextLayoutOptions::default()
            };
            if tree.contains(self.ids.label) {
                tree.set_text_layout_options(self.ids.label, tree_options);
            }
            if tree.contains(self.ids.placeholder) {
                tree.set_text_layout_options(self.ids.placeholder, tree_options);
            }
        }
        self.refresh_visuals(tree);
    }

    /// Sustituye el fondo del campo sin foco y con foco por el mismo color.
    pub fn set_background(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        self.set_backgrounds(tree, color, color);
    }

    /// Sustituye el color del texto confirmado y de sus decoraciones.
    pub fn set_text_color(&self, tree: &mut WidgetTree, color: [f32; 4]) {
        if self.visuals.text_color.get() == color {
            return;
        }
        self.visuals.text_color.set(color);
        self.refresh_visuals(tree);
    }

    /// Restaura el color de texto definido por las opciones de montaje.
    pub fn reset_text_color(&self, tree: &mut WidgetTree) {
        self.set_text_color(tree, self.visuals.default_text_color);
    }

    /// Sustituye el tamaño de fuente sin remontar el campo.
    pub fn set_font_size(&self, tree: &mut WidgetTree, font_size: f32) {
        let font_size = if font_size.is_finite() && font_size >= 1.0 {
            font_size
        } else {
            1.0
        };
        if self.visuals.font_size.get() == font_size {
            return;
        }
        self.visuals.font_size.set(font_size);
        self.refresh_visuals(tree);
    }

    /// Restaura el tamaño de fuente definido por las opciones de montaje.
    pub fn reset_font_size(&self, tree: &mut WidgetTree) {
        self.set_font_size(tree, self.visuals.default_font_size);
    }

    /// Cambia el padding horizontal interno y actualiza caret, selección,
    /// placeholder, scroll y área disponible del texto.
    pub fn set_padding(&self, tree: &mut WidgetTree, horizontal: f32) {
        let horizontal = if horizontal.is_finite() {
            horizontal.max(0.0)
        } else {
            0.0
        };
        if self.visuals.horizontal_padding.get() == horizontal {
            return;
        }
        self.visuals.horizontal_padding.set(horizontal);
        let mut style = tree.style(self.ids.container).clone();
        style.padding.left = length(horizontal);
        style.padding.right = length(horizontal);
        tree.set_style(self.ids.container, style);
        self.refresh_visuals(tree);
    }

    /// Restaura el padding horizontal configurado al montar el campo.
    pub fn reset_padding(&self, tree: &mut WidgetTree) {
        self.set_padding(tree, self.visuals.default_horizontal_padding);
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
        self.refresh_visuals(tree);
    }

    /// Restaura los fondos definidos por las opciones de montaje.
    pub fn reset_background(&self, tree: &mut WidgetTree) {
        self.set_backgrounds(
            tree,
            self.visuals.default_background,
            self.visuals.default_background_focused,
        );
    }

    /// Instala o sustituye un interceptor de Enter.
    pub fn set_on_enter_intercept(&self, handler: Option<EnterInterceptor>) {
        *self.on_enter_intercept.borrow_mut() = handler;
        let action =
            if self.on_enter.borrow().is_some() || self.on_enter_intercept.borrow().is_some() {
                TextInputAction::Done
            } else {
                TextInputAction::None
            };
        self.text_input_action.set(action);
    }

    /// Instala o sustituye el callback de Backspace en el inicio del texto.
    pub fn set_on_backspace_at_start(&self, handler: Option<BackspaceAtStartHandler>) {
        *self.on_backspace_at_start.borrow_mut() = handler;
    }

    /// Recalcula todos los paints y geometrías del campo desde el estado y el
    /// foco actual del árbol.
    ///
    /// Es la **única** fuente de verdad visual: los handlers la llaman tras
    /// cada cambio y la app puede invocarla después de mutar el estado
    /// compartido directamente (`campo.state().borrow_mut().insert_str(...)`).
    /// Esa mutación directa NO emite `on_change`; la notificación pertenece a
    /// las rutas de edición del componente.
    ///
    /// También sincroniza el parpadeo del caret: repintar o re-layoutear por
    /// motivos ajenos no reinicia la fase; solo una revisión, caret o ancla de
    /// presentación distintos (edición/movimiento) reinician el one-shot de
    /// 530 ms. Sin foco, o con la ventana inactiva, el blink se detiene y el
    /// caret queda visible según la regla del llamador.
    pub fn sync_visuals(&self, tree: &mut WidgetTree) {
        self.refresh_visuals(tree);
        // Se aplica SOLO con layout limpio para no depender de un `scroll_max`
        // obsoleto ni dejar hooks pendientes: las rutas de edición y el foco
        // (`reveal_on_focus`) arman el suyo; repintar no es motivo para mover
        // la página más tarde.
        if tree.contains(self.ids.container)
            && tree.focused() == Some(self.ids.container)
            && !tree.layout_is_dirty()
        {
            self.reveal_now(tree);
        }
    }

    /// S5/H3: entrar en foco (Tab/click/programático) con el caret fuera de la
    /// vista revela sin esperar la primera tecla.
    ///
    /// Con el layout pendiente queda para el siguiente post-layout, con la
    /// geometría nueva (P079). Con el layout limpio se aplica ya y se repite solo
    /// si la app lo cambia antes de pintar: enfocar y después insertar el mensaje
    /// de error da lo mismo que al revés.
    fn reveal_on_focus(&self, tree: &mut WidgetTree, whole: bool) {
        let container = self.ids.container;
        if !tree.contains(container) || tree.focused() != Some(container) {
            return;
        }
        let reveal = &self.reveal;
        reveal.whole.set(whole);
        self.arm_reveal(tree);
        // Un `on_scroll` pudo desmontar el campo o mover el foco.
        if !tree.contains(container) || tree.focused() != Some(container) {
            return;
        }
        if !reveal.pending.get() {
            install_reveal_hook(
                tree,
                &self.ids,
                &self.state,
                &self.visuals,
                reveal,
                &self.layout_cache,
            );
            reveal.pending.set(true);
            reveal.whole.set(whole);
            reveal.settle.set(Some(tree.settled_frames()));
        }
        reveal.since.set(Some(tree.scroll_request_serial()));
    }

    /// Repinta sin mostrar el cursor: para cambios de aspecto y de actividad de
    /// la ventana, que no mueven la página aunque el campo tenga el foco.
    fn refresh_visuals(&self, tree: &mut WidgetTree) {
        sync_visuals_impl(
            tree,
            &self.ids,
            &self.state,
            &self.visuals,
            &self.underline_pool,
            &self.visual_sync,
            &self.touch_selection,
            &self.layout_cache,
            &self.caret_blink,
        );
    }

    /// Atiende el wake interno del contenedor.
    ///
    /// `Due`: si el token sigue vigente, recalcula la fase y repinta SOLO el
    /// paint del caret (nunca `set_style`) cuando el campo tiene foco.
    /// `WindowActivity`: re-sincroniza las visuales para detener o reanudar el
    /// blink según la actividad real de la ventana.
    fn on_caret_wake(&self, tree: &mut WidgetTree, signal: WakeSignal) {
        match signal {
            WakeSignal::Due { token, now, .. } => {
                if !tree.contains(self.ids.container) {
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
            WakeSignal::WindowActivity { .. } => self.refresh_visuals(tree),
        }
    }

    /// Arma el reveal horizontal del caret/extremo activo.
    ///
    /// Si el layout está limpio (no hay compute pendiente) aplica el offset
    /// ahora; si está sucio instala el hook post-layout perezoso para consumir
    /// el `scroll_max` FRESCO del siguiente compute. El hook se limpia a sí
    /// mismo tras aplicarse.
    fn arm_reveal(&self, tree: &mut WidgetTree) {
        arm_reveal_impl(
            tree,
            &self.ids,
            &self.state,
            &self.visuals,
            &self.reveal,
            &self.layout_cache,
        );
    }

    /// Aplica el reveal con el layout/scroll_max actuales, sin hook.
    fn reveal_now(&self, tree: &mut WidgetTree) {
        let reveal = &self.reveal;
        // Repintar no gasta el repaso que dejó el foco para antes de pintar.
        let again = reveal.pending.get() && reveal.settle.get().is_some();
        let whole = reveal.whole.get();
        reveal.since.set(None);
        apply_reveal_impl(
            tree,
            &self.ids,
            &self.state,
            &self.visuals,
            reveal,
            &self.layout_cache,
        );
        if again && reveal.settle.get().is_some() {
            reveal.pending.set(true);
            reveal.whole.set(whole);
            reveal.since.set(Some(tree.scroll_request_serial()));
        }
    }

    /// Sin foco y sin selección activa el offset vuelve a 0 (no hay caret que
    /// revelar). Se conserva si hay una selección (p. ej. táctil/menú) activa.
    fn reset_scroll_when_unfocused(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) || tree.focused() == Some(self.ids.container) {
            return;
        }
        if self.state.borrow().selection().is_some() {
            return;
        }
        if tree.scroll_offset(self.ids.container) != [0.0, 0.0] {
            tree.set_scroll_offset(self.ids.container, [0.0, 0.0]);
        }
    }

    /// Reemplaza (o quita, con `None`) el callback de `Enter`.
    ///
    /// Instalar un handler anuncia `TextInputAction::Done`; quitarlo vuelve a
    /// `None`. Para una política distinta o para refrescar una sesión activa,
    /// configura [`Self::set_text_input_action_with_tree`] explícitamente.
    pub fn set_on_enter(&mut self, handler: Option<EnterHandler>) {
        self.text_input_action.set(if handler.is_some() {
            TextInputAction::Done
        } else {
            TextInputAction::None
        });
        *self.on_enter.borrow_mut() = handler;
    }

    /// Instala (o limpia, con `None`) el callback de cambio de TEXTO.
    ///
    /// Se invoca exactamente una vez por cada mutación del texto confirmado:
    /// tecla física, cortar/pegar, [`Self::set_value`], `ImeEvent::Commit` y
    /// las operaciones Android `CommitText`/`FinishComposing`. Mover el
    /// cursor, cambiar la selección, el foco o la composición NO lo dispara.
    ///
    /// Si se llama DESDE el propio callback, el reemplazo/limpieza es explícito
    /// y se conserva (epoch): el emisor no restaura el callback viejo. Las
    /// ediciones anidadas no re-emiten de inmediato (la ranura está tomada).
    pub fn set_on_change(&self, handler: Option<ChangeHandler>) {
        self.on_change.set(handler);
    }

    /// Registra un observador/layer aditivo de cambio de texto en el nodo del
    /// campo, delegando en [`WidgetTree::add_change_listener_with_phase`].
    ///
    /// Se despacha con el mismo valor que `set_on_change` y respeta el orden
    /// `Internal → Component → slot → Observer`.
    pub fn add_change_listener(
        &self,
        tree: &mut WidgetTree,
        phase: ListenerPhase,
        handler: ChangeListener,
    ) -> ListenerId {
        tree.add_change_listener_with_phase(self.ids.container, phase, handler)
    }

    /// Instala (o limpia, con `None`) el hook que corre al FINAL de cada
    /// [`Self::sync_visuals`].
    ///
    /// El engine pinta primero fondo/texto/caret/selección/subrayado y después
    /// invoca el hook con `&mut WidgetTree`; no hay `Ref`/`RefMut` del campo
    /// vivo durante la llamada. Es el punto para que capas superiores (p. ej.
    /// `ui`) reapliquen su tinte invalid/disabled sin capturar el árbol desde
    /// `on_change` ni crear ciclos con el handle.
    ///
    /// Reentrada: si el hook llama a `sync_visuals`, la sincronización anidada
    /// no vuelve a invocar el hook (la ranura está tomada). Reemplazar/limpiar
    /// el hook desde el propio callback es explícito y se conserva (epoch).
    /// Un pánico se propaga y el hook se pierde hasta reinstalarlo.
    ///
    /// No captures un `TextField` completo dentro del hook: el campo posee la
    /// ranura y se formaría un ciclo `Rc`. Captura `Shared`/ids o un `Weak`.
    pub fn set_visual_sync_handler(&self, handler: Option<VisualSyncHandler>) {
        self.visual_sync.set(handler);
    }

    /// Cambia el estado editable compartido (default `true`).
    ///
    /// El contrato es el de **ReadOnly** (`editable = false` con `enabled`):
    ///
    /// * conserva el foco y la navegación por Tab; permite selección
    ///   (ratón/teclado/táctil) y copiar;
    /// * NO permite edición interactiva (teclas que editan, pegar, cortar,
    ///   borrar, preedit/commit IME ni comandos de texto Android) ni activa el
    ///   IME/teclado virtual;
    /// * al pasar a `false` cancela cualquier composición en curso SIN
    ///   `on_change`, desactiva el gesto táctil, FINALIZA la sesión de entrada
    ///   de texto y apaga [`WidgetTree::ime_active`] si apuntaba a este campo;
    /// * al volver a `true` restaura la capacidad: si sigue enfocado y
    ///   habilitado, reabre la sesión y pide el IME.
    ///
    /// La escritura programática ([`Self::set_value`]) sigue funcionando en
    /// ReadOnly. No aplica estilos visuales automáticos.
    pub fn set_editable(&self, tree: &mut WidgetTree, editable: bool) {
        let changed = self.flags.editable.get() != editable;
        self.flags.editable.set(editable);
        if !tree.contains(self.ids.container) {
            return;
        }
        if !editable {
            // Deshabilitar termina el gesto táctil y deselecciona; no hay
            // on_change porque solo cambia selección/composición.
            self.clear_touch_selection(tree, true);
            self.cancel_composition(tree);
        }
        if changed {
            self.sync_text_input_capability(tree);
        } else if !editable {
            // Idempotente, pero un `false` repetido sigue cerrando cualquier
            // sesión/composición que haya podido entrar por otra ruta.
            tree.set_text_input_enabled(self.ids.container, false);
        }
    }

    /// ¿El campo admite edición interactiva? `true` en ReadOnly (solo cambia
    /// cuando [`Self::set_editable`] lo modifica).
    #[must_use]
    pub fn is_editable(&self) -> bool {
        self.flags.editable.get()
    }

    /// ¿El campo está habilitado para interacción?
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.flags.enabled.get()
    }

    /// Cambia la política de interacción propia del editor (default `true`).
    ///
    /// El contrato es el de **Disabled** (`enabled = false`):
    ///
    /// * la [`FocusPolicy`] vigente se guarda en el ÁRBOL SOLO en el primer
    ///   `false` (lock idempotente) y el contenedor pasa a
    ///   [`FocusPolicy::NONE`]: sin foco programático, por puntero ni por Tab;
    ///   si el foco era de este campo lo LIBERA (`set_focus(None)`);
    /// * no edita, no selecciona de forma interactiva ni abre menú/gesto;
    /// * cancela composición y FINALIZA la sesión de entrada de texto, apagando
    ///   también [`WidgetTree::ime_active`] de este campo;
    /// * al volver a `true` restaura la política guardada en el árbol y la
    ///   limpia; **NO** re-enfoca ni toca `editable`.
    ///
    /// Es independiente de [`Self::set_editable`]: aquel distingue ReadOnly de
    /// edición. La capa `ui` sincroniza ambos desde su estado `disabled`.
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
                // Solo se libera el foco si el foco es ESTE campo.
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
    /// serlo estando enfocado, pide IME y reabre la sesión.
    fn sync_text_input_capability(&self, tree: &mut WidgetTree) {
        let capable = self.flags.editable.get() && self.flags.enabled.get();
        if !capable {
            self.clear_touch_selection(tree, true);
            self.cancel_composition(tree);
        }
        tree.set_text_input_enabled(self.ids.container, capable);
        if capable && tree.focused() == Some(self.ids.container) {
            // El árbol reenciende `ime_active` al rehabilitar la capacidad;
            // solo se reabre la sesión si aún no existe.
            if tree.text_input_session().is_none() {
                let _ = tree.refresh_text_input_session();
            }
        }
    }

    /// Cancela la composición IME (preedit) sin insertar texto confirmado.
    ///
    /// Limpia preedit y rango explícito, re-sincroniza todas las visuales
    /// (placeholder/caret/subrayado) y publica `composing = false` +
    /// `mark_text_input_changed`. NO emite `on_change`: el texto confirmado no
    /// cambia. Es la ruta usada por blur, `ImeEvent::Disabled` tardío y
    /// [`Self::set_editable`] en `false`.
    pub fn cancel_composition(&self, tree: &mut WidgetTree) {
        self.state.borrow_mut().clear_preedit();
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
    }

    /// Blur del campo: aplica la política completa de pérdida de foco.
    ///
    /// Es la API aditiva que debe llamar cualquier capa que reemplace el
    /// `on_blur` del engine (p. ej. la `ui`) para no duplicar reglas:
    ///
    /// * Si el foco actual está DENTRO del menú contextual del gesto táctil
    ///   (`TouchSelection::is_focus_inside`) se CONSERVA la intención de IME
    ///   previa (no se enciende ni se apaga) y solo se re-sincronizan las
    ///   visuales. Selección, tiradores y menú se conservan: el tap del item
    ///   todavía no llegó y destruirlos perdería la acción.
    /// * En un blur real (el foco se fue a otro widget o a `None`) se apaga la
    ///   intención de IME del campo, se desactiva el gesto táctil (menú,
    ///   watcher y tiradores vivos), se deselecciona el texto y se confirma la
    ///   composición existente. Si cambia el texto confirmado, emite
    ///   `on_change` una vez antes de que continúe la acción del nuevo foco.
    ///
    /// Idempotente y tolerante a ids muertos: sin contenedor vivo no hace
    /// nada. Una reentrada sobre el estado táctil prestado se ignora (nunca
    /// panickea).
    pub fn handle_blur(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        let focus_inside_menu = self
            .touch_selection
            .try_borrow()
            .is_ok_and(|selection| selection.is_focus_inside(tree));
        if focus_inside_menu {
            // El menú acaba de recibir el foco táctil para despachar su item:
            // no tocar selección/menú/preedit ni la intención de IME, pero sí
            // refrescar las visuales (caret/placeholder/fondo) antes de salir.
            self.sync_visuals(tree);
            return;
        }
        let mark = self.state.borrow_mut().begin_edit();
        {
            // La composición de Android se confirma sin mover el caret.
            let mut state = self.state.borrow_mut();
            state.finish_composition_in_place();
            state.deselect();
        }
        self.deactivate_touch_selection(tree);
        let preedit = self
            .state
            .borrow()
            .preedit()
            .map(|preedit| preedit.text.clone());
        if let Some(preedit) = preedit {
            self.state.borrow_mut().commit_preedit(preedit);
        }
        self.sync_visuals(tree);
        let changed = self.state.borrow_mut().finish_edit(&mark);
        tree.set_text_input_composing(self.ids.container, false);
        if changed {
            let after = self.state.borrow().text().to_owned();
            tree.notify_change(self.ids.container, after);
        }
        mark_text_input_after_change(tree, &self.ids, &self.state);
        // Sin foco y sin selección (el blur real la colapsó) el texto vuelve
        // al inicio si no cabe; una selección conservada (blur al menú) no se
        // toca.
        self.reset_scroll_when_unfocused(tree);
    }

    /// Reemplaza todo el texto confirmado, deja el cursor al final y notifica
    /// `on_change` exactamente una vez si el valor cambió.
    ///
    /// Es la misma ruta de notificación que el tecleo. No-op si el contenedor
    /// ya no existe. Llama EXPLÍCITAMENTE a `clear_preedit` antes de
    /// `select_all`/`insert_str`: la composición se descarta incluso cuando el
    /// confirmado vacío se reemplaza por vacío (publica composing false y
    /// snapshot; sin `on_change` si el texto confirmado no cambió).
    /// Cierra cualquier gesto táctil (menú/tiradores) antes de editar; es
    /// idempotente si el dispatcher one-shot ya lo desacopló. No cambia la API.
    pub fn set_value(&self, tree: &mut WidgetTree, value: &str) {
        if !tree.contains(self.ids.container) {
            return;
        }
        // Escritura programática: cierra el gesto táctil antes de mover la
        // selección/editar. Idempotente si el dispatcher one-shot del menú ya
        // desacopló la UI.
        self.deactivate_touch_selection(tree);
        let mark = self.state.borrow_mut().begin_edit();
        {
            let mut state = self.state.borrow_mut();
            // `set_value` cancela SIEMPRE la composición antes de reemplazar,
            // incluso si el confirmado vacío se reemplaza por vacío: el
            // preedit nunca sobrevive a una escritura programática.
            state.clear_preedit();
            state.select_all();
            state.insert_str(value);
        }
        self.sync_visuals(tree);
        let changed = self.state.borrow_mut().finish_edit(&mark);
        if changed {
            let after = self.state.borrow().text().to_owned();
            tree.notify_change(self.ids.container, after);
        }
        mark_text_input_after_change(tree, &self.ids, &self.state);
        self.arm_reveal(tree);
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

    /// Selección activa como `(anchor, cursor)` en **chars**, o `None` sin
    /// selección.
    ///
    /// A diferencia de [`Self::selection_range`], conserva la **dirección**:
    /// `anchor > cursor` es una selección inversa. Ambos índices son de char y
    /// están en frontera de grafema (las operaciones de este editor los
    /// normalizan).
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
        if !tree.contains(self.ids.container) {
            return;
        }
        self.deactivate_touch_selection(tree);
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.set_selection(anchor, cursor);
        }
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        self.arm_reveal(tree);
    }

    /// Coloca el caret en `pos` (índice de **char**) y limpia la selección.
    ///
    /// `pos` se **clampa** a `[0, len]` y se ajusta a **frontera de grafema**.
    /// Cancela la composición activa y **no emite `on_change`**. `pos > len`
    /// termina al final del texto. No toca el foco.
    pub fn set_caret(&self, tree: &mut WidgetTree, pos: usize) {
        self.set_selection(tree, pos, pos);
    }

    /// Selecciona todo el texto (ancla en 0, caret al final).
    ///
    /// Con texto vacío no hay selección. Cancela la composición y no emite
    /// `on_change`.
    pub fn select_all(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        self.deactivate_touch_selection(tree);
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.select_all();
        }
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        self.arm_reveal(tree);
    }

    /// Quita la selección conservando la posición del caret.
    ///
    /// Cancela la composición activa y no emite `on_change`.
    pub fn clear_selection(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        self.deactivate_touch_selection(tree);
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.deselect();
        }
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        self.arm_reveal(tree);
    }

    /// Inserta `text` como operación **programática**: reemplaza la selección o
    /// inserta en el caret.
    ///
    /// * Permitida en **ReadOnly** y **Disabled** (no es una acción de usuario).
    /// * Monolínea: los `\n`/`\r` se convierten en espacio (misma normalización
    ///   que [`Self::set_value`]).
    /// * Cancela la composición activa antes de editar (sin preedit en el
    ///   valor) y emite `on_change` **una sola vez** si el resultado neto
    ///   cambió el texto.
    pub fn insert_text(&self, tree: &mut WidgetTree, text: &str) {
        if !tree.contains(self.ids.container) {
            return;
        }
        self.deactivate_touch_selection(tree);
        let mark = self.state.borrow_mut().begin_edit();
        {
            let mut state = self.state.borrow_mut();
            state.clear_preedit();
            state.insert_str(text);
        }
        self.sync_visuals(tree);
        notify_change_if_net(tree, self.ids.container, &self.state, &mark);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        self.arm_reveal(tree);
    }

    /// Copia la selección al portapapeles como acción de **usuario**.
    ///
    /// Respeta los estados: ReadOnly permite copiar; Disabled no hace nada.
    /// Reutiliza el camino de clipboard del editor
    /// (`SelectionAction::Copy` → [`Self::handle_key`]). No emite `on_change`
    /// (el texto no cambia). Devuelve si la acción se ejecutó.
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

    /// Lleva el foco al campo. El árbol sincroniza IME/caret al enfocar y es
    /// no-op si el contenedor ya no existe.
    pub fn focus(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        tree.set_focus(Some(self.ids.container));
    }

    /// Ejecuta una acción de clipboard de usuario por el MISMO camino que el
    /// teclado. Disabled bloquea todo; ReadOnly deja pasar solo `Copy` (lo
    /// decide [`Self::handle_key`]). Cancela la composición activa sin
    /// confirmarla antes de operar.
    fn clipboard_action(&self, tree: &mut WidgetTree, action: SelectionAction) -> bool {
        if !tree.contains(self.ids.container) || !self.flags.enabled.get() {
            return false;
        }
        if self.state.borrow().preedit().is_some() {
            self.cancel_composition(tree);
        }
        self.handle_key(tree, &action.key_info())
    }

    /// Aplica una tecla al campo. Devuelve `true` si la consumió.
    ///
    /// Es exactamente el handler que [`TextField::new`] instala: `Enter` invoca
    /// [`Self::set_on_enter`] (y se consume siempre); el resto delega en
    /// [`TextEditState::apply_key`]. La capa `ui` usa este método para
    /// conservar su bloqueo por `disabled` sin duplicar la edición ni la
    /// notificación `on_change`.
    /// Cierra cualquier gesto táctil (menú/tiradores) antes de editar o mover
    /// la selección; es idempotente con el dispatcher one-shot. No cambia API.
    pub fn handle_key(&self, tree: &mut WidgetTree, info: &KeyInfo) -> bool {
        self.handle_key_with_enter_preedit_policy(tree, info, platform_commits_preedit_on_enter())
    }

    fn handle_key_with_enter_preedit_policy(
        &self,
        tree: &mut WidgetTree,
        info: &KeyInfo,
        commit_preedit_on_enter: bool,
    ) -> bool {
        // Cualquier tecla (edición o movimiento de selección) cierra la UI
        // táctil antes de aplicarse. Es idempotente en el dispatcher one-shot
        // del menú, que ya la desacopló en core.
        self.deactivate_touch_selection(tree);
        handle_key(
            tree,
            info,
            &self.ids,
            &self.state,
            &self.visuals,
            &self.on_enter,
            &self.on_enter_intercept,
            &self.on_backspace_at_start,
            &self.underline_pool,
            &self.visual_sync,
            &self.touch_selection,
            &self.reveal,
            &self.layout_cache,
            &self.caret_blink,
            self.flags.editable.get(),
            commit_preedit_on_enter,
        )
    }

    /// Confirma texto de IME sin publicar dos veces el snapshot del protocolo.
    ///
    /// La ruta legacy publica al salir; dentro de `TextInputEvent::Command` el
    /// árbol publica el estado final al terminar de despachar Enter.
    fn commit_ime_text(&self, tree: &mut WidgetTree, text: &str) {
        if !tree.contains(self.ids.container) {
            return;
        }
        let mark = self.state.borrow_mut().begin_edit();
        self.state.borrow_mut().commit_preedit(text.to_owned());
        self.sync_visuals(tree);
        let changed = self.state.borrow_mut().finish_edit(&mark);
        let composing = self.state.borrow().preedit().is_some();
        tree.set_text_input_composing(self.ids.container, composing);
        if changed {
            let after = self.state.borrow().text().to_owned();
            tree.notify_change(self.ids.container, after);
        }
        if tree.contains(self.ids.container) {
            self.arm_reveal(tree);
        }
    }

    /// Aplica un evento IME LEGADO a este campo. Devuelve `true` si lo procesó.
    ///
    /// # Contrato
    ///
    /// * `Preedit`/`Commit`/`Enabled` solo actúan si el campo es el widget con
    ///   foco del árbol (`tree.focused() == Some(self.widget())`); si no,
    ///   devuelven `false`. `Disabled` se procesa también sin foco para
    ///   limpiar un preedit tardío. El pegamento con el motor es
    ///   `EngineConfig::with_ime_handler`: el handler del llamador invoca este
    ///   método para el campo que corresponda.
    /// * Aplica el evento recibido con o sin una sesión de
    ///   `TextInputRegistration` activa. La autoridad no se infiere del
    ///   registro: el `App` decide si entrega la ruta legacy (bridge Android
    ///   ausente o fallido) o solo el protocolo (bridge presente).
    /// * [`ImeEvent::Preedit`] registra la composición en el
    ///   [`TextEditState`] **sin** tocar el texto real y la pinta como texto de
    ///   presentación con subrayado. No emite `on_change`.
    /// * [`ImeEvent::Commit`] inserta el texto confirmado
    ///   ([`TextEditState::commit_preedit`] → [`TextEditState::insert_str`])
    ///   y emite `on_change` una vez si el texto cambió. Si el payload termina
    ///   en LF, CRLF o CR, confirma el prefijo/preedit y luego lo enruta como
    ///   Enter: `on_enter` precede a `on_submit`/`Next`.
    /// * [`ImeEvent::Disabled`] descarta la composición en curso sin cambiar
    ///   el texto ni notificar y SIN destruir el menú/tiradores del gesto
    ///   táctil. Se procesa también sin foco (evento tardío): limpia el
    ///   preedit que hubiera quedado.
    /// * [`ImeEvent::Enabled`] es un no-op (el foco ya decidió que el IME
    ///   aplica).
    pub fn handle_ime_event(&self, tree: &mut WidgetTree, event: &ImeEvent) -> bool {
        if matches!(event, ImeEvent::Disabled) {
            // Apagar el IME (p. ej. "atrás" en Android) solo descarta el
            // preedit: menú y tiradores del gesto táctil sobreviven.
            self.cancel_composition(tree);
            return true;
        }
        if tree.focused() != Some(self.ids.container) {
            return false;
        }
        match event {
            ImeEvent::Enabled => return true,
            // ReadOnly/Disabled: el IME no puede componer ni confirmar texto.
            // `Disabled` tardío ya se procesó arriba (cancela el preedit).
            ImeEvent::Preedit { .. } | ImeEvent::Commit(_)
                if !self.flags.editable.get() || !self.flags.enabled.get() =>
            {
                return false;
            }
            ImeEvent::Preedit { text, cursor } => {
                // winit 0.30/macOS emits an empty Preedit when `unmarkText`
                // cancels composition and immediately before an Ime::Commit.
                // Treat that event as a clear boundary, not active empty text.
                if text.is_empty() {
                    self.cancel_composition(tree);
                    return true;
                }
                // Una composición nueva termina el gesto táctil ANTES de
                // editar/pintar: el menú no debe sobrevivir a un cambio de
                // presentación. No toca la selección del modelo.
                self.deactivate_touch_selection(tree);
                self.state.borrow_mut().set_preedit(text.clone(), *cursor);
                self.sync_visuals(tree);
                mark_text_input_after_change(tree, &self.ids, &self.state);
                self.arm_reveal(tree);
            }
            ImeEvent::Commit(text) => {
                // Igual que Preedit: cerrar menú/tiradores antes del commit.
                // El texto anterior se confirma antes de tratar el último
                // salto como Enter, para que el interceptor/submit vea el
                // valor y caret canónicos.
                self.deactivate_touch_selection(tree);
                let (commit_text, is_enter) =
                    if let Some((prefix, _line_break)) = split_terminal_line_break(text) {
                        (ime_commit_prefix(&self.state.borrow(), prefix), true)
                    } else {
                        (Some(text.clone()), false)
                    };
                if let Some(commit_text) = commit_text {
                    self.commit_ime_text(tree, &commit_text);
                }
                if tree.contains(self.ids.container) && is_enter {
                    let enter = KeyInfo {
                        key: EngineKey::Enter,
                        text: None,
                        modifiers: crate::keyboard::KeyModifiers::default(),
                    };
                    let _ = self.handle_key_with_enter_preedit_policy(tree, &enter, true);
                }
                if tree.contains(self.ids.container) {
                    mark_text_input_after_change(tree, &self.ids, &self.state);
                    self.arm_reveal(tree);
                }
            }
            // Ya se procesó antes del gate de foco.
            ImeEvent::Disabled => return true,
        }
        true
    }

    /// Long press real del `InputState` sobre el contenedor.
    fn handle_long_press(&self, tree: &mut WidgetTree, info: &LongPressInfo) {
        if !tree.contains(self.ids.container) || !self.flags.enabled.get() {
            // Disabled no abre gesto/menú; ReadOnly sí permite selección.
            return;
        }
        match info.phase {
            LongPressPhase::Started => self.start_touch_selection(tree, info.position),
            LongPressPhase::Moved => self.extend_touch_selection(tree, info.position),
            // Con presenter nativo el `Ended` abre el ActionMode diferido; sin
            // pending (ruta engine) la selección/menú/tiradores se conservan.
            LongPressPhase::Ended => self.end_touch_selection(tree),
            LongPressPhase::Cancelled => self.cancel_touch_selection(tree),
        }
    }

    /// Doble tap táctil del `InputState` sobre el contenedor (W2/DT-04).
    ///
    /// Reutiliza EXACTAMENTE el pipeline del long press: [`Self::start_touch_selection`]
    /// selecciona la palabra (commit del preedit intersectante, snapshots y
    /// `on_change` incluidos) y deja menú/tiradores/base listos. Con presenter
    /// nativo ese `Started` difiere el ActionMode; [`Self::end_touch_selection`]
    /// consume el pending y lo abre UNA sola vez. Sin presenter el menú engine
    /// ya quedó abierto y el `end` es no-op (no hay pending).
    ///
    /// El dispatch del `InputState` ocurre DESPUÉS del click normal del segundo
    /// tap, así que la selección/menú finales sobreviven al click que
    /// normalmente desactiva la UI táctil. Mismos guards que el long press: un
    /// id removido o un campo no editable son no-op en silencio.
    fn handle_double_tap(&self, tree: &mut WidgetTree, info: &DoubleTapInfo) {
        if !tree.contains(self.ids.container) || !self.flags.enabled.get() {
            return;
        }
        self.start_touch_selection(tree, info.position);
        // `start` puede haber removido el contenedor vía callbacks
        // (`on_scroll`/`on_change`): no se finaliza sobre un id muerto. En la
        // ruta engine no hay pending nativo; el `end` conserva el gesto.
        if tree.contains(self.ids.container) {
            self.end_touch_selection(tree);
        }
    }

    /// Inicia el gesto: cierra el gesto previo, hace hit-test de CELDA sobre la
    /// PRESENTACIÓN (preedit crudo incluido) antes de tocar la composición y
    /// selecciona la palabra completa. Si el press cae sobre una palabra
    /// visible que INTERSECTA el rango presentacional del preedit, CONFIRMA la
    /// composición ([`TextEditState::commit_preedit`]) y selecciona el
    /// resultado; fuera de palabra/padding, o sobre otra palabra confirmada que
    /// no intersecta, descarta el preedit como antes. La base de `Cancelled`
    /// se captura antes del commit y se remapea/clampa al texto nuevo. Enfoca
    /// el owner y monta menú + tiradores perezosos. La intención de IME previa
    /// se conserva EXACTA (encendida o apagada): el gesto nunca enciende ni
    /// apaga el teclado por sí mismo.
    ///
    /// Con un presenter nativo instalado NO abre el ActionMode aquí: deja
    /// foco, intención de IME, selección, base/ancla, reveal, tiradores y el
    /// pending D0 listos y devuelve el control. [`Self::end_touch_selection`]
    /// consume ese pending y muestra una única vez al levantar el dedo.
    ///
    /// Con selección previa colapsada/`None` y texto no vacío, un `Started` a
    /// menos de 8 px del rect real del caret prepara el menú del caret SIN
    /// seleccionar palabra ni crear tiradores y conserva cursor/`None`/IME
    /// exactos, SALVO que el dedo esté sobre una palabra: en ese caso gana la
    /// selección de palabra (con tiradores) aunque esté cerca del caret. La
    /// celda bajo el dedo se resuelve por geometría visual, no por la frontera
    /// de caret posterior. Sin layout se degrada al flujo de palabra.
    ///
    /// Sin selección (texto vacío) no inventa rango ni tiradores: si la máscara
    /// resultante tiene acciones (editable con clipboard) prepara el menú
    /// Paste-only junto al caret; si está vacía solo enfoca el owner,
    /// conservando la intención de IME previa.
    fn start_touch_selection(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        if !tree.contains(self.ids.container) {
            return;
        }
        // Intención EXACTA de IME antes de cualquier foco/limpieza. Enfocar el
        // owner dispara `on_focus` (que la enciende); se restaura antes de
        // abrir el menú y el flujo se marca `preserve_ime` para que
        // Action/Dismiss no la reescriban.
        let previous_ime = tree.ime_active();
        // D1: con presenter nativo el `Started` NO llama a `show`; el
        // ActionMode se difiere al `Ended`.
        let native_presenter = selection_menu_presenter_installed();
        // 1) Cualquier menú/tirador previo del MISMO componente se destruye
        // antes de empezar. No toca la selección del modelo. Una sesión nativa
        // previa se cierra programáticamente aquí; la cadena/gesto nuevo abre
        // su token recién en `Ended`.
        self.deactivate_touch_selection(tree);
        // 2) Hit-test de CELDA sobre la PRESENTACIÓN (preedit crudo incluido)
        // ANTES de decidir si la composición se confirma o se descarta: una
        // palabra visible puede vivir completa dentro del preedit y el índice
        // presentacional es el único que la identifica.
        let presentation_cell_hit = presentation_cell_hit_at_window_x(
            tree,
            &self.ids,
            &self.state,
            &self.visuals,
            position,
        );
        let (press_on_word, preedit_text, commit_map) = {
            let state = self.state.borrow();
            let presentation = state.composition_presentation();
            let presentation_text = presentation
                .as_ref()
                .map_or_else(|| state.text().to_owned(), |view| view.text().to_owned());
            let press_cell = match presentation_cell_hit {
                TextPointHit::Cell(index) => Some(index),
                _ => None,
            };
            let pressed_word =
                press_cell.and_then(|index| word_range_at(&presentation_text, index));
            let press_on_word = pressed_word.is_some();
            // El commit solo procede si la palabra PULSADA intersecta el rango
            // presentacional del preedit. Pulsar otra palabra confirmada NO
            // materializa el preedit ajeno: se conserva el `clear` actual. La
            // intersección es half-open en índices char y un preedit vacío
            // (`preedit_start == preedit_end`) no cuenta como intersección.
            let preedit_presentation = presentation.as_ref().map(|view| view.preedit_range());
            let pressed_word_intersects_preedit = match (pressed_word, preedit_presentation) {
                (Some((word_start, word_end)), Some((preedit_start, preedit_end))) => {
                    preedit_start < preedit_end
                        && word_start < preedit_end
                        && preedit_start < word_end
                }
                _ => false,
            };
            let preedit_text = state.preedit().map(|preedit| preedit.text.clone());
            // Con palabra que intersecta el preedit y composición activa se
            // CONFIRMA (no se descarta): tras el commit la presentación es el
            // confirmado y el índice presentacional selecciona la palabra
            // completa. Sin palabra/padding, o con otra palabra confirmada, se
            // conserva el `clear` previo.
            let commit_map = if pressed_word_intersects_preedit && preedit_text.is_some() {
                let (start, end) = state
                    .composition_range()
                    .or_else(|| state.selection())
                    .unwrap_or((state.cursor(), state.cursor()));
                Some((
                    start,
                    end,
                    preedit_text.as_ref().map_or(0, |text| text.chars().count()),
                ))
            } else {
                None
            };
            (press_on_word, preedit_text, commit_map)
        };
        // 3) Selección base (antes de la palabra) para poder restaurarla en
        // Cancelled. Se captura ANTES de confirmar y se remapea con el delta del
        // commit para que no queden índices stale del texto anterior.
        let base_before_commit = self
            .state
            .borrow()
            .selection()
            .map(|(anchor, caret)| SelectionEndpoints::new(anchor, caret));
        let commit_mark = commit_map.map(|_| self.state.borrow_mut().begin_edit());
        match (preedit_text, commit_map) {
            (Some(text), Some(_)) => self.state.borrow_mut().commit_preedit(text),
            _ => self.state.borrow_mut().clear_preedit(),
        }
        let base = match (base_before_commit, commit_map) {
            (Some(endpoints), Some((start, end, inserted))) => {
                let char_len = self.state.borrow().char_len();
                let (anchor, caret) = endpoints.ordered();
                let remap = |index: usize| {
                    let mapped = if index <= start {
                        index
                    } else if index >= end {
                        index - (end - start) + inserted
                    } else {
                        start + (index - start).min(inserted)
                    };
                    mapped.min(char_len)
                };
                Some(SelectionEndpoints::new(remap(anchor), remap(caret)))
            }
            (base, _) => base,
        };
        // 4) Hit-test de CELDA sobre el texto ya mutado. Tras un commit el
        // índice de presentación coincide con el confirmado; sin commit se
        // remapea desde la presentación (conducta previa al clear).
        let cell_hit = if commit_map.is_some() {
            presentation_cell_hit
        } else {
            confirmed_cell_hit_at_window_x(tree, &self.ids, &self.state, &self.visuals, position)
        };
        // 5) Heurística "junto al caret" y padding:
        //   * una palabra bajo el dedo GANA siempre, incluso si el press cae
        //     dentro del rect exacto del caret (long press táctil = selección);
        //   * `OutsideText` (padding/zona vacía con layout) colapsa al caret
        //     aunque esté lejos de él: nunca se selecciona la palabra del
        //     cursor;
        //   * un press cercano al caret sin palabra (espacio/puntuación)
        //     conserva el caret;
        //   * sin geometría (`NoGeometry`) se mantiene el flujo conservador.
        let outside_text = cell_hit == TextPointHit::OutsideText;
        let near_caret = self.caret_near_press(tree, position);
        let collapsed_at_caret = !press_on_word && (outside_text || near_caret);
        if base.is_none() && collapsed_at_caret {
            if native_presenter {
                self.defer_native_caret_selection(tree, position, previous_ime);
            } else {
                self.open_collapsed_caret_menu(tree, position, previous_ime);
            }
            return;
        }
        // 6) Sin layout se degrada al cursor actual; para padding con layout se
        // usa la frontera más cercana del texto, nunca la palabra del cursor.
        let index = match cell_hit {
            TextPointHit::Cell(index) => index,
            TextPointHit::OutsideText => {
                confirmed_index_at_window_x(tree, &self.ids, &self.state, &self.visuals, position)
                    .unwrap_or_else(|| self.state.borrow().cursor())
            }
            TextPointHit::NoGeometry => self.state.borrow().cursor(),
        };
        {
            let mut state = self.state.borrow_mut();
            state.select_word_at(index);
        }
        let selection = self.state.borrow().selection();
        let word_anchor = selection.map(|(start, _)| start);
        // 7) Pintar la selección. La publicación de snapshot ocurre UNA vez;
        // si el foco cambia, `open_menu` inicia la sesión con este estado.
        self.sync_visuals(tree);
        let commit_changed = commit_mark
            .as_ref()
            .is_some_and(|mark| self.state.borrow_mut().finish_edit(mark));
        if commit_changed {
            let after = self.state.borrow().text().to_owned();
            tree.notify_change(self.ids.container, after);
        }
        mark_text_input_after_change(tree, &self.ids, &self.state);
        // 7) La máscara se calcula SIEMPRE, también sin selección: un campo
        // vacío (o con selección colapsada) editable con clipboard ofrece un
        // menú Paste-only. La máscara decide si hay algo que abrir; no se
        // inventa selección ni se adjuntan tiradores sin rango.
        let mask = self.menu_mask();
        if mask.is_empty() {
            // Sin acciones (texto vacío sin clipboard, o read-only): no hay
            // menú. Sin selección se enfoca el owner; con rango solo se
            // conserva el modelo. La intención de IME se restaura EXACTA en
            // ambos casos (incluida una intención ajena o inválida).
            if selection.is_none() {
                tree.set_focus(Some(self.ids.container));
            }
            restore_ime_intent(tree, previous_ime);
            return;
        }
        // 8) Menú junto a la geometría real del caret/selección (con clamp de
        // core) y foco del owner, conservando la intención de IME capturada.
        // Sin selección la geometría es la del caret y NO se crean tiradores.
        let attach_handles = selection.is_some();
        if native_presenter {
            // D1: se prepara todo el gesto (foco/IME exactos, base/ancla,
            // reveal, tiradores y pending) pero NO se muestra el ActionMode.
            // La rama Caret también cubre el texto vacío, donde no hay palabra
            // seleccionable y el `Ended` debe reabrir junto al press.
            let branch = if attach_handles {
                PendingLongPressBranch::Word
            } else {
                PendingLongPressBranch::Caret
            };
            let pending = PendingLongPress {
                start_position: position,
                ime_intent: Some(previous_ime),
                branch,
            };
            self.defer_native_touch_selection(tree, pending, base, word_anchor, attach_handles);
            return;
        }
        // S5/H1: el reveal corre ANTES de medir el menú para que el fallback y
        // el rect usen el offset final. `set_scroll_offset` puede disparar
        // `on_scroll` y mutar el árbol: se revalida el contenedor antes de
        // seguir usando ids.
        self.reveal_now(tree);
        if !tree.contains(self.ids.container) {
            return;
        }
        let fallback_position =
            selection_menu_position(tree, &self.ids, &self.state, &self.visuals)
                .unwrap_or(position);
        let rect = self
            .touch_menu_rect(tree)
            .unwrap_or_else(|| SelectionMenuRect::point(fallback_position));
        // Enfoque del owner: misma política que antes, pero `on_focus` puede
        // encender el IME; se restaura la intención previa antes de abrir.
        tree.set_focus(Some(self.ids.container));
        restore_ime_intent(tree, previous_ime);
        let options = SelectionMenuOptions {
            rect,
            fallback_position,
            mask,
            attach_handles,
            // El flujo conserva la intención de IME exacta para Action/Dismiss
            // y para el fallback engine tras un fallo del presenter.
            preserve_ime: true,
        };
        let outcome = open_menu_with_context(
            tree,
            &self.touch_selection,
            self.ids.container,
            options,
            self.menu_dispatch_with_ime(Some(previous_ime)),
        );
        if outcome.is_failed() || !attach_handles {
            // Fallo de apertura: no se adjuntan tiradores (comportamiento
            // previo). Sin selección tampoco hay base/ancla que recordar; la
            // apertura ya restauró la intención de IME previa.
            return;
        }
        // 9) Tiradores perezosos bajo el contenedor (también con presenter
        // nativo: el highlight y los tiradores custom se conservan). El drag
        // táctil se instala SOLO en los handles: el contenedor conserva
        // pan/tap y long press.
        let handles = match self.touch_selection.try_borrow_mut() {
            Ok(mut selection) => {
                selection.attach_handles_with_touch_target(tree, self.ids.container)
            }
            Err(_) => None,
        };
        if let Some(handles) = handles {
            self.install_handle_drag(tree, handles);
        }
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.set_base_selection(base);
            selection.set_word_anchor(word_anchor);
            selection.set_dragging(None);
        }
        self.update_touch_handles(tree);
    }

    /// `Ended` del long press: consume el pending D1 (solo existe si el
    /// `Started` se difirió con presenter nativo) y abre el menú EXACTAMENTE
    /// una vez con la selección/geometría ACTUALES.
    ///
    /// * Rama [`PendingLongPressBranch::Word`] con rango vivo: reutiliza
    ///   [`Self::reopen_touch_menu`] (mismo owner, flags y geometría fresca).
    /// * Rama [`PendingLongPressBranch::Caret`] (o selección ya inexistente):
    ///   reutiliza [`Self::open_collapsed_caret_menu`] con el `start_position`
    ///   y la intención de IME capturada EXACTA.
    ///
    /// Sin pending (ruta engine) es no-op; un segundo `Ended` tampoco reabre.
    /// No se ejecuta con el dedo DOWN: el interruptor es el propio `Ended`.
    fn end_touch_selection(&self, tree: &mut WidgetTree) {
        if !tree.contains(self.ids.container) {
            return;
        }
        let pending = match self.touch_selection.try_borrow_mut() {
            Ok(mut selection) => selection.take_pending_long_press(),
            Err(_) => return,
        };
        let Some(pending) = pending else {
            return;
        };
        // El `Ended` cierra la interacción: la pérdida transitoria de foco deja
        // de tener un gesto que proteger. Un arrastre (imposible a la vez que el
        // long press) no se toca aquí: solo se desregistra si consumimos pending.
        unregister_pending_selection_gesture(tree, self.ids.container);
        // Un menú/sesión ya abiertos (p. ej. reapertura de drag) consumen el
        // pending sin duplicar el ActionMode: un gesto = un `show`.
        let (active, already_open) = match self.touch_selection.try_borrow() {
            Ok(selection) => (
                selection.is_active(),
                selection.menu().is_some() || selection.native_token().is_some(),
            ),
            Err(_) => return,
        };
        if !active || already_open {
            return;
        }
        let has_selection = self.state.borrow().selection().is_some();
        match pending.branch {
            PendingLongPressBranch::Word if has_selection => {
                // D4/robustez: si la geometría final no puede medirse, el
                // reabrir diferido usa `pending.start_position` en vez de
                // abortar el único `show` del gesto.
                self.reopen_touch_menu(tree, Some(pending.start_position));
            }
            _ => {
                let ime_intent = pending.ime_intent.unwrap_or_else(|| tree.ime_active());
                self.open_collapsed_caret_menu(tree, pending.start_position, ime_intent);
            }
        }
    }

    /// Prepara un long press con presenter nativo SIN abrir el ActionMode.
    ///
    /// Deja el gesto activo con foco/intención de IME EXACTOS, base/ancla,
    /// reveal, tiradores (si hay rango) y el pending D0. `begin` reinicia el
    /// estado, así que flags/base/ancla/pending se escriben después. Un
    /// `begin` rechazado o un préstamo reentrante no abren nada ni paniquean.
    fn defer_native_touch_selection(
        &self,
        tree: &mut WidgetTree,
        pending: PendingLongPress,
        base: Option<SelectionEndpoints>,
        word_anchor: Option<usize>,
        attach_handles: bool,
    ) {
        if !tree.contains(self.ids.container) {
            return;
        }
        let ime_intent = pending.ime_intent.unwrap_or_else(|| tree.ime_active());
        tree.set_focus(Some(self.ids.container));
        restore_ime_intent(tree, ime_intent);
        if !tree.contains(self.ids.container) {
            return;
        }
        let began = match self.touch_selection.try_borrow_mut() {
            Ok(mut selection) => {
                if selection.begin(self.ids.container) {
                    selection.set_menu_flags(attach_handles, true);
                    selection.set_base_selection(base);
                    selection.set_word_anchor(word_anchor);
                    selection.set_dragging(None);
                    selection.set_pending_long_press(pending);
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if !began {
            return;
        }
        // D4: el pending quedó instalado por un `Started` con presenter; hasta
        // el `Ended`/`Cancelled` este registro evita que la pérdida de foco
        // transitoria de Android cancele el gesto táctil que sostiene la
        // selección. Solo se registra tras un `begin` + pending exitosos.
        register_pending_selection_gesture(tree, self.ids.container, &self.touch_selection);
        // S5/H1: reveal con la selección ya aplicada y ANTES de crear/medir los
        // tiradores; `on_scroll` puede mutar el árbol.
        self.reveal_now(tree);
        if !tree.contains(self.ids.container) {
            return;
        }
        if attach_handles {
            let handles = match self.touch_selection.try_borrow_mut() {
                Ok(mut selection) => {
                    selection.attach_handles_with_touch_target(tree, self.ids.container)
                }
                Err(_) => None,
            };
            if let Some(handles) = handles {
                self.install_handle_drag(tree, handles);
            }
        }
        self.update_touch_handles(tree);
    }

    /// Variante diferida del `Started` para la rama caret: pinta el estado,
    /// calcula la máscara y, si hay algo que ofrecer, deja el pending sin
    /// tiradores. Con máscara vacía solo enfoca y conserva el IME exacto, igual
    /// que [`Self::open_collapsed_caret_menu`] en la ruta engine.
    fn defer_native_caret_selection(
        &self,
        tree: &mut WidgetTree,
        position: [f32; 2],
        previous_ime: Option<WidgetId>,
    ) {
        if !tree.contains(self.ids.container) {
            return;
        }
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        if self.menu_mask().is_empty() {
            tree.set_focus(Some(self.ids.container));
            restore_ime_intent(tree, previous_ime);
            return;
        }
        let pending = PendingLongPress {
            start_position: position,
            ime_intent: Some(previous_ime),
            branch: PendingLongPressBranch::Caret,
        };
        self.defer_native_touch_selection(tree, pending, None, None, false);
    }

    /// Rect de VENTANA del caret colapsado (sin selección) o `None` si el texto
    /// está vacío, ya hay una selección no colapsada o falta layout/origen.
    ///
    /// Solo geometría: no mueve el caret, no selecciona y no crea widgets. El
    /// rect se obtiene con el shaping y el origen reales del campo (border +
    /// padding + scroll), con ancho `caret_width`.
    fn caret_rect(&self, tree: &mut WidgetTree) -> Option<SelectionMenuRect> {
        if !tree.contains(self.ids.container) {
            return None;
        }
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        if view.text.is_empty() || view.selection.is_some() {
            return None;
        }
        let layout = layout_field_text(tree, &self.ids, &self.visuals, &view.text);
        selection_menu_rect(tree, &self.ids, &self.visuals, &layout, &view)
    }

    /// ¿El `Started` nace dentro de la banda (`CARET_NEAR_SLOP`) del caret
    /// colapsado?
    ///
    /// Solo geometría: no mueve el caret, no selecciona y no crea widgets.
    /// Devuelve `false` sin caret colapsable (texto vacío, selección no
    /// colapsada) o si falta layout/origen. La rama táctil lo combina con
    /// [`word_range_at`]: una palabra bajo el dedo gana aunque el press caiga
    /// dentro del rect exacto del caret. El rect se compara con
    /// [`point_near_caret`].
    fn caret_near_press(&self, tree: &mut WidgetTree, position: [f32; 2]) -> bool {
        self.caret_rect(tree)
            .is_some_and(|rect| point_near_caret(rect, position))
    }

    /// Abre el menú del caret colapsado SIN seleccionar palabra ni adjuntar
    /// tiradores.
    ///
    /// La máscara es la ACTUAL del editor (`menu_mask`), así que con texto
    /// ofrece SelectAll y, si hay backend de clipboard, Paste; nunca se
    /// hardcodea. El foco se mueve al owner (contrato del menú) y la intención
    /// de IME `previous_ime` se conserva EXACTA —incluido `None`— tanto al
    /// abrir como en el dispatcher de la acción elegida. No toca caret,
    /// selección, ancla ni base del gesto.
    ///
    /// Se usa en el `Started` sin presenter y, con presenter, en el `Ended`
    /// diferido de la rama caret (con el `start_position` y la intención
    /// capturada): es el único punto que muestra ese ActionMode.
    fn open_collapsed_caret_menu(
        &self,
        tree: &mut WidgetTree,
        position: [f32; 2],
        previous_ime: Option<WidgetId>,
    ) {
        if !tree.contains(self.ids.container) {
            return;
        }
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        let mask = self.menu_mask();
        if mask.is_empty() {
            // No hay acciones que ofrecer: solo se enfoca el owner y se
            // conserva la intención de IME exacta.
            tree.set_focus(Some(self.ids.container));
            restore_ime_intent(tree, previous_ime);
            return;
        }
        // S5/H1: enfocar ANTES de revelar (con caret colapsado `apply_reveal`
        // solo actúa con foco; sin él resetea el offset). El reveal corre antes
        // de medir el menú y se revalida tras el posible `on_scroll`.
        tree.set_focus(Some(self.ids.container));
        restore_ime_intent(tree, previous_ime);
        self.reveal_now(tree);
        if !tree.contains(self.ids.container) {
            return;
        }
        let fallback_position =
            selection_menu_position(tree, &self.ids, &self.state, &self.visuals)
                .unwrap_or(position);
        let rect = self
            .touch_menu_rect(tree)
            .unwrap_or_else(|| SelectionMenuRect::point(fallback_position));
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
    }

    /// Moved del long press: extiende desde el ancla de palabra. El modelo
    /// ajusta a frontera de grafema y conserva la dirección ancla→posición.
    fn extend_touch_selection(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        let (active, anchor) = match self.touch_selection.try_borrow() {
            Ok(selection) => (selection.is_active(), selection.word_anchor()),
            Err(_) => return,
        };
        if !active {
            return;
        }
        let Some(anchor) = anchor else {
            return;
        };
        let Some(index) =
            confirmed_index_at_window_x(tree, &self.ids, &self.state, &self.visuals, position)
        else {
            return;
        };
        self.state.borrow_mut().set_selection(anchor, index);
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        self.reveal_now(tree);
    }

    /// Cancelled del gesto (sistema, blur de ventana o segundo dedo):
    /// restaura la selección base si existía, o deselecciona; elimina menú,
    /// watcher y tiradores; publica snapshot y NO emite `on_change`.
    fn cancel_touch_selection(&self, tree: &mut WidgetTree) {
        let base = match self.touch_selection.try_borrow() {
            Ok(selection) => selection.base_selection(),
            Err(_) => None,
        };
        // Un `Cancelled` del long press cierra el gesto completo: se desregistra
        // antes del teardown real.
        unregister_pending_selection_gesture(tree, self.ids.container);
        self.deactivate_touch_selection(tree);
        {
            let mut state = self.state.borrow_mut();
            match base {
                Some(endpoints) => {
                    let (start, end) = endpoints.ordered();
                    state.set_selection(start, end);
                }
                None => state.deselect(),
            }
        }
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
    }

    /// Desactiva el gesto táctil (menú, watcher y tiradores vivos) sin tocar
    /// la selección ni el preedit. Una reentrada con el estado prestado se
    /// ignora: nunca panic.
    fn deactivate_touch_selection(&self, tree: &mut WidgetTree) {
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.deactivate(tree);
        }
    }

    /// Limpia el gesto y, opcionalmente, colapsa la selección del modelo. No
    /// re-sincroniza: el llamador decide la publicación final.
    fn clear_touch_selection(&self, tree: &mut WidgetTree, deselect: bool) {
        self.deactivate_touch_selection(tree);
        if deselect {
            self.state.borrow_mut().deselect();
        }
    }

    /// Instala los handlers de drag táctil en ambos tiradores y, si existen,
    /// en sus cajas táctiles expandidas. Solo los handles capturan el toque (el
    /// contenedor no recibe `on_touch_drag`).
    fn install_handle_drag(&self, tree: &mut WidgetTree, handles: SelectionHandles) {
        let start_field = self.clone();
        tree.remove_internal_listeners(handles.start, crate::listeners::EventKind::TouchDrag);
        let _ = tree.add_internal_touch_drag_listener(
            handles.start,
            Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                start_field.handle_handle_drag(tree, HandleKind::Start, info);
            }),
        );
        let end_field = self.clone();
        tree.remove_internal_listeners(handles.end, crate::listeners::EventKind::TouchDrag);
        let _ = tree.add_internal_touch_drag_listener(
            handles.end,
            Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                end_field.handle_handle_drag(tree, HandleKind::End, info);
            }),
        );
        if let Some(touch_start) = handles.touch_start {
            let touch_field = self.clone();
            tree.remove_internal_listeners(touch_start, crate::listeners::EventKind::TouchDrag);
            let _ = tree.add_internal_touch_drag_listener(
                touch_start,
                Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                    touch_field.handle_handle_drag(tree, HandleKind::Start, info);
                }),
            );
        }
        if let Some(touch_end) = handles.touch_end {
            let touch_field = self.clone();
            tree.remove_internal_listeners(touch_end, crate::listeners::EventKind::TouchDrag);
            let _ = tree.add_internal_touch_drag_listener(
                touch_end,
                Box::new(move |tree: &mut WidgetTree, info: &DragInfo| {
                    touch_field.handle_handle_drag(tree, HandleKind::End, info);
                }),
            );
        }
    }

    /// Drag de un tirador: Started captura base/fixed, Moved aplica
    /// `set_selection(fixed, nuevo)` preservando dirección y grafemas,
    /// Cancelled restaura la base SIN desactivar gesto/tiradores y Ended
    /// conserva/reabre el menú.
    fn handle_handle_drag(&self, tree: &mut WidgetTree, kind: HandleKind, info: &DragInfo) {
        if !tree.contains(self.ids.container) {
            return;
        }
        match info.phase {
            DragPhase::Started => self.begin_handle_drag(tree, kind),
            DragPhase::Moved => self.move_handle_drag(tree, kind, info.position),
            DragPhase::Ended => self.end_handle_drag(tree, kind, false),
            DragPhase::Cancelled => self.end_handle_drag(tree, kind, true),
        }
    }

    /// Captura la selección actual como base y oculta el menú durante el
    /// arrastre (los tiradores siguen vivos). El extremo fijo se deriva de
    /// `base` + `kind`, así que sobrevive a los movimientos.
    fn begin_handle_drag(&self, tree: &mut WidgetTree, kind: HandleKind) {
        let base = self
            .state
            .borrow()
            .selection()
            .map(|(anchor, caret)| SelectionEndpoints::new(anchor, caret));
        let Some(base) = base else {
            return;
        };
        if base.is_collapsed() {
            return;
        }
        // La base y el tirador activo se fijan ANTES de cerrar el menú: el
        // registro de interacción y el restore de `Cancelled` no dependen de
        // que el cierre del menú/watcher termine.
        let started = if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.set_base_selection(Some(base));
            selection.set_dragging(Some(kind));
            selection.close_menu(tree);
            true
        } else {
            false
        };
        if started {
            // Mientras el dedo arrastra, una pérdida transitoria de foco no
            // debe cancelar el gesto (se desregistra en Ended/Cancelled).
            register_pending_selection_gesture(tree, self.ids.container, &self.touch_selection);
        }
    }

    /// Mueve el extremo arrastrado hasta el índice confirmado de la x actual.
    /// `set_selection(fixed, nuevo)` conserva la dirección (ancla en el
    /// extremo fijo) y ajusta ambos índices a grafema.
    fn move_handle_drag(&self, tree: &mut WidgetTree, kind: HandleKind, position: [f32; 2]) {
        let base = match self.touch_selection.try_borrow() {
            Ok(selection) if selection.dragging() == Some(kind) => selection.base_selection(),
            _ => None,
        };
        let Some(base) = base else {
            return;
        };
        let Some(index) =
            confirmed_index_at_window_x(tree, &self.ids, &self.state, &self.visuals, position)
        else {
            return;
        };
        let fixed = base.fixed_endpoint(kind);
        self.state.borrow_mut().set_selection(fixed, index);
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        // Geometría de handles con el layout/scroll FINAL. `arm_reveal` aplica
        // el reveal ya con layout limpio o lo deja a un hook post-layout; el
        // handle arrastrado se recoloca tras ese reveal con un hook one-shot
        // independiente. Sin esto, con IME abierto el handle podía quedarse con
        // la geometría previa al scroll.
        self.arm_reveal(tree);
        if tree.layout_is_dirty() {
            let handle = match self.touch_selection.try_borrow() {
                Ok(selection) => selection.handles().map(|handles| match kind {
                    HandleKind::Start => handles.start,
                    HandleKind::End => handles.end,
                }),
                Err(_) => None,
            };
            if let Some(handle) = handle {
                self.arm_handle_geometry_after_layout(tree, handle);
            }
        } else {
            self.update_touch_handles(tree);
        }
    }

    /// Cierra el drag del tirador `kind`.
    ///
    /// Exige que ESE tirador siga siendo el arrastrado: un `Moved`/`Ended`
    /// tardío tras `Cancelled` es no-op (no reabre ni resucita la base).
    ///
    /// * `Cancelled`: restaura la selección base, limpia `dragging`/base y el
    ///   registro de interacción, pero NO desactiva el gesto ni elimina menú/
    ///   watcher/tiradores: `is_active`/owner/handles se conservan y el menú
    ///   sigue cerrado. No refocaliza ni reabre.
    /// * `Ended`: conserva la selección y reabre el menú como máximo una vez en
    ///   la geometría nueva.
    ///
    /// Ambos caminos publican el snapshot SIN `on_change` y recolocan los
    /// tiradores con el layout/scroll final.
    fn end_handle_drag(&self, tree: &mut WidgetTree, kind: HandleKind, restore: bool) {
        let (dragging, base) = match self.touch_selection.try_borrow() {
            Ok(selection) => (
                selection.dragging() == Some(kind),
                selection.base_selection(),
            ),
            Err(_) => return,
        };
        if !dragging {
            return;
        }
        if let Ok(mut selection) = self.touch_selection.try_borrow_mut() {
            selection.set_dragging(None);
            selection.set_base_selection(None);
            if restore {
                // El ancla de palabra ya no describe la selección restaurada.
                selection.set_word_anchor(None);
            }
        }
        unregister_pending_selection_gesture(tree, self.ids.container);
        if restore {
            if let Some(base) = base {
                let (start, end) = base.ordered();
                self.state.borrow_mut().set_selection(start, end);
            }
            self.sync_visuals(tree);
            mark_text_input_after_change(tree, &self.ids, &self.state);
            self.arm_reveal(tree);
            if tree.contains(self.ids.container) {
                if tree.layout_is_dirty() {
                    let handle = self
                        .touch_selection
                        .try_borrow()
                        .ok()
                        .and_then(|selection| {
                            selection.handles().map(|handles| match kind {
                                HandleKind::Start => handles.start,
                                HandleKind::End => handles.end,
                            })
                        });
                    if let Some(handle) = handle {
                        self.arm_handle_geometry_after_layout(tree, handle);
                    }
                } else {
                    self.update_touch_handles(tree);
                }
            }
            return;
        }
        // S5/H1: reveal ANTES de reabrir/actualizar el menú para que ambos usen
        // el offset final; `on_scroll` puede mutar el árbol.
        self.reveal_now(tree);
        if !tree.contains(self.ids.container) {
            return;
        }
        self.reopen_touch_menu(tree, None);
        self.update_touch_handles(tree);
    }

    /// Reabre el menú del gesto (mismo owner) junto a la selección actual. Si
    /// el gesto ya no está activo o no hay selección, no crea widgets. La
    /// geometría final se recalcula; si `selection_menu_position` no puede
    /// medirse (layout ausente), `fallback_position` permite un rect en punto
    /// con la posición diferida en vez de abortar silenciosamente. Conserva la
    /// intención de IME exacta del flujo: el foco del owner no enciende ni
    /// apaga el teclado. No adjunta tiradores: el drag ya los tiene (o el
    /// `Started` diferido los creó). Se reutiliza tanto en el `Ended` del drag
    /// como en el `Ended` diferido de la rama palabra.
    fn reopen_touch_menu(&self, tree: &mut WidgetTree, fallback_position: Option<[f32; 2]>) {
        let (active, flags) = match self.touch_selection.try_borrow() {
            Ok(selection) => (selection.is_active(), selection.menu_flags()),
            Err(_) => return,
        };
        if !active || self.state.borrow().selection().is_none() {
            return;
        }
        // S5/H1: reabrir con la geometría POST-reveal y revalidar el contenedor
        // tras el posible `on_scroll` de `set_scroll_offset`.
        self.reveal_now(tree);
        if !tree.contains(self.ids.container) {
            return;
        }
        let Some(fallback_position) =
            selection_menu_position(tree, &self.ids, &self.state, &self.visuals)
                .or(fallback_position)
        else {
            return;
        };
        let rect = self
            .touch_menu_rect(tree)
            .unwrap_or_else(|| SelectionMenuRect::point(fallback_position));
        let ime_intent = if flags.1 {
            Some(tree.ime_active())
        } else {
            None
        };
        if let Some(previous_ime) = ime_intent {
            tree.set_focus(Some(self.ids.container));
            restore_ime_intent(tree, previous_ime);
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
        if !flags.1 {
            tree.set_ime_active(self.ids.container, false);
        }
    }

    /// Dispatcher ONE-SHOT reutilizable (menú engine o poll nativo).
    ///
    /// El clon usa un `TouchSelection` PROPIO (no el real): el core ya limpió
    /// la sesión antes de invocar el handler, y así el `TouchSelection` real
    /// puede retener el Rc sin un ciclo editor↔dispatcher.
    fn menu_dispatch(&self) -> MenuActionHandler {
        self.menu_dispatch_with_ime(None)
    }

    /// Dispatcher que además conserva la intención de IME `ime_intent` al
    /// aplicar su acción. `None` mantiene la política previa (apagar el IME
    /// tras la acción) para rutas que no capturaron una intención, como el
    /// right-click.
    fn menu_dispatch_with_ime(&self, ime_intent: Option<Option<WidgetId>>) -> MenuActionHandler {
        let real_selection = Rc::downgrade(&self.touch_selection);
        let mut field = self.clone();
        field.touch_selection = Rc::new(RefCell::new(TouchSelection::new()));
        if field.selection_weak.is_none() {
            field.selection_weak = Some(real_selection);
        }
        action_handler(move |tree: &mut WidgetTree, action: SelectionAction| {
            field.dispatch_selection_action(tree, action, ime_intent);
        })
    }

    /// Contexto de capacidades para la máscara neutral (sin leer clipboard).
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

    /// Rect neutral del menú calculado con el shaping ACTUAL del campo.
    ///
    /// Encapsula la obtención de `EditorView` y `TextLayout` para que todos los
    /// callsites usen la MISMA firma/geometría que
    /// [`selection_menu_rect`]. `None` sin layout del contenedor.
    fn touch_menu_rect(&self, tree: &mut WidgetTree) -> Option<SelectionMenuRect> {
        if !tree.contains(self.ids.container) {
            return None;
        }
        let view = {
            let state = self.state.borrow();
            EditorView::from_state(&state)
        };
        let layout = layout_field_text(tree, &self.ids, &self.visuals, &view.text);
        selection_menu_rect(tree, &self.ids, &self.visuals, &layout, &view)
    }

    /// Aplica una acción one-shot del menú con la MISMA ruta que el teclado:
    /// acción → [`SelectionAction::key_info`] → [`Self::handle_key`]. El core
    /// ya eliminó menú/tiradores/watcher antes de invocar este dispatcher. Si
    /// el editor murió, no se toca nada. Con `ime_intent` presente restaura la
    /// intención EXACTA del gesto; sin ella mantiene la política previa (apagar
    /// el IME tras la acción) para rutas como el right-click.
    fn dispatch_selection_action(
        &self,
        tree: &mut WidgetTree,
        action: SelectionAction,
        ime_intent: Option<Option<WidgetId>>,
    ) {
        if !tree.contains(self.ids.container) {
            return;
        }
        // Disabled: ninguna acción del menú (ni selección) es interactiva.
        if !self.flags.enabled.get() {
            if let Some(previous_ime) = ime_intent {
                restore_ime_intent(tree, previous_ime);
            }
            return;
        }
        // Defensa fail-closed: un presenter/menú defectuoso no debe mutar un
        // campo read-only. Copy/SelectAll siguen permitidos.
        if !self.flags.editable.get()
            && matches!(action, SelectionAction::Cut | SelectionAction::Paste)
        {
            if let Some(previous_ime) = ime_intent {
                restore_ime_intent(tree, previous_ime);
            }
            return;
        }
        // SelectAll del menú no es tecleo físico: conserva/recrea tiradores y
        // reabre el menú con el rect recortado a la zona visible.
        if matches!(action, SelectionAction::SelectAll) {
            self.select_all_from_menu(tree, ime_intent);
            return;
        }
        let info = action.key_info();
        let _ = self.handle_key(tree, &info);
        if tree.contains(self.ids.container) {
            match ime_intent {
                Some(previous_ime) => restore_ime_intent(tree, previous_ime),
                None => tree.set_ime_active(self.ids.container, false),
            }
        }
    }

    /// SelectAll disparado por el menú: selecciona todo, recrea el gesto real y
    /// reabre el menú sin pasar por [`Self::handle_key`].
    fn select_all_from_menu(&self, tree: &mut WidgetTree, ime_intent: Option<Option<WidgetId>>) {
        if !tree.contains(self.ids.container) || !self.flags.enabled.get() {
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
        self.sync_visuals(tree);
        if !tree.contains(self.ids.container) {
            return;
        }
        if let Ok(mut selection) = selection_state.try_borrow_mut() {
            selection.deactivate(tree);
        }
        if !tree.contains(self.ids.container) || self.menu_mask().is_empty() {
            return;
        }
        let begun = selection_state
            .try_borrow_mut()
            .is_ok_and(|mut selection| selection.begin(self.ids.container));
        if !begun {
            return;
        }
        let handles = selection_state
            .try_borrow_mut()
            .ok()
            .and_then(|mut selection| {
                selection.attach_handles_with_touch_target(tree, self.ids.container)
            });
        if let Some(handles) = handles {
            self.install_handle_drag(tree, handles);
        }
        if !tree.contains(self.ids.container) {
            return;
        }
        update_touch_handles_from_state(
            tree,
            &self.ids,
            &self.state,
            &self.visuals,
            &selection_state,
        );
        if !tree.contains(self.ids.container) {
            return;
        }
        let rect = self.touch_menu_rect(tree).unwrap_or_else(|| {
            SelectionMenuRect::point(
                absolute_origin(tree, self.ids.container).unwrap_or([0.0, 0.0]),
            )
        });
        let fallback_position = [
            rect.x + rect.width * 0.5,
            rect.y + rect.height + HANDLE_TEXT_GAP + HANDLE_SIZE + MENU_HANDLE_MARGIN,
        ];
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
        if !tree.contains(self.ids.container) {
            return;
        }
        match ime_intent {
            Some(previous_ime) => restore_ime_intent(tree, previous_ime),
            None => tree.set_ime_active(self.ids.container, false),
        }
    }

    /// Abre el menú neutral SIN mover selección/caret y, opcionalmente, sin
    /// crear tiradores. Ruta del right-click de macOS (`attach_handles =
    /// false`, `preserve_ime = true`): [`TextField::new`] instala el handler
    /// que la llama; no se ejecuta por sí sola.
    ///
    /// Devuelve `true` si quedó un menú (engine o nativo) abierto.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn open_context_menu(
        &self,
        tree: &mut WidgetTree,
        position: [f32; 2],
        attach_handles: bool,
        preserve_ime: bool,
    ) -> bool {
        if !tree.contains(self.ids.container) || !self.flags.enabled.get() {
            return false;
        }
        let rect = self
            .touch_menu_rect(tree)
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
            let handles = match self.touch_selection.try_borrow_mut() {
                Ok(mut selection) => {
                    selection.attach_handles_with_touch_target(tree, self.ids.container)
                }
                Err(_) => None,
            };
            if let Some(handles) = handles {
                self.install_handle_drag(tree, handles);
                self.update_touch_handles(tree);
            }
        }
        !outcome.is_failed()
    }

    /// Recorta la geometría LOCAL de los tiradores a partir del shaping actual
    /// (misma x de caret + padding que la selección). Sin selección o con el
    /// gesto inactivo quedan ocultos; nunca elimina ids.
    fn update_touch_handles(&self, tree: &mut WidgetTree) {
        update_touch_handles_from_state(
            tree,
            &self.ids,
            &self.state,
            &self.visuals,
            &self.touch_selection,
        );
    }

    /// Recoloca los tiradores DESPUÉS del reveal post-layout.
    ///
    /// El reveal puede mover el scroll y, con IME abierto, el layout/`scroll_max`
    /// fresco solo existe tras el compute. Se instala un hook one-shot en el
    /// tirador arrastrado (slot independiente del hook de reveal del
    /// contenedor): el contenedor es ancestro y corre antes en el DFS, así que
    /// la geometría se recalcula con el scroll final. Un tirador muerto no
    /// instala hook y un hook cuyo id muere se descarta por el árbol.
    fn arm_handle_geometry_after_layout(&self, tree: &mut WidgetTree, handle: WidgetId) {
        if !tree.contains(handle) {
            return;
        }
        // Re-armar no duplica: se retira el one-shot anterior (si sigue vivo).
        if let Some(previous) = self.reveal.handle_listener.replace(None) {
            let _ = tree.remove_listener(previous);
        }
        let field = self.clone();
        let listener = tree.add_internal_post_layout_hook(
            handle,
            Box::new(move |tree: &mut WidgetTree, id: WidgetId| {
                if !tree.contains(id) {
                    return;
                }
                // One-shot: nos quitamos a nosotros mismos antes de mutar, así
                // el despachador no nos restaura.
                if let Some(listener) = field.reveal.handle_listener.take() {
                    let _ = tree.remove_listener(listener);
                }
                if !tree.contains(field.ids.container) {
                    return;
                }
                field.update_touch_handles(tree);
            }),
        );
        self.reveal.handle_listener.set(Some(listener));
    }

    /// Limpia el estado del gesto de ratón. Idempotente; `Ended`, `Cancelled`
    /// y el arranque de un gesto nuevo lo usan para que un `Moved` tardío no
    /// reconstruya una selección muerta.
    fn cancel_mouse_gesture(&self) {
        self.mouse_anchor.set(None);
        self.mouse_pending.set(false);
    }

    /// Tick de autoscroll horizontal (E3): extiende la selección por la x
    /// lógica del puntero con el mismo hit-test que `Moved`, sin reveal ni
    /// eventos sintéticos.
    fn autoscroll_tick(&self, tree: &mut WidgetTree, pointer: [f32; 2]) {
        if !self.flags.enabled.get() || !tree.contains(self.ids.container) {
            tree.stop_autoscroll(self.ids.container);
            return;
        }
        let Some(anchor) = self.mouse_anchor.get() else {
            return;
        };
        let Some(index) =
            confirmed_index_at_window_x(tree, &self.ids, &self.state, &self.visuals, pointer)
        else {
            return;
        };
        self.state.borrow_mut().set_selection(anchor, index);
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
    }

    /// Selección por arrastre de ratón (desktop). Solo mouse: el gesto táctil
    /// sigue en `touch_drag`/long press y aquí NO se abre menú ni tiradores.
    ///
    /// * `Started` (tras el slop, `total` en cero): cierra el gesto táctil,
    ///   enfoca + IME (si `editable`), deselecciona y marca pending.
    /// * Primer `Moved`: reconstruye el press con `position - total` y fija el
    ///   ancla; los siguientes aplican `set_selection(ancla, índice)`.
    /// * `Ended`: limpia el gesto y CONSERVA la selección.
    /// * `Cancelled`: limpia el gesto y colapsa la selección (misma política
    ///   que la referencia `SelectableText`).
    ///
    /// Con `enabled == false` no selecciona ni enfoca.
    fn handle_mouse_drag(&self, tree: &mut WidgetTree, info: &DragInfo) {
        if !self.flags.enabled.get() || !tree.contains(self.ids.container) {
            return;
        }
        match info.phase {
            DragPhase::Started => {
                tree.stop_autoscroll(self.ids.container);
                self.deactivate_touch_selection(tree);
                if !tree.contains(self.ids.container) {
                    return;
                }
                self.cancel_mouse_gesture();
                self.state.borrow_mut().deselect();
                self.mouse_pending.set(true);
                tree.set_focus(Some(self.ids.container));
                self.sync_visuals(tree);
            }
            DragPhase::Moved => {
                if !self.mouse_pending.get() {
                    return;
                }
                let anchor = match self.mouse_anchor.get() {
                    Some(anchor) => anchor,
                    None => {
                        // `total` acumula desde la presión real: aunque el
                        // `Started` llegara con delta cero, este punto
                        // recupera el origen del gesto.
                        let press = [
                            info.position[0] - info.total[0],
                            info.position[1] - info.total[1],
                        ];
                        let Some(index) = confirmed_index_at_window_x(
                            tree,
                            &self.ids,
                            &self.state,
                            &self.visuals,
                            press,
                        ) else {
                            return;
                        };
                        self.mouse_anchor.set(Some(index));
                        index
                    }
                };
                let Some(index) = confirmed_index_at_window_x(
                    tree,
                    &self.ids,
                    &self.state,
                    &self.visuals,
                    info.position,
                ) else {
                    return;
                };
                self.state.borrow_mut().set_selection(anchor, index);
                // Mismo camino que Shift+flecha: sync + snapshot + reveal
                // horizontal, para que el scroll siga al caret activo.
                self.sync_visuals(tree);
                mark_text_input_after_change(tree, &self.ids, &self.state);
                // Equivalente horizontal: solo la x fuera del content box
                // justifica ticks; el salto exacto de `Moved` se conserva.
                let outside = tree
                    .autoscroll_distance(self.ids.container, info.position)
                    .is_some_and(|distance| distance[0].abs() > 0.0);
                if outside {
                    // El autoscroll es el único mecanismo: no se consume el
                    // reveal one-shot (saltaría al límite y clavaría la
                    // selección en el mismo índice).
                    self.reveal.pending.set(false);
                } else {
                    self.reveal_now(tree);
                }
                if outside {
                    let tick_field = self.clone();
                    tree.start_or_update_autoscroll(
                        self.ids.container,
                        self.ids.container,
                        info.position,
                        Box::new(move |tree, pointer| tick_field.autoscroll_tick(tree, pointer)),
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
                self.state.borrow_mut().deselect();
                self.sync_visuals(tree);
                mark_text_input_after_change(tree, &self.ids, &self.state);
            }
        }
    }

    /// Click CON POSICIÓN: mueve el caret IME dentro del preedit o la
    /// selección confirmada fuera de él, y re-sincroniza.
    fn handle_click(&self, tree: &mut WidgetTree, position: [f32; 2]) {
        // Disabled: el click no mueve caret ni selecciona nada.
        if !self.flags.enabled.get() || !tree.contains(self.ids.container) {
            return;
        }
        // Un click normal sobre el editor cierra el menú/tiradores táctiles
        // ANTES de mover el caret: la selección del gesto no debe sobrevivir a
        // un caret nuevo. El gesto táctil ya terminó (one-shot por diseño).
        self.deactivate_touch_selection(tree);
        // Multi-click del ratón: doble = palabra bajo el puntero; triple o
        // más = todo el texto. Sin UI táctil (solo el despacho del mouse fija
        // `pointer_click_count > 1`).
        let click_count = tree.pointer_click_count();
        if click_count >= 2 {
            if !self.flags.enabled.get() {
                return;
            }
            let index = presentation_index_at_window_x(
                tree,
                &self.ids,
                &self.state,
                &self.visuals,
                position,
            );
            {
                let mut state = self.state.borrow_mut();
                if click_count == 2 {
                    match index {
                        Some(index) => state.select_word_at(index),
                        None => state.move_end(false),
                    }
                } else {
                    state.select_all();
                }
            }
            self.sync_visuals(tree);
            mark_text_input_after_change(tree, &self.ids, &self.state);
            self.arm_reveal(tree);
            if self.flags.editable.get() {
                tree.request_ime(self.ids.container);
            }
            return;
        }
        // Un tap normal del usuario reclama el IME solo si el click dejó el
        // foco en este campo (ruta real del input); un campo no editable
        // (disabled en la capa `ui`) tampoco lo hace. Idempotente: si el long
        // press conservó una intención ya activa, no cambia nada.
        if self.flags.editable.get() && tree.focused() == Some(self.ids.container) {
            tree.set_ime_active(self.ids.container, true);
        }
        let index =
            presentation_index_at_window_x(tree, &self.ids, &self.state, &self.visuals, position);
        {
            let mut state = self.state.borrow_mut();
            match index {
                Some(presentation_index) => {
                    if let Some(composition) = state.composition_presentation() {
                        let (preedit_start, preedit_end) = composition.preedit_range();
                        if (preedit_start..=preedit_end).contains(&presentation_index) {
                            // Dentro del preedit: mueve el cursor del IME por
                            // BYTES sobre el texto crudo del preedit. NO toca
                            // la selección confirmada.
                            let relative = presentation_index.saturating_sub(preedit_start);
                            let preedit_text = state.preedit().map(|p| p.text.clone());
                            if let Some(text) = preedit_text {
                                let byte = char_to_byte_offset(&text, relative);
                                let _ = state.set_preedit_cursor(Some((byte, byte)));
                            }
                        } else {
                            // Fuera del preedit: mueve la selección confirmada
                            // con el mapeo de presentación y limpia el cursor
                            // del IME para que la vista use esa selección.
                            let confirmed = composition.confirmed_index(presentation_index);
                            let _ = state.set_preedit_cursor(None);
                            state.set_cursor_at_char(confirmed);
                        }
                    } else {
                        state.set_cursor_at_char(presentation_index);
                    }
                }
                // Degradación HONESTA: sin layout computado no hay origen
                // absoluto y se conserva el comportamiento v1 (caret al final)
                // en vez de inventar una x.
                None => state.move_end(false),
            }
        }
        self.sync_visuals(tree);
        mark_text_input_after_change(tree, &self.ids, &self.state);
        self.arm_reveal(tree);
        // Re-petición de IME: tocar el MISMO campo ya enfocado no cambia foco
        // ni `ime_active`, así que el serial es la única señal para que el
        // motor vuelva a pedir el teclado (p. ej. tras ocultarlo con "atrás" en
        // Android). `request_ime` es no-op si el campo no es el dueño/foco
        // (incluido el caso sin layout: el caret puede degradar, la petición
        // no).
        if self.flags.editable.get() {
            tree.request_ime(self.ids.container);
        }
    }

    /// Instala el registro de entrada de texto usado por Android y por los
    /// tests host. El snapshot deriva del estado real; el apply traduce la
    /// operación con `apply_text_input_op` y mapea a `Disposition`.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn attach_text_input(&self, tree: &mut WidgetTree) {
        let snapshot_state = Rc::clone(&self.state);
        let snapshot_keyboard = Rc::clone(&self.keyboard);
        let snapshot_action = Rc::clone(&self.text_input_action);
        let snapshot_fn = Box::new(move |_tree: &WidgetTree| {
            text_input_snapshot_for(
                &snapshot_state,
                snapshot_keyboard.get(),
                snapshot_action.get(),
            )
        });

        let apply_state = Rc::clone(&self.state);
        let apply_visuals = Rc::clone(&self.visuals);
        let apply_pool = Rc::clone(&self.underline_pool);
        let apply_visual_sync = Rc::clone(&self.visual_sync);
        let apply_flags = Rc::clone(&self.flags);
        let apply_touch_selection = Rc::clone(&self.touch_selection);
        let apply_reveal = Rc::clone(&self.reveal);
        let apply_layout_cache = Rc::clone(&self.layout_cache);
        let apply_caret_blink = Rc::clone(&self.caret_blink);
        let apply_on_enter = Rc::clone(&self.on_enter);
        let apply_on_enter_intercept = Rc::clone(&self.on_enter_intercept);
        let apply_on_backspace_at_start = Rc::clone(&self.on_backspace_at_start);
        let apply_ids = self.ids;
        let apply_fn = Box::new(move |tree: &mut WidgetTree, event: &TextInputEvent| {
            apply_text_input_event(
                tree,
                event,
                &apply_ids,
                &apply_state,
                &apply_visuals,
                &apply_pool,
                &apply_visual_sync,
                &apply_flags,
                &apply_touch_selection,
                &apply_reveal,
                &apply_layout_cache,
                &apply_caret_blink,
                &apply_on_enter,
                &apply_on_enter_intercept,
                &apply_on_backspace_at_start,
            )
        });

        tree.set_text_input_internal(
            self.ids.container,
            TextInputRegistration::new(snapshot_fn, apply_fn),
        );
    }

    /// Fase pura del parpadeo del caret: `true` = visible en `now_ms`.
    ///
    /// `visible = (now_ms / 530) % 2 == 0`, con `now_ms` en milisegundos
    /// monotónicos (p. ej. `elapsed * 1000.0` de [`crate::config::FrameInfo`],
    /// o un reloj propio). El motor **no** trae timers (`ControlFlow::Wait`),
    /// así que el blink es responsabilidad del llamador: en su `on_frame`
    /// evalúa `TextField::blink_phase(now_ms)` y aplica el resultado con
    /// [`TextField::set_caret_visible`], pidiendo repaint. Mientras no lo
    /// haga, el caret permanece visible con foco (comportamiento v1).
    #[must_use]
    pub fn blink_phase(now_ms: u64) -> bool {
        (now_ms / CARET_BLINK_HALF_PERIOD_MS).is_multiple_of(2)
    }

    /// Muestra u oculta el caret sin cambiar el foco.
    ///
    /// Es la mitad imperativa del blink: el llamador alterna con
    /// [`TextField::blink_phase`] desde su `on_frame`. Ocultar pinta
    /// `Paint::None` en el caret; mostrar re-sincroniza las visuales (el caret
    /// vuelve a verse SOLO si el campo tiene foco, como siempre). Cualquier
    /// [`TextField::sync_visuals`] posterior restaura la visibilidad según el
    /// foco; el blink debe re-aplicar su fase tras cada sincronización.
    pub fn set_caret_visible(&self, tree: &mut WidgetTree, visible: bool) {
        if visible {
            self.sync_visuals(tree);
        } else {
            tree.set_paint(self.ids.caret, Paint::None);
        }
    }
}

/// Último layout del campo, si tuvo tamaño.
///
/// Un campo oculto mide 0×0. Al desplegarlo y enfocarlo en el mismo frame esa
/// medida no sirve: dejaría un caret de alto 0 hasta el siguiente repintado.
fn laid_out<'a>(tree: &'a WidgetTree, ids: &Ids) -> Option<&'a Layout> {
    tree.layout(ids.container)
        .filter(|layout| layout.size.width > 0.0 && layout.size.height > 0.0)
}

/// Geometría vertical del caret dentro del content box del contenedor.
///
/// El inset absoluto de caret/selección parte de la padding box, así que el
/// alto disponible es el del border box menos los bordes horizontales
/// resueltos (el campo no tiene padding vertical). Sin layout útil se descuenta
/// el borde UNIFORME solicitado en `Style.border` (el primer `sync_visuals`
/// corre antes del primer compute); si no es uniforme se usa el alto de las
/// opts. El caret se clampa a ese alto y se centra en él; sin borde el resultado
/// es idéntico al cálculo histórico.
fn caret_vertical_geometry(tree: &WidgetTree, ids: &Ids, visuals: &Visuals) -> (f32, f32) {
    let inner_height = laid_out(tree, ids)
        .map(|layout| (layout.size.height - layout.border.top - layout.border.bottom).max(0.0))
        .unwrap_or_else(|| {
            let fallback_border = tree.border_width(ids.container).unwrap_or(0.0);
            (visuals.height - 2.0 * fallback_border).max(0.0)
        });
    let caret_height = visuals.caret_height.min(inner_height);
    let caret_top = ((inner_height - caret_height) * 0.5).max(0.0);
    (caret_top, caret_height)
}

/// Shapea el texto single-line con las mismas opciones que usan la pintura,
/// el caret y la selección.
fn layout_field_text(
    tree: &mut WidgetTree,
    ids: &Ids,
    visuals: &Visuals,
    text: &str,
) -> TextLayout {
    let style = TextStyle {
        font_size: visuals.font_size.get(),
        family: None,
        weight: visuals.font_weight.get(),
    };
    let options = visuals.text_options.get();
    if !has_extended_layout_options(options) {
        return tree.text_system_mut().layout_text(text, &style, None);
    }
    let width = tree.layout(ids.container).map_or_else(
        || {
            (visuals.width
                - 2.0 * visuals.horizontal_padding.get()
                - 2.0 * tree.border_width(ids.container).unwrap_or(0.0))
            .max(1.0)
        },
        |layout| layout.content_box_width().max(1.0),
    );
    tree.text_system_mut()
        .layout_text_with_options(text, &style, Some(width), false, 0.0, options)
}

/// Reconoce overrides que requieren el layout extendido. `wrap = false` solo
/// expresa la semántica single-line histórica del campo y no activa por sí
/// sola trabajo tipográfico adicional.
fn has_extended_layout_options(options: TextLayoutOptions) -> bool {
    options.line_height.is_some() || options.align != crate::text::TextAlign::Start
}

/// Índice de PRESENTACIÓN del caret para un click en `position` (px lógicos de
/// ventana), o `None` si falta el layout.
///
/// Convierte x de ventana → x local del shaping restando el origen absoluto
/// del contenedor más su borde/padding izquierdo (el mismo punto donde el
/// label del texto empieza a pintarse) y delega en
/// [`crate::text::TextLayout::index_at_x`] sobre el texto de PRESENTACIÓN
/// (preedit crudo). El índice devuelto indexa ESE texto; [`TextField`] decide
/// después si cae dentro del preedit (cursor IME) o fuera (confirmado).
fn presentation_index_at_window_x(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Visuals,
    position: [f32; 2],
) -> Option<usize> {
    let text_x = window_x_to_text_x(tree, ids, position)?;
    let text = {
        let state = state.borrow();
        EditorView::from_state(&state).text
    };
    let layout = layout_field_text(tree, ids, visuals, &text);
    Some(layout.index_at_x(text_x))
}

/// Convierte la x de VENTANA a la x local del shaping del texto.
///
/// Resta el origen absoluto del contenedor más su borde/padding izquierdo y el
/// scroll X del propio viewport. `None` si falta el layout del contenedor.
fn window_x_to_text_x(tree: &WidgetTree, ids: &Ids, position: [f32; 2]) -> Option<f32> {
    let origin = absolute_origin(tree, ids.container)?;
    let (border_left, padding_left) = {
        let layout = tree.layout(ids.container)?;
        (layout.border.left, layout.padding.left)
    };
    let text_x = origin[0] + border_left + padding_left - tree.scroll_offset(ids.container)[0];
    Some(position[0] - text_x)
}

/// Índice de char cuya CELDA visual contiene `x` LOCAL del shaping.
///
/// `TextLayout::index_at_x` devuelve la frontera de caret a la derecha del
/// punto (primer borde con `x >= dado`), lo que en la mitad derecha de una letra
/// apunta al separador siguiente. Para seleccionar la celda realmente bajo el
/// dedo se retrocede un char cuando el punto queda estrictamente dentro de la
/// celda que termina en esa frontera. Fuera del rango `0..=width` (padding o
/// zona vacía) devuelve `None`: allí no hay celda que seleccionar.
fn layout_char_cell_at_x(layout: &TextLayout, x: f32) -> Option<usize> {
    if !x.is_finite() || x < 0.0 || x > layout.width() {
        return None;
    }
    let boundary = layout.index_at_x(x);
    if boundary > 0 && x < layout.caret_x(boundary) {
        Some(boundary - 1)
    } else {
        Some(boundary)
    }
}

/// Índice CONFIRMADO para una x de ventana. Con preedit, el índice de
/// presentación se mapea con [`crate::text_edit::CompositionPresentation::confirmed_index`];
/// sin composición ambos textos coinciden. El modelo NUNCA recibe un índice de
/// presentación.
fn confirmed_index_at_window_x(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Visuals,
    position: [f32; 2],
) -> Option<usize> {
    let presentation = presentation_index_at_window_x(tree, ids, state, visuals, position)?;
    let state = state.borrow();
    Some(match state.composition_presentation() {
        Some(composition) => composition.confirmed_index(presentation),
        None => presentation,
    })
}

/// Celda de PRESENTACIÓN bajo una x de ventana, o `OutsideText`/`NoGeometry`.
///
/// Mide el texto de PRESENTACIÓN (con el preedit crudo injertado) y devuelve el
/// índice de char de la celda que contiene el dedo (no la frontera derecha). Si
/// hay geometría pero el punto cae en padding/zona vacía devuelve
/// [`TextPointHit::OutsideText`]; si falta el layout del contenedor,
/// [`TextPointHit::NoGeometry`]. El índice devuelto indexa la PRESENTACIÓN: el
/// consumidor decide si lo mapea al confirmado o si, tras confirmar la
/// composición, ya coincide con él.
fn presentation_cell_hit_at_window_x(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Visuals,
    position: [f32; 2],
) -> TextPointHit {
    let Some(text_x) = window_x_to_text_x(tree, ids, position) else {
        return TextPointHit::NoGeometry;
    };
    let text = {
        let state = state.borrow();
        EditorView::from_state(&state).text
    };
    let layout = layout_field_text(tree, ids, visuals, &text);
    layout_char_cell_at_x(&layout, text_x).map_or(TextPointHit::OutsideText, TextPointHit::Cell)
}

/// Celda CONFIRMADA bajo una x de ventana, o `OutsideText`/`NoGeometry`.
///
/// Es la variante de [`confirmed_index_at_window_x`] para selección táctil por
/// palabra: mapea la celda que contiene el dedo (no la frontera derecha). Si
/// hay geometría pero el punto cae en padding/zona vacía devuelve
/// [`TextPointHit::OutsideText`]; si falta el layout del contenedor,
/// [`TextPointHit::NoGeometry`]. Con composición el índice de presentación se
/// mapea al confirmado con la misma regla.
fn confirmed_cell_hit_at_window_x(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Visuals,
    position: [f32; 2],
) -> TextPointHit {
    match presentation_cell_hit_at_window_x(tree, ids, state, visuals, position) {
        TextPointHit::Cell(presentation) => TextPointHit::Cell(
            state
                .borrow()
                .composition_presentation()
                .map_or(presentation, |composition| {
                    composition.confirmed_index(presentation)
                }),
        ),
        other => other,
    }
}

/// Posición de VENTANA del menú contextual junto al extremo final de la
/// selección/caret, justo debajo de la línea. El clamp real al viewport lo
/// aplica el menú engine con el layout de la raíz. `None` si falta layout.
fn selection_menu_position(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Visuals,
) -> Option<[f32; 2]> {
    let origin = absolute_origin(tree, ids.container)?;
    let (border_left, border_top, padding_left) = {
        let layout = tree.layout(ids.container)?;
        (layout.border.left, layout.border.top, layout.padding.left)
    };
    let (text, index) = {
        let state = state.borrow();
        let view = EditorView::from_state(&state);
        // S5/H2: el fallback se ancla al extremo ACTIVO (`caret_char`), no al
        // máximo del rango: una selección inversa/drag debe apuntar al caret
        // real, igual que el reveal.
        (view.text, view.caret_char)
    };
    let layout = layout_field_text(tree, ids, visuals, &text);
    let caret_x = layout.caret_x(index);
    let (caret_top, caret_height) = caret_vertical_geometry(tree, ids, visuals);
    let scroll_x = tree.scroll_offset(ids.container)[0];
    // El fallback nace por DEBAJO del tirador (centrado en el caret y 4 px
    // bajo su bottom), no pegado al caret.
    let handle_top = origin[1] + border_top + caret_top + caret_height + HANDLE_TEXT_GAP;
    Some([
        origin[0] + border_left + padding_left + caret_x - scroll_x,
        handle_top + HANDLE_SIZE + MENU_HANDLE_MARGIN,
    ])
}

/// Rect lógico de VENTANA del menú nativo, calculado con la MISMA métrica de
/// caret/`selection_span` que pinta el campo y el mismo origen absoluto
/// (border + padding + scroll de ancestros). `None` sin layout del contenedor.
fn selection_menu_rect(
    tree: &WidgetTree,
    ids: &Ids,
    visuals: &Visuals,
    layout: &TextLayout,
    view: &EditorView,
) -> Option<SelectionMenuRect> {
    let origin = absolute_origin(tree, ids.container)?;
    let (border_left, border_top, padding_left) = {
        let container = tree.layout(ids.container)?;
        (
            container.border.left,
            container.border.top,
            container.padding.left,
        )
    };
    let (local_x, width) = match view.selection {
        Some((anchor, caret)) => {
            let (start, end) = if anchor <= caret {
                (anchor, caret)
            } else {
                (caret, anchor)
            };
            let (x, width) = layout.selection_span(start, end);
            (x, width.max(visuals.caret_width))
        }
        None => (layout.caret_x(view.caret_char), visuals.caret_width),
    };
    let (caret_top, caret_height) = caret_vertical_geometry(tree, ids, visuals);
    let scroll_x = tree.scroll_offset(ids.container)[0];
    let rect = SelectionMenuRect::new(
        origin[0] + border_left + padding_left + local_x - scroll_x,
        origin[1] + border_top + caret_top,
        width,
        caret_height,
    );
    Some(clamp_menu_rect_to_visible(tree, ids.container, rect))
}

/// Recoloca/muestra los tiradores desde el estado y el shaping ACTUALES.
///
/// Sin gesto activo o sin selección quedan ocultos; los ids muertos se ignoran
/// dentro de core. No elimina widgets ni fuerza layout. Es la ruta compartida
/// por [`TextField::update_touch_handles`] y el hook post-reveal.
fn update_touch_handles_from_state(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Visuals,
    touch_selection: &Rc<RefCell<TouchSelection>>,
) {
    if !tree.contains(ids.container) {
        return;
    }
    let view = {
        let state = state.borrow();
        EditorView::from_state(&state)
    };
    let layout = layout_field_text(tree, ids, visuals, &view.text);
    if let Some(rect) = selection_menu_rect(tree, ids, visuals, &layout, &view) {
        update_selection_menu_rect(tree, touch_selection, rect);
    }
    if view.selection.is_none() {
        if let Ok(selection) = touch_selection.try_borrow() {
            selection.set_handles_visible(tree, false);
        }
        return;
    }
    update_touch_handles_with_layout(tree, ids, touch_selection, state, visuals, &layout);
}

/// Posiciona/muestra los tiradores con la geometría ya shapeada del campo.
/// Sin gesto activo o sin selección quedan ocultos; los ids muertos se ignoran
/// dentro de core. No elimina widgets ni fuerza layout.
fn update_touch_handles_with_layout(
    tree: &mut WidgetTree,
    ids: &Ids,
    touch_selection: &Rc<RefCell<TouchSelection>>,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Visuals,
    layout: &TextLayout,
) {
    let Ok(selection) = touch_selection.try_borrow() else {
        return;
    };
    if selection.handles().is_none() {
        return;
    }
    if !selection.is_active() {
        selection.set_handles_visible(tree, false);
        let _ = selection
            .handles()
            .map_or(0, |handles| handles.set_scroll_clip_escape(tree, false));
        return;
    }
    let selected = state.borrow().selection();
    let Some((start, end)) = selected else {
        selection.set_handles_visible(tree, false);
        let _ = selection
            .handles()
            .map_or(0, |handles| handles.set_scroll_clip_escape(tree, false));
        return;
    };
    let (caret_top, caret_height) = caret_vertical_geometry(tree, ids, visuals);
    let y = caret_top + caret_height;
    let start_origin =
        handle_origin_below(visuals.horizontal_padding.get() + layout.caret_x(start), y);
    let end_origin = handle_origin_below(visuals.horizontal_padding.get() + layout.caret_x(end), y);
    // Las cajas táctiles de 48 son hijos absolutos: taffy las incluye en el
    // overflow. Se acotan a la caja de contenido en ambos lados: el derecho al
    // límite natural del contenido (label + carets + padding) para que
    // mostrarlas no amplíe `scroll_max`, y el izquierdo al padding del
    // contenedor para que un extremo al inicio de la línea no invada el
    // padding/escape del content box. El clamp DESPLAZA el pad, conservando sus
    // 48 px.
    let max_right = touch_target_right_limit(tree, ids, visuals, layout);
    selection.place_handles_with_bounds(
        tree,
        start_origin,
        end_origin,
        Some(visuals.horizontal_padding.get()),
        Some(max_right),
    );
    selection.set_handles_visible(tree, true);
    // El caret single-line se mantiene visible al mostrarse el gesto: los
    // CÍRCULOS escapan del clip inmediato del viewport horizontal. Los pads no
    // lo hacen (evitan capturar toques invisibles fuera del owner).
    let _ = selection
        .handles()
        .map_or(0, |handles| handles.set_scroll_clip_escape(tree, true));
}

/// Borde derecho natural (px del padding box del contenedor) que el contenido
/// del campo puede ocupar sin que los pads táctiles añadan overflow.
///
/// Se calcula desde el shaping ACTUAL (no desde `tree.scroll_max`, que en
/// frames posteriores ya incluiría los propios pads) con la MISMA fórmula de
/// ancho del label usada en la sincronización de estilos: `layout.width() +
/// caret_width + 2 * REVEAL_MARGIN`. Se redondea hacia abajo para no superar el
/// overflow redondeado por taffy y nunca baja del ancho visible del contenedor
/// (un pad no debe encogerse a costa del viewport).
fn touch_target_right_limit(
    tree: &WidgetTree,
    ids: &Ids,
    visuals: &Visuals,
    layout: &TextLayout,
) -> f32 {
    let container_width = tree
        .layout(ids.container)
        .map_or(0.0, |container| container.size.width);
    let label_width = (layout.width() + visuals.caret_width + REVEAL_MARGIN * 2.0).max(0.0);
    let natural_right =
        visuals.horizontal_padding.get() + label_width + visuals.horizontal_padding.get();
    natural_right.floor().max(container_width)
}

/// Byte UTF-8 del `char_index` dentro de `text` (clamp al final).
fn char_to_byte_offset(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Arma el reveal y decide entre aplicarlo ahora (layout limpio) o instalar el
/// hook post-layout perezoso (layout sucio: el `scroll_max` fresco solo existe
/// tras el compute).
fn arm_reveal_impl(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Rc<Visuals>,
    reveal: &Rc<RevealState>,
    layout_cache: &EditorLayoutCache,
) {
    if !tree.contains(ids.container) {
        return;
    }
    reveal.pending.set(true);
    reveal.since.set(None);
    reveal.settle.set(None);
    if !tree.layout_is_dirty() {
        apply_reveal_impl(tree, ids, state, visuals, reveal, layout_cache);
        reveal.pending.set(false);
        return;
    }
    install_reveal_hook(tree, ids, state, visuals, reveal, layout_cache);
}

/// Instala el one-shot post-layout que consume `pending`.
fn install_reveal_hook(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Rc<Visuals>,
    reveal: &Rc<RevealState>,
    layout_cache: &EditorLayoutCache,
) {
    let ids = *ids;
    let state = Rc::clone(state);
    let visuals = Rc::clone(visuals);
    let reveal_hook = Rc::clone(reveal);
    let layout_cache = Rc::clone(layout_cache);
    // Re-armar no duplica: se retira el one-shot anterior (si sigue vivo).
    if let Some(previous) = reveal_hook.listener.replace(None) {
        let _ = tree.remove_listener(previous);
    }
    let listener = tree.add_internal_post_layout_hook(
        ids.container,
        Box::new(move |tree: &mut WidgetTree, id: WidgetId| {
            if !tree.contains(id) {
                return;
            }
            // One-shot: nos quitamos a nosotros mismos ANTES de mutar. Así el
            // despachador no nos restaura y, si `apply_reveal_impl` dispara un
            // `on_scroll` que arma otro reveal, ese nuevo listener sobrevive.
            if let Some(listener) = reveal_hook.listener.take() {
                let _ = tree.remove_listener(listener);
            }
            let expired = reveal_hook
                .settle
                .take()
                .is_some_and(|frame| frame != tree.settled_frames());
            if reveal_hook.pending.replace(false) && !expired {
                apply_reveal_impl(tree, &ids, &state, &visuals, &reveal_hook, &layout_cache);
            }
        }),
    );
    reveal.listener.set(Some(listener));
}

/// Offset horizontal que deja visible `caret_x..caret_x+caret_width` con
/// `margin`, a partir del offset actual.
fn reveal_caret_target(
    caret_x: f32,
    caret_width: f32,
    offset: f32,
    viewport_width: f32,
    margin: f32,
) -> f32 {
    let mut x = offset;
    if caret_x - margin < x {
        x = caret_x - margin;
    } else if caret_x + caret_width + margin > x + viewport_width {
        x = caret_x + caret_width + margin - viewport_width;
    }
    x
}

/// Aplica el reveal con el layout/`scroll_max` VIGENTES.
///
/// * Sin foco y sin selección → offset 0 (no hay caret que revelar).
/// * Selección que cabe entera → ambos extremos visibles.
/// * Selección más ancha que el viewport → solo el extremo ACTIVO.
/// * Sin selección → el caret.
///
/// `set_scroll_offset` puede disparar `on_scroll` (y mutar el árbol): no se
/// toca ningún id después de la llamada.
fn apply_reveal_impl(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Rc<Visuals>,
    reveal: &Rc<RevealState>,
    layout_cache: &EditorLayoutCache,
) {
    let since = reveal.since.take();
    let whole = reveal.whole.take();
    if !tree.contains(ids.container) {
        return;
    }
    let (view, focused) = {
        let state = state.borrow();
        (
            EditorView::from_state(&state),
            tree.focused() == Some(ids.container),
        )
    };
    if !focused && view.selection.is_none() {
        if tree.scroll_offset(ids.container) != [0.0, 0.0] {
            let _ = tree.set_scroll_offset(ids.container, [0.0, 0.0]);
        }
        return;
    }
    let content_width = tree
        .layout(ids.container)
        .map_or(0.0, |layout| layout.content_box_width())
        .max(0.0);
    if content_width <= 0.0 {
        return;
    }
    let text_style = TextStyle {
        font_size: visuals.font_size.get(),
        family: None,
        weight: visuals.font_weight.get(),
    };
    let text_options = visuals.text_options.get();
    let layout = {
        let state = state.borrow();
        if has_extended_layout_options(text_options) {
            layout_cached_with_options(
                layout_cache,
                tree.text_system_mut(),
                &state,
                &view.text,
                &text_style,
                Some(content_width),
                false,
                text_options,
                ShapingText::Presentation,
            )
        } else {
            layout_cached(
                layout_cache,
                tree.text_system_mut(),
                &state,
                &view.text,
                &text_style,
                None,
                false,
                ShapingText::Presentation,
            )
        }
    };
    let offset = tree.scroll_offset(ids.container)[0];
    let margin = REVEAL_MARGIN.min(content_width * 0.25);
    let target = match view.selection {
        Some((anchor, caret)) if anchor != caret => {
            let (start, end) = if anchor <= caret {
                (anchor, caret)
            } else {
                (caret, anchor)
            };
            let start_x = layout.caret_x(start);
            let end_x = layout.caret_x(end) + visuals.caret_width;
            if end_x - start_x + margin * 2.0 <= content_width {
                // Cabe entera: mueve solo lo necesario para incluir AMBOS
                // extremos.
                let mut x = offset;
                if start_x - margin < x {
                    x = start_x - margin;
                }
                if end_x + margin > x + content_width {
                    x = end_x + margin - content_width;
                }
                x
            } else {
                // No cabe: prioriza el extremo ACTIVO (caret de la selección).
                reveal_caret_target(
                    layout.caret_x(view.caret_char),
                    visuals.caret_width,
                    offset,
                    content_width,
                    margin,
                )
            }
        }
        _ => reveal_caret_target(
            layout.caret_x(view.caret_char),
            visuals.caret_width,
            offset,
            content_width,
            margin,
        ),
    };
    let max = tree.scroll_max(ids.container)[0];
    let target = target.max(0.0).min(max);
    if (target - offset).abs() > 0.01 {
        let _ = tree.set_scroll_offset(ids.container, [target, 0.0]);
    }
    reveal.pending.set(false);
    // Tras resolver el scroll INTERNO (X), pedir a los ANCESTROS el rect
    // visual del caret. Solo el campo con foco los mueve: una selección puesta
    // por la app en otro campo no desplaza la página. Regla anti-duplicación
    // IME: con el teclado visible, la evitación IME post-layout ya revela el
    // contenedor en sus ancestros en el mismo frame; el editor no repite ese
    // recorrido. El `on_scroll` interno pudo eliminar el subárbol: se
    // revalida antes de leer ids.
    if tree.contains(ids.container)
        && tree.contains(ids.label)
        && !tree.ime_keyboard_visible()
        && tree.caret_may_scroll_ancestors(ids.container)
        && since.is_none_or(|since| !tree.ancestor_scrolled_since(ids.container, since))
    {
        let offset_after = tree.scroll_offset(ids.container)[0];
        let (caret_top, caret_height) = caret_vertical_geometry(tree, ids, visuals);
        let (border_left, border_top) = tree
            .layout(ids.container)
            .map(|layout| (layout.border.left.max(0.0), layout.border.top.max(0.0)))
            .unwrap_or((0.0, 0.0));
        let caret_rect = [
            border_left + visuals.horizontal_padding.get() + layout.caret_x(view.caret_char)
                - offset_after,
            border_top + caret_top,
            visuals.caret_width,
            caret_height,
        ];
        // El aire que rodea al cursor dentro del campo. Como margen, cede si no
        // cabe: lo que nunca se pierde es el cursor.
        let margin = if whole { caret_rect[1] } else { 0.0 };
        let _ = tree.ensure_rect_visible_in_ancestors(
            ids.container,
            caret_rect,
            crate::tree::RevealOptions { margin },
        );
    }
}

/// Sincroniza el subárbol con el estado, el foco y la composición.
///
/// Recibe las piezas compartidas por separado (no `&TextField`) porque también
/// la invocan los closures de input/protocolo, que solo capturan los `Rc`.
#[allow(clippy::too_many_arguments)]
fn sync_visuals_impl(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Visuals,
    underline_pool: &Rc<RefCell<Vec<WidgetId>>>,
    visual_sync: &Rc<VisualSyncSlot>,
    touch_selection: &Rc<RefCell<TouchSelection>>,
    layout_cache: &EditorLayoutCache,
    caret_blink: &Rc<RefCell<CaretBlink>>,
) {
    // Un id obsoleto no debe llegar a `set_paint`/`set_style` (paniquean por
    // contrato): los callbacks pueden eliminar el campo antes de volver aquí.
    if !tree.contains(ids.container) {
        return;
    }
    // Vista de presentación: con preedit, texto crudo, caret/selección en
    // índices de PRESENTACIÓN. El texto confirmado no se toca.
    let (view, show_placeholder) = {
        let state = state.borrow();
        (EditorView::from_state(&state), placeholder_visible(&state))
    };
    let focused = tree.focused() == Some(ids.container);

    // Parpadeo: la instantánea se toma de la PRESENTACIÓN (misma que pinta el
    // caret) con un préstamo corto del estado. `sync` reinicia el one-shot solo
    // si cambió la revisión, el caret o el ancla; sin foco o con la ventana
    // inactiva lo detiene y devuelve `true`.
    let snapshot = {
        let state = state.borrow();
        CaretSnapshot {
            revision: state.revision(),
            caret: view.caret_char,
            anchor: view.selection.map_or(view.caret_char, |(anchor, _)| anchor),
        }
    };
    let visible = caret_blink.borrow_mut().sync(
        tree,
        ids.container,
        focused && tree.window_active(),
        snapshot,
    );

    // Métricas single-line para caret y selección. `layout_text` con `None`
    // no corta líneas (el campo es single-line por contrato).
    let content_width = laid_out(tree, ids).map_or(
        (visuals.width - 2.0 * visuals.horizontal_padding.get()).max(1.0),
        |layout| layout.content_box_width().max(1.0),
    );
    let text_style = TextStyle {
        font_size: visuals.font_size.get(),
        family: None,
        weight: visuals.font_weight.get(),
    };
    let text_options = visuals.text_options.get();
    let layout = {
        let state = state.borrow();
        if has_extended_layout_options(text_options) {
            layout_cached_with_options(
                layout_cache,
                tree.text_system_mut(),
                &state,
                &view.text,
                &text_style,
                Some(content_width),
                false,
                text_options,
                ShapingText::Presentation,
            )
        } else {
            layout_cached(
                layout_cache,
                tree.text_system_mut(),
                &state,
                &view.text,
                &text_style,
                None,
                false,
                ShapingText::Presentation,
            )
        }
    };
    let caret_x = layout.caret_x(view.caret_char);
    let selection_geometry = view.selection.map(|(anchor, caret)| {
        let (start, end) = if anchor <= caret {
            (anchor, caret)
        } else {
            (caret, anchor)
        };
        layout.selection_span(start, end)
    });

    // Subrayado del preedit: se calcula ANTES de mover `view.text` al paint.
    let underline_rects = view.underline_rects(&layout);

    // Rect neutral del menú nativo: reutiliza la MISMA métrica de
    // caret/selección y la geometría absoluta (incluido scroll).
    if let Some(rect) = selection_menu_rect(tree, ids, visuals, &layout, &view) {
        update_selection_menu_rect(tree, touch_selection, rect);
    }

    // Texto (presentación con preedit crudo) y placeholder (vacío CONFIRMADO).
    let text_changed = !matches!(
        tree.paint(ids.label),
        Paint::Text { content, font_size, color, family: None, weight }
            if content == &view.text
                && *font_size == visuals.font_size.get()
                && *weight == visuals.font_weight.get()
                && *color == visuals.text_color.get()
    );
    if text_changed {
        tree.set_paint(
            ids.label,
            Paint::Text {
                content: view.text.clone(),
                font_size: visuals.font_size.get(),
                color: visuals.text_color.get(),
                family: None,
                weight: visuals.font_weight.get(),
            },
        );
    }
    // El label define el ancho SCROLLEABLE del contenido. Se extiende con el
    // caret y el margen del reveal para que `scroll_max.x` permita dejar
    // visible el caret final; con texto vacío se conserva `auto` para no
    // desplazar el placeholder.
    let label_width = if view.text.is_empty() {
        length(content_width)
    } else {
        length((layout.width() + visuals.caret_width + REVEAL_MARGIN * 2.0).max(content_width))
    };
    let label_style = Style {
        flex_shrink: 0.0,
        size: Size {
            width: label_width,
            height: auto(),
        },
        ..Style::default()
    };
    if tree.style(ids.label) != &label_style {
        tree.set_style(ids.label, label_style);
    }
    // Origen vertical del texto para los subrayados; se calcula sin escribir
    // estilo (no invalida layout).
    let text_top = tree.layout(ids.label).map_or_else(
        || caret_vertical_geometry(tree, ids, visuals).0,
        |layout| layout.location.y,
    );
    // El estilo del placeholder ya es estable desde `new` (geometría de opts).
    // Solo se escribe al cambiar la visibilidad: foco/blur quedan paint-only.
    if visuals.placeholder_shown.get() != show_placeholder {
        visuals.placeholder_shown.set(show_placeholder);
        tree.set_style(
            ids.placeholder,
            Style {
                display: if show_placeholder {
                    Display::Flex
                } else {
                    Display::None
                },
                position: Position::Absolute,
                inset: Rect {
                    left: length(visuals.horizontal_padding.get()),
                    right: length(visuals.horizontal_padding.get()),
                    top: length(visuals.placeholder_top),
                    bottom: auto(),
                },
                size: Size {
                    width: auto(),
                    height: length(visuals.caret_height),
                },
                ..Style::default()
            },
        );
    }
    let placeholder_content = if show_placeholder {
        visuals.placeholder.borrow().clone()
    } else {
        String::new()
    };
    tree.set_paint(
        ids.placeholder,
        Paint::Text {
            content: placeholder_content,
            font_size: visuals.font_size.get(),
            color: visuals.placeholder_color.get(),
            family: None,
            weight: visuals.font_weight.get(),
        },
    );

    // Fondo según foco.
    tree.set_paint(
        ids.container,
        Paint::Solid {
            color: if focused {
                visuals.background_focused.get()
            } else {
                visuals.background.get()
            },
        },
    );

    // Caret: centrado vertical en el content box, x del caret de PRESENTACIÓN
    // + padding. Visible solo con foco.
    let (caret_top, caret_height) = caret_vertical_geometry(tree, ids, visuals);
    let caret_left = visuals.horizontal_padding.get() + caret_x;
    tree.set_style(
        ids.caret,
        absolute_style(caret_left, caret_top, visuals.caret_width, caret_height),
    );
    tree.set_paint(
        ids.caret,
        if focused && visible {
            Paint::Solid {
                color: visuals.caret_color,
            }
        } else {
            Paint::None
        },
    );

    // Selección: mismo offset de padding y alto que el caret. Usa los índices
    // de PRESENTACIÓN (con preedit, el cursor del IME manda).
    match selection_geometry {
        Some((x, width)) => {
            tree.set_style(
                ids.selection,
                absolute_style(
                    visuals.horizontal_padding.get() + x,
                    caret_top,
                    width.max(0.0),
                    caret_height,
                ),
            );
            tree.set_paint(
                ids.selection,
                Paint::Solid {
                    color: visuals.selection_color,
                },
            );
        }
        None => {
            tree.set_style(
                ids.selection,
                absolute_style(
                    visuals.horizontal_padding.get(),
                    caret_top,
                    0.0,
                    caret_height,
                ),
            );
            tree.set_paint(ids.selection, Paint::None);
        }
    }

    // Subrayado del preedit: pool mínimo de widgets Solid (sin Canvas/GPU).
    // Cada tramo de línea visual recibe un rect; sin preedit el pool entero
    // queda `Paint::None`.
    let mut pool = underline_pool.borrow().clone();
    while pool.len() < underline_rects.len() {
        let underline = tree.create_widget(
            Some(ids.container),
            absolute_style(0.0, 0.0, 0.0, 0.0),
            Paint::None,
        );
        // Decorativo absoluto del preedit: no extiende el scroll.
        tree.set_overflow_contribution(underline, OverflowContribution::Exclude);
        pool.push(underline);
    }
    for (index, underline) in pool.iter().enumerate() {
        match underline_rects.get(index) {
            Some(rect) => {
                tree.set_style(
                    *underline,
                    absolute_style(
                        visuals.horizontal_padding.get() + rect.x,
                        text_top + rect.y,
                        rect.width.max(0.0),
                        rect.height.max(0.0),
                    ),
                );
                tree.set_paint(
                    *underline,
                    Paint::Solid {
                        color: visuals.text_color.get(),
                    },
                );
            }
            None => tree.set_paint(*underline, Paint::None),
        }
    }
    let pool_len_changed = underline_pool.borrow().len() != pool.len();
    if pool_len_changed {
        *underline_pool.borrow_mut() = pool;
    }

    // Tiradores del gesto táctil: se recolocan con la MISMA geometría de caret
    // ya calculada (sin re-shape ni hooks post-layout). Si el gesto terminó o
    // no hay selección, quedan ocultos. Sin gesto activo esto es O(1).
    update_touch_handles_with_layout(tree, ids, touch_selection, state, visuals, &layout);

    // Hook de apariencia de capas superiores (tinte invalid/disabled). Se
    // ejecuta al FINAL y sin préstamos vivos; una sincronización reentrante
    // desde el hook no lo reentra (la ranura está tomada).
    notify_visual_sync(visual_sync, tree);
}

#[cfg(target_os = "android")]
const fn platform_commits_preedit_on_enter() -> bool {
    true
}

#[cfg(not(target_os = "android"))]
const fn platform_commits_preedit_on_enter() -> bool {
    false
}

/// Aplica una tecla al campo. Devuelve `true` si la consumió.
#[allow(clippy::too_many_arguments)]
fn handle_key(
    tree: &mut WidgetTree,
    info: &KeyInfo,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Rc<Visuals>,
    on_enter: &Rc<RefCell<Option<EnterHandler>>>,
    on_enter_intercept: &Rc<RefCell<Option<EnterInterceptor>>>,
    on_backspace_at_start: &Rc<RefCell<Option<BackspaceAtStartHandler>>>,
    underline_pool: &Rc<RefCell<Vec<WidgetId>>>,
    visual_sync: &Rc<VisualSyncSlot>,
    touch_selection: &Rc<RefCell<TouchSelection>>,
    reveal: &Rc<RevealState>,
    layout_cache: &EditorLayoutCache,
    caret_blink: &Rc<RefCell<CaretBlink>>,
    editable: bool,
    commit_preedit_on_enter: bool,
) -> bool {
    if !tree.contains(ids.container) {
        return false;
    }
    // ReadOnly: solo navegación/selección/copiar (y Enter de submit). Las
    // teclas de edición, borrado, pegar o cortar no se consumen ni mutan el
    // modelo.
    if !editable && !read_only_allows_key(info, false) {
        return false;
    }
    if matches!(info.key, EngineKey::Enter) {
        let composing = state.borrow().preedit().is_some();
        if composing {
            // Cocoa may forward a command selector while the input method
            // still owns marked text. Keep that behavior on desktop. Android
            // can instead deliver hardware Enter straight through
            // NativeActivity/winit, bypassing EngineImeView; in that case the
            // Rust model is authoritative, so confirm the preedit and publish
            // its canonical snapshot before submitting.
            if !commit_preedit_on_enter {
                return true;
            }
            let mark = state.borrow_mut().begin_edit();
            state.borrow_mut().commit_composition_for_key();
            let changed = state.borrow_mut().finish_edit(&mark);
            if changed {
                let text = state.borrow().text().to_owned();
                tree.notify_change(ids.container, text);
            }
            sync_visuals_impl(
                tree,
                ids,
                state,
                visuals,
                underline_pool,
                visual_sync,
                touch_selection,
                layout_cache,
                caret_blink,
            );
            mark_text_input_after_change(tree, ids, state);
            arm_reveal_impl(tree, ids, state, visuals, reveal, layout_cache);
        }
        let snapshot = TextEditSnapshot::from_state(&state.borrow());
        let pending = on_enter_intercept.borrow_mut().take();
        if let Some(mut handler) = pending {
            let consumed = handler(tree, &snapshot);
            if on_enter_intercept.borrow().is_none() {
                *on_enter_intercept.borrow_mut() = Some(handler);
            }
            if consumed {
                return true;
            }
        }
        // Se extrae el handler antes de invocarlo y se restaura después: no
        // se mantiene el `RefMut` durante el callback (evita re-borrows).
        let pending = on_enter.borrow_mut().take();
        if let Some(mut handler) = pending {
            handler(tree);
            *on_enter.borrow_mut() = Some(handler);
        }
        return true;
    }

    if matches!(info.key, EngineKey::Backspace) {
        let at_start = state.borrow().is_at_start_for_key();
        if at_start {
            let pending = on_backspace_at_start.borrow_mut().take();
            if let Some(mut handler) = pending {
                let marked = state.borrow_mut().finish_composition_in_place();
                if marked {
                    mark_text_input_after_change(tree, ids, state);
                }
                let snapshot = TextEditSnapshot::from_state(&state.borrow());
                handler(tree, &snapshot);
                if on_backspace_at_start.borrow().is_none() {
                    *on_backspace_at_start.borrow_mut() = Some(handler);
                }
                return true;
            }
        }
    }

    // Borrow corto: `apply_key` termina antes de tocar el árbol.
    let mark = state.borrow_mut().begin_edit();
    let action = { state.borrow_mut().apply_key(info) };
    match action {
        EditAction::None => false,
        EditAction::Changed => {
            sync_visuals_impl(
                tree,
                ids,
                state,
                visuals,
                underline_pool,
                visual_sync,
                touch_selection,
                layout_cache,
                caret_blink,
            );
            let changed = state.borrow_mut().finish_edit(&mark);
            if changed {
                let after = state.borrow().text().to_owned();
                tree.notify_change(ids.container, after);
            }
            mark_text_input_after_change(tree, ids, state);
            arm_reveal_impl(tree, ids, state, visuals, reveal, layout_cache);
            true
        }
        EditAction::Copy(text) => {
            write_clipboard(visuals.clipboard.as_ref(), &text);
            true
        }
        EditAction::Cut(text) => {
            write_clipboard(visuals.clipboard.as_ref(), &text);
            sync_visuals_impl(
                tree,
                ids,
                state,
                visuals,
                underline_pool,
                visual_sync,
                touch_selection,
                layout_cache,
                caret_blink,
            );
            let changed = state.borrow_mut().finish_edit(&mark);
            if changed {
                let after = state.borrow().text().to_owned();
                tree.notify_change(ids.container, after);
            }
            mark_text_input_after_change(tree, ids, state);
            arm_reveal_impl(tree, ids, state, visuals, reveal, layout_cache);
            true
        }
        EditAction::Paste => {
            let pasted = read_clipboard(visuals.clipboard.as_ref());
            if let Some(text) = pasted {
                {
                    state.borrow_mut().paste_str(&text);
                }
                sync_visuals_impl(
                    tree,
                    ids,
                    state,
                    visuals,
                    underline_pool,
                    visual_sync,
                    touch_selection,
                    layout_cache,
                    caret_blink,
                );
                let changed = state.borrow_mut().finish_edit(&mark);
                if changed {
                    let after = state.borrow().text().to_owned();
                    tree.notify_change(ids.container, after);
                }
                mark_text_input_after_change(tree, ids, state);
                arm_reveal_impl(tree, ids, state, visuals, reveal, layout_cache);
            }
            // Sin portapapeles (o si falla la lectura) la tecla se consume
            // igualmente: es una intención de pegado, no una tecla libre.
            true
        }
    }
}

/// Publica el estado de composición y encola un snapshot de texto (no-op si no
/// hay sesión de protocolo activa). Se llama en mutaciones FUERA del `apply`:
/// dentro del `apply` el árbol ya encola el snapshot al salir, y marcar aquí
/// sería redundante.
fn mark_text_input_after_change(
    tree: &mut WidgetTree,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
) {
    let composing = state.borrow().preedit().is_some();
    tree.set_text_input_composing(ids.container, composing);
    tree.mark_text_input_changed(ids.container);
}

/// Snapshot `SingleLine`/`keyboard`/`None`/`cursor_rect: None` desde el estado
/// real.
///
/// Si el editor no puede producir un snapshot válido (texto de presentación
/// sobre `MAX_TEXT_BYTES`), devuelve el texto de presentación con una selección
/// mínima. El árbol valida el snapshot y, al ser inválido, cancela la sesión;
/// NO se presenta un editor vacío como si fuera válido.
#[cfg(any(target_os = "android", test))]
fn text_input_snapshot_for(
    state: &Rc<RefCell<TextEditState>>,
    keyboard: KeyboardType,
    action: TextInputAction,
) -> TextInputEditorSnapshot {
    let filter = state.borrow().input_filter();
    let keyboard = effective_keyboard(keyboard, filter);
    let state = state.borrow();
    editor_snapshot_from_edit(&state, TextInputKind::SingleLine, keyboard, action, None)
        .unwrap_or_else(|| TextInputEditorSnapshot {
            text: state
                .composition_presentation()
                .map_or_else(|| state.text().to_owned(), |view| view.text().to_owned()),
            selection: Utf16Selection::default(),
            composing: None,
            kind: TextInputKind::SingleLine,
            keyboard,
            action,
            cursor_rect: None,
        })
}

/// Teclado EFECTIVO: un `Text` con filtro numérico pide el teclado que
/// corresponde al filtro. Un teclado explícito distinto de `Text` manda.
/// Solo el snapshot del IME de Android lo consume.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn effective_keyboard(keyboard: KeyboardType, filter: InputFilter) -> KeyboardType {
    if keyboard != KeyboardType::Text {
        return keyboard;
    }
    match filter {
        InputFilter::Digits => KeyboardType::Number,
        InputFilter::Decimal => KeyboardType::Decimal,
        InputFilter::None => KeyboardType::Text,
    }
}

/// Aplica un evento del protocolo Android sobre el estado del campo.
///
/// No revalida sesión/seq/ack ni marca snapshots: eso pertenece al árbol. Solo
/// edita el modelo, actualiza el flag de composición y notifica `on_change`
/// cuando cambió el texto confirmado. Tras un `Applied` con `repaint` rearma el
/// auto-reveal del caret para que el hook post-layout use la geometría fresca.
/// Corrige el shadow de un commit IME cuando el filtro descarta caracteres.
///
/// Java construye el shadow después de aplicar la petición CRUDA a su
/// `Editable`; si Rust filtra, el shadow canónico debe describir el resultado
/// filtrado para que el apply compare contra el estado correcto. El snapshot
/// posterior (encolado por `Applied`) reseeda `Editable` en Java.
///
/// `CommitText` y `FinishComposing` comparten la misma inserción de texto
/// confirmado. `FinishComposing` con preedit no vacío se traduce a un
/// `CommitText` con el texto ya filtrado para reutilizar el mismo camino.
#[cfg(any(target_os = "android", test))]
fn filtered_command_event(
    state: &Rc<RefCell<TextEditState>>,
    event: &TextInputEvent,
) -> Option<TextInputEvent> {
    let TextInputEvent::Command {
        session,
        seq,
        op,
        shadow: _,
    } = event
    else {
        return None;
    };
    let state = state.borrow();
    let filter = state.input_filter();
    if filter == InputFilter::None {
        return None;
    }
    let (raw, terminal_line_break, range) = match op {
        TextInputOp::CommitText { text } => {
            let (raw, terminal_line_break) = match split_terminal_line_break(text) {
                Some((prefix, line_break)) if !prefix.is_empty() => {
                    (prefix.to_owned(), Some(line_break))
                }
                // Un salto final es Enter: no pasa por el filtro de texto.
                Some(_) => return None,
                None => (text.clone(), None),
            };
            (
                raw,
                terminal_line_break,
                state
                    .composition_range()
                    .or_else(|| state.selection())
                    .unwrap_or((state.cursor(), state.cursor())),
            )
        }
        TextInputOp::FinishComposing => {
            let text = state.preedit()?.text.clone();
            (
                text,
                None,
                state
                    .composition_range()
                    .or_else(|| state.selection())
                    .unwrap_or((state.cursor(), state.cursor())),
            )
        }
        _ => return None,
    };
    let sanitized = state.sanitize_for_mode(&raw);
    let filtered = filter.filter_insertion(state.text(), range, &sanitized);
    if filtered == sanitized {
        return None;
    }
    let mut expected: String = state.text().chars().take(range.0).collect();
    expected.push_str(&filtered);
    if let Some(line_break) = terminal_line_break {
        expected.push_str(line_break);
    }
    expected.extend(state.text().chars().skip(range.1));
    let terminal_line_break_chars =
        terminal_line_break.map_or(0, |line_break| line_break.chars().count());
    let caret_char = range
        .0
        .saturating_add(filtered.chars().count())
        .saturating_add(terminal_line_break_chars);
    let caret = char_to_utf16_clamped(&expected, caret_char)?;
    let filtered = terminal_line_break.map_or(filtered.clone(), |line_break| {
        format!("{filtered}{line_break}")
    });
    Some(TextInputEvent::Command {
        session: *session,
        seq: *seq,
        op: TextInputOp::CommitText { text: filtered },
        shadow: TextInputShadow {
            text: expected,
            selection: Utf16Selection::new(caret, caret),
            composing: None,
        },
    })
}

#[cfg(any(target_os = "android", test))]
#[allow(clippy::too_many_arguments)]
fn apply_text_input_event(
    tree: &mut WidgetTree,
    event: &TextInputEvent,
    ids: &Ids,
    state: &Rc<RefCell<TextEditState>>,
    visuals: &Rc<Visuals>,
    underline_pool: &Rc<RefCell<Vec<WidgetId>>>,
    visual_sync: &Rc<VisualSyncSlot>,
    flags: &Rc<EditorFlags>,
    touch_selection: &Rc<RefCell<TouchSelection>>,
    reveal: &Rc<RevealState>,
    layout_cache: &EditorLayoutCache,
    caret_blink: &Rc<RefCell<CaretBlink>>,
    on_enter: &Rc<RefCell<Option<EnterHandler>>>,
    on_enter_intercept: &Rc<RefCell<Option<EnterInterceptor>>>,
    on_backspace_at_start: &Rc<RefCell<Option<BackspaceAtStartHandler>>>,
) -> Disposition {
    let corrected_event;
    let event = if let Some(corrected) = filtered_command_event(state, event) {
        corrected_event = corrected;
        &corrected_event
    } else {
        event
    };
    match event {
        TextInputEvent::EndSession { reason, .. } => {
            // `FocusLost` deja el preedit intacto hasta que el listener de blur
            // decida entre confirmarlo (blur real) y preservarlo (menú).
            // `Suspended` lo confirma en su sitio: la conexión se reabre (al
            // tocar el campo, por ejemplo) y lo escrito ya se veía. Otras
            // terminaciones descartan la composición.
            //
            // `FocusLost` puede deberse al tap que enfoca el MENÚ: se preserva
            // la UI táctil hasta que llegue el click del item. `Removed` ya no
            // tiene un owner válido para el click: se limpia de inmediato sin
            // depender de que el watcher post-layout llegue a correr.
            if matches!(reason, EndReason::Removed)
                && let Ok(mut selection) = touch_selection.try_borrow_mut()
            {
                selection.deactivate(tree);
            }
            let keep_preedit = *reason == EndReason::FocusLost;
            let (had_preedit, text_changed) = {
                let mut state = state.borrow_mut();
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
            if text_changed {
                let text = state.borrow().text().to_owned();
                tree.notify_change(ids.container, text);
            }
            if had_preedit {
                sync_visuals_impl(
                    tree,
                    ids,
                    state,
                    visuals,
                    underline_pool,
                    visual_sync,
                    touch_selection,
                    layout_cache,
                    caret_blink,
                );
            }
            tree.set_text_input_composing(ids.container, false);
            Disposition::Applied {
                repaint: had_preedit,
                text_changed,
            }
        }
        TextInputEvent::Command { op, shadow, .. } => {
            if !flags.editable.get() {
                // Fail-closed: un campo no editable no aplica comandos del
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
            // transformado. Enter no: es una acción sobre el cursor vigente.
            let rebased = tree
                .take_text_input_rebased()
                .filter(|_| ime_enter_prefix.is_none());
            let event_key = match op {
                _ if rebased.is_some() => None,
                TextInputOp::CommitText { .. } if ime_enter_prefix.is_some() => {
                    Some(EngineKey::Enter)
                }
                TextInputOp::DeleteSurrounding {
                    before, after: 0, ..
                } if *before > 0
                    && state.borrow().preedit().is_none()
                    && state.borrow().cursor() == 0
                    && state.borrow().selection().is_none()
                    && on_backspace_at_start.borrow().is_some() =>
                {
                    Some(EngineKey::Backspace)
                }
                _ => None,
            };
            if let Some(key) = event_key {
                // Conserva la validación transaccional del protocolo antes de
                // ejecutar un callback o cambiar el estado del editor.
                let mut candidate = state.borrow().duplicate();
                if key == EngineKey::Enter {
                    // La petición representa una acción de teclado, no texto
                    // sujeto al filtro configurado en el campo.
                    candidate.set_input_filter(InputFilter::None);
                }
                if matches!(
                    apply_text_input_op(&mut candidate, op, shadow),
                    ApplyOutcome::ResyncRequired
                ) {
                    return Disposition::ResyncRequired;
                }
                let before = state.borrow().text().to_owned();
                if key == EngineKey::Enter {
                    let commit_text = ime_enter_prefix.and_then(|prefix| {
                        let state = state.borrow();
                        ime_commit_prefix(&state, prefix)
                    });
                    if let Some(commit_text) = commit_text {
                        let mark = state.borrow_mut().begin_edit();
                        state.borrow_mut().commit_preedit(commit_text);
                        sync_visuals_impl(
                            tree,
                            ids,
                            state,
                            visuals,
                            underline_pool,
                            visual_sync,
                            touch_selection,
                            layout_cache,
                            caret_blink,
                        );
                        let changed = state.borrow_mut().finish_edit(&mark);
                        let composing = state.borrow().preedit().is_some();
                        tree.set_text_input_composing(ids.container, composing);
                        if changed {
                            let text = state.borrow().text().to_owned();
                            tree.notify_change(ids.container, text);
                        }
                        if tree.contains(ids.container) {
                            arm_reveal_impl(tree, ids, state, visuals, reveal, layout_cache);
                        }
                    }
                }
                if !tree.contains(ids.container) {
                    return Disposition::Applied {
                        repaint: true,
                        text_changed: state.borrow().text() != before,
                    };
                }
                let info = KeyInfo {
                    key,
                    text: None,
                    modifiers: KeyModifiers::default(),
                };
                let _ = handle_key(
                    tree,
                    &info,
                    ids,
                    state,
                    visuals,
                    on_enter,
                    on_enter_intercept,
                    on_backspace_at_start,
                    underline_pool,
                    visual_sync,
                    touch_selection,
                    reveal,
                    layout_cache,
                    caret_blink,
                    flags.editable.get(),
                    platform_commits_preedit_on_enter(),
                );
                let text_changed = state.borrow().text() != before;
                mark_text_input_after_change(tree, ids, state);
                return Disposition::Applied {
                    repaint: true,
                    text_changed,
                };
            }
            // Gate D5: mientras haya una UI táctil ACTIVA (long-press pendiente,
            // arrastre de tirador o menú/tiradores ya abiertos tras el `Ended`),
            // un comando puramente de estado IME (típicamente el `SetSelection`
            // colapsado que llega al materializarse el teclado) NO debe
            // desactivar el gesto ni aplicar su shadow: eso borraría
            // tiradores/pending/selección. Se reafirma el snapshot canónico
            // Rust→Java y se acepta sin mutar ni repintar. Si el préstamo del
            // gesto no está disponible (reentrada), se falla cerrado al camino
            // actual: desactivar y aplicar.
            let state_only_ime = op.is_ime_state_only_while_pending()
                && touch_selection.try_borrow().is_ok_and(|selection| {
                    selection.pending_long_press().is_some()
                        || selection.dragging().is_some()
                        || selection.is_active()
                });
            if state_only_ime {
                mark_text_input_after_change(tree, ids, state);
                return Disposition::Applied {
                    repaint: false,
                    text_changed: false,
                };
            }
            // Un comando REAL de edición termina la UI táctil; el core no
            // toca el modelo ni publica snapshots, así que la publicación
            // final sigue siendo única.
            if let Ok(mut selection) = touch_selection.try_borrow_mut() {
                selection.deactivate(tree);
            }
            let outcome = {
                let mut state = state.borrow_mut();
                match &rebased {
                    Some(edit) => edit.apply_to(&mut state),
                    None => apply_text_input_op(&mut state, op, shadow),
                }
            };
            match outcome {
                ApplyOutcome::Applied {
                    text_changed,
                    repaint,
                    ..
                } => {
                    // Notificar ANTES de sincronizar: el callback de `ui`
                    // actualiza `valid`, y el hook visual del `sync` ya pinta
                    // el tinte correcto tras un commit de protocolo.
                    if text_changed {
                        let text = state.borrow().text().to_owned();
                        tree.notify_change(ids.container, text);
                    }
                    if repaint {
                        sync_visuals_impl(
                            tree,
                            ids,
                            state,
                            visuals,
                            underline_pool,
                            visual_sync,
                            touch_selection,
                            layout_cache,
                            caret_blink,
                        );
                    }
                    // El caret de PRESENTACIÓN (incluye preedit) y el
                    // `scroll_max` fresco se usan en el hook post-layout
                    // one-shot. Se arma para TODO `Applied`, incluso con
                    // `repaint == false`: un `SetSelection` redundante puede
                    // recentrar el caret fuera de viewport sin repintar texto
                    // ni volver a emitir `on_change`. `apply_reveal_impl`
                    // no-op cuando el offset ya es correcto.
                    arm_reveal_impl(tree, ids, state, visuals, reveal, layout_cache);
                    // Se publica DESPUÉS del callback: si este editó el
                    // estado, el árbol ve la composición final (un id muerto
                    // es no-op).
                    let composing = state.borrow().preedit().is_some();
                    tree.set_text_input_composing(ids.container, composing);
                    Disposition::Applied {
                        repaint,
                        text_changed,
                    }
                }
                ApplyOutcome::EditorAction(action) => {
                    // Done/Next son la tecla de acción de un editor
                    // single-line. Se convierten en el mismo KeyInfo::Enter
                    // que recibe el camino físico; None se acepta como
                    // fallback para IMEs que envíen performEditorAction con
                    // IME_ACTION_NONE. Go/Search/Send no son acciones de
                    // TextField y no se reinterpretan.
                    let dispatch_enter = matches!(
                        action,
                        TextInputAction::None | TextInputAction::Done | TextInputAction::Next
                    );
                    let mut text_changed = false;
                    let mut preedit_cleared = false;
                    if dispatch_enter {
                        let composing = state.borrow().preedit().is_some();
                        if composing {
                            // Algunos IME mandan solo performEditorAction,
                            // sin finishComposingText previo. Confirma el
                            // modelo antes de Enter, igual que FinishComposing:
                            // conserva el caret, la normalización y los filtros.
                            let mark = state.borrow_mut().begin_edit();
                            state.borrow_mut().commit_composition_for_key();
                            text_changed = state.borrow_mut().finish_edit(&mark);
                            preedit_cleared = true;
                            if text_changed {
                                let text = state.borrow().text().to_owned();
                                tree.notify_change(ids.container, text);
                            }
                            sync_visuals_impl(
                                tree,
                                ids,
                                state,
                                visuals,
                                underline_pool,
                                visual_sync,
                                touch_selection,
                                layout_cache,
                                caret_blink,
                            );
                            let composing = state.borrow().preedit().is_some();
                            tree.set_text_input_composing(ids.container, composing);
                        }

                        let enter = KeyInfo {
                            key: EngineKey::Enter,
                            text: None,
                            modifiers: KeyModifiers::default(),
                        };
                        let _ = handle_key(
                            tree,
                            &enter,
                            ids,
                            state,
                            visuals,
                            on_enter,
                            on_enter_intercept,
                            on_backspace_at_start,
                            underline_pool,
                            visual_sync,
                            touch_selection,
                            reveal,
                            layout_cache,
                            caret_blink,
                            flags.editable.get(),
                            platform_commits_preedit_on_enter(),
                        );
                    }
                    // También es un `Applied` visible: recuperar el caret si
                    // quedó fuera de viewport. Es no-op con geometría limpia.
                    arm_reveal_impl(tree, ids, state, visuals, reveal, layout_cache);
                    Disposition::Applied {
                        repaint: preedit_cleared,
                        text_changed,
                    }
                }
                ApplyOutcome::ResyncRequired => Disposition::ResyncRequired,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_selection::HANDLE_SIZE;
    use crate::text_selection::HANDLE_TOUCH_TARGET;
    use crate::text_selection::PendingLongPressBranch;
    use crate::text_selection::SELECTION_REVEAL_MARGIN;
    use crate::text_selection::SelectionMenuEvent;
    use crate::text_selection::poll_platform_selection_menu;
    use crate::text_selection::poll_platform_selection_menu_for_drag;
    use crate::text_selection::poll_platform_selection_menu_with_capture;
    use crate::text_selection::test_support::{FakeShowMode, install_fake, install_fake_stateful};
    use std::cell::Cell;
    use std::rc::{Rc, Weak};
    use std::time::{Duration, Instant};

    use winit::dpi::PhysicalPosition;
    use winit::event::{DeviceId, Touch, TouchPhase, WindowEvent};

    use crate::double_tap::{DOUBLE_TAP_MAX_DELAY, DoubleTapInfo};
    use crate::drag::{DragInfo, DragPhase};
    use crate::input::InputState;
    use crate::keyboard::{EngineKey, KeyInfo, KeyModifiers};
    use crate::long_press::{LONG_PRESS_DELAY, LongPressInfo, LongPressPhase};
    use crate::taffy::Style;
    use crate::text_input::{
        Disposition, EndReason, SessionId, TextInputAction, TextInputEvent, TextInputKind,
        TextInputOp, TextInputShadow, TextInputUpdate, Utf16Range, Utf16Selection,
    };
    use crate::text_selection::selection_gesture_pending;
    use crate::tree::{Border, Paint, WidgetId, WidgetTree};

    const VIEWPORT: [f32; 2] = [400.0, 300.0];

    fn tree_with_root() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        (tree, root)
    }

    #[test]
    fn perf_1g_caret_move_on_50kb_does_not_reshape() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, &"a".repeat(50 * 1024));
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        assert!(tree.compute_layout(root, viewport));
        let before = tree.text_system().shaping_count();
        field.set_caret(&mut tree, 1);
        field.set_selection(&mut tree, 0, 10);
        assert_eq!(
            tree.text_system().shaping_count(),
            before,
            "mover caret/selección no re-shapea 50 KB"
        );
        assert!(tree.compute_layout(root, viewport));
        assert_eq!(tree.text_system().shaping_count(), before);
    }

    #[test]
    fn perf_1g_insert_reshapes_once_and_preedit_changes_key() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, &"a".repeat(50 * 1024));
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        assert!(tree.compute_layout(root, viewport));
        let before = tree.text_system().shaping_count();
        assert!(field.handle_key(&mut tree, &key_char('x')));
        assert_eq!(
            tree.text_system().shaping_count(),
            before + 1,
            "insertar 1 char re-shapea una vez"
        );
        let after_insert = tree.text_system().shaping_count();
        {
            let state_cell = field.state();
            state_cell.borrow_mut().set_preedit("に".to_string(), None);
        }
        field.sync_visuals(&mut tree);
        assert!(
            tree.text_system().shaping_count() > after_insert,
            "el preedit cambia la clave y re-shapea"
        );
    }

    fn key_char(ch: char) -> KeyInfo {
        KeyInfo {
            key: EngineKey::Character(ch),
            text: Some(ch),
            modifiers: KeyModifiers::default(),
        }
    }

    /// Sube la generación GLOBAL de fuentes registrando los bytes de una fuente
    /// del sistema ya resuelta (efecto de PROCESO, sin notificación a los
    /// árboles). El llamador invalida después los textos que quiera refrescar.
    fn bump_font_generation(tree: &mut WidgetTree) {
        let style = TextStyle {
            font_size: 14.0,
            family: None,
            weight: None,
        };
        let probe = tree.text_system_mut().layout_text("A", &style, None);
        let bytes = probe
            .scene_spans([0.0, 0.0], [1.0; 4])
            .into_iter()
            .next()
            .expect("'A' produce un span")
            .font
            .data
            .data
            .data()
            .to_vec();
        assert!(
            tree.text_system_mut().register_font_data(bytes) >= 1,
            "los bytes registran al menos una familia"
        );
    }

    #[test]
    fn invalidating_text_layouts_reshapes_mounted_editor_label() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, "hola editor");
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        assert!(tree.compute_layout(root, viewport));
        let label = field.ids.label;
        let fingerprint_before = tree
            .text_cache_fingerprint(label)
            .expect("el label del editor quedó cacheado");
        assert!(!tree.needs_layout(viewport));

        // Generación nueva + invalidación explícita: el label es un
        // `Paint::Text` montado, así que el compute siguiente lo re-shapea.
        bump_font_generation(&mut tree);
        tree.invalidate_text_layouts();
        assert!(
            tree.needs_layout(viewport),
            "invalidate_text_layouts pide re-layout del árbol"
        );
        assert!(tree.compute_layout(root, viewport));
        let fingerprint_after = tree
            .text_cache_fingerprint(label)
            .expect("el label se re-shapeó en el compute");
        assert_ne!(
            fingerprint_after, fingerprint_before,
            "la generación nueva re-shapea el label montado"
        );

        // La caché interna del editor (caret/selección) también lleva la
        // generación: su próximo `sync_visuals` re-shapea sin cambiar el texto.
        let shapings = tree.text_system().shaping_count();
        field.sync_visuals(&mut tree);
        assert!(
            tree.text_system().shaping_count() > shapings,
            "la caché del editor re-shapea en el próximo sync_visuals"
        );
    }

    fn key_enter() -> KeyInfo {
        KeyInfo {
            key: EngineKey::Enter,
            text: Some('\r'),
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

    #[test]
    fn overflow_1f_field_decorations_do_not_extend_scroll_max() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 140.0,
                height: 32.0,
                placeholder: "placeholder visible".to_string(),
                ..TextFieldOpts::default()
            },
        );
        tree.set_focus(Some(field.widget()));
        let viewport = Size {
            width: 400.0,
            height: 300.0,
        };
        assert!(tree.compute_layout(root, viewport));
        assert_eq!(
            tree.style(field.ids.placeholder).display,
            Display::Flex,
            "el placeholder está visible con el campo vacío"
        );
        assert_eq!(tree.scroll_max(field.widget()), [0.0, 0.0]);
        field.set_value(&mut tree, &"W".repeat(200));
        assert!(tree.compute_layout(root, viewport));
        field.set_selection(&mut tree, 0, 200);
        let decorations = [field.ids.selection, field.ids.placeholder, field.ids.caret];
        for id in decorations {
            assert_eq!(
                tree.overflow_contribution(id),
                OverflowContribution::Exclude,
                "decorativo absoluto excluido del overflow"
            );
        }
        assert!(tree.compute_layout(root, viewport));
        let with_decorations = tree.scroll_max(field.widget());
        assert!(
            with_decorations[0] > 0.0,
            "la línea larga debe seguir generando scroll"
        );
        for id in decorations {
            let mut style = tree.style(id).clone();
            style.display = Display::None;
            tree.set_style(id, style);
        }
        assert!(tree.compute_layout(root, viewport));
        assert_eq!(
            tree.scroll_max(field.widget()),
            with_decorations,
            "caret/selección/placeholder no extienden el max_offset"
        );
    }

    fn change_counter(field: &TextField) -> Rc<Cell<u32>> {
        let calls = Rc::new(Cell::new(0));
        let sink = Rc::clone(&calls);
        field.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        calls
    }

    #[test]
    fn on_change_not_fired_when_selection_replaced_by_same_text() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        tree.set_focus(Some(field.widget()));
        field.state().borrow_mut().insert_str("a");

        assert!(tree.invoke_on_key(field.widget(), &key_cmd('a')));
        assert_eq!(field.state().borrow().selection(), Some((0, 1)));
        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert_eq!(field.text(), "a");
        assert_eq!(changes.get(), 0, "reemplazo idéntico no notifica");
    }

    #[test]
    fn on_change_fired_once_per_real_edit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        tree.set_focus(Some(field.widget()));

        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert!(tree.invoke_on_key(field.widget(), &key_char('b')));
        assert_eq!(changes.get(), 2);
        assert!(tree.invoke_on_key(field.widget(), &key_named(EngineKey::ArrowLeft)));
        assert_eq!(changes.get(), 2, "mover el caret no notifica");
        assert!(tree.invoke_on_key(field.widget(), &key_char('x')));
        assert_eq!(field.text(), "axb");
        assert_eq!(changes.get(), 3);
    }

    // 1B.3: `App` llama a `tree.dispatch_ime` sin handler manual y el árbol
    // entrega al receptor instalado por el campo.
    #[test]
    fn ime_auto_dispatch_commit_inserts_and_notifies_once() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        tree.set_focus(Some(field.widget()));

        assert!(tree.dispatch_ime(&ImeEvent::Commit("ñ".to_string())));
        assert_eq!(field.text(), "ñ");
        assert_eq!(changes.get(), 1, "un solo on_change");
        assert_eq!(tree.ime_composition_owner(), None);
    }

    #[test]
    fn ime_auto_dispatch_preedit_then_commit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        tree.set_focus(Some(field.widget()));

        assert!(tree.dispatch_ime(&ImeEvent::Preedit {
            text: "k".to_string(),
            cursor: None,
        }));
        assert_eq!(field.text(), "", "el preedit no entra en el confirmado");
        assert!(field.state().borrow().preedit().is_some());
        assert_eq!(tree.ime_composition_owner(), Some(field.widget()));

        assert!(tree.dispatch_ime(&ImeEvent::Commit("k".to_string())));
        assert_eq!(field.text(), "k");
        assert_eq!(changes.get(), 1);
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(tree.ime_composition_owner(), None);
    }

    #[test]
    fn ime_auto_composition_move_commits_blur_and_discards_stale_commit() {
        let (mut tree, root) = tree_with_root();
        let first = TextField::new(&mut tree, root, TextFieldOpts::default());
        let second = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(first.widget()));
        assert!(tree.dispatch_ime(&ImeEvent::Preedit {
            text: "a".to_string(),
            cursor: None,
        }));
        assert!(first.state().borrow().preedit().is_some());

        tree.set_focus(Some(second.widget()));
        assert!(!tree.dispatch_ime(&ImeEvent::Commit("a".to_string())));
        assert_eq!(first.text(), "a", "el blur real confirma en el primero");
        assert_eq!(second.text(), "", "el tardío no llega al segundo");
        assert!(first.state().borrow().preedit().is_none());
    }

    #[test]
    fn ime_auto_read_only_and_disabled_do_not_receive() {
        let (mut tree, root) = tree_with_root();
        let readonly = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(readonly.widget()));
        readonly.set_editable(&mut tree, false);
        assert!(!tree.dispatch_ime(&ImeEvent::Commit("x".to_string())));
        assert_eq!(readonly.text(), "");

        let disabled = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(disabled.widget()));
        disabled.set_enabled(&mut tree, false);
        assert!(!tree.dispatch_ime(&ImeEvent::Commit("y".to_string())));
        assert_eq!(disabled.text(), "");
    }

    #[test]
    fn ime_auto_removing_field_releases_receiver() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let id = field.widget();
        assert!(tree.has_ime_receiver(id));
        let weak_state = Rc::downgrade(&field.state);
        drop(field);
        tree.remove(id);

        assert!(!tree.contains(id));
        assert!(!tree.has_ime_receiver(id));
        assert!(
            weak_state.upgrade().is_none(),
            "el receptor no retiene el campo"
        );
    }

    #[test]
    fn ime_auto_focus_sets_ime_active_without_control_calls() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        assert_eq!(tree.ime_active(), None);
        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None);
    }

    #[test]
    fn ime_auto_manual_handle_still_works_without_dispatch() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        tree.set_focus(Some(field.widget()));

        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("k".to_string())));
        assert_eq!(field.text(), "k");
        assert_eq!(changes.get(), 1, "el modo manual no duplica");
    }

    /// Clipboard real del host para ejercitar el menú Paste-only. Devuelve
    /// `None` si el backend no está disponible en este entorno (p. ej. CI
    /// headless): los tests que lo necesitan omiten ese fixture en vez de
    /// fingir soporte con una abstracción nueva.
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

    fn active_session(tree: &WidgetTree) -> SessionId {
        tree.text_input_session().expect("sesión de texto activa")
    }

    fn command(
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

    fn shadow(
        text: &str,
        selection: Utf16Selection,
        composing: Option<Utf16Range>,
    ) -> TextInputShadow {
        TextInputShadow {
            text: text.to_string(),
            selection,
            composing,
        }
    }

    /// Compone `text` en el campo vacío vía protocolo: texto "text", caret al
    /// final y el span completo como composición.
    fn composing_event(session: SessionId, seq: u64, text: &str) -> TextInputEvent {
        let len = u32::try_from(text.encode_utf16().count()).expect("preedit corto");
        command(
            session,
            seq,
            TextInputOp::SetComposingText {
                text: text.to_string(),
            },
            shadow(
                text,
                Utf16Selection::new(len, len),
                Some(Utf16Range::new(0, len)),
            ),
        )
    }

    fn commit_event(session: SessionId, seq: u64, text: &str) -> TextInputEvent {
        let len = u32::try_from(text.encode_utf16().count()).expect("commit corto");
        command(
            session,
            seq,
            TextInputOp::CommitText {
                text: text.to_string(),
            },
            shadow(text, Utf16Selection::new(len, len), None),
        )
    }

    fn finish_event(session: SessionId, seq: u64, text: &str) -> TextInputEvent {
        let len = u32::try_from(text.encode_utf16().count()).expect("commit corto");
        command(
            session,
            seq,
            TextInputOp::FinishComposing,
            shadow(text, Utf16Selection::new(len, len), None),
        )
    }

    /// Campo con sesión de protocolo y un `Started` de palabra con presenter
    /// nativo fake: queda el pending D1, la palabra seleccionada y tiradores.
    /// Drena los updates previos para que el test observe solo el comando.
    fn protocol_field_with_pending_word(
        tree: &mut WidgetTree,
        root: WidgetId,
    ) -> (TextField, [f32; 2]) {
        let field = TextField::new(tree, root, TextFieldOpts::default());
        field.attach_text_input(tree);
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(tree);
        compute_field_layout(tree, root);
        let point = [window_x_for_char(tree, &field, "Ana María", 1), 10.0];
        long_press(tree, &field, LongPressPhase::Started, point);
        while tree.take_text_input_update().is_some() {}
        (field, point)
    }

    fn underline_visible(tree: &WidgetTree, field: &TextField) -> bool {
        field
            .underline_pool
            .borrow()
            .iter()
            .any(|&id| matches!(tree.paint(id), Paint::Solid { .. }))
    }

    fn solid_color(tree: &WidgetTree, id: WidgetId) -> [f32; 4] {
        match tree.paint(id) {
            Paint::Solid { color, .. } => *color,
            other => panic!("se esperaba Paint::Solid, obtuve {other:?}"),
        }
    }

    fn menu_item_label(tree: &WidgetTree, item: WidgetId) -> String {
        let label = tree.children(item)[0];
        match tree.paint(label) {
            Paint::Text { content, .. } => content.clone(),
            other => panic!("label de item no es Paint::Text: {other:?}"),
        }
    }

    fn child_text_visible(tree: &WidgetTree, id: WidgetId, needle: &str) -> bool {
        tree.children(id).iter().any(|&child| {
            matches!(
                tree.paint(child),
                Paint::Text { content, .. } if content.as_str() == needle
            )
        })
    }

    /// Réplica del click-to-focus del input usando solo API pública.
    fn focus_candidate(tree: &WidgetTree, from: WidgetId) -> Option<WidgetId> {
        let mut current = Some(from);
        while let Some(id) = current {
            if tree.widget_data(id).focusable() {
                return Some(id);
            }
            current = tree.parent(id);
        }
        None
    }

    fn touch(phase: TouchPhase, id: u64, x: f64, y: f64) -> WindowEvent {
        WindowEvent::Touch(Touch {
            device_id: DeviceId::dummy(),
            phase,
            location: PhysicalPosition::new(x, y),
            force: None,
            id,
        })
    }

    fn compute_field_layout(tree: &mut WidgetTree, root: WidgetId) {
        assert!(
            tree.compute_layout(
                root,
                taffy::Size {
                    width: VIEWPORT[0],
                    height: VIEWPORT[1],
                }
            ),
            "el layout del campo debe computar"
        );
    }

    /// 1E D8: el caret del campo, tras resolver su scroll interno en X, pide
    /// los ANCESTROS. La página scrollea en horizontal para mostrarlo.
    #[test]
    fn reveal_1e_text_field_caret_reveals_in_page_scroller() {
        let (mut tree, root) = tree_with_root();
        tree.set_scrollable(root, true);
        tree.create_widget(
            Some(root),
            Style {
                size: taffy::Size {
                    width: crate::taffy::prelude::length(350.0),
                    height: crate::taffy::prelude::length(10.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 200.0,
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        assert_eq!(
            tree.scroll_offset(root),
            [0.0, 0.0],
            "el foco no necesita mover la página"
        );

        for ch in "abcdefghijklmnopqrstuvwxyz0123456789".chars() {
            assert!(tree.invoke_on_key(field.widget(), &key_char(ch)));
        }
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "el scroll interno en X resuelve el caret"
        );
        assert!(
            tree.scroll_offset(root)[0] > 0.0,
            "el scroller de página revela el caret"
        );
    }

    /// X de VENTANA que el hit-test mapea al índice de char `index` (punto
    /// medio de la celda visual anterior a la frontera del caret `index`, la
    /// misma convención que los tests de click).
    fn window_x_for_char(
        tree: &mut WidgetTree,
        field: &TextField,
        text: &str,
        index: usize,
    ) -> f32 {
        let style = TextStyle {
            font_size: field.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        let layout = tree.text_system_mut().layout_text(text, &style, None);
        let left = layout.caret_x(index.saturating_sub(1));
        let right = layout.caret_x(index);
        let local = (left + right) * 0.5;
        let origin = tree
            .layout(field.ids.container)
            .expect("layout del contenedor")
            .location;
        origin.x + field.visuals.horizontal_padding.get() + local
            - tree.scroll_offset(field.ids.container)[0]
    }

    /// X de VENTANA en una fracción horizontal de la CELDA del char `index`
    /// (`0.0` = borde izquierdo, `1.0` = borde derecho). Sirve para pulsar la
    /// mitad derecha de una letra sin caer en la frontera de caret siguiente.
    fn window_x_for_cell_fraction(
        tree: &mut WidgetTree,
        field: &TextField,
        text: &str,
        char_index: usize,
        fraction: f32,
    ) -> f32 {
        let style = TextStyle {
            font_size: field.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        let layout = tree.text_system_mut().layout_text(text, &style, None);
        let left = layout.caret_x(char_index);
        let right = layout.caret_x(char_index + 1);
        let local = left + (right - left) * fraction;
        let origin = tree
            .layout(field.ids.container)
            .expect("layout del contenedor")
            .location;
        origin.x + field.visuals.horizontal_padding.get() + local
            - tree.scroll_offset(field.ids.container)[0]
    }

    /// Punto de VENTANA dentro del tirador para el hit-test real: centro en X
    /// y 2 px bajo su borde superior (mantiene el punto dentro del contenedor,
    /// aunque el handle se dibuje pegado al borde inferior de la línea).
    fn handle_hit_point(tree: &WidgetTree, field: &TextField, handle: WidgetId) -> [f32; 2] {
        let origin = tree
            .layout(field.widget())
            .expect("layout del contenedor")
            .location;
        let layout = tree.layout(handle).expect("layout del tirador");
        [
            origin.x + layout.location.x + layout.size.width * 0.5
                - tree.scroll_offset(field.widget())[0],
            origin.y + layout.location.y + 2.0,
        ]
    }

    /// Punto de VENTANA en el centro del rect de caret actual del campo (la
    /// MISMA geometría que usa la heurística near-caret).
    fn caret_window_point(tree: &mut WidgetTree, field: &TextField) -> [f32; 2] {
        let view = {
            let state = field.state.borrow();
            EditorView::from_state(&state)
        };
        let style = TextStyle {
            font_size: field.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        let layout = tree.text_system_mut().layout_text(&view.text, &style, None);
        let rect = selection_menu_rect(tree, &field.ids, &field.visuals, &layout, &view)
            .expect("layout del campo");
        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
    }

    fn long_press(
        tree: &mut WidgetTree,
        field: &TextField,
        phase: LongPressPhase,
        position: [f32; 2],
    ) {
        tree.invoke_on_long_press(
            field.ids.container,
            &LongPressInfo {
                phase,
                position,
                target: field.ids.label,
            },
        );
    }

    /// Invoca el handler de doble tap INSTALADO por el campo (mismo camino que
    /// el `InputState` tras el segundo click).
    fn double_tap(tree: &mut WidgetTree, field: &TextField, position: [f32; 2]) {
        tree.invoke_on_double_tap(
            field.ids.container,
            &DoubleTapInfo {
                position,
                target: field.ids.label,
            },
        );
    }

    /// Resultado observable del gesto táctil, para comparar long press vs
    /// doble tap sin duplicar asserts.
    type TouchOutcome = (
        Option<(usize, usize)>,
        bool,
        bool,
        Option<WidgetId>,
        Option<WidgetId>,
    );

    fn touch_outcome(tree: &WidgetTree, field: &TextField) -> TouchOutcome {
        let selection = field.touch_selection.borrow();
        (
            field.state().borrow().selection(),
            selection.menu().is_some(),
            selection.handles().is_some(),
            tree.focused(),
            tree.ime_active(),
        )
    }

    fn drag_info(phase: DragPhase, position: [f32; 2]) -> DragInfo {
        DragInfo {
            phase,
            position,
            delta: [0.0, 0.0],
            total: [0.0, 0.0],
            modifiers: KeyModifiers::default(),
        }
    }

    /// 1. El campo crea un widget válido, con cuatro hijos, texto vacío y
    ///    colgado de la raíz.
    #[test]
    fn new_creates_valid_widget_with_empty_text() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());

        assert!(tree.contains(field.widget()), "el contenedor debe existir");
        assert_eq!(
            tree.parent(field.widget()),
            Some(root),
            "el contenedor debe colgar de la raíz"
        );
        assert_eq!(
            tree.children(field.widget()).len(),
            4,
            "subárbol: selección, label, placeholder y caret"
        );
        assert_eq!(field.text(), "", "el campo nace vacío");
        let state = field.state();
        assert_eq!(state.borrow().cursor(), 0);
        assert_eq!(state.borrow().selection(), None);
    }

    /// 2. Teclear "Ana" a través del handler registrado actualiza el estado.
    #[test]
    fn typing_ana_updates_text() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(field.widget()));

        for ch in ['A', 'n', 'a'] {
            assert!(
                tree.invoke_on_key(field.widget(), &key_char(ch)),
                "el carácter '{ch}' debe consumirse"
            );
        }

        assert_eq!(field.text(), "Ana");
    }

    /// 3. Enter invoca `on_enter` exactamente una vez y consume la tecla.
    #[test]
    fn enter_calls_on_enter_and_is_consumed() {
        let (mut tree, root) = tree_with_root();
        let called = Rc::new(Cell::new(false));
        let called_handler = Rc::clone(&called);

        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                on_enter: Some(Box::new(move |_tree: &mut WidgetTree| {
                    called_handler.set(true);
                })),
                ..TextFieldOpts::default()
            },
        );
        tree.set_focus(Some(field.widget()));

        assert!(
            tree.invoke_on_key(field.widget(), &key_enter()),
            "Enter debe consumirse"
        );
        assert!(called.get(), "on_enter debe haberse invocado");
    }

    /// 3b. Enter entregado con `text: Some('\n')` (la ruta real de
    ///     Android/winit 0.30, ya normalizada por `keyboard`): dispara
    ///     `on_enter` y NO inserta ningún espacio en el texto.
    #[test]
    fn enter_with_newline_text_calls_on_enter_without_inserting() {
        let (mut tree, root) = tree_with_root();
        let called = Rc::new(Cell::new(0u32));
        let called_handler = Rc::clone(&called);

        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                on_enter: Some(Box::new(move |_tree: &mut WidgetTree| {
                    called_handler.set(called_handler.get() + 1);
                })),
                ..TextFieldOpts::default()
            },
        );
        tree.set_focus(Some(field.widget()));

        let info = KeyInfo {
            key: EngineKey::Enter,
            text: Some('\n'),
            modifiers: KeyModifiers::default(),
        };
        assert!(
            tree.invoke_on_key(field.widget(), &info),
            "Enter con text '\\n' debe consumirse"
        );
        assert_eq!(called.get(), 1, "on_enter corre una vez");
        assert_eq!(field.text(), "", "Enter no inserta el salto ni un espacio");
    }

    #[test]
    fn protocol_newline_and_delete_at_start_use_editor_block_handlers() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));

        let enter_calls = Rc::new(Cell::new(0));
        let enter_sink = Rc::clone(&enter_calls);
        field.set_on_enter_intercept(Some(Box::new(move |_tree, snapshot| {
            assert_eq!(snapshot.text, "");
            assert_eq!(snapshot.caret, 0);
            assert_eq!(snapshot.selection, None);
            enter_sink.set(enter_sink.get() + 1);
            true
        })));
        let active = active_session(&tree);
        assert_eq!(
            tree.apply_text_input(&command(
                active,
                1,
                TextInputOp::CommitText {
                    text: "\n".to_string(),
                },
                shadow("\n", Utf16Selection::new(1, 1), None),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(enter_calls.get(), 1);
        assert_eq!(field.text(), "", "Enter consumido no agrega un salto");

        let backspace_calls = Rc::new(Cell::new(0));
        let backspace_sink = Rc::clone(&backspace_calls);
        field.set_on_backspace_at_start(Some(Box::new(move |_tree, snapshot| {
            assert_eq!(snapshot.text, "");
            assert_eq!(snapshot.caret, 0);
            assert_eq!(snapshot.selection, None);
            backspace_sink.set(backspace_sink.get() + 1);
        })));
        assert_eq!(
            tree.apply_text_input(&command(
                active,
                2,
                TextInputOp::DeleteSurrounding {
                    before: 1,
                    after: 0,
                    code_points: false,
                },
                shadow("", Utf16Selection::new(0, 0), None),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(backspace_calls.get(), 1);
        assert_eq!(field.text(), "", "Backspace en cero no cambia el texto");
    }

    #[test]
    fn protocol_soft_enter_bypasses_filter_and_rejects_divergent_shadow() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Digits,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let enter_calls = Rc::new(Cell::new(0));
        let enter_sink = Rc::clone(&enter_calls);
        field.set_on_enter_intercept(Some(Box::new(move |_tree, snapshot| {
            assert_eq!(snapshot.text, "");
            enter_sink.set(enter_sink.get() + 1);
            true
        })));
        let active = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&command(
                active,
                1,
                TextInputOp::CommitText {
                    text: "\n".to_string(),
                },
                shadow("\n", Utf16Selection::new(1, 1), None),
            )),
            Disposition::Applied {
                text_changed: false,
                ..
            }
        ));
        assert_eq!(enter_calls.get(), 1);
        assert_eq!(field.text(), "");

        assert_eq!(
            tree.apply_text_input(&command(
                active,
                2,
                TextInputOp::CommitText {
                    text: "\n".to_string(),
                },
                shadow("divergente", Utf16Selection::new(10, 10), None),
            )),
            Disposition::ResyncRequired
        );
        assert_eq!(enter_calls.get(), 1, "shadow inválido no llama al handler");
    }

    #[test]
    fn protocol_terminal_newline_filters_prefix_then_dispatches_enter() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Digits,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let enters = Rc::new(RefCell::new(Vec::<(String, usize)>::new()));
        let enter_sink = Rc::clone(&enters);
        field.set_on_enter_intercept(Some(Box::new(move |_tree, snapshot| {
            enter_sink
                .borrow_mut()
                .push((snapshot.text.clone(), snapshot.caret));
            true
        })));

        assert_eq!(
            tree.apply_text_input(&command(
                active_session(&tree),
                1,
                TextInputOp::CommitText {
                    text: "a12\r\n".to_string(),
                },
                shadow("a12\r\n", Utf16Selection::new(5, 5), None),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(*enters.borrow(), vec![("12".to_string(), 2)]);
        assert_eq!(field.text(), "12", "el salto final no es texto single-line");
    }

    /// 4. Foco y blur corren los handlers de sincronización sin pánico.
    #[test]
    fn focus_and_blur_do_not_panic() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());

        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.focused(), Some(field.widget()));

        tree.set_focus(None);
        assert_eq!(tree.focused(), None);
    }

    /// 4b. El foco del campo pide el IME (`ime_active`) vía los handlers de
    ///     foco/blur, y el blur lo apaga. Es el eslabón que faltaba para que
    ///     `App::sync_ime_state` llame a `set_ime_allowed(true)` en Android.
    #[test]
    fn focus_activates_ime_and_blur_clears_it() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());

        assert_eq!(tree.ime_active(), None, "sin foco no se pide el IME");

        // `set_focus` dispara el handler on_focus, que marca el flag.
        tree.set_focus(Some(field.widget()));
        assert_eq!(
            tree.ime_active(),
            Some(field.widget()),
            "el foco debe activar el IME del campo"
        );
        // Y la condición que consume el motor (foco == ime_active).
        assert_eq!(tree.ime_active(), tree.focused());

        // Soltar el foco corre el blur, que lo apaga.
        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None, "el blur apaga el IME");

        // Al volver a enfocar se reactiva.
        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));

        // Mover el foco a otro widget también lo apaga (blur del viejo antes
        // del focus del nuevo).
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        tree.set_focus(Some(other));
        assert_eq!(
            tree.ime_active(),
            None,
            "mover el foco fuera del campo apaga su IME"
        );
    }

    /// 4c. `set_enabled(false)` es la política Disabled: libera el foco (solo
    ///     si es este campo), apaga el IME, el key Internal no edita ni
    ///     consume y el blur corre una vez. Rehabilitar restaura la política
    ///     pero NO re-enfoca; la edición vuelve si se invoca la tecla.
    #[test]
    fn enabled_false_blocks_ime_and_key_without_touching_blur() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let blur_calls = Rc::new(Cell::new(0_u32));
        let blur_sink = Rc::clone(&blur_calls);
        tree.set_on_blur(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                blur_sink.set(blur_sink.get() + 1);
            }),
        );

        tree.set_focus(Some(field.widget()));
        assert_eq!(
            tree.ime_active(),
            Some(field.widget()),
            "habilitado: el foco pide IME"
        );

        field.set_enabled(&mut tree, false);
        assert_eq!(
            tree.focused(),
            None,
            "set_enabled(false) libera el foco del propio campo"
        );
        assert_eq!(
            tree.ime_active(),
            None,
            "deshabilitar apaga la intención de IME"
        );
        assert_eq!(
            tree.focus_policy(field.widget()),
            FocusPolicy::NONE,
            "Disabled deja la política en NONE"
        );
        assert_eq!(blur_calls.get(), 1, "el blur corre una sola vez");
        assert!(
            !tree.invoke_on_key(field.widget(), &key_char('a')),
            "deshabilitado: la tecla no se consume"
        );
        assert_eq!(field.text(), "", "deshabilitado: la tecla no edita");

        // Rehabilitar restaura la política pero NO re-enfoca.
        field.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(field.widget()),
            FocusPolicy::ALL,
            "re-enable restaura ALL"
        );
        assert_eq!(tree.focused(), None, "re-enable NO re-enfoca");
        assert_eq!(tree.ime_active(), None, "re-enable sin foco no pide IME");
        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert_eq!(field.text(), "a", "re-enable devuelve la edición");
    }

    /// 5. `cmd+a` selecciona todo el texto mediante `apply_key`.
    #[test]
    fn cmd_a_selects_all() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(field.widget()));

        for ch in "Ana".chars() {
            assert!(
                tree.invoke_on_key(field.widget(), &key_char(ch)),
                "el carácter '{ch}' debe consumirse"
            );
        }

        assert!(
            tree.invoke_on_key(field.widget(), &key_cmd('a')),
            "cmd+a debe consumirse"
        );
        let state = field.state();
        assert_eq!(state.borrow().selection(), Some((0, 3)));
    }

    /// 6. Tabla de la fase de parpadeo: visible en la primera mitad de cada
    ///    periodo de 1060 ms y oculto en la segunda.
    #[test]
    fn blink_phase_table() {
        assert!(TextField::blink_phase(0));
        assert!(TextField::blink_phase(529));
        assert!(!TextField::blink_phase(530));
        assert!(!TextField::blink_phase(1059));
        assert!(TextField::blink_phase(1060));
        assert!(TextField::blink_phase(1589));
        assert!(!TextField::blink_phase(1590));
    }

    /// 7. `handle_ime_event` solo actúa con el campo enfocado.
    #[test]
    fn ime_event_requires_focus() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        // Sin foco: el commit se ignora y el texto no cambia.
        assert!(!field.handle_ime_event(&mut tree, &ImeEvent::Commit("ñ".to_string())));
        assert_eq!(field.text(), "");

        tree.set_focus(Some(field.widget()));
        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("ñ".to_string())));
        assert_eq!(field.text(), "ñ");
    }

    /// 8. Preedit no toca el texto; commit lo inserta y limpia; disabled lo
    ///    descarta.
    #[test]
    fn ime_preedit_commit_and_disabled() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(field.widget()));

        assert!(field.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: Some((0, 2)),
            }
        ));
        assert_eq!(field.text(), "", "el preedit NO entra en el texto");
        {
            let state = field.state();
            let preedit = state.borrow();
            assert_eq!(preedit.preedit().map(|p| p.text.as_str()), Some("ñ"));
        }

        // Un segundo evento Disabled descarta la composición sin insertar.
        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Disabled));
        assert_eq!(field.text(), "");
        assert!(field.state().borrow().preedit().is_none());

        // Y un commit posterior inserta el texto confirmado.
        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("ña".to_string())));
        assert_eq!(field.text(), "ña");
        assert!(field.state().borrow().preedit().is_none());
    }

    /// 9. `set_caret_visible(false)` oculta el caret y un `sync_visuals`
    ///    posterior lo restaura con foco (sin pánico).
    #[test]
    fn set_caret_visible_toggles_without_panic() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(field.widget()));

        field.set_caret_visible(&mut tree, false);
        field.set_caret_visible(&mut tree, true);
        field.sync_visuals(&mut tree);
    }

    /// 10. El click CON POSICIÓN coloca el caret en el punto pulsado (el
    ///     layout del engine computa en CPU) y, sin layout, DEGRADA al
    ///     comportamiento v1 (caret al final) sin pánico.
    #[test]
    fn click_positions_caret() {
        let (mut tree, root) = tree_with_root();
        let opts = TextFieldOpts::default();
        let font_size = opts.font_size;
        let padding = opts.horizontal_padding;
        let field = TextField::new(&mut tree, root, opts);
        tree.set_focus(Some(field.widget()));
        {
            let state = field.state();
            state.borrow_mut().insert_str("abcdef");
        }
        field.sync_visuals(&mut tree);

        let vp = taffy::Size {
            width: 400.0,
            height: 300.0,
        };
        assert!(tree.compute_layout(root, vp), "el layout debe computar");

        // x local del borde del caret del índice 3 con el MISMO shaping que
        // usa el campo; luego se pasa a x de ventana sumando el origen del
        // contenedor y el padding izquierdo.
        let style = TextStyle {
            font_size,
            family: None,
            weight: None,
        };
        let layout = tree.text_system_mut().layout_text("abcdef", &style, None);
        // Punto medio de la celda del char 3: entre los bordes de caret 2 y 3.
        // Evita la igualdad EXACTA con un borde (redondeo f32 ambiguo).
        let local_x = (layout.caret_x(2) + layout.caret_x(3)) * 0.5;
        let origin = tree
            .layout(field.widget())
            .expect("layout del contenedor")
            .location;
        let window_x = origin.x + padding + local_x;

        tree.invoke_on_click_at(field.widget(), [window_x, 10.0]);
        assert_eq!(
            field.state().borrow().cursor(),
            3,
            "el click dentro de la celda del char 3 mueve el cursor al índice 3"
        );
        // Y en la primera celda el cursor va al índice 1 (no al 0).
        let first_x = (layout.caret_x(0) + layout.caret_x(1)) * 0.5;
        tree.invoke_on_click_at(field.widget(), [origin.x + padding + first_x, 10.0]);
        assert_eq!(field.state().borrow().cursor(), 1);

        // Un click a la derecha del último glifo cae al final.
        tree.invoke_on_click_at(field.widget(), [window_x + 10_000.0, 10.0]);
        assert_eq!(field.state().borrow().cursor(), 6);

        // Degradación documentada: sin layout computado no hay origen
        // absoluto y el caret va al final (no pánico).
        let (mut fresh, fresh_root) = tree_with_root();
        let fresh_field = TextField::new(&mut fresh, fresh_root, TextFieldOpts::default());
        {
            let state = fresh_field.state();
            state.borrow_mut().insert_str("hola");
        }
        fresh.invoke_on_click_at(fresh_field.widget(), [50.0, 10.0]);
        assert_eq!(
            fresh_field.state().borrow().cursor(),
            4,
            "sin layout el click degrada al final del texto"
        );
    }

    /// 10b. Tocar el MISMO campo ya enfocado registra una nueva petición de
    ///      IME (serial) sin la transición de foco y sin tocar el texto.
    #[test]
    fn click_same_field_requests_ime_again_without_changing_text() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        {
            let state = field.state();
            state.borrow_mut().insert_str("hola");
        }
        field.sync_visuals(&mut tree);
        let text_before = field.text();

        // Sin layout: el caret degrada, pero la petición de IME sí cuenta.
        let serial = tree.ime_request_serial();
        tree.invoke_on_click_at(field.widget(), [50.0, 10.0]);
        assert_eq!(tree.ime_request_serial(), serial + 1);
        assert_eq!(
            field.text(),
            text_before,
            "el click no edita el texto ni dispara on_change"
        );

        // Segundo toque en el mismo editor: otra petición.
        tree.invoke_on_click_at(field.widget(), [50.0, 10.0]);
        assert_eq!(tree.ime_request_serial(), serial + 2);
        assert_eq!(field.text(), text_before);
    }

    /// 11. El snapshot del protocolo es SingleLine, sin acción ni cursor_rect y
    ///     con el preedit CRUDO en el texto de presentación.
    #[test]
    fn text_input_snapshot_is_single_line_with_raw_preedit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));

        {
            let state = field.state();
            let mut state = state.borrow_mut();
            state.insert_str("ab");
            state.set_cursor_at_char(1);
            state.set_composition((1, 1), "XY".to_string(), None);
        }
        field.sync_visuals(&mut tree);

        let snapshot = tree.text_input_snapshot().expect("snapshot válido");
        assert_eq!(snapshot.editor.kind, TextInputKind::SingleLine);
        assert_eq!(snapshot.editor.action, TextInputAction::None);
        assert_eq!(snapshot.editor.cursor_rect, None);
        assert_eq!(
            snapshot.editor.text, "aXYb",
            "presentación con preedit crudo"
        );
        assert_eq!(
            snapshot.editor.composing,
            Some(Utf16Range::new(1, 3)),
            "el span de composición indexa la presentación"
        );
    }

    #[test]
    fn text_input_snapshot_announces_done_and_next_for_enter_policy() {
        let (mut tree, root) = tree_with_root();
        let mut field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        field.set_on_enter(Some(Box::new(|_tree| {})));
        tree.set_focus(Some(field.widget()));

        assert_eq!(
            tree.text_input_snapshot()
                .expect("snapshot con on_enter")
                .editor
                .action,
            TextInputAction::Done
        );

        field.set_text_input_action_with_tree(&mut tree, TextInputAction::Next);
        assert_eq!(
            tree.text_input_snapshot()
                .expect("snapshot con acción Next")
                .editor
                .action,
            TextInputAction::Next
        );
    }

    #[test]
    fn editor_action_done_uses_the_enter_handler_once() {
        let (mut tree, root) = tree_with_root();
        let mut field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        let submits = Rc::new(Cell::new(0));
        let submit_sink = Rc::clone(&submits);
        field.set_on_enter(Some(Box::new(move |_tree| {
            submit_sink.set(submit_sink.get() + 1);
        })));
        tree.set_focus(Some(field.widget()));

        let event = command(
            active_session(&tree),
            1,
            TextInputOp::PerformEditorAction {
                action: TextInputAction::Done,
            },
            shadow("", Utf16Selection::new(0, 0), None),
        );
        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        );
        assert_eq!(submits.get(), 1, "Done despacha el handler una sola vez");
        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::StaleSession,
            "el mismo seq no vuelve a despachar"
        );
        assert_eq!(submits.get(), 1);
    }

    #[test]
    fn editor_action_done_commits_preedit_before_enter_handler() {
        let (mut tree, root) = tree_with_root();
        let mut field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        {
            let state = field.state();
            state.borrow_mut().insert_str("Gboard ");
        }
        field.sync_visuals(&mut tree);

        let state = field.state();
        let order = Rc::new(RefCell::new(Vec::<String>::new()));
        let change_order = Rc::clone(&order);
        field.set_on_change(Some(Box::new(move |text: &str| {
            change_order.borrow_mut().push(format!("on_change:{text}"));
        })));
        let submit_order = Rc::clone(&order);
        field.set_on_enter(Some(Box::new(move |_tree| {
            let text = state.borrow().text().to_owned();
            submit_order.borrow_mut().push(format!("on_submit:{text}"));
        })));
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        let presentation = shadow(
            "Gboard ok",
            Utf16Selection::new(9, 9),
            Some(Utf16Range::new(7, 9)),
        );
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                1,
                TextInputOp::SetComposingText {
                    text: "ok".to_string(),
                },
                presentation.clone(),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert!(order.borrow().is_empty(), "preedit no emite callbacks");

        assert_eq!(
            tree.apply_text_input(&command(
                session,
                2,
                TextInputOp::PerformEditorAction {
                    action: TextInputAction::Done,
                },
                presentation,
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(
            field.state().borrow().text(),
            "Gboard ok",
            "la acción confirma el preedit antes del submit"
        );
        assert!(field.state().borrow().preedit().is_none());
        assert!(!tree.text_input_composing());
        assert_eq!(
            *order.borrow(),
            vec![
                "on_change:Gboard ok".to_string(),
                "on_submit:Gboard ok".to_string(),
            ],
            "primero on_change con el valor final y luego un solo submit"
        );
    }

    #[test]
    fn editor_action_none_fallback_commits_preedit_before_enter_handler() {
        let (mut tree, root) = tree_with_root();
        let mut field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        let state = field.state();
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        let submit_sink = Rc::clone(&submits);
        field.set_on_enter(Some(Box::new(move |_tree| {
            submit_sink
                .borrow_mut()
                .push(state.borrow().text().to_owned());
        })));
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "ok")),
            Disposition::Applied { .. }
        ));
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                2,
                TextInputOp::PerformEditorAction {
                    action: TextInputAction::None,
                },
                shadow("ok", Utf16Selection::new(2, 2), Some(Utf16Range::new(0, 2)),),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );

        assert_eq!(field.state().borrow().text(), "ok");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(*submits.borrow(), vec!["ok".to_string()]);
    }

    #[test]
    fn android_physical_enter_fallback_commits_preedit_snapshots_and_submits_once() {
        let (mut tree, root) = tree_with_root();
        let mut field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));

        let changes = Rc::new(RefCell::new(Vec::<String>::new()));
        let change_sink = Rc::clone(&changes);
        field.set_on_change(Some(Box::new(move |text: &str| {
            change_sink.borrow_mut().push(text.to_owned());
        })));
        let state = field.state();
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        let submit_sink = Rc::clone(&submits);
        field.set_on_enter(Some(Box::new(move |_tree| {
            submit_sink
                .borrow_mut()
                .push(state.borrow().text().to_owned());
        })));

        let session = active_session(&tree);
        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "dos")),
            Disposition::Applied {
                text_changed: false,
                ..
            }
        ));
        assert!(tree.text_input_composing());
        while tree.take_text_input_update().is_some() {}

        assert!(
            field.handle_key_with_enter_preedit_policy(&mut tree, &key_enter(), true,),
            "el Enter físico se consume"
        );
        assert_eq!(field.state().borrow().text(), "dos");
        assert!(field.state().borrow().preedit().is_none());
        assert!(!tree.text_input_composing());
        assert_eq!(*changes.borrow(), vec!["dos".to_owned()]);
        assert_eq!(*submits.borrow(), vec!["dos".to_owned()]);
        assert_eq!(
            tree.text_input_snapshot()
                .expect("sesión Android activa")
                .editor
                .composing,
            None,
            "el snapshot canónico deja de anunciar composición"
        );
        let updates: Vec<_> = std::iter::from_fn(|| tree.take_text_input_update()).collect();
        assert!(
            updates.iter().any(|update| {
                matches!(
                    update,
                    TextInputUpdate::Snapshot(snapshot)
                        if snapshot.editor.text == "dos" && snapshot.editor.composing.is_none()
                ) || matches!(
                    update,
                    TextInputUpdate::SelectionOnly {
                        composing: None,
                        ..
                    }
                )
            }),
            "el fallback encola el estado confirmado en el canal existente: {updates:?}"
        );
    }

    #[test]
    fn desktop_physical_enter_preserves_preedit_and_does_not_submit() {
        let (mut tree, root) = tree_with_root();
        let mut field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        let submits = Rc::new(Cell::new(0));
        let submit_sink = Rc::clone(&submits);
        field.set_on_enter(Some(Box::new(move |_tree| {
            submit_sink.set(submit_sink.get() + 1);
        })));
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);
        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "dos")),
            Disposition::Applied { .. }
        ));

        assert!(field.handle_key(&mut tree, &key_enter()));
        assert_eq!(field.state().borrow().text(), "");
        assert_eq!(
            field
                .state()
                .borrow()
                .preedit()
                .map(|preedit| preedit.text.as_str()),
            Some("dos")
        );
        assert_eq!(submits.get(), 0);
    }

    #[test]
    fn android_physical_enter_clears_preedit_filtered_to_empty_before_submit() {
        let (mut tree, root) = tree_with_root();
        let mut field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Digits,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let changes = Rc::new(Cell::new(0));
        let change_sink = Rc::clone(&changes);
        field.set_on_change(Some(Box::new(move |_text: &str| {
            change_sink.set(change_sink.get() + 1);
        })));
        let state = field.state();
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        let submit_sink = Rc::clone(&submits);
        field.set_on_enter(Some(Box::new(move |_tree| {
            submit_sink
                .borrow_mut()
                .push(state.borrow().text().to_owned());
        })));
        let session = active_session(&tree);
        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "abc")),
            Disposition::Applied { .. }
        ));

        assert!(field.handle_key_with_enter_preedit_policy(&mut tree, &key_enter(), true));
        assert_eq!(field.state().borrow().text(), "");
        assert!(field.state().borrow().preedit().is_none());
        assert!(!tree.text_input_composing());
        assert_eq!(
            changes.get(),
            0,
            "texto filtrado a vacío no cambia el valor"
        );
        assert_eq!(*submits.borrow(), vec![String::new()]);
    }

    /// La ruta física de Android publica esta secuencia desde
    /// `EngineImeView`: FinishComposing y después PerformEditorAction.
    #[test]
    fn android_hardware_enter_finish_then_action_submits_full_text_once() {
        let (mut tree, root) = tree_with_root();
        let mut field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        let changes = Rc::new(Cell::new(0));
        let change_sink = Rc::clone(&changes);
        field.set_on_change(Some(Box::new(move |_text: &str| {
            change_sink.set(change_sink.get() + 1);
        })));
        let state = field.state();
        let submits = Rc::new(RefCell::new(Vec::<String>::new()));
        let submit_sink = Rc::clone(&submits);
        field.set_on_enter(Some(Box::new(move |_tree| {
            submit_sink
                .borrow_mut()
                .push(state.borrow().text().to_owned());
        })));
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "ok")),
            Disposition::Applied { .. }
        ));
        assert_eq!(
            tree.apply_text_input(&finish_event(session, 2, "ok")),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                3,
                TextInputOp::PerformEditorAction {
                    action: TextInputAction::Done,
                },
                shadow("ok", Utf16Selection::new(2, 2), None),
            )),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        );

        assert_eq!(field.state().borrow().text(), "ok");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(changes.get(), 1, "FinishComposing confirma una vez");
        assert_eq!(
            *submits.borrow(),
            vec!["ok".to_string()],
            "la secuencia confirma y entrega el texto completo una sola vez"
        );
    }

    #[test]
    fn editor_action_next_uses_the_enter_handler_to_move_focus() {
        let (mut tree, root) = tree_with_root();
        let mut first = TextField::new(&mut tree, root, TextFieldOpts::default());
        first.attach_text_input(&mut tree);
        let second = TextField::new(&mut tree, root, TextFieldOpts::default());
        second.attach_text_input(&mut tree);
        first.set_on_enter(Some(Box::new(|tree| {
            let tab = KeyInfo {
                key: EngineKey::Tab,
                text: None,
                modifiers: KeyModifiers::default(),
            };
            let _ = crate::keyboard::route_key(tree, &tab);
        })));
        first.set_text_input_action(TextInputAction::Next);
        tree.set_focus(Some(first.widget()));

        let event = command(
            active_session(&tree),
            1,
            TextInputOp::PerformEditorAction {
                action: TextInputAction::Next,
            },
            shadow("", Utf16Selection::new(0, 0), None),
        );
        let _ = tree.apply_text_input(&event);
        assert_eq!(
            tree.focused(),
            Some(second.widget()),
            "la acción IME entra por el handler Enter y navega al siguiente"
        );
    }

    #[test]
    fn editor_action_next_commits_preedit_before_moving_focus() {
        let (mut tree, root) = tree_with_root();
        let mut first = TextField::new(&mut tree, root, TextFieldOpts::default());
        first.attach_text_input(&mut tree);
        let second = TextField::new(&mut tree, root, TextFieldOpts::default());
        second.attach_text_input(&mut tree);
        first.set_on_enter(Some(Box::new(|tree| {
            let tab = KeyInfo {
                key: EngineKey::Tab,
                text: None,
                modifiers: KeyModifiers::default(),
            };
            let _ = crate::keyboard::route_key(tree, &tab);
        })));
        first.set_text_input_action(TextInputAction::Next);
        tree.set_focus(Some(first.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "ok")),
            Disposition::Applied { .. }
        ));
        let result = tree.apply_text_input(&command(
            session,
            2,
            TextInputOp::PerformEditorAction {
                action: TextInputAction::Next,
            },
            shadow("ok", Utf16Selection::new(2, 2), Some(Utf16Range::new(0, 2))),
        ));

        assert!(matches!(
            result,
            Disposition::Applied {
                text_changed: true,
                ..
            }
        ));
        assert_eq!(first.state().borrow().text(), "ok");
        assert!(first.state().borrow().preedit().is_none());
        assert_eq!(tree.focused(), Some(second.widget()));
    }

    #[test]
    fn text_input_snapshot_carries_keyboard_and_live_setter_updates_it() {
        let (mut tree, root) = tree_with_root();
        let opts = TextFieldOpts {
            keyboard: KeyboardType::Email,
            ..TextFieldOpts::default()
        };
        let field = TextField::new(&mut tree, root, opts);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));

        assert_eq!(
            tree.text_input_snapshot()
                .expect("snapshot inicial")
                .editor
                .keyboard,
            KeyboardType::Email,
            "el snapshot toma el teclado de las opts"
        );
        field.set_keyboard_type(&mut tree, KeyboardType::Number);
        assert_eq!(
            tree.text_input_snapshot()
                .expect("snapshot tras setter")
                .editor
                .keyboard,
            KeyboardType::Number,
            "el setter actualiza el snapshot en vivo"
        );
    }

    #[test]
    fn input_filter_digits_rejects_letters_on_typing() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Digits,
                ..TextFieldOpts::default()
            },
        );
        field.handle_key(&mut tree, &key_char('a'));
        field.handle_key(&mut tree, &key_char('1'));
        field.handle_key(&mut tree, &key_char('ñ'));
        field.handle_key(&mut tree, &key_char('2'));
        assert_eq!(field.text(), "12", "solo se conservan dígitos");
    }

    #[test]
    fn input_filter_decimal_accepts_valid_values_and_rejects_invalid() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Decimal,
                ..TextFieldOpts::default()
            },
        );
        field.insert_text(&mut tree, "12.5");
        assert_eq!(field.text(), "12.5");
        field.insert_text(&mut tree, ".");
        assert_eq!(field.text(), "12.5", "segundo separador rechazado");
        field.insert_text(&mut tree, "-");
        assert_eq!(field.text(), "12.5", "'-' no inicial rechazado");

        field.set_value(&mut tree, "");
        field.insert_text(&mut tree, "-3,2");
        assert_eq!(field.text(), "-3,2", "'-' inicial y ',' aceptados");
        field.insert_text(&mut tree, ",");
        assert_eq!(field.text(), "-3,2", "segundo separador rechazado");

        field.set_selection(&mut tree, 0, 4);
        field.insert_text(&mut tree, "a-7.25");
        assert_eq!(field.text(), "-7.25", "reemplazo de selección filtrado");
    }

    /// Tecla que inserta texto con una composición activa: primero se
    /// confirma el preedit (ya está en el buffer del editor Android) y luego
    /// se inserta la tecla en el caret resultante.
    #[test]
    fn key_after_preedit_confirms_composition_then_inserts() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("4");
        field
            .state()
            .borrow_mut()
            .set_composition((1, 1), ".".to_string(), None);
        assert_eq!(field.state().borrow().text(), "4");

        assert!(tree.invoke_on_key(field.widget(), &key_char('4')));

        assert_eq!(field.text(), "4.4");
        assert_eq!(field.state().borrow().cursor(), 3);
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(field.state().borrow().composition_range(), None);
    }

    /// Mismo caso con `InputFilter::Decimal`: el "." del preedit se confirma
    /// y el "4" posterior sigue formando "4.4".
    #[test]
    fn key_after_preedit_confirms_composition_with_decimal_filter() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Decimal,
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str("4");
        field
            .state()
            .borrow_mut()
            .set_composition((1, 1), ".".to_string(), None);

        assert!(tree.invoke_on_key(field.widget(), &key_char('4')));

        assert_eq!(field.text(), "4.4");
        assert!(field.state().borrow().preedit().is_none());
    }

    /// `InputFilter::Digits` descarta el "." del preedit al confirmarlo; la
    /// tecla posterior queda sobre "4" y produce "44" (no "4.4").
    #[test]
    fn key_after_preedit_with_digits_filter_discards_preedit_char() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Digits,
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str("4");
        field
            .state()
            .borrow_mut()
            .set_composition((1, 1), ".".to_string(), None);

        assert!(tree.invoke_on_key(field.widget(), &key_char('4')));

        assert_eq!(field.text(), "44");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(field.state().borrow().composition_range(), None);
    }

    #[test]
    fn input_filter_applies_to_paste() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Digits,
                clipboard: Some(Rc::clone(&clipboard)),
                ..TextFieldOpts::default()
            },
        );
        tree.set_focus(Some(field.widget()));
        if clipboard
            .borrow_mut()
            .set_text("a1b2c3".to_string())
            .is_err()
        {
            return;
        }
        assert!(field.paste(&mut tree));
        assert_eq!(field.text(), "123", "el pegado pasa por el filtro");
    }

    #[test]
    fn input_filter_applies_to_protocol_commit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Digits,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert_eq!(
            tree.apply_text_input(&commit_event(session, 1, "12a3")),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(field.text(), "123", "el commit IME se filtra");
    }

    #[test]
    fn input_filter_derives_effective_keyboard() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                filter: InputFilter::Digits,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));

        assert_eq!(
            tree.text_input_snapshot()
                .expect("snapshot")
                .editor
                .keyboard,
            KeyboardType::Number,
            "Digits deriva a Number"
        );
        field.set_input_filter(&mut tree, InputFilter::Decimal);
        assert_eq!(
            tree.text_input_snapshot()
                .expect("snapshot")
                .editor
                .keyboard,
            KeyboardType::Decimal,
            "Decimal deriva a Decimal"
        );

        let (mut tree2, root2) = tree_with_root();
        let explicit = TextField::new(
            &mut tree2,
            root2,
            TextFieldOpts {
                keyboard: KeyboardType::Phone,
                filter: InputFilter::Digits,
                ..TextFieldOpts::default()
            },
        );
        explicit.attach_text_input(&mut tree2);
        tree2.set_focus(Some(explicit.widget()));
        assert_eq!(
            tree2
                .text_input_snapshot()
                .expect("snapshot")
                .editor
                .keyboard,
            KeyboardType::Phone,
            "un teclado explícito se respeta"
        );
    }

    /// 12. Aplicar composición NO cambia el texto confirmado ni emite
    ///     `on_change`; sí pinta preedit/subrayado y marca composing.
    #[test]
    fn apply_composing_paints_preedit_without_change_or_notification() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert_eq!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );

        assert_eq!(field.text(), "", "el preedit no entra al confirmado");
        assert_eq!(changes.get(), 0, "componer no emite on_change");
        assert!(tree.text_input_composing(), "el árbol ve la composición");
        assert!(underline_visible(&tree, &field), "el subrayado se pinta");
        assert!(
            matches!(
                tree.paint(field.ids.label),
                Paint::Text { content, .. } if content.as_str() == "k"
            ),
            "el label pinta el texto de presentación"
        );
    }

    /// 13. `CommitText` cambia el confirmado y notifica UNA vez; quita el
    ///     subrayado y el flag de composición.
    #[test]
    fn apply_commit_notifies_exactly_once_and_hides_underline() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        assert!(underline_visible(&tree, &field));
        assert_eq!(
            tree.apply_text_input(&commit_event(session, 2, "k")),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );

        assert_eq!(field.text(), "k");
        assert_eq!(changes.get(), 1, "un commit = una notificación");
        assert!(!tree.text_input_composing());
        assert!(
            !underline_visible(&tree, &field),
            "sin preedit no hay subrayado"
        );
    }

    /// 14. `FinishComposing` materializa el preedit una vez y notifica una vez.
    #[test]
    fn apply_finish_composing_materializes_and_notifies_once() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        assert_eq!(
            tree.apply_text_input(&finish_event(session, 2, "k")),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );

        assert_eq!(field.text(), "k", "finish materializa el preedit");
        assert_eq!(changes.get(), 1, "el confirmado cambió una vez");
        assert!(!tree.text_input_composing());
    }

    /// 15. `SetSelection` conserva la dirección inversa y NO emite `on_change`.
    #[test]
    fn apply_reverse_selection_preserves_direction_without_notification() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);
        field.state().borrow_mut().insert_str("abc");
        field.sync_visuals(&mut tree);

        let selection = Utf16Selection::new(3, 1);
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                1,
                TextInputOp::SetSelection { selection },
                shadow("abc", selection, None),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );

        assert_eq!(changes.get(), 0, "seleccionar no emite on_change");
        let snapshot = tree.text_input_snapshot().expect("snapshot válido");
        assert_eq!(
            snapshot.editor.selection, selection,
            "anchor/caret inversos se conservan"
        );
    }

    /// 16. `EndSession` descarta el preedit, refresca visuales y NO notifica ni
    ///     materializa texto confirmado.
    #[test]
    fn end_session_clears_preedit_without_change() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        assert_eq!(
            tree.apply_text_input(&TextInputEvent::EndSession {
                session,
                reason: EndReason::Removed,
            }),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );

        assert_eq!(field.text(), "", "EndSession no materializa el preedit");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(changes.get(), 0, "EndSession no emite on_change");
        assert!(!tree.text_input_composing());
        assert!(!underline_visible(&tree, &field));
        assert!(tree.text_input_session().is_none());
    }

    /// 16b. El protocolo Android rearma el auto-reveal tras `sync_visuals`:
    ///      un CommitText largo deja el caret de presentación visible con el
    ///      `scroll_max` fresco y el hook post-layout se consume una sola vez.
    #[test]
    fn protocol_commit_long_reveals_caret_and_hook_is_one_shot() {
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 80.0,
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&commit_event(session, 1, long)),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        ));
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();

        assert_eq!(field.text(), long);
        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "un commit largo debe mover el viewport hacia el caret"
        );
        let cursor = field.state().borrow().cursor();
        assert!(
            caret_visible(&mut tree, &field, cursor, long),
            "el caret confirmado queda completo dentro del content box"
        );
        assert_eq!(
            tree.post_layout_hook_count(),
            0,
            "el hook de reveal es de un solo uso"
        );
    }

    /// 16c. Un preedit largo también rearma el reveal; el caret revelado es el
    ///      de PRESENTACIÓN (incluye la composición), no solo el confirmado.
    #[test]
    fn protocol_preedit_reveals_presentation_caret() {
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 80.0,
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, long)),
            Disposition::Applied { repaint: true, .. }
        ));
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();

        assert_eq!(field.text(), "", "el preedit no entra al confirmado");
        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "el preedit largo también revela el caret de presentación"
        );
        assert!(
            caret_visible(&mut tree, &field, long.chars().count(), long),
            "el extremo revelado es el final de la presentación"
        );
        assert_eq!(tree.post_layout_hook_count(), 0);
    }

    /// 16d. Un `SetSelection` redundante al final (`repaint == false`) aun así
    ///      revela el caret fuera de viewport, sin `on_change` ni hook extra.
    #[test]
    fn protocol_set_selection_at_end_reveals_caret() {
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root, field) = long_field(80.0, long);
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let session = active_session(&tree);

        let end = u32::try_from(long.encode_utf16().count()).expect("texto corto");
        let selection = Utf16Selection::new(end, end);
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                1,
                TextInputOp::SetSelection { selection },
                shadow(long, selection, None),
            )),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        );
        // Layout limpio + Applied sin repaint: el reveal se aplica en el acto,
        // sin instalar un hook post-layout innecesario.
        assert_eq!(
            tree.post_layout_hook_count(),
            0,
            "un Applied no-op visible no instala hook con layout limpio"
        );
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();

        assert_eq!(changes.get(), 0, "mover la selección no emite on_change");
        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "el caret al final debe quedar revelado"
        );
        assert!(caret_visible(
            &mut tree,
            &field,
            usize::try_from(end).expect("índice host"),
            long
        ));
        assert_eq!(tree.post_layout_hook_count(), 0);

        // Segundo `SetSelection` idéntico: no hay cambio de offset ni hook; el
        // camino arm/apply es no-op cuando el caret ya está visible.
        let revealed = tree.scroll_offset(field.widget());
        assert!(revealed[0] > 0.0);
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                2,
                TextInputOp::SetSelection { selection },
                shadow(long, selection, None),
            )),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        );
        assert_eq!(
            tree.scroll_offset(field.widget()),
            revealed,
            "un Applied visible no-op no vuelve a mover el viewport"
        );
        assert_eq!(
            tree.post_layout_hook_count(),
            0,
            "con layout limpio el no-op no instala hook"
        );
        assert_eq!(changes.get(), 0);
    }

    /// 16d2. Con un long-press de palabra pendiente (presenter nativo), los
    ///       comandos puramente de estado IME NO desactivan el gesto ni aplican
    ///       su shadow: selección, tiradores y pending sobreviven hasta el
    ///       `Ended`, que abre el ActionMode una sola vez. El snapshot canónico
    ///       se reafirma con el `ack` avanzado y sin bucle.
    #[test]
    fn pending_word_survives_state_only_ime_commands_until_ended() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let (field, point) = protocol_field_with_pending_word(&mut tree, root);
        let changes = change_counter(&field);
        let session = active_session(&tree);
        let word = field.state().borrow().selection();
        assert_eq!(word, Some((0, 3)), "Started selecciona la palabra");
        assert!(
            field
                .touch_selection
                .borrow()
                .pending_long_press()
                .is_some(),
            "pending de palabra"
        );
        assert!(
            field.touch_selection.borrow().handles().is_some(),
            "tiradores creados"
        );

        let collapsed = Utf16Selection::new(7, 7);
        let events = [
            command(
                session,
                1,
                TextInputOp::SetSelection {
                    selection: collapsed,
                },
                shadow("Ana María", collapsed, None),
            ),
            command(
                session,
                2,
                TextInputOp::SetComposingText {
                    text: String::new(),
                },
                shadow("Ana María", collapsed, None),
            ),
            command(
                session,
                3,
                TextInputOp::SetComposingRegion {
                    range: Utf16Range::new(0, 3),
                },
                shadow("Ana María", collapsed, Some(Utf16Range::new(0, 3))),
            ),
            command(
                session,
                4,
                TextInputOp::FinishComposing,
                shadow("Ana María", collapsed, None),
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
                field.state().borrow().selection(),
                word,
                "la selección de palabra no se pisa"
            );
            let selection = field.touch_selection.borrow();
            assert!(selection.pending_long_press().is_some(), "pending intacto");
            assert!(selection.handles().is_some(), "tiradores intactos");
            drop(selection);
            assert_eq!(changes.get(), 0, "no hay on_change");
        }

        let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
        assert_eq!(snapshot.ack_seq, 4, "el ack avanza sin reaplicar");
        assert_eq!(
            snapshot.editor.selection,
            Utf16Selection::new(0, 3),
            "el snapshot reafirma la selección de palabra"
        );
        let duplicate = command(
            session,
            4,
            TextInputOp::FinishComposing,
            shadow("Ana María", collapsed, None),
        );
        assert_eq!(
            tree.apply_text_input(&duplicate),
            Disposition::StaleSession,
            "un seq ya aplicado no reabre bucle"
        );

        long_press(&mut tree, &field, LongPressPhase::Ended, point);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "Ended abre el ActionMode una sola vez"
        );
        assert!(
            field
                .touch_selection
                .borrow()
                .pending_long_press()
                .is_none(),
            "el Ended consume el pending"
        );
    }

    /// 16d3. Un `CommitText` real con pending sigue desactivando la UI táctil
    ///       y aplicando el comando (texto y `on_change` una vez).
    #[test]
    fn pending_word_is_closed_by_real_commit() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let (field, _point) = protocol_field_with_pending_word(&mut tree, root);
        let changes = change_counter(&field);
        let session = active_session(&tree);
        let word = field
            .state()
            .borrow()
            .selection()
            .expect("Started selecciona la palabra");
        let (expected, caret) = {
            let chars: Vec<char> = "Ana María".chars().collect();
            let mut expected = String::new();
            expected.extend(chars[..word.0].iter());
            expected.push('Z');
            expected.extend(chars[word.1..].iter());
            let caret = u32::try_from(word.0 + 1).expect("índice host");
            (expected, caret)
        };

        let event = command(
            session,
            1,
            TextInputOp::CommitText {
                text: "Z".to_string(),
            },
            shadow(&expected, Utf16Selection::new(caret, caret), None),
        );
        assert_eq!(
            tree.apply_text_input(&event),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            },
            "un commit real no se ignora"
        );
        assert_eq!(field.text(), expected);
        assert_eq!(changes.get(), 1, "el commit notifica una vez");
        let selection = field.touch_selection.borrow();
        assert!(selection.pending_long_press().is_none());
        assert!(selection.handles().is_none(), "el gesto se desactivó");
        assert!(!selection.is_active());
        drop(selection);
        assert_eq!(field.state().borrow().selection(), None);
    }

    /// 16d4. Sin pending, `SetSelection` conserva su comportamiento actual: se
    ///       aplica y mueve el caret aunque no haya `on_change`.
    #[test]
    fn set_selection_without_pending_still_applies() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        field.state().borrow_mut().insert_str("abc");
        field.sync_visuals(&mut tree);
        tree.set_focus(Some(field.widget()));
        let changes = change_counter(&field);
        let session = active_session(&tree);

        let selection = Utf16Selection::new(2, 2);
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                1,
                TextInputOp::SetSelection { selection },
                shadow("abc", selection, None),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: false,
            }
        );
        assert_eq!(field.state().borrow().cursor(), 2);
        assert_eq!(field.state().borrow().selection(), None);
        assert_eq!(changes.get(), 0, "mover la selección no notifica");
    }

    /// 16e. Reemplazar una selección completa con un CommitText (la ruta que
    ///      usa un pegado nativo sobre selección) rearma y aplica el reveal.
    #[test]
    fn protocol_replace_selection_with_commit_reveals_caret() {
        let first = "abcdefghijklmnopqrstuvwxyz0123456789";
        let second = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let (mut tree, root, field) = long_field(80.0, first);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let session = active_session(&tree);

        let first_len = u32::try_from(first.encode_utf16().count()).expect("texto corto");
        let selection = Utf16Selection::new(0, first_len);
        assert!(matches!(
            tree.apply_text_input(&command(
                session,
                1,
                TextInputOp::SetSelection { selection },
                shadow(first, selection, None),
            )),
            Disposition::Applied { .. }
        ));
        assert!(matches!(
            tree.apply_text_input(&commit_event(session, 2, second)),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        ));
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();

        assert_eq!(field.text(), second, "el commit reemplaza la selección");
        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "el reemplazo largo revela el caret final"
        );
        let cursor = field.state().borrow().cursor();
        assert!(caret_visible(&mut tree, &field, cursor, second));
        assert_eq!(tree.post_layout_hook_count(), 0);
    }

    /// 16f. Tecleo continuo por commits: cada commit rearma el hook y el
    ///      viewport acompaña al caret sin acumular hooks.
    #[test]
    fn protocol_typing_by_commits_keeps_revealing_caret() {
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 80.0,
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let session = active_session(&tree);

        let mut expected = String::new();
        for (index, ch) in long.chars().enumerate() {
            expected.push(ch);
            let len = u32::try_from(expected.encode_utf16().count()).expect("texto corto");
            let event = command(
                session,
                index as u64 + 1,
                TextInputOp::CommitText {
                    text: ch.to_string(),
                },
                shadow(&expected, Utf16Selection::new(len, len), None),
            );
            assert!(matches!(
                tree.apply_text_input(&event),
                Disposition::Applied {
                    repaint: true,
                    text_changed: true,
                }
            ));
            compute_field_layout(&mut tree, root);
            let _ = tree.run_post_layout_hooks();
            assert_eq!(
                tree.post_layout_hook_count(),
                0,
                "cada commit consume su hook one-shot"
            );
        }

        assert_eq!(field.text(), long);
        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "el tecleo continuo termina revelando el caret final"
        );
        let cursor = field.state().borrow().cursor();
        assert!(caret_visible(&mut tree, &field, cursor, long));
    }

    /// 16g. Un commit corto deja el offset en 0: el reveal no inventa scroll
    ///      cuando todo el texto cabe.
    #[test]
    fn protocol_short_commit_keeps_offset_zero() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 80.0,
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&commit_event(session, 1, "ab")),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        ));
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();

        assert_eq!(field.text(), "ab");
        assert_eq!(
            tree.scroll_offset(field.widget()),
            [0.0, 0.0],
            "un texto que cabe no desplaza el viewport"
        );
        assert_eq!(tree.post_layout_hook_count(), 0);
    }

    /// 17. Un click DENTRO del preedit mueve el cursor del IME por bytes; uno
    ///     FUERA mueve la selección confirmada. Nunca aplica el índice de
    ///     presentación directamente al confirmado.
    #[test]
    fn click_during_composition_moves_ime_cursor_and_confirmed_outside() {
        let (mut tree, root) = tree_with_root();
        let opts = TextFieldOpts::default();
        let font_size = opts.font_size;
        let padding = opts.horizontal_padding;
        let field = TextField::new(&mut tree, root, opts);
        {
            let state = field.state();
            let mut state = state.borrow_mut();
            state.insert_str("ab");
            state.set_cursor_at_char(1);
            state.set_composition((1, 1), "éX".to_string(), None);
        }
        field.sync_visuals(&mut tree);

        let viewport = taffy::Size {
            width: 400.0,
            height: 300.0,
        };
        assert!(tree.compute_layout(root, viewport), "layout del campo");
        let style = TextStyle {
            font_size,
            family: None,
            weight: None,
        };
        let layout = tree.text_system_mut().layout_text("aéXb", &style, None);
        let origin = tree
            .layout(field.widget())
            .expect("layout del contenedor")
            .location;

        // Punto medio de la celda 1→2 de presentación: cae dentro del preedit
        // "éX" y `index_at_x` devuelve 2 de forma estable (sin depender de una
        // frontera exacta de caret).
        let inside_x = (layout.caret_x(1) + layout.caret_x(2)) * 0.5;
        tree.invoke_on_click_at(field.widget(), [origin.x + padding + inside_x, 10.0]);

        {
            let state = field.state();
            let state = state.borrow();
            assert_eq!(
                state.cursor(),
                1,
                "el click dentro del preedit no mueve el caret confirmado"
            );
            assert_eq!(
                state.preedit().and_then(|p| p.cursor),
                Some((2, 2)),
                "el cursor del preedit se expresa en BYTES (é = 2)"
            );
            let composition = state
                .composition_presentation()
                .expect("la composición sigue activa");
            assert_eq!(
                composition.cursor(),
                Some((2, 2)),
                "el cursor IME (visible) se movió al punto pulsado"
            );
        }

        // Muy a la derecha: índice de presentación 4, fuera del preedit.
        tree.invoke_on_click_at(
            field.widget(),
            [origin.x + padding + layout.width() + 100.0, 10.0],
        );

        {
            let state = field.state();
            let state = state.borrow();
            assert_eq!(field.text(), "ab", "el confirmado no cambia");
            assert_eq!(state.cursor(), 2, "fuera del preedit mueve el confirmado");
            assert_eq!(
                state.composition_presentation().and_then(|c| c.cursor()),
                None,
                "el cursor IME se limpia al pulsar fuera del preedit"
            );
        }
    }

    /// 18. La ruta IME legacy se aplica aunque exista una sesión de
    ///     `TextInputRegistration` activa: la autoridad la decide el `App`
    ///     (bridge presente o ausente), nunca este componente por el registro.
    #[test]
    fn legacy_ime_applies_even_with_registration_active() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        assert!(
            tree.text_input_session().is_some(),
            "fixture: el registro abrió una sesión activa"
        );

        assert!(
            field.handle_ime_event(&mut tree, &ImeEvent::Commit("ñ".to_string())),
            "el commit legacy se procesa con registro activo"
        );
        assert_eq!(field.text(), "ñ", "el texto legacy sí se aplicó");
        assert_eq!(changes.get(), 1, "un commit legacy = una notificación");

        assert!(field.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "k".to_string(),
                cursor: Some((0, 1)),
            },
        ));
        assert_eq!(field.text(), "ñ", "el preedit no entra al confirmado");
        assert_eq!(changes.get(), 1, "componer no notifica");

        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("k".to_string())));
        assert_eq!(
            field.text(),
            "ñk",
            "el commit materializa el preedit legacy"
        );
        assert_eq!(changes.get(), 2, "segundo commit legacy: otra notificación");
    }

    /// 19. `set_value` notifica una vez por cambio y limpia la composición.
    #[test]
    fn set_value_notifies_once_and_clears_composition() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        field.set_value(&mut tree, "hola");

        assert_eq!(field.text(), "hola");
        assert_eq!(changes.get(), 1, "set_value notifica exactamente una vez");
        assert!(field.state().borrow().preedit().is_none());
        assert!(!tree.text_input_composing());

        field.set_value(&mut tree, "hola");
        assert_eq!(changes.get(), 1, "mismo valor: sin segunda notificación");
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
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let (slot, first, second) = change_counters();
        let sink = Rc::clone(&slot);
        field.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let sink = Rc::clone(&first);
        let _ = field.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, _value| {
                sink.set(sink.get() + 1);
            }),
        );
        let sink = Rc::clone(&second);
        let _ = field.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, _value| {
                sink.set(sink.get() + 1);
            }),
        );
        tree.set_focus(Some(field.widget()));

        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert_eq!(slot.get(), 1, "slot = 1 edición");
        assert_eq!(first.get(), 1, "primer observer = 1 edición");
        assert_eq!(second.get(), 1, "segundo observer = 1 edición");
    }

    #[test]
    fn change_1d_noop_operations_do_not_notify_and_ime_commit_notifies_once() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let (slot, first, second) = change_counters();
        let sink = Rc::clone(&slot);
        field.set_on_change(Some(Box::new(move |_text: &str| {
            sink.set(sink.get() + 1);
        })));
        let sink = Rc::clone(&first);
        let _ = field.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, _value| {
                sink.set(sink.get() + 1);
            }),
        );
        let sink = Rc::clone(&second);
        let _ = field.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |_tree, _id, _value| {
                sink.set(sink.get() + 1);
            }),
        );
        tree.set_focus(Some(field.widget()));
        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        for counter in [&slot, &first, &second] {
            counter.set(0);
        }

        field.set_value(&mut tree, "a");
        field.set_caret(&mut tree, 0);
        field.set_selection(&mut tree, 0, 1);
        field.set_placeholder(&mut tree, "pista");
        assert!(field.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "k".to_string(),
                cursor: None,
            },
        ));
        field.cancel_composition(&mut tree);
        tree.set_border_color(field.widget(), [1.0, 0.0, 0.0, 1.0]);

        for (name, counter) in [("slot", &slot), ("first", &first), ("second", &second)] {
            assert_eq!(counter.get(), 0, "{name} no notifica en no-ops");
        }

        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("k".to_string())));
        for (name, counter) in [("slot", &slot), ("first", &first), ("second", &second)] {
            assert_eq!(counter.get(), 1, "{name} notifica UNA vez el commit");
        }
    }

    #[test]
    fn change_1d_observer_edits_other_editor_in_order() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let other = TextField::new(&mut tree, root, TextFieldOpts::default());
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = Rc::clone(&log);
        let other_for_listener = other.clone();
        let _ = field.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |tree, _id, value| {
                sink.borrow_mut().push(format!("field:{value}"));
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
        tree.set_focus(Some(field.widget()));

        assert!(tree.invoke_on_key(field.widget(), &key_char('x')));
        assert_eq!(
            *log.borrow(),
            vec!["field:x".to_string(), "other:y".to_string()],
            "el segundo editor se notifica después del evento actual"
        );
    }

    #[test]
    fn change_1d_remove_listener_inside_callback() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let id_slot = Rc::new(Cell::new(None::<ListenerId>));
        let calls = Rc::new(Cell::new(0_u32));
        let id = Rc::clone(&id_slot);
        let sink = Rc::clone(&calls);
        let listener = field.add_change_listener(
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
        tree.set_focus(Some(field.widget()));

        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert_eq!(calls.get(), 1);
        assert!(tree.invoke_on_key(field.widget(), &key_char('b')));
        assert_eq!(calls.get(), 1, "el listener removido no corre otra vez");
    }

    #[test]
    fn change_1d_set_on_change_replaced_inside_callback_applies_next_edit() {
        let (mut tree, root) = tree_with_root();
        let field = Rc::new(TextField::new(&mut tree, root, TextFieldOpts::default()));
        let old = Rc::new(Cell::new(0_u32));
        let new = Rc::new(Cell::new(0_u32));
        let weak = Rc::downgrade(&field);
        let old_sink = Rc::clone(&old);
        let new_sink = Rc::clone(&new);
        field.set_on_change(Some(Box::new(move |_text: &str| {
            old_sink.set(old_sink.get() + 1);
            if let Some(field) = weak.upgrade() {
                let new_sink = Rc::clone(&new_sink);
                field.set_on_change(Some(Box::new(move |_text: &str| {
                    new_sink.set(new_sink.get() + 1);
                })));
            }
        })));
        tree.set_focus(Some(field.widget()));

        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert_eq!(old.get(), 1);
        assert_eq!(new.get(), 0, "el reemplazo no corre en el evento actual");
        assert!(tree.invoke_on_key(field.widget(), &key_char('b')));
        assert_eq!(old.get(), 1, "el callback viejo no vuelve");
        assert_eq!(new.get(), 1, "el nuevo corre en la próxima edición");
    }

    /// Cierre 1D: un listener que modifica su propio editor en cada evento no
    /// bloquea; el drenado se corta en el presupuesto y la edición normal
    /// posterior vuelve a notificarse.
    #[test]
    fn change_cycle_1d_editor_self_change_is_bounded_then_recovers() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let stop = Rc::new(Cell::new(false));
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let field_for_listener = field.clone();
        let sink_stop = Rc::clone(&stop);
        let sink_log = Rc::clone(&log);
        let _ = field.add_change_listener(
            &mut tree,
            ListenerPhase::Observer,
            Box::new(move |tree, _id, value| {
                sink_log.borrow_mut().push(value.to_owned());
                if !sink_stop.get() {
                    field_for_listener.set_value(tree, &format!("{value}x"));
                }
            }),
        );

        field.set_value(&mut tree, "a");

        let diagnostics = tree.change_dispatch_diagnostics();
        assert_eq!(diagnostics.budget_exceeded, 1, "un drenado desbordado");
        assert!(diagnostics.pending > 0, "los diferidos quedan en la cola");

        stop.set(true);
        let mut guard = 0;
        while tree.change_dispatch_diagnostics().pending > 0 {
            assert!(
                tree.drain_pending_changes() <= 1024,
                "cada tanda respeta el presupuesto"
            );
            guard += 1;
            assert!(guard < 8, "la cola debe vaciarse al parar el callback");
        }

        log.borrow_mut().clear();
        field.set_value(&mut tree, "final");
        assert_eq!(
            *log.borrow(),
            vec!["final".to_string()],
            "una edición normal se notifica tras el overflow"
        );
        assert_eq!(tree.change_dispatch_diagnostics().pending, 0);
    }

    /// 20. `set_on_change` puede reemplazarse a sí mismo desde el callback sin
    ///     que el emisor restaure el callback viejo (epoch).
    #[test]
    fn on_change_can_replace_itself_without_restoring_old() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let old_calls = Rc::new(Cell::new(0u32));
        let new_calls = Rc::new(Cell::new(0u32));
        let slot: Weak<ChangeSlot> = Rc::downgrade(&field.on_change);
        {
            let old_calls = Rc::clone(&old_calls);
            let new_calls = Rc::clone(&new_calls);
            field.set_on_change(Some(Box::new(move |_text: &str| {
                old_calls.set(old_calls.get() + 1);
                if let Some(slot) = slot.upgrade() {
                    let new_calls = Rc::clone(&new_calls);
                    slot.set(Some(Box::new(move |_text: &str| {
                        new_calls.set(new_calls.get() + 1);
                    })));
                }
            })));
        }
        tree.set_focus(Some(field.widget()));

        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert_eq!(old_calls.get(), 1, "el callback viejo corrió una vez");

        assert!(tree.invoke_on_key(field.widget(), &key_char('b')));
        assert_eq!(
            old_calls.get(),
            1,
            "el emisor no restauró el callback viejo"
        );
        assert_eq!(new_calls.get(), 1, "el reemplazo explícito sobrevive");
    }

    /// 21. El hook visual corre al FINAL de sync/click/apply, sin préstamo del
    ///     `RefCell`, y una sincronización reentrante no lo reentra.
    #[test]
    fn visual_hook_repaints_after_sync_click_and_protocol_apply() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let id = field.widget();
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(id));
        let session = active_session(&tree);
        assert!(tree.compute_layout(
            root,
            taffy::Size {
                width: 400.0,
                height: 300.0,
            }
        ));

        let marker = [0.11, 0.22, 0.33, 0.44];
        let calls = Rc::new(Cell::new(0u32));
        let entered = Rc::new(Cell::new(false));
        {
            let calls = Rc::clone(&calls);
            let entered = Rc::clone(&entered);
            // Capturas SIN ciclo: la ranura se guarda como `Weak` (si no, el
            // hook se poseería a sí mismo a través de un `TextField`/slot).
            let nested_ids = field.ids;
            let nested_state = Rc::clone(&field.state);
            let nested_visuals = Rc::clone(&field.visuals);
            let nested_pool = Rc::clone(&field.underline_pool);
            let nested_touch = Rc::clone(&field.touch_selection);
            let nested_layout_cache = Rc::clone(&field.layout_cache);
            let nested_blink = Rc::clone(&field.caret_blink);
            let nested_slot = Rc::downgrade(&field.visual_sync);
            field.set_visual_sync_handler(Some(Box::new(move |tree: &mut WidgetTree| {
                calls.set(calls.get() + 1);
                if !entered.replace(true)
                    && let Some(slot) = nested_slot.upgrade()
                {
                    // Reentrada normal: la ranura está tomada, así que esta
                    // sincronización anidada no vuelve a llamar al hook.
                    sync_visuals_impl(
                        tree,
                        &nested_ids,
                        &nested_state,
                        &nested_visuals,
                        &nested_pool,
                        &slot,
                        &nested_touch,
                        &nested_layout_cache,
                        &nested_blink,
                    );
                }
                tree.set_paint(id, Paint::Solid { color: marker });
            })));
        }

        field.sync_visuals(&mut tree);
        assert_eq!(calls.get(), 1);
        assert_eq!(solid_color(&tree, id), marker);

        tree.invoke_on_click_at(id, [10.0, 10.0]);
        assert_eq!(calls.get(), 2);
        assert_eq!(solid_color(&tree, id), marker);

        assert_eq!(
            tree.apply_text_input(&commit_event(session, 1, "z")),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(calls.get(), 3);
        assert_eq!(solid_color(&tree, id), marker);
        assert_eq!(field.text(), "z");
    }

    /// 22. `set_value` cancela el preedit aunque el confirmado vacío se
    ///     reemplace por vacío; publica composing false/snapshot y no notifica.
    #[test]
    fn set_value_empty_clears_preedit_without_notification() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        assert!(field.state().borrow().preedit().is_some());

        field.set_value(&mut tree, "");

        assert_eq!(field.text(), "");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(changes.get(), 0, "confirmado vacío→vacío no notifica");
        assert!(!tree.text_input_composing());
        let snapshot = tree.text_input_snapshot().expect("snapshot válido");
        assert_eq!(snapshot.editor.text, "");
        assert_eq!(snapshot.editor.composing, None);
    }

    /// 23. Blur confirma la composición y notifica una vez.
    #[test]
    fn blur_commits_composition_and_notifies_once() {
        let (mut tree, root) = tree_with_root();
        let opts = TextFieldOpts {
            placeholder: "Escribe".to_string(),
            ..TextFieldOpts::default()
        };
        let field = TextField::new(&mut tree, root, opts);
        let changes = change_counter(&field);
        tree.set_focus(Some(field.widget()));

        assert!(field.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "k".to_string(),
                cursor: Some((0, 1)),
            }
        ));
        assert_eq!(field.text(), "");
        assert!(child_text_visible(&tree, field.widget(), "k"));

        tree.set_focus(None);

        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(field.text(), "k");
        assert_eq!(changes.get(), 1, "blur emite on_change una vez");
        assert!(child_text_visible(&tree, field.widget(), "k"));
        assert!(!child_text_visible(&tree, field.widget(), "Escribe"));

        // `Disabled` tardío sin foco no vuelve a insertar el preedit.
        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Disabled));
        assert_eq!(field.text(), "k");
        assert_eq!(changes.get(), 1);
    }

    #[test]
    fn blur_commits_before_next_widget_click_and_rejects_late_finish() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let old_session = active_session(&tree);
        assert!(matches!(
            tree.apply_text_input(&composing_event(old_session, 1, "Comprar")),
            Disposition::Applied { .. }
        ));

        // Make the action observe the value at the point the click runs.
        let button = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focus_policy(button, FocusPolicy::ALL);
        let observed = Rc::new(RefCell::new(String::new()));
        let observed_in_click = Rc::clone(&observed);
        let state = field.state();
        tree.set_on_click(
            button,
            Box::new(move |_tree, _id| {
                *observed_in_click.borrow_mut() = state.borrow().text().to_owned();
            }),
        );

        tree.set_focus(Some(button));
        tree.invoke_on_click(button);
        assert_eq!(*observed.borrow(), "Comprar");
        assert_eq!(field.text(), "Comprar");

        assert_eq!(
            tree.apply_text_input(&finish_event(old_session, 2, "Comprar")),
            Disposition::StaleSession
        );
        assert_eq!(field.text(), "Comprar", "commit tardío no duplica texto");
    }

    /// 24. Los hijos decorativos no son enfocables desde engine-only: el hit
    ///     sobre el texto resuelve el foco al contenedor.
    #[test]
    fn engine_decorations_are_not_focusable_and_hit_focuses_container() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let id = field.widget();
        let children = tree.children(id).to_vec();
        for child in children {
            assert!(
                !tree.widget_data(child).focusable(),
                "el hijo decorativo {child:?} no debe ser enfocable"
            );
        }
        field.state().borrow_mut().insert_str("abc");
        field.sync_visuals(&mut tree);
        assert!(tree.compute_layout(
            root,
            taffy::Size {
                width: 400.0,
                height: 300.0,
            }
        ));

        let label = field.ids.label;
        let origin = tree.layout(id).expect("layout del contenedor").location;
        let label_layout = tree.layout(label).expect("layout del label");
        let point = [
            origin.x + label_layout.location.x + label_layout.size.width * 0.5,
            origin.y + label_layout.location.y + label_layout.size.height * 0.5,
        ];
        let hit = crate::input::hit_test(&tree, [400.0, 300.0], point).expect("hit sobre el label");
        assert_eq!(hit, label);
        assert_eq!(focus_candidate(&tree, hit), Some(id));

        tree.set_focus(Some(id));
        assert!(tree.invoke_on_key(id, &key_char('z')));
        assert_eq!(field.text(), "abcz");
    }

    /// 25. `set_editable(false)` cancela composición, cierra la sesión y un
    ///     comando tardío queda `StaleSession` sin editar ni `on_change`.
    #[test]
    fn editable_false_protects_protocol_apply() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);
        let id = field.widget();
        let marker = [0.5, 0.4, 0.3, 1.0];
        field.set_visual_sync_handler(Some(Box::new(move |tree: &mut WidgetTree| {
            tree.set_paint(id, Paint::Solid { color: marker });
        })));

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        field.set_editable(&mut tree, false);

        assert_eq!(field.text(), "");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(changes.get(), 0);
        assert!(!tree.text_input_composing());
        assert_eq!(
            tree.text_input_session(),
            None,
            "ReadOnly termina la sesión de texto"
        );
        assert_eq!(tree.text_input_focused(), None);
        assert_eq!(tree.focused(), Some(id), "ReadOnly conserva el foco");
        assert_eq!(solid_color(&tree, id), marker);
        assert_eq!(
            tree.apply_text_input(&commit_event(session, 2, "x")),
            Disposition::StaleSession,
            "sesión cerrada: un comando tardío no edita"
        );
        assert_eq!(field.text(), "");
        assert_eq!(changes.get(), 0);
        assert_eq!(
            solid_color(&tree, id),
            marker,
            "un apply rechazado no pisa el tinte del hook"
        );

        // Volver a editable reabre la sesión; el evento de la vieja sigue
        // siendo stale y la sesión nueva aplica normalmente.
        field.set_editable(&mut tree, true);
        assert_eq!(
            tree.apply_text_input(&commit_event(session, 2, "x")),
            Disposition::StaleSession,
            "la sesión vieja no resucita"
        );
        let reopened = active_session(&tree);
        assert_ne!(reopened, session);
        assert_eq!(
            tree.apply_text_input(&commit_event(reopened, 1, "x")),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert_eq!(field.text(), "x");
        assert_eq!(changes.get(), 1);
    }

    /// 27. Long press real (handler del engine): selecciona la palabra por
    ///     hit-test, enfoca el owner, conserva la intención de IME inactiva del
    ///     fixture y monta menú + tiradores SOLO en los handles. Moved extiende
    ///     desde el ancla y no hay `on_change`.
    #[test]
    fn long_press_selects_word_opens_menu_and_handles_without_change() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        assert_eq!(tree.ime_active(), None, "fixture: IME inactivo");

        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "el gesto enfoca el owner"
        );
        assert_eq!(tree.ime_active(), None, "el gesto conserva el IME inactivo");
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "long press selecciona la palabra UAX bajo el dedo"
        );
        assert_eq!(changes.get(), 0, "seleccionar no emite on_change");
        let handles = field
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores perezosos creados");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(
            tree.touch_drag_ancestor_or_self(handles.start),
            Some(handles.start),
            "solo los handles capturan drag táctil"
        );
        assert!(
            tree.touch_drag_ancestor_or_self(field.widget()).is_none(),
            "el contenedor NO tiene on_touch_drag"
        );
        let menu = field.touch_selection.borrow().menu().expect("menú abierto");
        assert!(tree.contains(menu.root));

        // Moved del mismo gesto: extiende desde el ancla de palabra.
        let x_end = window_x_for_char(&mut tree, &field, "Ana María", 6);
        long_press(&mut tree, &field, LongPressPhase::Moved, [x_end, 10.0]);
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 6)),
            "Moved extiende desde el ancla, no desde el caret de palabra"
        );
        assert_eq!(changes.get(), 0);

        // Ended conserva selección/menú/tiradores.
        long_press(&mut tree, &field, LongPressPhase::Ended, [x_end, 10.0]);
        assert_eq!(field.state().borrow().selection(), Some((0, 6)));
        assert!(field.touch_selection.borrow().menu().is_some());
    }

    /// 27b. Regresión S1: long press en vacío CON clipboard (editable) no
    ///      inventa selección ni tiradores; calcula la máscara y abre un menú
    ///      Paste-only junto al caret, sin encender el IME inactivo.
    #[test]
    fn long_press_empty_with_clipboard_opens_paste_only_menu_without_handles() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: Some(clipboard),
                ..TextFieldOpts::default()
            },
        );
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        long_press(&mut tree, &field, LongPressPhase::Started, [40.0, 10.0]);

        assert_eq!(
            field.state().borrow().selection(),
            None,
            "sin texto la selección permanece vacía (no se inventa rango)"
        );
        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "el gesto enfoca el owner"
        );
        assert_eq!(
            tree.ime_active(),
            None,
            "el menú Paste-only no enciende IME"
        );
        let selection = field.touch_selection.borrow();
        assert!(selection.is_active(), "el menú queda como gesto activo");
        assert!(
            selection.handles().is_none(),
            "sin selección no se crean tiradores"
        );
        let menu = selection.menu().expect("menú Paste-only");
        drop(selection);
        assert!(tree.contains(menu.root));
        assert!(menu.items[0].is_none(), "Copy ausente sin selección");
        assert!(menu.items[1].is_none(), "Cut ausente sin selección");
        assert!(menu.items[2].is_some(), "Paste presente con clipboard");
        assert!(menu.items[3].is_none(), "SelectAll ausente sin texto");
        assert_eq!(changes.get(), 0, "abrir el menú no emite on_change");
    }

    /// 27c. Sin clipboard la máscara queda vacía aunque el campo sea editable:
    ///      el gesto solo enfoca y conserva la intención inactiva de IME, sin
    ///      menú, tiradores ni rango.
    #[test]
    fn long_press_empty_without_clipboard_opens_no_menu() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        long_press(&mut tree, &field, LongPressPhase::Started, [40.0, 10.0]);

        assert!(field.state().borrow().selection().is_none());
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), None);
        let selection = field.touch_selection.borrow();
        assert!(!selection.is_active(), "máscara vacía no abre gesto");
        assert!(selection.menu().is_none());
        assert!(selection.handles().is_none());
        assert!(selection.watcher().is_none());
        drop(selection);
        assert_eq!(tree.post_layout_hook_count(), 0);
        assert_eq!(changes.get(), 0);
    }

    /// 27d. Disabled no abre gesto/menú; ReadOnly SÍ selecciona la palabra,
    ///      enfoca sin IME y no emite `on_change`.
    #[test]
    fn long_press_read_only_opens_no_menu_or_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);

        // Disabled: no-op total.
        field.set_enabled(&mut tree, false);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        assert_eq!(tree.focused(), None, "disabled no enfoca");
        assert_eq!(tree.ime_active(), None);
        assert!(field.state().borrow().selection().is_none());
        assert!(!field.touch_selection.borrow().is_active());
        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(field.touch_selection.borrow().handles().is_none());
        assert_eq!(changes.get(), 0);

        // ReadOnly: selecciona la palabra y abre el gesto sin IME.
        field.set_enabled(&mut tree, true);
        field.set_editable(&mut tree, false);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "read-only enfoca en el gesto"
        );
        assert_eq!(tree.ime_active(), None, "read-only no pide IME");
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "read-only selecciona la palabra"
        );
        let selection = field.touch_selection.borrow();
        assert!(selection.is_active());
        assert!(selection.menu().is_some());
        assert!(selection.handles().is_some());
        drop(selection);
        assert_eq!(changes.get(), 0, "seleccionar no emite on_change");
    }

    /// 27e. Con presenter nativo instalado, el vacío+clipboard prepara el
    ///      gesto en `Started` SIN mostrar el ActionMode y el `Ended` solicita
    ///      la sesión una sola vez con máscara Paste-only; NO monta
    ///      menú/tiradores custom, el IME sigue apagado y la selección
    ///      permanece vacía.
    #[test]
    fn native_long_press_empty_with_clipboard_requests_paste_only_presenter() {
        let guard = install_fake(FakeShowMode::Echo);
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: Some(clipboard),
                ..TextFieldOpts::default()
            },
        );
        compute_field_layout(&mut tree, root);

        long_press(&mut tree, &field, LongPressPhase::Started, [40.0, 10.0]);

        assert_eq!(
            guard.fake().borrow().shows.len(),
            0,
            "D1: el Started no muestra el ActionMode"
        );
        {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "el gesto queda preparado");
            assert!(
                selection.native_token().is_none(),
                "sin show no hay sesión nativa"
            );
            assert!(
                selection.pending_long_press().is_some(),
                "el Started captura el pending D1"
            );
            assert!(selection.handles().is_none());
        }

        long_press(&mut tree, &field, LongPressPhase::Ended, [40.0, 10.0]);

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 1, "el presenter nativo se solicita una vez");
        assert!(shows[0].mask.contains(SelectionAction::Paste));
        assert!(!shows[0].mask.contains(SelectionAction::Copy));
        assert!(!shows[0].mask.contains(SelectionAction::Cut));
        assert!(!shows[0].mask.contains(SelectionAction::SelectAll));
        assert!(field.state().borrow().selection().is_none());
        assert_eq!(tree.ime_active(), None);
        let selection = field.touch_selection.borrow();
        assert_eq!(selection.native_token(), Some(shows[0].token));
        assert!(
            selection.menu().is_none(),
            "con presenter no se monta menú custom"
        );
        assert!(selection.handles().is_none());
        assert!(
            selection.pending_long_press().is_none(),
            "el Ended consume el pending"
        );
        drop(selection);
        assert_eq!(tree.children(root).len(), 2, "contenedor + watcher");
    }

    /// 27f. Si el presenter no puede mostrar, el fallback custom del vacío+
    ///      clipboard (en el `Ended` diferido) conserva la semántica
    ///      Paste-only (sin tiradores).
    #[test]
    fn native_unavailable_empty_clipboard_falls_back_to_paste_only_engine_menu() {
        let _guard = install_fake(FakeShowMode::Unavailable);
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: Some(clipboard),
                ..TextFieldOpts::default()
            },
        );
        compute_field_layout(&mut tree, root);

        long_press(&mut tree, &field, LongPressPhase::Started, [40.0, 10.0]);
        assert!(
            field.touch_selection.borrow().menu().is_none(),
            "D1: el Started no abre el ActionMode"
        );
        long_press(&mut tree, &field, LongPressPhase::Ended, [40.0, 10.0]);

        assert!(field.state().borrow().selection().is_none());
        assert_eq!(tree.ime_active(), None);
        let selection = field.touch_selection.borrow();
        assert!(
            selection.native_token().is_none(),
            "fallback sin sesión nativa"
        );
        assert!(selection.handles().is_none(), "fallback sin tiradores");
        let menu = selection.menu().expect("menú engine Paste-only");
        drop(selection);
        assert!(menu.items[2].is_some(), "Paste presente");
        assert!(menu.items[0].is_none());
        assert!(menu.items[1].is_none());
        assert!(menu.items[3].is_none());
    }

    /// 27g. Con texto la ruta no cambia: el long press sigue seleccionando la
    ///      palabra, adjuntando tiradores y abriendo el menú completo (con
    ///      Paste si hay clipboard).
    #[test]
    fn long_press_non_empty_still_selects_word_and_offers_paste() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: Some(clipboard),
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert_eq!(tree.ime_active(), None);
        let selection = field.touch_selection.borrow();
        assert!(selection.handles().is_some(), "con selección hay tiradores");
        let menu = selection.menu().expect("menú abierto");
        drop(selection);
        assert!(menu.items[0].is_some(), "Copy presente");
        assert!(menu.items[1].is_some(), "Cut presente");
        assert!(menu.items[2].is_some(), "Paste presente con clipboard");
        assert!(menu.items[3].is_some(), "SelectAll presente");
        assert_eq!(changes.get(), 0);
    }

    /// 27h. Long press conserva una intención de IME YA encendida tanto con
    ///      texto (rango/menú/tiradores) como con vacío+clipboard (Paste-only
    ///      sin rango ni tiradores).
    #[test]
    fn long_press_with_active_ime_preserves_intent_for_text_and_empty() {
        // Texto: selección de palabra + menú + tiradores.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            tree.set_focus(Some(field.widget()));
            assert_eq!(tree.ime_active(), Some(field.widget()));

            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

            assert_eq!(tree.ime_active(), Some(field.widget()));
            assert_eq!(field.state().borrow().selection(), Some((0, 3)));
            let selection = field.touch_selection.borrow();
            assert!(selection.handles().is_some(), "selección con tiradores");
            assert!(selection.menu().is_some(), "menú completo abierto");
        }
        // Vacío + clipboard: menú Paste-only, sin rango ni tiradores.
        {
            let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
                return;
            };
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(
                &mut tree,
                root,
                TextFieldOpts {
                    clipboard: Some(clipboard),
                    ..TextFieldOpts::default()
                },
            );
            compute_field_layout(&mut tree, root);
            tree.set_focus(Some(field.widget()));
            assert_eq!(tree.ime_active(), Some(field.widget()));

            long_press(&mut tree, &field, LongPressPhase::Started, [40.0, 10.0]);

            assert_eq!(tree.ime_active(), Some(field.widget()));
            assert!(field.state().borrow().selection().is_none());
            let selection = field.touch_selection.borrow();
            assert!(selection.handles().is_none(), "Paste-only sin tiradores");
            let menu = selection.menu().expect("menú Paste-only");
            drop(selection);
            assert!(menu.items[2].is_some(), "Paste presente");
            assert!(menu.items[0].is_none());
        }
    }

    /// 27i. Presenter nativo (diferido a `Ended`) y su fallback engine
    ///      conservan la intención de IME activa: ni el show ni la apertura
    ///      custom la reescriben.
    #[test]
    fn native_and_fallback_long_press_preserve_active_ime_intent() {
        // Presenter nativo mostrado (el show ocurre en `Ended`).
        {
            let _guard = install_fake(FakeShowMode::Echo);
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            tree.set_focus(Some(field.widget()));
            assert_eq!(tree.ime_active(), Some(field.widget()));

            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            assert_eq!(tree.ime_active(), Some(field.widget()));
            assert!(field.touch_selection.borrow().native_token().is_none());
            long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);

            assert_eq!(tree.ime_active(), Some(field.widget()));
            assert!(field.touch_selection.borrow().native_token().is_some());
            assert!(field.touch_selection.borrow().menu().is_none());
        }
        // Presenter no disponible: fallback engine Paste/menú completo.
        {
            let _guard = install_fake(FakeShowMode::Unavailable);
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            tree.set_focus(Some(field.widget()));

            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);

            assert_eq!(tree.ime_active(), Some(field.widget()));
            assert!(field.touch_selection.borrow().native_token().is_none());
            assert!(field.touch_selection.borrow().menu().is_some());
        }
    }

    /// 27j. Action y Dismiss del presenter nativo preservan la intención de IME
    ///      activa exacta.
    #[test]
    fn native_action_and_dismiss_preserve_active_ime_intent() {
        // Action (Copy no muta texto).
        {
            let guard = install_fake(FakeShowMode::Echo);
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            tree.set_focus(Some(field.widget()));
            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);
            let token = field
                .touch_selection
                .borrow()
                .native_token()
                .expect("sesión nativa");

            guard
                .fake()
                .borrow_mut()
                .events
                .push_back(SelectionMenuEvent::Action {
                    token,
                    action: SelectionAction::Copy,
                });
            assert!(poll_platform_selection_menu(&mut tree));

            assert_eq!(tree.ime_active(), Some(field.widget()));
            assert_eq!(field.text(), "Ana María", "Copy no edita");
            assert!(field.touch_selection.borrow().menu().is_none());
            assert!(field.touch_selection.borrow().handles().is_none());
        }
        // Dismiss sin acción.
        {
            let guard = install_fake(FakeShowMode::Echo);
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            tree.set_focus(Some(field.widget()));
            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);
            let token = field
                .touch_selection
                .borrow()
                .native_token()
                .expect("sesión nativa");

            guard
                .fake()
                .borrow_mut()
                .events
                .push_back(SelectionMenuEvent::Dismiss { token });
            assert!(poll_platform_selection_menu(&mut tree));

            assert_eq!(tree.ime_active(), Some(field.widget()));
            assert!(field.touch_selection.borrow().menu().is_none());
            assert!(field.touch_selection.borrow().handles().is_none());
        }
    }

    /// 27k. Long press JUNTO al caret colapsado: NO selecciona palabra, NO
    ///      inventa ancla ni tiradores y conserva el caret/`None`. La máscara
    ///      colapsada sin clipboard ofrece solo SelectAll, sin hardcodear.
    #[test]
    fn long_press_near_collapsed_caret_preserves_cursor_and_offers_select_all() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_cursor_at_char(3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let point = caret_window_point(&mut tree, &field);

        long_press(&mut tree, &field, LongPressPhase::Started, point);

        assert_eq!(
            field.state().borrow().cursor(),
            3,
            "el press junto al caret no lo mueve"
        );
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "no se selecciona palabra ni se inventa rango"
        );
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), None);
        let selection = field.touch_selection.borrow();
        assert!(
            selection.handles().is_none(),
            "sin rango no se adjuntan tiradores"
        );
        let menu = selection.menu().expect("menú del caret colapsado");
        drop(selection);
        assert!(menu.items[0].is_none(), "Copy ausente sin selección");
        assert!(menu.items[1].is_none(), "Cut ausente sin selección");
        assert!(menu.items[2].is_none(), "Paste ausente sin clipboard");
        assert!(menu.items[3].is_some(), "SelectAll presente con texto");
        assert_eq!(changes.get(), 0, "abrir el menú no emite on_change");
    }

    /// 27l. Junto al caret con clipboard e IME encendido: la máscara actual
    ///      ofrece Paste+SelectAll, no hay tiradores y la acción conserva la
    ///      intención de IME EXACTA.
    #[test]
    fn long_press_near_caret_with_clipboard_preserves_ime_for_action() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: Some(clipboard),
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_cursor_at_char(3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        let changes = change_counter(&field);
        let point = caret_window_point(&mut tree, &field);

        long_press(&mut tree, &field, LongPressPhase::Started, point);

        assert_eq!(
            field.state().borrow().cursor(),
            3,
            "el caret se conserva exacto"
        );
        assert_eq!(field.state().borrow().selection(), None);
        assert_eq!(tree.ime_active(), Some(field.widget()));
        let selection = field.touch_selection.borrow();
        assert!(selection.handles().is_none());
        let menu = selection.menu().expect("menú");
        drop(selection);
        assert!(menu.items[0].is_none(), "Copy ausente sin selección");
        assert!(menu.items[1].is_none(), "Cut ausente sin selección");
        assert!(menu.items[2].is_some(), "Paste presente con clipboard");
        assert!(menu.items[3].is_some(), "SelectAll presente con texto");

        tree.invoke_on_click(menu.items[3].expect("SelectAll"));
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 9)),
            "SelectAll opera sobre todo el texto"
        );
        assert_eq!(
            tree.ime_active(),
            Some(field.widget()),
            "la acción conserva la intención de IME exacta"
        );
        assert_eq!(changes.get(), 0, "SelectAll no cambia el texto");
    }

    /// 27m. Texto de UNA palabra: junto al caret conserva cursor/`None` sin
    ///      tiradores; lejos del caret mantiene la selección de palabra y los
    ///      tiradores preexistentes.
    #[test]
    fn long_press_near_vs_far_on_single_word_text() {
        // Near: caret al final de la única palabra; el press nace sobre él.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let point = caret_window_point(&mut tree, &field);

            long_press(&mut tree, &field, LongPressPhase::Started, point);

            assert_eq!(field.state().borrow().cursor(), 3);
            assert_eq!(field.state().borrow().selection(), None);
            assert!(field.touch_selection.borrow().handles().is_none());
            assert!(field.touch_selection.borrow().menu().is_some());
        }
        // Far: press dentro de la palabra, lejos del caret final.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let x = window_x_for_char(&mut tree, &field, "Ana", 1);

            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

            assert_eq!(
                field.state().borrow().selection(),
                Some((0, 3)),
                "lejos del caret sigue seleccionando la palabra"
            );
            assert!(
                field.touch_selection.borrow().handles().is_some(),
                "la selección de palabra conserva sus tiradores"
            );
            assert!(field.touch_selection.borrow().menu().is_some());
        }
    }

    /// 27n. Long press en la MITAD DERECHA de la última letra seguida de coma:
    ///      la celda bajo el dedo manda y selecciona la palabra, no el separador
    ///      posterior (la frontera de caret de `index_at_x`).
    #[test]
    fn long_press_right_half_of_last_letter_selects_word_not_separator() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("hola,");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        // Char 3 = 'a', con la coma en 4. El punto cae al 75 % de la celda.
        let x = window_x_for_cell_fraction(&mut tree, &field, "hola,", 3, 0.75);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 4)),
            "la mitad derecha de la 'a' selecciona 'hola', no la coma"
        );
        assert_eq!(
            field.state().borrow().selected_str(),
            Some("hola"),
            "nunca se selecciona el separador posterior"
        );
        let handles = field
            .touch_selection
            .borrow()
            .handles()
            .expect("la palabra crea tiradores");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
    }

    /// 27o. Última palabra con el caret al final: un long press SOBRE la
    ///      palabra crea selección y dos tiradores aunque el punto esté dentro
    ///      del slop de 8 px del caret. La conducta colapsada queda para el
    ///      espacio/padding y para la banda del caret SIN palabra (ver
    ///      27k/27p/27p2); el rect exacto del caret ya no suprime la palabra
    ///      (ver 27p3).
    #[test]
    fn long_press_on_word_with_caret_at_end_selects_word_and_two_handles() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        assert_eq!(field.state().borrow().cursor(), 9, "caret al final");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        // Char 8 = última 'a' de "María", a ~1/4 de su ancho del caret final.
        let x = window_x_for_cell_fraction(&mut tree, &field, "Ana María", 8, 0.75);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(
            field.state().borrow().selection(),
            Some((4, 9)),
            "sobre una palabra gana la selección aunque esté cerca del caret"
        );
        assert_eq!(field.state().borrow().selected_str(), Some("María"));
        let selection = field.touch_selection.borrow();
        let handles = selection.handles().expect("se crean tiradores");
        drop(selection);
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(
            handles.touch_start.is_some() && handles.touch_end.is_some(),
            "cada tirador tiene su caja táctil de 48"
        );
    }

    /// 27p. Long press en el PADDING derecho dentro del slop del caret (sin
    ///      celda de texto bajo el dedo): conserva la conducta colapsada.
    #[test]
    fn long_press_on_padding_near_caret_stays_collapsed() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let layout = field_text_layout(&mut tree, &field, "Ana");
        let origin = tree
            .layout(field.ids.container)
            .expect("layout del contenedor")
            .location;
        // 4 px a la derecha del final del texto: padding puro, pero a <= 8 px
        // del rect del caret (que ocupa 2 px desde `width`).
        let x = origin.x + field.visuals.horizontal_padding.get() + layout.width() + 4.0;
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(field.state().borrow().cursor(), 3, "no mueve el caret");
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "padding junto al caret no inventa selección"
        );
        assert!(
            field.touch_selection.borrow().handles().is_none(),
            "sin rango no hay tiradores"
        );
        assert!(field.touch_selection.borrow().menu().is_some());
    }

    /// 27p2. Padding FUERA del texto y LEJOS del caret (izquierda y derecha):
    ///       con layout presente no cae en la palabra del cursor. Se elige la
    ///       conducta colapsada (`OutsideText`), conservando caret y sin
    ///       tiradores.
    #[test]
    fn long_press_on_padding_far_from_caret_stays_collapsed() {
        // Padding izquierdo.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let origin = tree
                .layout(field.ids.container)
                .expect("layout del contenedor")
                .location;
            let cursor_before = field.state().borrow().cursor();
            let x = origin.x + 2.0;

            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

            assert_eq!(field.state().borrow().cursor(), cursor_before);
            assert_eq!(
                field.state().borrow().selection(),
                None,
                "padding izquierdo no selecciona la palabra del cursor"
            );
            assert!(field.touch_selection.borrow().handles().is_none());
            assert!(field.touch_selection.borrow().menu().is_some());
        }
        // Padding derecho, más allá del slop del caret final.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let layout = field_text_layout(&mut tree, &field, "Ana María");
            let origin = tree
                .layout(field.ids.container)
                .expect("layout del contenedor")
                .location;
            let cursor_before = field.state().borrow().cursor();
            let x = origin.x + field.visuals.horizontal_padding.get() + layout.width() + 40.0;

            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

            assert_eq!(field.state().borrow().cursor(), cursor_before);
            assert_eq!(
                field.state().borrow().selection(),
                None,
                "padding derecho no selecciona la palabra del cursor"
            );
            assert!(field.touch_selection.borrow().handles().is_none());
            assert!(field.touch_selection.borrow().menu().is_some());
        }
    }

    /// 27p3. El rect EXACTO del caret NO suprime la palabra: en long press
    ///       táctil la palabra bajo el dedo gana. Pulsar el centro de la barra
    ///       sobre "Ana" selecciona "Ana".
    #[test]
    fn long_press_on_exact_caret_over_word_selects_word() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_cursor_at_char(2);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let point = caret_window_point(&mut tree, &field);

        long_press(&mut tree, &field, LongPressPhase::Started, point);

        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "la palabra bajo el caret gana al rect exacto del caret"
        );
        assert_eq!(field.state().borrow().selected_str(), Some("Ana"));
        let selection = field.touch_selection.borrow();
        let handles = selection.handles().expect("tiradores de la palabra");
        assert!(handles.touch_start.is_some() && handles.touch_end.is_some());
    }

    // ------------------------------------------------------------------
    // W2/DT-04: doble tap táctil reutiliza el pipeline de long press
    // ------------------------------------------------------------------

    /// DT-04.1: el handler INSTALADO selecciona la palabra, enfoca el owner y
    /// abre menú + tiradores con el pipeline existente, sin `on_change`.
    #[test]
    fn double_tap_selects_word_opens_menu_and_handles() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        assert_eq!(tree.ime_active(), None, "fixture: IME inactivo");
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);

        double_tap(&mut tree, &field, [x, 10.0]);

        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "el doble tap selecciona la palabra bajo el dedo"
        );
        assert_eq!(field.state().borrow().selected_str(), Some("Ana"));
        assert_eq!(tree.focused(), Some(field.widget()), "enfoca el owner");
        assert_eq!(tree.ime_active(), None, "conserva la intención inactiva");
        assert_eq!(changes.get(), 0, "seleccionar no emite on_change");
        let handles = field
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores creados");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        let menu = field.touch_selection.borrow().menu().expect("menú abierto");
        assert!(tree.contains(menu.root));
        assert!(
            tree.touch_drag_ancestor_or_self(field.widget()).is_none(),
            "el contenedor conserva pan/tap: solo los handles capturan drag"
        );
    }

    /// DT-04.1b: con presenter nativo el `Started` difiere y el `end`
    /// inmediato muestra el ActionMode UNA vez, sin pending ni menú custom.
    #[test]
    fn double_tap_native_presenter_shows_once_and_consumes_pending() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);

        double_tap(&mut tree, &field, [x, 10.0]);

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 1, "un doble tap = un único show");
        assert_eq!(shows[0].owner, field.widget());
        let selection = field.touch_selection.borrow();
        assert!(
            selection.pending_long_press().is_none(),
            "el end inmediato consume el pending nativo"
        );
        assert_eq!(selection.native_token(), Some(shows[0].token));
        assert!(selection.handles().is_some());
        assert!(selection.menu().is_none(), "sin menú custom con presenter");
        drop(selection);
        assert!(!selection_gesture_pending(&tree));
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
    }

    /// DT-04.2: preedit intersectante → commit UNA vez, palabra completa,
    /// `composing = None` y un único snapshot canónico.
    #[test]
    fn double_tap_commits_intersecting_preedit_once() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        {
            let mut state = field.state.borrow_mut();
            state.insert_str("jo");
            state.set_composition((2, 2), "se".to_string(), None);
        }
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        while tree.take_text_input_update().is_some() {}

        // Press sobre la 'e' del preedit "se" (presentación "jose", char 3).
        let x = window_x_for_cell_fraction(&mut tree, &field, "jose", 3, 0.5);
        double_tap(&mut tree, &field, [x, 10.0]);

        assert_eq!(field.text(), "jose", "el commit materializa el preedit");
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 4)),
            "selecciona la palabra completa (prefijo + preedit)"
        );
        assert_eq!(field.state().borrow().selected_str(), Some("jose"));
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(changes.get(), 1, "un commit = una notificación");
        assert!(!tree.text_input_composing());
        let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
        assert_eq!(snapshot.editor.text, "jose");
        assert_eq!(snapshot.editor.selection, Utf16Selection::new(0, 4));
        assert_eq!(snapshot.editor.composing, None);

        let updates: Vec<_> = std::iter::from_fn(|| tree.take_text_input_update()).collect();
        assert_eq!(updates.len(), 1, "un único snapshot tras confirmar");
        assert!(matches!(
            &updates[0],
            TextInputUpdate::Snapshot(snapshot)
                if snapshot.editor.composing.is_none()
                    && snapshot.editor.selection == Utf16Selection::new(0, 4)
        ));
    }

    /// DT-04.3: preedit de OTRA palabra no se materializa: se conserva el
    /// `clear` vigente y `on_change` no corre (sin cambio de texto).
    #[test]
    fn double_tap_on_non_intersecting_word_clears_preedit_without_change() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        {
            let mut state = field.state.borrow_mut();
            state.insert_str("hola ");
            state.set_composition((5, 5), "adios".to_string(), None);
        }
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        // Presentación "hola adios": press en la 'o' de "hola" (char 1), fuera
        // del rango presentacional del preedit (5..10).
        let x = window_x_for_cell_fraction(&mut tree, &field, "hola adios", 1, 0.5);
        double_tap(&mut tree, &field, [x, 10.0]);

        assert_eq!(field.text(), "hola ", "el preedit ajeno no se materializa");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(field.state().borrow().selection(), Some((0, 4)));
        assert_eq!(field.state().borrow().selected_str(), Some("hola"));
        assert_eq!(changes.get(), 0, "un clear no emite on_change");
    }

    /// DT-04.4: preserva foco e intención de IME EXACTA (apagada y encendida)
    /// aunque el gesto enfoque el owner y abra menú/tiradores.
    #[test]
    fn double_tap_preserves_focus_and_ime_intent() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);

        tree.set_focus(Some(field.widget()));
        tree.set_ime_active(field.widget(), false);
        assert_eq!(tree.ime_active(), None, "intención apagada con foco");

        double_tap(&mut tree, &field, [x, 10.0]);
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), None, "apagada sigue apagada");

        tree.set_ime_active(field.widget(), true);
        assert_eq!(tree.ime_active(), Some(field.widget()));

        double_tap(&mut tree, &field, [x, 10.0]);
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(
            tree.ime_active(),
            Some(field.widget()),
            "encendida sigue encendida"
        );
    }

    /// DT-04.5: Disabled es no-op seguro: no selecciona, no enfoca, no abre
    /// menú/tiradores ni notifica. ReadOnly sí selecciona la palabra.
    #[test]
    fn double_tap_disabled_is_noop() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);

        field.set_enabled(&mut tree, false);
        double_tap(&mut tree, &field, [x, 10.0]);

        assert!(field.state().borrow().selection().is_none());
        assert!(!field.touch_selection.borrow().is_active());
        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(field.touch_selection.borrow().handles().is_none());
        assert_eq!(tree.focused(), None, "disabled no roba foco");
        assert_eq!(tree.ime_active(), None);
        assert_eq!(changes.get(), 0);

        // ReadOnly: el doble tap selecciona la palabra y no emite on_change.
        field.set_enabled(&mut tree, true);
        field.set_editable(&mut tree, false);
        double_tap(&mut tree, &field, [x, 10.0]);

        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "read-only selecciona la palabra"
        );
        assert_eq!(tree.ime_active(), None, "read-only no pide IME");
        assert_eq!(changes.get(), 0);
    }

    /// DT-04.6: padding y separador producen EXACTAMENTE el mismo resultado
    /// que el long press (mismo pipeline); no se inventa selección.
    #[test]
    fn double_tap_padding_and_separator_match_long_press() {
        let text = "Ana, María";
        let build = || {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str(text);
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            (tree, field)
        };

        // Separador: el long press selecciona el grafema de la coma.
        {
            let (mut lp_tree, lp_field) = build();
            let x = window_x_for_cell_fraction(&mut lp_tree, &lp_field, text, 3, 0.5);
            long_press(&mut lp_tree, &lp_field, LongPressPhase::Started, [x, 10.0]);
            let lp = touch_outcome(&lp_tree, &lp_field);

            let (mut dt_tree, dt_field) = build();
            let x = window_x_for_cell_fraction(&mut dt_tree, &dt_field, text, 3, 0.5);
            double_tap(&mut dt_tree, &dt_field, [x, 10.0]);
            let dt = touch_outcome(&dt_tree, &dt_field);

            assert_eq!(dt, lp, "separador: paridad exacta con long press");
            assert_eq!(dt.0, Some((3, 4)), "la coma selecciona su grafema");
            assert!(dt.1 && dt.2, "menú y tiradores como el long press");
        }

        // Padding: la rama colapsada no inventa rango ni tiradores.
        {
            let (mut lp_tree, lp_field) = build();
            let origin = lp_tree.layout(lp_field.widget()).expect("layout").location;
            let point = [origin.x + 1.0, 10.0];
            long_press(&mut lp_tree, &lp_field, LongPressPhase::Started, point);
            let lp = touch_outcome(&lp_tree, &lp_field);

            let (mut dt_tree, dt_field) = build();
            let origin = dt_tree.layout(dt_field.widget()).expect("layout").location;
            let point = [origin.x + 1.0, 10.0];
            double_tap(&mut dt_tree, &dt_field, point);
            let dt = touch_outcome(&dt_tree, &dt_field);

            assert_eq!(dt, lp, "padding: paridad exacta con long press");
            assert_eq!(dt.0, None, "el padding no selecciona la palabra del cursor");
            assert!(!dt.2, "el padding no crea tiradores");
        }
    }

    /// DT-04.7: la instalación es ADITIVA: click-at y long press conservan sus
    /// efectos (caret y selección de palabra) sin ser reemplazados.
    #[test]
    fn double_tap_installation_keeps_click_and_long_press_handlers() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_cursor_at_char(6);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let x_click = window_x_for_char(&mut tree, &field, "Ana María", 1);
        let click_target = tree
            .click_ancestor_or_self(field.ids.label)
            .expect("el click del label resuelve a su ancestro");
        assert_eq!(click_target, field.widget());
        tree.invoke_on_click_at(click_target, [x_click, 10.0]);
        assert_eq!(
            field.state().borrow().cursor(),
            1,
            "el click con posición sigue moviendo el caret"
        );

        let x_word = window_x_for_char(&mut tree, &field, "Ana María", 5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_word, 10.0]);
        assert_eq!(
            field.state().borrow().selection(),
            Some((4, 9)),
            "el long press sigue seleccionando su palabra"
        );
        assert!(field.touch_selection.borrow().menu().is_some());
        assert!(field.touch_selection.borrow().handles().is_some());
    }

    /// DT-04.8: id removido: el handler directo es no-op seguro (`contains`) y
    /// la API de invocación no paniquea con el id obsoleto.
    #[test]
    fn double_tap_removed_widget_is_noop_without_panic() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        let info = DoubleTapInfo {
            position: [x, 10.0],
            target: field.ids.label,
        };

        tree.remove(field.widget());
        assert!(!tree.contains(field.widget()));

        field.handle_double_tap(&mut tree, &info);
        tree.invoke_on_double_tap(field.widget(), &info);

        assert!(field.state().borrow().selection().is_none());
        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(field.touch_selection.borrow().handles().is_none());
    }

    /// DT-04.9 (E2E): dos taps REALES de `InputState` dentro de la ventana
    /// (300 ms / 24 px) disparan el doble tap DESPUÉS de ambos clicks. No se
    /// invoca ningún handler a mano: el log público de click prueba el orden y
    /// la selección/menú finales prueban que el doble tap corrió al final.
    #[test]
    fn real_input_double_tap_fires_after_both_clicks_and_selects_word() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        // El campo NO instala `on_click` (solo `on_click_at`), así que este
        // observador es aditivo y no reemplaza ninguna ruta del editor.
        let order: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let order_log = Rc::clone(&order);
        tree.set_on_click(
            field.widget(),
            Box::new(move |_tree, _id| order_log.borrow_mut().push("click")),
        );

        let x = f64::from(window_x_for_char(&mut tree, &field, "Ana María", 1));
        let now = Instant::now();
        let mut input = InputState::new();
        let tap = |input: &mut InputState, tree: &mut WidgetTree, id: u64, at: Instant| {
            input.handle_window_event_at(
                tree,
                VIEWPORT,
                &touch(TouchPhase::Started, id, x, 10.0),
                1.0,
                at,
            );
            input.handle_window_event_at(
                tree,
                VIEWPORT,
                &touch(TouchPhase::Ended, id, x, 10.0),
                1.0,
                at,
            );
        };

        tap(&mut input, &mut tree, 1, now);
        assert_eq!(*order.borrow(), vec!["click"], "un tap = un click");
        assert!(
            field.state().borrow().selection().is_none(),
            "un solo tap no selecciona palabra"
        );

        // Gestos con `Touch.id` distinto: el id no participa del emparejamiento.
        // 150 ms y 0 px quedan dentro de 300 ms / 24 px.
        tap(&mut input, &mut tree, 2, now + DOUBLE_TAP_MAX_DELAY / 2);

        assert_eq!(
            *order.borrow(),
            vec!["click", "click"],
            "ambos clicks se disparan ANTES del doble tap"
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "el doble tap selecciona la palabra DESPUÉS de los clicks"
        );
        assert_eq!(field.state().borrow().selected_str(), Some("Ana"));
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(
            tree.ime_active(),
            Some(field.widget()),
            "el gesto conserva la intención de IME que pidió el tap"
        );
        assert_eq!(changes.get(), 0, "seleccionar no emite on_change");
        let handles = field
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores del doble tap");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        let menu = field.touch_selection.borrow().menu().expect("menú abierto");
        assert!(tree.contains(menu.root));
    }

    /// 27q. La caja táctil amplía el hit-test a ~48 sin tocar el círculo visual
    ///      de 18; un press en su zona superior inicia el drag del extremo.
    #[test]
    fn touch_target_expands_to_48_and_starts_drag_while_visual_stays_18() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        // Palabra larga y NO anclada al padding: los caret de start/end quedan
        // separados > 2 * 48 px, así que ambos pads conservan su tamaño
        // completo. El caso de selección corta (pads divididos y < 48) lo
        // cubre `short_selection_splits_touch_targets_and_both_ends_remain_reachable`.
        let text = "aaaa bbbbbbbbbbbbbbbb";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_cell_fraction(&mut tree, &field, text, 5, 0.5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        compute_field_layout(&mut tree, root);

        let handles = field.touch_selection.borrow().handles().expect("handles");
        let touch_start = handles.touch_start.expect("touch start");
        let touch_end = handles.touch_end.expect("touch end");
        for (label, visual) in [("start", handles.start), ("end", handles.end)] {
            let style = tree.style(visual).clone();
            assert_eq!(
                style.size.width,
                length(HANDLE_SIZE),
                "{label}: ancho visual"
            );
            assert_eq!(
                style.size.height,
                length(HANDLE_SIZE),
                "{label}: alto visual"
            );
        }
        for (label, touch) in [("start", touch_start), ("end", touch_end)] {
            let style = tree.style(touch).clone();
            assert_eq!(
                style.size.width,
                length(HANDLE_TOUCH_TARGET),
                "{label}: ancho táctil"
            );
            assert_eq!(
                style.size.height,
                length(HANDLE_TOUCH_TARGET),
                "{label}: alto táctil"
            );
            assert!(
                matches!(tree.paint(touch), Paint::None),
                "{label}: sin paint"
            );
        }

        // Punto en la franja superior de la caja del extremo (fuera del
        // círculo visual, que empieza 15 px más abajo): debe resolver a la caja
        // táctil y arrancar el drag de End.
        let container = tree.layout(field.ids.container).expect("contenedor");
        let pad = tree.layout(touch_end).expect("layout de la caja táctil");
        let point = [
            container.location.x + pad.location.x + pad.size.width * 0.5
                - tree.scroll_offset(field.ids.container)[0],
            container.location.y + pad.location.y + 4.0,
        ];
        assert_eq!(
            crate::input::hit_test(&tree, VIEWPORT, point),
            Some(touch_end),
            "la zona ampliada es hittable y resuelve a la caja táctil"
        );
        tree.invoke_on_touch_drag(touch_end, &drag_info(DragPhase::Started, point));
        assert_eq!(
            field.touch_selection.borrow().dragging(),
            Some(HandleKind::End),
            "el drag del extremo arranca desde la caja expandida"
        );
    }

    /// 27r. Selección de un solo grafema: las cajas táctiles se dividen en
    ///      zonas positivas sin solaparse y AMBOS extremos siguen alcanzables.
    ///      El pad de start se acota al content box (`min_left = padding`); se
    ///      sondea el centro estricto de cada rect (no `x + 4`, que puede caer
    ///      en el borde compartido) y se comprueba content box, hit y drag.
    #[test]
    fn short_selection_splits_touch_targets_and_both_ends_remain_reachable() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("a b");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_cell_fraction(&mut tree, &field, "a b", 0, 0.5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        assert_eq!(field.state().borrow().selection(), Some((0, 1)));
        compute_field_layout(&mut tree, root);

        let handles = field.touch_selection.borrow().handles().expect("handles");
        let touch_start = handles.touch_start.expect("touch start");
        let touch_end = handles.touch_end.expect("touch end");
        let start = tree.layout(touch_start).expect("layout start");
        let end = tree.layout(touch_end).expect("layout end");
        assert!(
            start.location.x + start.size.width <= end.location.x + 1.5,
            "selección corta: las cajas no se solapan (start={start:?}, end={end:?})"
        );
        assert!(
            start.size.width > 0.0 && start.size.width <= HANDLE_TOUCH_TARGET,
            "start: ancho positivo y acotado al máximo táctil (start={start:?})"
        );
        assert!(
            end.size.width > 0.0 && end.size.width <= HANDLE_TOUCH_TARGET,
            "end: ancho positivo y acotado al máximo táctil (end={end:?})"
        );
        assert_eq!(start.size.height, HANDLE_TOUCH_TARGET);
        assert_eq!(end.size.height, HANDLE_TOUCH_TARGET);

        let container = tree.layout(field.ids.container).expect("contenedor");
        let padding = field.visuals.horizontal_padding.get();
        let content_left = container.location.x + padding;
        let content_right = container.location.x + container.size.width - padding;
        // El pad de start se acota al content box (`min_left = padding`): su
        // borde izquierdo no cruza el padding aunque el caret 0 quede a 0 px.
        assert!(
            start.location.x >= padding - 0.5,
            "start no invade el padding izquierdo (start={start:?})"
        );
        assert!(
            start.location.x + start.size.width <= container.size.width - padding + 0.5,
            "start cabe en el content box (start={start:?}, container={container:?})"
        );
        assert!(
            end.location.x + end.size.width <= container.size.width + 0.5,
            "end respeta el límite derecho de los pads (end={end:?})"
        );
        // Solo los CÍRCULOS escapan del clip; los pads no deben capturar toques
        // fuera del viewport del owner.
        for (label, pad) in [("start", touch_start), ("end", touch_end)] {
            assert!(
                !tree.widget_data(pad).scroll_clip_escape(),
                "{label}: el pad táctil no escapa del clip (solo el círculo)"
            );
        }
        for (label, circle) in [("start", handles.start), ("end", handles.end)] {
            assert!(
                tree.widget_data(circle).scroll_clip_escape(),
                "{label}: el círculo visual sí escapa del clip"
            );
        }

        let scroll = tree.scroll_offset(field.ids.container)[0];
        // Sondas en el CENTRO horizontal ESTRICTO de cada rect resultante. Con
        // la selección corta el split deja pads estrechos y un offset fijo
        // (p. ej. `start.x + 4`) puede coincidir con el borde compartido; el
        // centro garantiza el interior de la zona de cada pad.
        let start_local_x = start.location.x + start.size.width * 0.5;
        let end_local_x = end.location.x + end.size.width * 0.5;
        let start_point = [
            container.location.x + start_local_x - scroll,
            container.location.y + start.location.y + 4.0,
        ];
        let end_point = [
            container.location.x + end_local_x - scroll,
            container.location.y + end.location.y + 4.0,
        ];
        assert!(
            start_point[0] >= content_left && start_point[0] <= content_right,
            "el hit de start cae en content box visible \
             (point={start_point:?}, content=[{content_left}, {content_right}])"
        );
        assert!(
            end_point[0] >= content_left && end_point[0] <= content_right,
            "el hit de end cae en content box visible \
             (point={end_point:?}, content=[{content_left}, {content_right}])"
        );
        assert_eq!(
            crate::input::hit_test(&tree, VIEWPORT, start_point),
            Some(touch_start)
        );
        assert_eq!(
            crate::input::hit_test(&tree, VIEWPORT, end_point),
            Some(touch_end)
        );
        tree.invoke_on_touch_drag(touch_start, &drag_info(DragPhase::Started, start_point));
        assert_eq!(
            field.touch_selection.borrow().dragging(),
            Some(HandleKind::Start),
            "el extremo start sigue siendo arrastrable en selecciones cortas"
        );
    }

    /// 27s. Las cajas táctiles son hijos ABSOLUTOS: aparecer al seleccionar no
    ///      puede inflar `scroll_max` más allá del overflow natural del texto.
    ///      Con texto que YA desborda, el máximo debe quedar idéntico antes y
    ///      después de crear los 18 visuales + las cajas de 48.
    #[test]
    fn touch_target_pads_do_not_increase_scroll_extent() {
        let text = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root, field) = long_field(80.0, text);
        compute_field_layout(&mut tree, root);
        let before = tree.scroll_max(field.widget());
        assert!(
            before[0] > 0.0,
            "texto largo produce overflow horizontal real"
        );

        let x = window_x_for_cell_fraction(&mut tree, &field, text, 1, 0.5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        assert!(
            field.touch_selection.borrow().handles().is_some(),
            "la palabra selecciona y crea tiradores + cajas táctiles"
        );
        compute_field_layout(&mut tree, root);

        assert_eq!(
            tree.scroll_max(field.widget()),
            before,
            "las cajas out-of-flow no amplían la extensión scrolleable"
        );
        assert_eq!(tree.scroll_max(field.widget())[1], 0.0, "eje Y enmascarado");
    }

    /// 28. Con `InputState` REAL: 499 ms no activan; 500 ms activan el gesto,
    ///     enfocan y conservan la intención de IME inactiva sin tocar
    ///     `on_change`.
    #[test]
    fn real_input_long_press_deadline_is_500ms() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        let now = Instant::now();
        let mut input = InputState::new();
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Started, 1, f64::from(x), 10.0),
            1.0,
            now,
        );
        // 499 ms: todavía no hay long press ni foco/IME.
        input.poll_touch_long_press(&mut tree, now + Duration::from_millis(499));
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.ime_active(), None);
        assert!(field.state().borrow().selection().is_none());
        assert!(field.touch_selection.borrow().menu().is_none());

        // 500 ms exactos: Started una vez.
        input.poll_touch_long_press(&mut tree, now + LONG_PRESS_DELAY);
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), None);
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert!(field.touch_selection.borrow().menu().is_some());
        assert_eq!(changes.get(), 0);
    }

    /// 29. Un PAN ordinario (> 8 px antes del deadline) no roba foco, IME ni
    ///     caret: el long press se cancela y el tap final no se confirma.
    #[test]
    fn real_input_pan_over_slop_cancels_long_press_without_focus_caret_or_ime() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let x = window_x_for_char(&mut tree, &field, "Ana", 1);
        let caret_before = field.state().borrow().cursor();
        let now = Instant::now();
        let mut input = InputState::new();
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Started, 1, f64::from(x), 10.0),
            1.0,
            now,
        );
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Moved, 1, f64::from(x) + 9.0, 10.0),
            1.0,
            now + Duration::from_millis(100),
        );
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Ended, 1, f64::from(x) + 9.0, 10.0),
            1.0,
            now + Duration::from_millis(100),
        );

        assert_eq!(tree.focused(), None, "un pan no enfoca");
        assert_eq!(tree.ime_active(), None, "un pan no abre el teclado");
        assert_eq!(
            field.state().borrow().cursor(),
            caret_before,
            "un pan no mueve el caret"
        );
        assert!(field.state().borrow().selection().is_none());
        assert!(field.touch_selection.borrow().menu().is_none());
    }

    /// 30. Un segundo dedo cancela el gesto: elimina menú/tiradores y
    ///     deselecciona (base inexistente), sin `on_change`.
    #[test]
    fn second_finger_cancels_touch_selection_cleanly() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        let now = Instant::now();
        let mut input = InputState::new();
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Started, 1, f64::from(x), 10.0),
            1.0,
            now,
        );
        input.poll_touch_long_press(&mut tree, now + LONG_PRESS_DELAY);
        assert!(field.touch_selection.borrow().is_active());

        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Started, 2, f64::from(x) + 4.0, 10.0),
            1.0,
            now + Duration::from_millis(600),
        );

        assert!(!field.touch_selection.borrow().is_active());
        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(field.touch_selection.borrow().handles().is_none());
        assert!(
            field.state().borrow().selection().is_none(),
            "Cancelled sin base deselecciona"
        );
        assert_eq!(changes.get(), 0);
    }

    /// 31. Acciones del menú por la MISMA ruta de `handle_key`: Copy/SelectAll
    ///     no emiten `on_change`; Cut cambia una vez. Las acciones conservan la
    ///     intención de IME inactiva del fixture. Paste sin clipboard se enruta
    ///     y se consume sin leer ni editar.
    #[test]
    fn menu_actions_route_through_handle_key_with_expected_change_counts() {
        // Copy.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let changes = change_counter(&field);
            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            let items = field.touch_selection.borrow().menu().expect("menú").items;
            tree.invoke_on_click(items[0].expect("Copy"));

            assert_eq!(field.text(), "Ana María", "Copy no edita");
            assert_eq!(changes.get(), 0, "Copy no emite on_change");
            assert!(field.touch_selection.borrow().menu().is_none());
            assert!(field.touch_selection.borrow().handles().is_none());
            assert_eq!(
                tree.ime_active(),
                None,
                "la acción conserva el IME inactivo"
            );
        }

        // Cut.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let changes = change_counter(&field);
            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            let items = field.touch_selection.borrow().menu().expect("menú").items;
            tree.invoke_on_click(items[1].expect("Cut"));

            assert_eq!(field.text(), " María", "Cut borra la selección");
            assert_eq!(changes.get(), 1, "Cut notifica exactamente una vez");
            assert_eq!(tree.ime_active(), None);
        }

        // SelectAll.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let changes = change_counter(&field);
            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            let items = field.touch_selection.borrow().menu().expect("menú").items;
            tree.invoke_on_click(items[3].expect("SelectAll"));

            assert_eq!(field.state().borrow().selection(), Some((0, 9)));
            assert_eq!(changes.get(), 0, "SelectAll no cambia el texto");
            assert_eq!(tree.ime_active(), None);
        }

        // Paste con clipboard None: la máscara lo oculta (no hay item).
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let changes = change_counter(&field);
            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            let menu = field.touch_selection.borrow().menu().expect("menú");
            assert!(
                menu.items[2].is_none(),
                "sin clipboard Paste no tiene item ni label"
            );
            assert!(
                !tree
                    .children(menu.root)
                    .iter()
                    .any(|item| menu_item_label(&tree, *item) == "Pegar"),
                "sin clipboard no se pinta Pegar"
            );
            assert_eq!(field.text(), "Ana María");
            assert_eq!(changes.get(), 0);
        }
    }

    /// 32. Drag de tirador: Started fija base, Moved aplica
    ///     `set_selection(fixed, nuevo)` conservando dirección/grafema,
    ///     Cancelled restaura la base sin reabrir menú y Ended
    ///     conserva/reabre el menú.
    #[test]
    fn handle_drag_moves_cancels_and_preserves_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        let handles = field.touch_selection.borrow().handles().expect("handles");
        let x_target = window_x_for_char(&mut tree, &field, "abc def", 5);

        // Mover el tirador START a un índice > el extremo fijo (3).
        tree.invoke_on_touch_drag(
            handles.start,
            &drag_info(DragPhase::Started, [x_start, 10.0]),
        );
        assert!(
            field.touch_selection.borrow().menu().is_none(),
            "el menú se oculta durante el drag"
        );
        tree.invoke_on_touch_drag(
            handles.start,
            &drag_info(DragPhase::Moved, [x_target, 10.0]),
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((3, 5)),
            "fixed=3 y nuevo=5 conservan ancla/dirección"
        );
        tree.invoke_on_touch_drag(
            handles.start,
            &drag_info(DragPhase::Cancelled, [x_target, 10.0]),
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "Cancelled restaura la base"
        );
        assert!(
            field.touch_selection.borrow().menu().is_none(),
            "Cancelled NO reabre el menú"
        );
        assert!(
            tree.contains(handles.start) && tree.contains(handles.end),
            "Cancelled conserva los tiradores vivos"
        );
        let selection = field.touch_selection.borrow();
        assert!(
            selection.is_active(),
            "Cancelled NO desactiva el gesto activo"
        );
        assert_eq!(selection.owner(), Some(field.widget()), "owner conservado");
        assert_eq!(
            selection.handles(),
            Some(handles),
            "los handles se conservan sin intercambio"
        );
        assert!(selection.base_selection().is_none());
        assert!(selection.word_anchor().is_none());
        assert!(selection.dragging().is_none(), "drag limpiado");
        drop(selection);
        assert!(
            !selection_gesture_pending(&tree),
            "Cancelled desregistra la interacción"
        );
        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "Cancelled no refocaliza (el foco ya estaba en el owner)"
        );
        assert_eq!(changes.get(), 0);

        // Un `Ended` tardío tras Cancelled es no-op: no reabre el menú.
        tree.invoke_on_touch_drag(
            handles.start,
            &drag_info(DragPhase::Ended, [x_target, 10.0]),
        );
        assert!(
            field.touch_selection.borrow().menu().is_none(),
            "Ended tardío tras Cancelled no reabre"
        );

        // Ended conserva la selección nueva y reabre menú. La base restaurada
        // permite iniciar un drag nuevo sobre los MISMOS handles vivos.
        let x_one = window_x_for_char(&mut tree, &field, "abc def", 1);
        tree.invoke_on_touch_drag(
            handles.start,
            &drag_info(DragPhase::Started, [x_start, 10.0]),
        );
        tree.invoke_on_touch_drag(handles.start, &drag_info(DragPhase::Moved, [x_one, 10.0]));
        assert_eq!(field.state().borrow().selection(), Some((1, 3)));
        tree.invoke_on_touch_drag(handles.start, &drag_info(DragPhase::Ended, [x_one, 10.0]));
        assert_eq!(
            field.state().borrow().selection(),
            Some((1, 3)),
            "Ended conserva"
        );
        assert!(field.touch_selection.borrow().menu().is_some());
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(changes.get(), 0);
    }

    /// 32b. Cancelación REAL de la app (`InputState::cancel_touch_gestures`)
    ///      durante un drag de tirador: restaura la base y conserva la
    ///      selección/gesto/tiradores, sin robar foco ni reabrir menú. El
    ///      segundo dedo usa la MISMA ruta `cancel_touch_captures` ya cubierta
    ///      por el test de long press, así que no se duplica el fixture entero.
    #[test]
    fn real_cancel_touch_gestures_during_handle_drag_preserves_selection_and_handles() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        // Los handles nacen tras el long press: re-layout para hit-test real.
        compute_field_layout(&mut tree, root);
        let start_point = handle_hit_point(&tree, &field, handles.start);
        let x_target = window_x_for_char(&mut tree, &field, "abc def", 5);

        let now = Instant::now();
        let mut input = InputState::new();
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Started,
                1,
                f64::from(start_point[0]),
                f64::from(start_point[1]),
            ),
            1.0,
            now,
        );
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Moved,
                1,
                f64::from(start_point[0]) + 6.0,
                f64::from(start_point[1]),
            ),
            1.0,
            now + Duration::from_millis(50),
        );
        assert!(
            field.touch_selection.borrow().dragging().is_some(),
            "el drag táctil real ya arrancó"
        );
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Moved, 1, f64::from(x_target), 10.0),
            1.0,
            now + Duration::from_millis(60),
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((3, 5)),
            "fixture: el drag movió el extremo START"
        );

        input.cancel_touch_gestures(&mut tree);

        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "Cancelled restaura la base"
        );
        let selection = field.touch_selection.borrow();
        assert!(
            selection.is_active(),
            "la cancelación del drag conserva el gesto activo"
        );
        assert!(selection.menu().is_none(), "sin menú reabierto");
        assert_eq!(
            selection.handles(),
            Some(handles),
            "handles conservados sin teardown"
        );
        assert!(selection.base_selection().is_none());
        assert!(selection.word_anchor().is_none());
        assert!(selection.dragging().is_none(), "drag limpiado");
        drop(selection);
        assert!(
            tree.contains(handles.start) && tree.contains(handles.end),
            "los tiradores siguen vivos"
        );
        assert!(
            !selection_gesture_pending(&tree),
            "la cancelación desregistra la interacción"
        );
        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "la cancelación no roba el foco"
        );
        assert_eq!(changes.get(), 0);
    }

    /// 32c. `Moved` recoloca los tiradores con el layout final; al cruzar el
    ///      extremo fijo la selección puede colapsar y los handles ocultarse
    ///      SIN teardown ni intercambio dinámico de handle, y el gesto sigue
    ///      registrado como interacción en curso.
    #[test]
    fn handle_drag_moved_updates_handle_geometry_and_crossing_keeps_ids() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        let x_cross = window_x_for_char(&mut tree, &field, "abc def", 3);
        let x_past = window_x_for_char(&mut tree, &field, "abc def", 5);

        tree.invoke_on_touch_drag(
            handles.start,
            &drag_info(DragPhase::Started, [x_start, 10.0]),
        );
        assert!(
            selection_gesture_pending(&tree),
            "el Started del drag registra la interacción"
        );
        // Cruce exacto con el extremo fijo (3): selección colapsada, handles
        // ocultos, pero ninguna identidad se elimina.
        tree.invoke_on_touch_drag(handles.start, &drag_info(DragPhase::Moved, [x_cross, 10.0]));
        // La geometría de handles se difiere al layout final: computar y
        // despachar el hook one-shot antes de inspeccionar el estilo.
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "selección colapsada"
        );
        {
            let selection = field.touch_selection.borrow();
            assert_eq!(selection.dragging(), Some(HandleKind::Start));
            assert!(selection.is_active(), "sin teardown al colapsar");
            assert_eq!(selection.handles(), Some(handles), "ids sin intercambio");
        }
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(matches!(
            tree.style(handles.start).display,
            taffy::Display::None
        ));
        assert!(matches!(
            tree.style(handles.end).display,
            taffy::Display::None
        ));

        // Un nuevo Moved vuelve a mostrar la selección y recoloca los MISMOS
        // handles: el arrastrado sigue siendo `Start` (no se intercambia).
        tree.invoke_on_touch_drag(handles.start, &drag_info(DragPhase::Moved, [x_past, 10.0]));
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        assert_eq!(field.state().borrow().selection(), Some((3, 5)));
        let layout = {
            let text_style = TextStyle {
                font_size: field.visuals.font_size.get(),
                family: None,
                weight: None,
            };
            tree.text_system_mut()
                .layout_text("abc def", &text_style, None)
        };
        let padding = field.visuals.horizontal_padding.get();
        let offset = HANDLE_SIZE * 0.5;
        assert_eq!(
            tree.style(handles.start).inset.left,
            length(padding + layout.caret_x(3) - offset),
            "el handle start se recoloca en el extremo ordenado final"
        );
        assert_eq!(
            tree.style(handles.end).inset.left,
            length(padding + layout.caret_x(5) - offset),
            "el handle end ve la geometría del Moved"
        );
        assert_ne!(
            tree.style(handles.start).inset.left,
            length(padding + layout.caret_x(0) - offset)
        );
    }

    /// 32d. Con el IME abierto, un comando puramente de estado durante el
    ///      arrastre NO cierra el gesto; uno real sí aplica y desactiva.
    #[test]
    fn ime_state_only_command_during_handle_drag_preserves_handles() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let (field, point) = protocol_field_with_pending_word(&mut tree, root);
        // Cierra el long press diferido (ActionMode nativo) para que el único
        // estado que protege al gesto sea `dragging`.
        long_press(&mut tree, &field, LongPressPhase::Ended, point);
        while tree.take_text_input_update().is_some() {}
        let handles = field.touch_selection.borrow().handles().expect("handles");
        let session = active_session(&tree);
        let x_target = window_x_for_char(&mut tree, &field, "Ana María", 6);
        tree.invoke_on_touch_drag(handles.end, &drag_info(DragPhase::Started, point));
        tree.invoke_on_touch_drag(handles.end, &drag_info(DragPhase::Moved, [x_target, 10.0]));
        assert_eq!(field.state().borrow().selection(), Some((0, 6)));
        assert!(
            field
                .touch_selection
                .borrow()
                .pending_long_press()
                .is_none(),
            "fixture: sin pending, solo dragging"
        );
        assert_eq!(
            field.touch_selection.borrow().dragging(),
            Some(HandleKind::End)
        );

        let collapsed = Utf16Selection::new(7, 7);
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                1,
                TextInputOp::SetSelection {
                    selection: collapsed,
                },
                shadow("Ana María", collapsed, None),
            )),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            },
            "el comando state-only se acepta sin repintar"
        );
        let selection = field.touch_selection.borrow();
        assert!(selection.is_active(), "el gesto sigue activo");
        assert_eq!(
            selection.dragging(),
            Some(HandleKind::End),
            "dragging intacto"
        );
        assert_eq!(selection.handles(), Some(handles), "handles intactos");
        drop(selection);
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 6)),
            "el shadow colapsado no pisa la selección del drag"
        );
        assert!(tree.contains(handles.start) && tree.contains(handles.end));

        // El shadow es el RESULTADO predicho por `BaseInputConnection.super`:
        // con la selección parcial (0..6) de "Ana María", un `CommitText` "X"
        // produce "Xría" (no "X"). Un shadow "X" no describiría el resultado
        // real y el protocolo devolvería `ResyncRequired` con razón.
        assert_eq!(
            tree.apply_text_input(&command(
                session,
                2,
                TextInputOp::CommitText {
                    text: "X".to_string(),
                },
                shadow("Xría", Utf16Selection::new(1, 1), None),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            },
            "un comando real sigue aplicando"
        );
        assert!(
            !field.touch_selection.borrow().is_active(),
            "un comando real desactiva el gesto"
        );
        assert!(field.touch_selection.borrow().handles().is_none());
        assert!(!tree.contains(handles.start) && !tree.contains(handles.end));
        assert!(!selection_gesture_pending(&tree));
    }

    /// 33. Blur con foco DENTRO del menú preserva selección/menú/tiradores y la
    ///     intención de IME (inactiva en el fixture); el blur real desactiva,
    ///     deselecciona y limpia la composición residual sin `on_change`.
    #[test]
    fn blur_inside_menu_preserves_and_real_blur_cleans_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        let menu = field.touch_selection.borrow().menu().expect("menú");
        let handles = field.touch_selection.borrow().handles().expect("handles");
        field
            .state()
            .borrow_mut()
            .set_preedit("k".to_string(), None);
        field.sync_visuals(&mut tree);
        let syncs = Rc::new(Cell::new(0u32));
        {
            let syncs = Rc::clone(&syncs);
            field.set_visual_sync_handler(Some(Box::new(move |_tree: &mut WidgetTree| {
                syncs.set(syncs.get() + 1);
            })));
        }

        // El foco se va al MENÚ (paso previo al click del item).
        let syncs_before = syncs.get();
        tree.set_focus(Some(menu.root));
        assert!(
            syncs.get() > syncs_before,
            "el blur preservado re-sincroniza las visuales"
        );
        assert!(
            tree.contains(menu.root),
            "el menú sobrevive al blur interno"
        );
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert!(field.state().borrow().preedit().is_some());
        assert_eq!(
            tree.ime_active(),
            None,
            "el blur interno conserva el IME inactivo"
        );
        assert_eq!(changes.get(), 0, "el blur hacia el menú no confirma");

        // Blur real: volver el foco al owner y soltarlo.
        tree.set_focus(Some(field.widget()));
        tree.set_focus(None);

        assert!(!tree.contains(menu.root), "blur real elimina el menú");
        assert!(!tree.contains(handles.start), "blur real elimina tiradores");
        assert!(field.state().borrow().selection().is_none());
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(tree.ime_active(), None);
        assert_eq!(changes.get(), 1, "el blur real confirma el preedit");
        assert_eq!(tree.post_layout_hook_count(), 0, "el watcher se elimina");
    }

    /// 34. Preedit/Commit legacy desactivan la UI táctil antes de editar, sin
    ///     duplicar `on_change` ni dejar menú/tiradores huérfanos.
    #[test]
    fn legacy_preedit_and_commit_deactivate_touch_ui_before_edit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        assert!(field.touch_selection.borrow().menu().is_some());

        assert!(field.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "k".to_string(),
                cursor: Some((0, 1)),
            }
        ));
        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(!tree.contains(handles.start));
        assert!(field.state().borrow().preedit().is_some());
        assert_eq!(changes.get(), 0, "componer no notifica");

        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Commit("k".to_string())));
        assert_eq!(field.text(), "k", "el commit reemplaza la selección");
        assert_eq!(changes.get(), 1, "un commit = una notificación");
        assert!(!tree.text_input_composing());
    }

    /// 35. Un apply del protocolo Android también desactiva la UI táctil antes
    ///     de editar y no duplica la publicación de `on_change`.
    #[test]
    fn protocol_apply_deactivates_touch_ui_before_edit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let session = active_session(&tree);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        assert!(field.touch_selection.borrow().menu().is_some());

        assert_eq!(
            tree.apply_text_input(&command(
                session,
                1,
                TextInputOp::CommitText {
                    text: "Z".to_string(),
                },
                shadow("Z María", Utf16Selection::new(1, 1), None),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            }
        );
        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(!tree.contains(handles.start));
        assert_eq!(field.text(), "Z María");
        assert_eq!(changes.get(), 1, "el commit de protocolo notifica una vez");
    }

    /// 35b. `EndSession` con razón `FocusLost` (el foco se va al menú) NO
    ///      destruye la selección táctil: el click real del item sigue
    ///      despachando su acción con foco válido y sin `on_change` espurio.
    #[test]
    fn end_session_focus_lost_preserves_touch_menu_for_real_action() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        assert!(
            tree.text_input_session().is_some(),
            "fixture: registro de texto activo"
        );
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        let menu = field.touch_selection.borrow().menu().expect("menú");
        let handles = field.touch_selection.borrow().handles().expect("handles");
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert_eq!(changes.get(), 0);

        // Tap táctil que enfoca el menú: `set_focus` termina la sesión de
        // texto con FocusLost ANTES de invocar el blur del owner.
        tree.set_focus(Some(menu.root));
        assert!(
            tree.contains(menu.root),
            "EndSession FocusLost preserva el menú"
        );
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(tree.focused(), Some(menu.root));
        assert!(
            tree.text_input_session().is_none(),
            "mover el foco al menú termina la sesión (FocusLost)"
        );
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert_eq!(changes.get(), 0, "cerrar sesión no emite on_change");

        // Click real del item: foco restaurado al owner, Cut aplica UNA vez y
        // la intención de IME previa (encendida por el foco del fixture) se
        // conserva.
        let items = menu.items;
        tree.invoke_on_click(items[1].expect("Cut"));
        assert_eq!(field.text(), " María", "la acción real se aplicó");
        assert_eq!(changes.get(), 1, "Cut notifica exactamente una vez");
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        assert!(!tree.contains(menu.root));
        assert!(!tree.contains(handles.start));
    }

    /// 35b2. `EndSession` con razón `Removed` (widget eliminado) desactiva la
    ///       UI táctil de inmediato, sin esperar al watcher post-layout.
    #[test]
    fn end_session_removed_deactivates_touch_selection_immediately() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let session = active_session(&tree);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        assert!(field.touch_selection.borrow().menu().is_some());
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));

        assert_eq!(
            tree.apply_text_input(&TextInputEvent::EndSession {
                session,
                reason: EndReason::Removed,
            }),
            Disposition::Applied {
                repaint: false,
                text_changed: false,
            }
        );

        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(field.touch_selection.borrow().handles().is_none());
        assert!(!field.touch_selection.borrow().is_active());
        assert!(field.touch_selection.borrow().base_selection().is_none());
        assert!(field.touch_selection.borrow().word_anchor().is_none());
        assert!(!tree.contains(handles.start));
        assert_eq!(tree.post_layout_hook_count(), 0, "watcher eliminado ya");
        assert_eq!(field.text(), "Ana María", "EndSession no edita");
        assert_eq!(changes.get(), 0);
    }

    /// 35c. `ImeEvent::Disabled` (apagar el teclado) cancela el preedit sin
    ///      destruir el menú/tiradores del gesto táctil.
    #[test]
    fn ime_disabled_preserves_touch_menu_and_cancels_preedit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        assert!(field.touch_selection.borrow().menu().is_some());

        // Composición presente mientras el menú sigue abierto.
        field
            .state()
            .borrow_mut()
            .set_preedit("k".to_string(), Some((0, 1)));
        field.sync_visuals(&mut tree);
        assert!(field.state().borrow().preedit().is_some());

        assert!(field.handle_ime_event(&mut tree, &ImeEvent::Disabled));

        assert!(
            field.state().borrow().preedit().is_none(),
            "Disabled cancela la composición"
        );
        assert!(
            field.touch_selection.borrow().menu().is_some(),
            "Disabled NO destruye el menú"
        );
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert_eq!(changes.get(), 0);
    }

    /// 35d. Teclado y `set_value` cierran la UI táctil antes de editar/mover
    ///      la selección; el dispatcher one-shot no se ve afectado.
    #[test]
    fn keyboard_and_set_value_close_touch_ui_before_edit() {
        // Tecla física: cierra menú/tiradores y edita una sola vez.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let changes = change_counter(&field);
            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            let handles = field.touch_selection.borrow().handles().expect("handles");
            assert!(field.touch_selection.borrow().menu().is_some());

            assert!(tree.invoke_on_key(field.widget(), &key_char('Z')));

            assert!(field.touch_selection.borrow().menu().is_none());
            assert!(!tree.contains(handles.start));
            assert_eq!(field.text(), "Z María");
            assert_eq!(changes.get(), 1);
        }

        // `set_value`: cierra menú/tiradores antes de reemplazar.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana María");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let changes = change_counter(&field);
            let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            let handles = field.touch_selection.borrow().handles().expect("handles");
            assert!(field.touch_selection.borrow().menu().is_some());

            field.set_value(&mut tree, "hola");

            assert!(field.touch_selection.borrow().menu().is_none());
            assert!(!tree.contains(handles.start));
            assert_eq!(field.text(), "hola");
            assert_eq!(changes.get(), 1);
        }
    }

    /// 36. Click normal sobre el editor termina el gesto antes de mover el
    ///     caret y vuelve a reclamar el IME (editable).
    #[test]
    fn normal_click_deactivates_touch_ui_and_reclaims_ime() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_char(&mut tree, &field, "Ana", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");

        tree.invoke_on_click_at(field.widget(), [x, 10.0]);

        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(!tree.contains(handles.start));
        assert!(field.state().borrow().selection().is_none());
        assert_eq!(tree.ime_active(), Some(field.widget()));
    }

    /// 37. Deshabilitar y desmontar limpian el gesto táctil (menú/tiradores/
    ///     watcher) sin `on_change`.
    #[test]
    fn disabled_and_dismount_cleanup_touch_selection() {
        // Disabled.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let changes = change_counter(&field);
            let x = window_x_for_char(&mut tree, &field, "Ana", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            assert!(field.touch_selection.borrow().is_active());

            field.set_enabled(&mut tree, false);

            assert!(!field.touch_selection.borrow().is_active());
            assert!(field.touch_selection.borrow().menu().is_none());
            assert!(field.touch_selection.borrow().handles().is_none());
            assert!(field.state().borrow().selection().is_none());
            assert_eq!(changes.get(), 0);

            // Un nuevo long press en disabled no reabre el gesto.
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            assert!(!field.touch_selection.borrow().is_active());
            assert_eq!(changes.get(), 0);

            // ReadOnly sí permite reabrir la selección.
            field.set_enabled(&mut tree, true);
            field.set_editable(&mut tree, false);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            assert!(field.state().borrow().selection().is_some());
            assert!(field.touch_selection.borrow().is_active());
            assert_eq!(changes.get(), 0);
        }

        // Dismount: el watcher post-layout hace la limpieza al morir el owner.
        {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(&mut tree, root, TextFieldOpts::default());
            field.state().borrow_mut().insert_str("Ana");
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);
            let x = window_x_for_char(&mut tree, &field, "Ana", 1);
            long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
            assert_eq!(tree.post_layout_hook_count(), 1);

            tree.remove(field.widget());
            tree.run_post_layout_hooks();

            assert!(!field.touch_selection.borrow().is_active());
            assert!(field.touch_selection.borrow().menu().is_none());
            assert!(field.touch_selection.borrow().handles().is_none());
            assert_eq!(tree.post_layout_hook_count(), 0);
        }
    }

    /// 26. Default de clipboard: None en desktop; platform default en Android.
    #[cfg(not(target_os = "android"))]
    #[test]
    fn default_clipboard_is_none_on_desktop() {
        assert!(TextFieldOpts::default().clipboard.is_none());
    }

    #[cfg(target_os = "android")]
    #[test]
    fn default_clipboard_is_platform_on_android() {
        assert!(TextFieldOpts::default().clipboard.is_some());
    }

    // ------------------------------------------------------------------
    // W1: menú nativo neutral (presenter falso)
    // ------------------------------------------------------------------

    #[test]
    fn native_long_press_skips_engine_menu_but_keeps_handles_and_ime_off() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "highlight intacto"
        );
        assert_eq!(tree.ime_active(), None, "el gesto conserva el IME inactivo");
        assert!(
            field.touch_selection.borrow().native_token().is_none(),
            "D1: el Started no muestra el ActionMode"
        );
        assert_eq!(guard.fake().borrow().shows.len(), 0);
        assert!(
            field.touch_selection.borrow().menu().is_none(),
            "con presenter no se monta el menú custom"
        );
        let handles = field
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores custom creados en Started");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(tree.children(root).len(), 1, "solo el contenedor");

        long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 1, "el Ended muestra una sola vez");
        assert_eq!(shows[0].owner, field.widget());
        assert_eq!(
            field.touch_selection.borrow().native_token(),
            Some(shows[0].token)
        );
        assert!(field.touch_selection.borrow().menu().is_none());
        assert_eq!(
            tree.children(root).len(),
            2,
            "contenedor + watcher; ningún widget de menú custom"
        );
    }

    /// D1: el `Started` prepara palabra/tiradores/base sin `show`; `Moved`
    /// actualiza la selección sin abrir y el `Ended` muestra UNA vez con el
    /// token/geometría actuales. Un segundo `Ended` no reabre.
    #[test]
    fn native_presenter_word_started_defers_and_ended_opens_once() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let text = "Ana María";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x_start = window_x_for_char(&mut tree, &field, text, 1);

        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);

        assert_eq!(
            guard.fake().borrow().shows.len(),
            0,
            "sin popup mientras el dedo está DOWN"
        );
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        let selection = field.touch_selection.borrow();
        assert_eq!(
            selection.pending_long_press().map(|pending| pending.branch),
            Some(PendingLongPressBranch::Word)
        );
        assert_eq!(
            selection.menu_flags(),
            (true, true),
            "flags Android long press antes del show"
        );
        assert!(selection.handles().is_some(), "tiradores en Started");
        assert_eq!(selection.native_token(), None);
        drop(selection);
        assert!(
            selection_gesture_pending(&tree),
            "D4: el Started diferido registra el gesto pendiente"
        );

        let x_end = window_x_for_char(&mut tree, &field, text, 6);
        long_press(&mut tree, &field, LongPressPhase::Moved, [x_end, 10.0]);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            0,
            "Moved no abre el ActionMode"
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 6)),
            "Moved extiende desde el ancla"
        );

        long_press(&mut tree, &field, LongPressPhase::Ended, [x_end, 10.0]);
        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 1, "Ended abre una sola vez");
        assert_eq!(shows[0].owner, field.widget());
        assert!(shows[0].mask.contains(SelectionAction::Copy));
        assert!(shows[0].mask.contains(SelectionAction::Cut));
        assert!(shows[0].mask.contains(SelectionAction::SelectAll));
        let selection = field.touch_selection.borrow();
        assert_eq!(selection.native_token(), Some(shows[0].token));
        assert!(
            selection.pending_long_press().is_none(),
            "pending consumido"
        );
        assert!(selection.handles().is_some(), "tiradores conservados");
        assert!(selection.menu().is_none());
        drop(selection);
        assert!(
            !selection_gesture_pending(&tree),
            "D4: el Ended consume el pending y deja de proteger el gesto"
        );
        assert_eq!(tree.children(root).len(), 2, "contenedor + watcher");

        long_press(&mut tree, &field, LongPressPhase::Ended, [x_end, 10.0]);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "un segundo Ended no reabre"
        );
    }

    /// CP-1/d: un `Dismiss` del ActionMode nativo causado por tocar la caja
    /// táctil de un tirador NO debe destruir el gesto. Los cuatro ids siguen
    /// vivos/visibles y el drag Started/Moved/Ended sobre el mismo tirador
    /// conserva el gesto y reabre el menú EXACTAMENTE una vez con token nuevo.
    #[test]
    fn native_drag_dismiss_on_pad_keeps_gesture_and_drag_ended_reopens_once() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let text = "abc def";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        // Long press real: `Started` difiere el ActionMode y `Ended` lo muestra
        // una vez. La palabra bajo el dedo queda seleccionada.
        let x_start = window_x_for_char(&mut tree, &field, text, 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        long_press(&mut tree, &field, LongPressPhase::Ended, [x_start, 10.0]);

        let first_token = {
            let shows = guard.fake().borrow().shows.clone();
            assert_eq!(shows.len(), 1, "el Ended muestra el ActionMode una vez");
            assert_eq!(shows[0].owner, field.widget());
            field
                .touch_selection
                .borrow()
                .native_token()
                .expect("token del ActionMode mostrado")
        };
        assert_eq!(first_token, guard.fake().borrow().shows[0].token);
        let handles = field
            .touch_selection
            .borrow()
            .handles()
            .expect("tiradores del long press");
        let touch_end = handles.touch_end.expect("caja táctil final");
        compute_field_layout(&mut tree, root);

        // Punto real sobre la caja táctil: el hit-test resuelve al pad y ese es
        // el target que la app pasa al pump cuando el dedo toca el tirador.
        let container = tree.layout(field.ids.container).expect("contenedor");
        let pad = tree.layout(touch_end).expect("caja táctil final");
        let pad_point = [
            container.location.x + pad.location.x + pad.size.width * 0.5
                - tree.scroll_offset(field.ids.container)[0],
            container.location.y + pad.location.y + 4.0,
        ];
        assert_eq!(
            crate::input::hit_test(&tree, VIEWPORT, pad_point),
            Some(touch_end),
            "el punto del pad resuelve a su caja táctil"
        );

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: first_token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(7),
            Some(touch_end)
        ));

        {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "el gesto sigue vivo");
            assert_eq!(selection.owner(), Some(field.widget()));
            assert_eq!(selection.handles(), Some(handles), "pareja intacta");
            assert!(
                selection.native_token().is_none(),
                "solo se cierra la sesión nativa"
            );
            assert_eq!(selection.menu_flags(), (true, true));
            assert_eq!(selection.dragging(), None);
        }
        for (label, id) in [
            ("start", handles.start),
            ("end", handles.end),
            (
                "touch_start",
                handles.touch_start.expect("caja táctil inicial"),
            ),
            ("touch_end", touch_end),
        ] {
            assert!(tree.contains(id), "{label} sigue vivo");
            assert!(
                !matches!(tree.style(id).display, taffy::Display::None),
                "{label} sigue visible"
            );
        }
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert!(
            matches!(tree.paint(field.ids.selection), Paint::Solid { .. }),
            "la selección sigue resaltada"
        );
        assert_eq!(guard.fake().borrow().hides, 1, "hide una vez el presenter");
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "el dismiss-drag no reabre por sí solo"
        );
        assert_eq!(tree.focused(), Some(field.widget()), "foco preservado");
        assert_eq!(tree.ime_active(), None, "IME preservado");

        // Drag sobre el MISMO pad: Started fija base, Moved extiende desde el
        // extremo fijo y Ended reabre el ActionMode una sola vez.
        let x_target = window_x_for_char(&mut tree, &field, text, 5);
        tree.invoke_on_touch_drag(touch_end, &drag_info(DragPhase::Started, pad_point));
        assert_eq!(
            field.touch_selection.borrow().dragging(),
            Some(HandleKind::End)
        );
        tree.invoke_on_touch_drag(touch_end, &drag_info(DragPhase::Moved, [x_target, 10.0]));
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 5)),
            "Moved extiende desde el extremo fijo"
        );
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        tree.invoke_on_touch_drag(touch_end, &drag_info(DragPhase::Ended, [x_target, 10.0]));

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 2, "Ended reabre el ActionMode UNA sola vez");
        let second_token = shows[1].token;
        assert_ne!(second_token, first_token, "token nuevo al reabrir");
        assert_eq!(shows[1].owner, field.widget());
        {
            let selection = field.touch_selection.borrow();
            assert_eq!(selection.native_token(), Some(second_token), "menú activo");
            assert!(selection.is_active());
            assert_eq!(
                selection.handles(),
                Some(handles),
                "handles vivos tras reabrir"
            );
            assert_eq!(selection.dragging(), None);
        }
        for id in [
            handles.start,
            handles.end,
            handles.touch_start.expect("caja táctil inicial"),
            touch_end,
        ] {
            assert!(tree.contains(id), "tirador vivo tras reabrir");
        }
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 5)),
            "selección conservada"
        );
        assert!(
            matches!(tree.paint(field.ids.selection), Paint::Solid { .. }),
            "selección resaltada tras el drag"
        );
        assert_eq!(guard.fake().borrow().hides, 1, "sin hide extra al reabrir");
        assert_eq!(changes.get(), 0, "sin on_change espurio");
        assert_eq!(tree.focused(), Some(field.widget()), "foco conservado");
        assert_eq!(tree.ime_active(), None, "IME conservado");

        // Un `Ended` tardío no vuelve a reabrir: un gesto, un show.
        tree.invoke_on_touch_drag(touch_end, &drag_info(DragPhase::Ended, [x_target, 10.0]));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            2,
            "un Ended tardío no duplica el show"
        );
    }

    /// W-followup/S4-Field. Tap REAL sin slop sobre la caja táctil tras el
    /// `DismissForDrag` del ActionMode nativo: `InputState` arma la captura en
    /// el pad (target/serial reales), el `Ended` estacionario no despacha
    /// fases de drag (`started = false`) pero pide repaint, y el pump con la
    /// MISMA señal `touch_capture_end` reabre el menú UNA vez con token nuevo.
    /// El fake STATEFUL exige el hide previo (sin `Busy`) y se conservan
    /// handles, gesto activo, resaltado y la máscara de la toolbar.
    #[test]
    fn real_tap_without_slop_on_pad_reopens_native_menu_once() {
        let guard = install_fake_stateful(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let text = "abc def";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        // Long press REAL: el deadline arma el pending D1 y el `Ended` abre el
        // ActionMode una sola vez.
        let x_text = window_x_for_char(&mut tree, &field, text, 1);
        let now = Instant::now();
        let mut input = InputState::new();
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Started, 1, f64::from(x_text), 10.0),
            1.0,
            now,
        );
        input.poll_touch_long_press(&mut tree, now + LONG_PRESS_DELAY);
        assert!(
            input
                .handle_window_event_at(
                    &mut tree,
                    VIEWPORT,
                    &touch(TouchPhase::Ended, 1, f64::from(x_text), 10.0),
                    1.0,
                    now + LONG_PRESS_DELAY,
                )
                .repaint,
            "el Ended del long press repinta"
        );
        let first_token = {
            let shows = guard.fake().borrow().shows.clone();
            assert_eq!(shows.len(), 1, "el Ended muestra el ActionMode una vez");
            assert_eq!(shows[0].owner, field.widget());
            shows[0].token
        };
        let handles = field.touch_selection.borrow().handles().expect("handles");
        let touch_end = handles.touch_end.expect("caja táctil final");
        compute_field_layout(&mut tree, root);

        // Punto real sobre el pad: el hit-test resuelve su caja táctil.
        let container = tree.layout(field.ids.container).expect("contenedor");
        let pad = tree.layout(touch_end).expect("caja táctil final");
        let pad_point = [
            container.location.x + pad.location.x + pad.size.width * 0.5
                - tree.scroll_offset(field.ids.container)[0],
            container.location.y + pad.location.y + 4.0,
        ];
        assert_eq!(
            crate::input::hit_test(&tree, VIEWPORT, pad_point),
            Some(touch_end),
            "el punto del pad resuelve a su caja táctil"
        );

        // El usuario baja el dedo sobre el tirador: `InputState` arma la
        // captura de drag con el target/serial reales, sin despachar fases.
        let down_at = now + Duration::from_millis(600);
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Started,
                1,
                f64::from(pad_point[0]),
                f64::from(pad_point[1]),
            ),
            1.0,
            down_at,
        );
        let armed_serial = input.touch_drag_serial().expect("captura armada en el pad");
        assert_eq!(input.active_touch(), Some(1));
        assert!(
            input.touch_capture_end().is_none(),
            "un gesto nuevo limpia la señal de cierre"
        );
        assert!(
            field.touch_selection.borrow().dragging().is_none(),
            "armar la captura no despacha Started de drag"
        );

        // La plataforma cierra el ActionMode porque el dedo tocó el tirador:
        // se oculta SOLO la sesión nativa y queda el pending correlacionado.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: first_token });
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            Some(touch_end),
            None,
        ));
        let hides_after_dismiss = guard.fake().borrow().hides;
        {
            let selection = field.touch_selection.borrow();
            assert!(
                selection.is_active(),
                "el gesto sigue vivo con el dedo down"
            );
            assert!(
                selection.native_token().is_none(),
                "solo se cerró la sesión nativa"
            );
            assert_eq!(selection.handles(), Some(handles), "pareja intacta");
            assert_eq!(selection.menu_flags(), (true, true));
            assert_eq!(selection.dragging(), None);
        }

        // `Ended` estacionario sobre el pad: no hay `Started` de drag, pero el
        // cierre de la captura queda registrado y el frame se repinta para que
        // la app bombee el resultado.
        let outcome = input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Ended,
                1,
                f64::from(pad_point[0]),
                f64::from(pad_point[1]),
            ),
            1.0,
            down_at + Duration::from_millis(16),
        );
        assert!(outcome.repaint, "el Ended de captura pide frame de pump");
        let end = input
            .touch_capture_end()
            .expect("cierre de captura registrado");
        assert_eq!(end.serial, armed_serial, "mismo gesto, mismo serial");
        assert_eq!(end.widget, touch_end, "captura resuelta al pad");
        assert_eq!(end.target, touch_end, "target crudo del Started");
        assert!(!end.started, "sin slop no se despacharon fases de drag");
        assert!(!end.cancelled, "fue un Ended normal, no una cancelación");

        // El pump con la señal real reabre UNA vez con token nuevo. El hide
        // previo libera la sesión del presenter stateful (ningún `Busy`). Tras
        // el UP no hay widget bajo el dedo: el runtime real pasa
        // `drag_target = None` y `capture_end` resuelve el pending.
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            None,
            Some(end),
        ));
        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 2, "exactamente un show de reapertura");
        let new_token = shows[1].token;
        assert_ne!(new_token, first_token, "token nuevo");
        assert_eq!(shows[1].owner, field.widget());
        assert!(shows[1].mask.contains(SelectionAction::Copy));
        assert_eq!(
            guard.fake().borrow().hides,
            hides_after_dismiss + 1,
            "hide idempotente antes del show"
        );
        assert_eq!(
            guard.fake().borrow().busy_shows,
            0,
            "el hide previo evita el Busy"
        );
        {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "gesto activo tras reabrir");
            assert_eq!(selection.owner(), Some(field.widget()));
            assert_eq!(
                selection.native_token(),
                Some(new_token),
                "ActionMode activo"
            );
            assert_eq!(selection.handles(), Some(handles), "handles vivos");
            assert_eq!(selection.menu_flags(), (true, true), "toolbar activa");
            assert_eq!(selection.dragging(), None);
        }
        for id in [
            handles.start,
            handles.end,
            handles.touch_start.expect("caja táctil inicial"),
            touch_end,
        ] {
            assert!(tree.contains(id), "tirador vivo tras reabrir");
        }
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert!(
            matches!(tree.paint(field.ids.selection), Paint::Solid { .. }),
            "el resaltado sigue vivo"
        );
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), None);
        assert_eq!(changes.get(), 0, "sin on_change espurio");

        // Reenviar la MISMA señal ya no reabre ni duplica el show.
        assert!(!poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            None,
            Some(end),
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            2,
            "un tap sin slop, un show"
        );
        assert_eq!(guard.fake().borrow().hides, hides_after_dismiss + 1);
        assert_eq!(
            field.touch_selection.borrow().native_token(),
            Some(new_token),
            "token vigente conservado"
        );
    }

    /// W-followup/S4-Field. END-before-DISMISS con `InputState` REAL: el dedo
    /// suelta sin slop ANTES de que se drene el `Dismiss` del ActionMode, así
    /// que el runtime ya no tiene `touch_drag_target` y solo queda
    /// `touch_capture_end`. El pump correlaciona ese cierre con el handle vivo,
    /// oculta y reabre en el MISMO poll con token nuevo (hide previo: sin
    /// `Busy`), conservando handles/gesto/resaltado/flags.
    #[test]
    fn real_end_before_dismiss_on_pad_reopens_in_same_poll_once() {
        let guard = install_fake_stateful(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let text = "abc def";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        // Long press REAL: el `Ended` abre el ActionMode con el token original.
        let x_text = window_x_for_char(&mut tree, &field, text, 1);
        let now = Instant::now();
        let mut input = InputState::new();
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Started, 1, f64::from(x_text), 10.0),
            1.0,
            now,
        );
        input.poll_touch_long_press(&mut tree, now + LONG_PRESS_DELAY);
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Ended, 1, f64::from(x_text), 10.0),
            1.0,
            now + LONG_PRESS_DELAY,
        );
        let first_token = {
            let shows = guard.fake().borrow().shows.clone();
            assert_eq!(shows.len(), 1, "fixture: ActionMode abierto");
            shows[0].token
        };
        let handles = field.touch_selection.borrow().handles().expect("handles");
        let touch_end = handles.touch_end.expect("caja táctil final");
        compute_field_layout(&mut tree, root);
        let container = tree.layout(field.ids.container).expect("contenedor");
        let pad = tree.layout(touch_end).expect("caja táctil final");
        let pad_point = [
            container.location.x + pad.location.x + pad.size.width * 0.5
                - tree.scroll_offset(field.ids.container)[0],
            container.location.y + pad.location.y + 4.0,
        ];
        assert_eq!(
            crate::input::hit_test(&tree, VIEWPORT, pad_point),
            Some(touch_end),
            "el punto del pad resuelve a su caja táctil"
        );

        // Tap REAL sobre el pad: `Started` arma la captura y el `Ended` sin
        // slop la cierra ANTES de que el `Dismiss` llegue al pump.
        let down_at = now + Duration::from_millis(600);
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Started,
                1,
                f64::from(pad_point[0]),
                f64::from(pad_point[1]),
            ),
            1.0,
            down_at,
        );
        assert_eq!(
            input.touch_drag_target(),
            Some(touch_end),
            "captura armada sobre el pad"
        );
        let armed_serial = input.touch_drag_serial().expect("serial del gesto");
        let ended = input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Ended,
                1,
                f64::from(pad_point[0]),
                f64::from(pad_point[1]),
            ),
            1.0,
            down_at + Duration::from_millis(16),
        );
        assert!(ended.repaint, "el Ended de captura pide frame");
        assert!(
            input.touch_drag_target().is_none(),
            "tras el UP no hay widget bajo el dedo"
        );
        let end = input
            .touch_capture_end()
            .expect("cierre de captura registrado");
        assert_eq!(end.serial, armed_serial);
        assert_eq!(end.widget, touch_end);
        assert_eq!(end.target, touch_end);
        assert!(!end.started, "sin slop no se despacharon fases");
        assert!(!end.cancelled, "Ended normal");
        {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "el tap no destruye el gesto");
            assert_eq!(
                selection.native_token(),
                Some(first_token),
                "el ActionMode sigue abierto hasta drenar el Dismiss"
            );
        }

        // El `Dismiss` del token viejo llega DESPUÉS del UP: el runtime real
        // pasa gesto/target en `None`; la correlación la aporta `capture_end`.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: first_token });
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            None,
            Some(end),
        ));

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 2, "reabre en el MISMO poll, una sola vez");
        let new_token = shows[1].token;
        assert_ne!(new_token, first_token, "token nuevo");
        assert_eq!(shows[1].owner, field.widget());
        assert!(shows[1].mask.contains(SelectionAction::Cut));
        assert_eq!(
            guard.fake().borrow().hides,
            2,
            "hide del DismissForDrag + hide idempotente antes del show"
        );
        assert_eq!(
            guard.fake().borrow().busy_shows,
            0,
            "el hide previo evita el Busy"
        );
        assert!(guard.fake().borrow().visible, "ActionMode re-mostrado");
        {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "gesto activo");
            assert_eq!(selection.owner(), Some(field.widget()));
            assert_eq!(selection.native_token(), Some(new_token));
            assert_eq!(selection.handles(), Some(handles), "handles vivos");
            assert_eq!(selection.menu_flags(), (true, true), "flags activos");
            assert_eq!(selection.dragging(), None);
        }
        for id in [
            handles.start,
            handles.end,
            handles.touch_start.expect("caja táctil inicial"),
            touch_end,
        ] {
            assert!(tree.contains(id), "tirador vivo tras reabrir");
        }
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert!(
            matches!(tree.paint(field.ids.selection), Paint::Solid { .. }),
            "resaltado vivo"
        );
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), None);
        assert_eq!(changes.get(), 0, "sin on_change espurio");

        // Reenviar la MISMA señal no duplica el show ni oculta de nuevo.
        assert!(!poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            None,
            Some(end),
        ));
        assert_eq!(guard.fake().borrow().shows.len(), 2, "un tap, un show");
        assert_eq!(guard.fake().borrow().hides, 2);
        assert_eq!(
            field.touch_selection.borrow().native_token(),
            Some(new_token),
            "token vigente conservado"
        );
    }

    /// W-followup/S4-Field. Cancelación REAL SIN `DismissForDrag`: segundo dedo
    /// y `cancel_touch_gestures` cierran la captura del pad con
    /// `cancelled = true`/`started = false`, pero al no haber pending el pump
    /// con `touch_capture_end` no reabre ni oculta: el ActionMode sigue visible
    /// con su token original (sin show duplicado).
    #[test]
    fn real_cancel_without_hidden_menu_does_not_reopen_or_duplicate_show() {
        let guard = install_fake_stateful(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let text = "abc def";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        // Long press REAL: el `Ended` muestra el ActionMode con token original.
        let x_text = window_x_for_char(&mut tree, &field, text, 1);
        let now = Instant::now();
        let mut input = InputState::new();
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Started, 1, f64::from(x_text), 10.0),
            1.0,
            now,
        );
        input.poll_touch_long_press(&mut tree, now + LONG_PRESS_DELAY);
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(TouchPhase::Ended, 1, f64::from(x_text), 10.0),
            1.0,
            now + LONG_PRESS_DELAY,
        );
        let first_token = {
            let shows = guard.fake().borrow().shows.clone();
            assert_eq!(shows.len(), 1, "fixture: ActionMode visible");
            shows[0].token
        };
        let handles = field.touch_selection.borrow().handles().expect("handles");
        let touch_end = handles.touch_end.expect("caja táctil final");
        compute_field_layout(&mut tree, root);
        let container = tree.layout(field.ids.container).expect("contenedor");
        let pad = tree.layout(touch_end).expect("caja táctil final");
        let pad_point = [
            container.location.x + pad.location.x + pad.size.width * 0.5
                - tree.scroll_offset(field.ids.container)[0],
            container.location.y + pad.location.y + 4.0,
        ];
        assert_eq!(
            crate::input::hit_test(&tree, VIEWPORT, pad_point),
            Some(touch_end),
            "el punto del pad resuelve a su caja táctil"
        );

        // Segundo dedo REAL: cancela la captura armada en el pad sin despachar
        // `Cancelled` de drag (nunca superó el slop).
        let down_at = now + Duration::from_millis(600);
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Started,
                1,
                f64::from(pad_point[0]),
                f64::from(pad_point[1]),
            ),
            1.0,
            down_at,
        );
        let first_serial = input.touch_drag_serial().expect("captura armada");
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Started,
                2,
                f64::from(pad_point[0]) + 4.0,
                f64::from(pad_point[1]),
            ),
            1.0,
            down_at + Duration::from_millis(20),
        );
        let second_finger_end = input.touch_capture_end().expect("cierre registrado");
        assert_eq!(second_finger_end.serial, first_serial);
        assert_eq!(second_finger_end.widget, touch_end);
        assert!(
            second_finger_end.cancelled,
            "el segundo dedo cancela la captura"
        );
        assert!(!second_finger_end.started, "nunca superó el slop");
        assert_eq!(input.active_touch(), None, "el gesto se cerró");

        // Sin pending, el pump con la señal no reabre ni toca la sesión viva.
        // Tras el cierre del segundo dedo tampoco hay widget bajo el dedo.
        assert!(!poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            None,
            Some(second_finger_end),
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "sin show duplicado sin pending"
        );
        assert_eq!(guard.fake().borrow().hides, 0, "el menú nunca se ocultó");
        assert!(
            guard.fake().borrow().visible,
            "el ActionMode sigue visible en el presenter"
        );
        {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "gesto vivo");
            assert_eq!(
                selection.native_token(),
                Some(first_token),
                "token original intacto"
            );
            assert_eq!(selection.handles(), Some(handles), "handles intactos");
        }
        assert!(
            matches!(tree.paint(field.ids.selection), Paint::Solid { .. }),
            "resaltado intacto"
        );

        // Ruta equivalente de cancelación de la app: captura nueva + cancel.
        input.handle_window_event_at(
            &mut tree,
            VIEWPORT,
            &touch(
                TouchPhase::Started,
                3,
                f64::from(pad_point[0]),
                f64::from(pad_point[1]),
            ),
            1.0,
            down_at + Duration::from_millis(100),
        );
        let second_serial = input.touch_drag_serial().expect("captura armada de nuevo");
        assert_ne!(second_serial, first_serial, "serial nuevo por gesto");
        input.cancel_touch_gestures(&mut tree);
        let cancel_end = input.touch_capture_end().expect("cierre registrado");
        assert_eq!(cancel_end.serial, second_serial);
        assert_eq!(cancel_end.widget, touch_end);
        assert!(cancel_end.cancelled, "cancelación explícita");
        assert!(!cancel_end.started);
        assert!(!poll_platform_selection_menu_with_capture(
            &mut tree,
            None,
            None,
            Some(cancel_end),
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "la cancelación tampoco reabre"
        );
        assert_eq!(guard.fake().borrow().hides, 0);
        assert!(guard.fake().borrow().visible);
        assert_eq!(
            field.touch_selection.borrow().native_token(),
            Some(first_token),
            "el menú visible conserva su token"
        );
        assert!(field.touch_selection.borrow().is_active());
        assert_eq!(changes.get(), 0, "sin on_change espurio");
    }

    /// D1: `Cancelled` descarta el pending sin `show` y mantiene el contrato de
    /// restauración/deselección/cleanup; un `Ended` posterior es no-op.
    #[test]
    fn native_presenter_cancelled_discards_pending_without_show() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);

        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        assert!(
            field
                .touch_selection
                .borrow()
                .pending_long_press()
                .is_some(),
            "fixture: pending preparado"
        );
        assert!(
            selection_gesture_pending(&tree),
            "D4: Started diferido registra el gesto"
        );

        long_press(&mut tree, &field, LongPressPhase::Cancelled, [x, 10.0]);

        assert!(
            !selection_gesture_pending(&tree),
            "D4: Cancelled descarta el pending y la protección"
        );
        assert_eq!(guard.fake().borrow().shows.len(), 0, "Cancelled no abre");
        let selection = field.touch_selection.borrow();
        assert!(!selection.is_active());
        assert!(selection.pending_long_press().is_none());
        assert!(selection.handles().is_none());
        assert!(selection.menu().is_none());
        assert!(selection.watcher().is_none());
        assert!(selection.native_token().is_none());
        assert_eq!(selection.menu_flags(), (false, false), "gesto limpiado");
        drop(selection);
        assert!(
            field.state().borrow().selection().is_none(),
            "Cancelled sin base deselecciona"
        );
        assert_eq!(tree.post_layout_hook_count(), 0);

        long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);
        assert_eq!(guard.fake().borrow().shows.len(), 0, "sin pending no abre");
    }

    /// D1: la rama caret difiere el show y el `Ended` lo reabre con el
    /// `start_position` y la intención exacta de IME, sin mover el caret ni
    /// crear tiradores.
    #[test]
    fn native_presenter_near_caret_defers_and_reopens_from_start_position() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_cursor_at_char(3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let point = caret_window_point(&mut tree, &field);

        long_press(&mut tree, &field, LongPressPhase::Started, point);

        assert_eq!(guard.fake().borrow().shows.len(), 0);
        assert_eq!(field.state().borrow().cursor(), 3);
        assert_eq!(field.state().borrow().selection(), None);
        let selection = field.touch_selection.borrow();
        let pending = selection
            .pending_long_press()
            .copied()
            .expect("pending caret");
        assert_eq!(pending.branch, PendingLongPressBranch::Caret);
        assert_eq!(pending.start_position, point);
        assert_eq!(pending.ime_intent, Some(None), "IME exacto capturado");
        assert!(selection.handles().is_none());
        assert_eq!(selection.native_token(), None);
        assert_eq!(
            selection.menu_flags(),
            (false, true),
            "la rama caret no adjunta tiradores"
        );
        drop(selection);
        assert!(
            selection_gesture_pending(&tree),
            "D4: la rama caret también registra el gesto diferido"
        );

        long_press(&mut tree, &field, LongPressPhase::Ended, point);

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 1, "el Ended abre una sola vez");
        assert!(
            !selection_gesture_pending(&tree),
            "D4: Ended consumió el pending"
        );
        assert!(shows[0].mask.contains(SelectionAction::SelectAll));
        assert!(!shows[0].mask.contains(SelectionAction::Paste));
        assert_eq!(field.state().borrow().cursor(), 3, "el caret no se mueve");
        assert_eq!(field.state().borrow().selection(), None);
        assert_eq!(tree.ime_active(), None);
        let selection = field.touch_selection.borrow();
        assert_eq!(selection.native_token(), Some(shows[0].token));
        assert!(selection.handles().is_none());
        assert!(selection.menu().is_none());
    }

    /// D1 robustez: sin geometría final, el `Ended` diferido de palabra NO
    /// aborta: reabre con `pending.start_position` como rect point y solicita
    /// exactamente un `show` conservando máscara/selección/IME.
    #[test]
    fn native_deferred_word_ended_without_layout_uses_start_position_for_one_show() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().select_word_at(1);
        // Sin `compute_field_layout`: no hay geometría final disponible.
        let start = [23.0, 17.0];
        assert!(
            field
                .touch_selection
                .borrow_mut()
                .begin(field.ids.container)
        );
        {
            let mut selection = field.touch_selection.borrow_mut();
            selection.set_menu_flags(true, true);
            selection.set_pending_long_press(PendingLongPress {
                start_position: start,
                ime_intent: Some(None),
                branch: PendingLongPressBranch::Word,
            });
        }
        register_pending_selection_gesture(&tree, field.ids.container, &field.touch_selection);

        field.end_touch_selection(&mut tree);

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(
            shows.len(),
            1,
            "sin geometría, el Ended intenta un único show"
        );
        assert_eq!(
            shows[0].rect,
            SelectionMenuRect::point(start),
            "el rect fallback nace de pending.start_position"
        );
        assert!(shows[0].mask.contains(SelectionAction::Copy));
        assert!(
            !crate::text_selection::selection_gesture_pending(&tree),
            "pending consumido"
        );
    }

    /// D1: la cadena de gestos abre un token nuevo solo en `Ended`; un
    /// `Dismiss` del token viejo no cierra ni colapsa el gesto nuevo.
    #[test]
    fn native_presenter_stale_token_does_not_kill_chained_gesture() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let text = "Ana María";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let x_ana = window_x_for_char(&mut tree, &field, text, 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_ana, 10.0]);
        long_press(&mut tree, &field, LongPressPhase::Ended, [x_ana, 10.0]);
        let first_token = field
            .touch_selection
            .borrow()
            .native_token()
            .expect("primer token");
        assert_eq!(guard.fake().borrow().shows.len(), 1);
        assert_eq!(guard.fake().borrow().hides, 0);

        let x_maria = window_x_for_char(&mut tree, &field, text, 6);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_maria, 10.0]);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            1,
            "el Started nuevo no muestra todavía"
        );
        assert_eq!(guard.fake().borrow().hides, 1, "cierre programático previo");
        assert!(field.touch_selection.borrow().native_token().is_none());
        long_press(&mut tree, &field, LongPressPhase::Ended, [x_maria, 10.0]);

        let shows = guard.fake().borrow().shows.clone();
        assert_eq!(shows.len(), 2);
        let second_token = field
            .touch_selection
            .borrow()
            .native_token()
            .expect("segundo token");
        assert_eq!(second_token, shows[1].token);
        assert_ne!(second_token, first_token, "token nuevo");
        assert_eq!(field.state().borrow().selection(), Some((4, 9)));

        let hides_before = guard.fake().borrow().hides;
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: first_token });
        assert!(
            !poll_platform_selection_menu(&mut tree),
            "el Dismiss viejo no pertenece al gesto actual"
        );
        assert_eq!(guard.fake().borrow().hides, hides_before);
        assert_eq!(
            field.state().borrow().selection(),
            Some((4, 9)),
            "el token viejo no colapsa la selección nueva"
        );
        let selection = field.touch_selection.borrow();
        assert!(selection.is_active());
        assert_eq!(selection.native_token(), Some(second_token));
        assert!(selection.handles().is_some());
    }

    #[test]
    fn open_context_menu_attach_handles_false_preserves_selection_caret_and_ime() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let state_rc = field.state();
        state_rc.borrow_mut().insert_str("Ana María");
        {
            let mut state = state_rc.borrow_mut();
            state.set_selection(0, 3);
        }
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        tree.set_focus(None);
        tree.set_ime_active(field.widget(), false);
        let selection_before = state_rc.borrow().selection();
        let cursor_before = state_rc.borrow().cursor();

        let opened = field.open_context_menu(&mut tree, [40.0, 12.0], false, true);

        assert!(opened);
        assert_eq!(state_rc.borrow().selection(), selection_before);
        assert_eq!(state_rc.borrow().cursor(), cursor_before);
        assert!(
            field.touch_selection.borrow().handles().is_none(),
            "attach_handles=false no crea tiradores"
        );
        assert_eq!(tree.focused(), None, "preserve_ime no mueve el foco");
        assert_eq!(tree.ime_active(), None, "preserve_ime conserva IME apagado");
        assert!(field.touch_selection.borrow().native_token().is_some());
        assert!(field.touch_selection.borrow().menu().is_none());
        assert_eq!(tree.children(root).len(), 2);
    }

    #[test]
    fn native_show_failed_fallback_preserves_mac_flags_without_handles_or_ime() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let state_rc = field.state();
        state_rc.borrow_mut().insert_str("Ana María");
        state_rc.borrow_mut().set_selection(0, 3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        tree.set_focus(None);
        assert!(field.open_context_menu(&mut tree, [40.0, 12.0], false, true));
        let token = field
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(poll_platform_selection_menu(&mut tree));

        assert!(field.touch_selection.borrow().menu().is_some());
        assert_eq!(field.touch_selection.borrow().menu_flags(), (false, true));
        assert!(
            field.touch_selection.borrow().handles().is_none(),
            "re-open no crea tiradores con attach_handles=false"
        );
        assert_eq!(tree.ime_active(), None, "preserve_ime conserva IME apagado");
    }

    #[test]
    fn native_show_failed_falls_back_to_engine_menu_once() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);
        let token = field
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa");
        let handles = field.touch_selection.borrow().handles().expect("tiradores");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(poll_platform_selection_menu(&mut tree));
        let menu = field
            .touch_selection
            .borrow()
            .menu()
            .expect("fallback engine una vez");
        assert!(tree.contains(menu.root));
        assert!(field.touch_selection.borrow().native_token().is_none());
        assert!(tree.contains(handles.start), "tiradores conservados");
        assert_eq!(tree.ime_active(), None);

        // El mismo evento/token ya no vuelve a abrir otro menú.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(!poll_platform_selection_menu(&mut tree));
        assert_eq!(field.touch_selection.borrow().menu(), Some(menu));
    }

    #[test]
    fn native_action_poll_cuts_once_after_cleanup() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);
        let token = field
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa");
        let handles = field.touch_selection.borrow().handles().expect("tiradores");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Cut,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(field.text(), " María", "usa la ruta handle_key cmd+x");
        assert_eq!(changes.get(), 1, "on_change una vez");
        assert!(!field.touch_selection.borrow().is_active());
        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(field.touch_selection.borrow().handles().is_none());
        assert!(!tree.contains(handles.start));
        assert_eq!(tree.ime_active(), None);

        // Sin eventos pendientes, el poll es no-op.
        assert!(!poll_platform_selection_menu(&mut tree));
        assert_eq!(changes.get(), 1);
    }

    #[test]
    fn editor_mask_is_exact_for_selection_editable_and_empty_text() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str("Ana");

        // Editable + selección: Copy/Cut/SelectAll; Paste sin backend no.
        field.state().borrow_mut().set_selection(0, 3);
        let mask = field.menu_mask();
        assert!(mask.contains(SelectionAction::Copy));
        assert!(mask.contains(SelectionAction::Cut));
        assert!(mask.contains(SelectionAction::SelectAll));
        assert!(!mask.contains(SelectionAction::Paste));

        // Sin selección: Copy/Cut no, SelectAll sí.
        field.state().borrow_mut().deselect();
        let mask = field.menu_mask();
        assert!(!mask.contains(SelectionAction::Copy));
        assert!(!mask.contains(SelectionAction::Cut));
        assert!(mask.contains(SelectionAction::SelectAll));

        // Texto vacío: sin acciones de selección/copia.
        field.set_value(&mut tree, "");
        let mask = field.menu_mask();
        assert!(mask.is_empty(), "sin texto ni selección no hay acciones");

        // Read-only + selección: Copy/SelectAll; mutaciones ocultas.
        field.set_value(&mut tree, "Ana");
        field.state().borrow_mut().set_selection(0, 3);
        field.set_editable(&mut tree, false);
        field.state().borrow_mut().set_selection(0, 3);
        let mask = field.menu_mask();
        assert!(mask.contains(SelectionAction::Copy));
        assert!(mask.contains(SelectionAction::SelectAll));
        assert!(!mask.contains(SelectionAction::Cut), "read-only oculta Cut");
        assert!(
            !mask.contains(SelectionAction::Paste),
            "read-only oculta Paste"
        );
    }

    #[test]
    fn text_field_empty_mask_context_is_noop_without_handles_or_watcher() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        assert!(!field.open_context_menu(&mut tree, [10.0, 10.0], true, false));
        assert_eq!(guard.fake().borrow().shows.len(), 0);
        let selection = field.touch_selection.borrow();
        assert!(!selection.is_active());
        assert!(selection.menu().is_none());
        assert!(selection.watcher().is_none());
        assert!(selection.handles().is_none());
    }

    #[test]
    fn read_only_context_fallback_offers_only_copy_and_select_all() {
        let guard = install_fake(FakeShowMode::Unavailable);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, "Ana María");
        field.state().borrow_mut().set_selection(0, 3);
        field.set_editable(&mut tree, false);
        field.state().borrow_mut().set_selection(0, 3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        assert!(field.open_context_menu(&mut tree, [40.0, 12.0], false, true));
        let menu = field.touch_selection.borrow().menu().expect("fallback");
        let labels: Vec<String> = tree
            .children(menu.root)
            .iter()
            .map(|item| menu_item_label(&tree, *item))
            .collect();
        assert_eq!(
            labels,
            vec!["Copiar".to_string(), "Seleccionar todo".to_string()],
            "read-only no ofrece Cut/Paste"
        );
        assert!(menu.items[0].is_some(), "Copy presente");
        assert!(menu.items[1].is_none(), "Cut ausente");
        assert!(menu.items[2].is_none(), "Paste ausente");
        assert!(menu.items[3].is_some(), "SelectAll presente");

        // Elegir Copy no muta y no dispara on_change.
        let copy_item = menu.items[0].expect("Copy");
        tree.invoke_on_click(copy_item);
        assert_eq!(field.text(), "Ana María");
        assert_eq!(changes.get(), 0);
        assert!(field.touch_selection.borrow().menu().is_none());
        assert_eq!(guard.fake().borrow().shows.len(), 1);
    }

    #[test]
    fn read_only_rejects_defective_cut_from_presenter_and_dispatch() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, "Ana María");
        field.state().borrow_mut().set_selection(0, 3);
        field.set_editable(&mut tree, false);
        field.state().borrow_mut().set_selection(0, 3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        assert!(field.open_context_menu(&mut tree, [40.0, 12.0], false, true));
        let token = field
            .touch_selection
            .borrow()
            .native_token()
            .expect("sesión nativa");
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Cut,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(field.text(), "Ana María", "Cut fuera de mask no muta");
        assert_eq!(changes.get(), 0);
        assert!(!field.touch_selection.borrow().is_active());

        // Defensa adicional si un callback defectuoso llama al dispatcher.
        field.dispatch_selection_action(&mut tree, SelectionAction::Cut, None);
        field.dispatch_selection_action(&mut tree, SelectionAction::Paste, None);
        assert_eq!(field.text(), "Ana María");
        assert_eq!(changes.get(), 0);
    }

    // ------------------------------------------------------------------
    // S2-S4: viewport horizontal, reveal y geometría de tiradores
    // ------------------------------------------------------------------

    fn long_field(width: f32, text: &str) -> (WidgetTree, WidgetId, TextField) {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width,
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        (tree, root, field)
    }

    fn field_text_layout(tree: &mut WidgetTree, field: &TextField, text: &str) -> TextLayout {
        let style = TextStyle {
            font_size: field.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        tree.text_system_mut().layout_text(text, &style, None)
    }

    fn caret_visible(tree: &mut WidgetTree, field: &TextField, index: usize, text: &str) -> bool {
        let layout = field_text_layout(tree, field, text);
        let caret_x = layout.caret_x(index);
        let content_width = tree
            .layout(field.ids.container)
            .map_or(0.0, |layout| layout.content_box_width());
        let offset = tree.scroll_offset(field.ids.container)[0];
        caret_x >= offset - 0.5
            && caret_x + field.visuals.caret_width <= offset + content_width + 0.5
    }

    /// 38. Long text crea overflow horizontal real y el label/contenido excede
    ///     el content box (el árbol recorta la escena); el vacío/corto queda en
    ///     0 y los 4 hijos/no enfocables se conservan.
    #[test]
    fn long_text_scrolls_horizontally_while_short_and_empty_keep_zero() {
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root, field) = long_field(80.0, long);
        compute_field_layout(&mut tree, root);

        assert!(
            tree.scrollable(field.widget()),
            "el contenedor existente es el viewport scrolleable"
        );
        let max = tree.scroll_max(field.widget());
        assert!(max[0] > 0.0, "texto largo produce scroll_max.x > 0");
        assert_eq!(max[1], 0.0, "el eje Y está enmascarado");
        assert_eq!(tree.scroll_offset(field.widget()), [0.0, 0.0]);
        let content_width = tree
            .layout(field.widget())
            .expect("layout del contenedor")
            .content_box_width();
        let label_width = tree
            .layout(field.ids.label)
            .expect("layout del label")
            .size
            .width;
        assert!(
            label_width > content_width,
            "el label supera el content box: la escena se recorta (label={label_width}, content={content_width})"
        );
        assert_eq!(
            tree.children(field.widget()).len(),
            4,
            "sin wrapper: selección, label, placeholder y caret"
        );
        for child in tree.children(field.widget()).to_vec() {
            assert!(!tree.widget_data(child).focusable());
        }

        // Vacío: sin overflow ni offset, y el placeholder no se desplaza.
        let (mut empty, empty_root) = tree_with_root();
        let empty_field = TextField::new(
            &mut empty,
            empty_root,
            TextFieldOpts {
                width: 80.0,
                placeholder: "Escribe".to_string(),
                ..TextFieldOpts::default()
            },
        );
        compute_field_layout(&mut empty, empty_root);
        assert_eq!(empty.scroll_max(empty_field.widget())[0], 0.0);
        assert_eq!(empty.scroll_offset(empty_field.widget()), [0.0, 0.0]);
        let placeholder_origin = empty
            .layout(empty_field.ids.placeholder)
            .expect("layout del placeholder")
            .location;
        assert_eq!(
            placeholder_origin.x,
            empty_field.visuals.horizontal_padding.get(),
            "el placeholder vacío arranca en el padding"
        );
    }

    /// 39. Teclear al final auto-scrollea; el caret queda íntegro en el
    ///     content box, Home vuelve a 0, el blur sin selección resetea y el
    ///     hook de reveal no queda instalado.
    #[test]
    fn typing_at_end_auto_reveals_caret_and_home_or_blur_resets() {
        let text = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 80.0,
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        for ch in text.chars() {
            assert!(tree.invoke_on_key(field.widget(), &key_char(ch)));
        }
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();

        assert_eq!(field.text(), text);
        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "teclear al final revela el caret moviendo el viewport"
        );
        let cursor = field.state().borrow().cursor();
        assert!(
            caret_visible(&mut tree, &field, cursor, text),
            "el caret final queda completo dentro del content box"
        );
        assert!(matches!(tree.paint(field.ids.caret), Paint::Solid { .. }));
        assert_eq!(
            tree.post_layout_hook_count(),
            0,
            "el hook post-layout se limpia tras consumir el reveal"
        );

        assert!(tree.invoke_on_key(field.widget(), &key_named(EngineKey::Home)));
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        assert_eq!(field.state().borrow().cursor(), 0);
        assert_eq!(
            tree.scroll_offset(field.widget())[0],
            0.0,
            "Home vuelve al inicio y revela el offset 0"
        );

        // Volver al final y perder el foco sin selección resetea a 0.
        assert!(tree.invoke_on_key(field.widget(), &key_named(EngineKey::End)));
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        assert!(tree.scroll_offset(field.widget())[0] > 0.0);
        tree.set_focus(None);
        assert_eq!(field.state().borrow().selection(), None);
        assert_eq!(
            tree.scroll_offset(field.widget()),
            [0.0, 0.0],
            "sin foco ni selección el offset vuelve a 0"
        );
    }

    /// 40. Un click desplazado suma el scroll X al índice; el menú acompaña
    ///     el offset en X.
    #[test]
    fn displaced_click_and_menu_rect_use_scroll_x() {
        let text = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root, field) = long_field(80.0, text);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        let max = tree.scroll_max(field.widget())[0];
        assert!(max > 0.0);
        let offset = (max * 0.5).min(max);
        tree.set_scroll_offset(field.widget(), [offset, 0.0]);

        let index = 24;
        let x = window_x_for_char(&mut tree, &field, text, index);
        tree.invoke_on_click_at(field.widget(), [x, 10.0]);
        assert_eq!(
            field.state().borrow().cursor(),
            index,
            "el click resta el scroll X para mapear el índice correcto"
        );

        field.state().borrow_mut().set_selection(2, 6);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let rect = field.touch_menu_rect(&mut tree).expect("rect del menú");
        let layout = field_text_layout(&mut tree, &field, text);
        let (local_x, _) = layout.selection_span(2, 6);
        let origin = tree
            .layout(field.widget())
            .expect("layout del contenedor")
            .location;
        let painted_x = origin.x + field.visuals.horizontal_padding.get() + local_x
            - tree.scroll_offset(field.widget())[0];
        // 1G: el rect del menú se recorta a la zona visible.
        let visible = crate::text_selection::visible_window_rect(&tree, field.widget())
            .expect("zona visible del campo");
        let expected_x = painted_x.max(visible[0]);
        assert!(
            (rect.x - expected_x).abs() <= 0.5,
            "el rect del menú descuenta scroll X y se recorta a lo visible \
             (x={}, pintado={painted_x}, esperado={expected_x})",
            rect.x
        );

        let fallback =
            super::selection_menu_position(&mut tree, &field.ids, &field.state, &field.visuals)
                .expect("fallback del menú");
        let container = tree.layout(field.widget()).expect("contenedor");
        let caret_top = ((field.visuals.height - field.visuals.caret_height) * 0.5).max(0.0);
        let expected_y = origin.y
            + container.border.top
            + caret_top
            + field.visuals.caret_height
            + HANDLE_TEXT_GAP
            + HANDLE_SIZE
            + MENU_HANDLE_MARGIN;
        assert!(
            (fallback[1] - expected_y).abs() <= 0.5,
            "el fallback queda debajo del tirador (y={}, esperado={expected_y})",
            fallback[1]
        );
    }

    /// 41. Los tiradores se colocan bajo el caret con el helper (top exacto y
    ///     X centrada), escapan ambos del viewport y el círculo completo es
    ///     hittable fuera del content box.
    #[test]
    fn handles_use_helper_geometry_escape_and_are_hittable_outside_content() {
        let text = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root, field) = long_field(80.0, text);
        compute_field_layout(&mut tree, root);
        let x = window_x_for_char(&mut tree, &field, text, 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("tiradores");
        assert_eq!(field.state().borrow().selection(), Some((0, text.len())));
        compute_field_layout(&mut tree, root);
        let layout = field_text_layout(&mut tree, &field, text);
        let caret_top = ((field.visuals.height - field.visuals.caret_height) * 0.5).max(0.0);

        for (label, id, caret_x) in [
            ("inicio", handles.start, layout.caret_x(0)),
            ("fin", handles.end, layout.caret_x(text.len())),
        ] {
            let location = tree.layout(id).expect("layout del tirador").location;
            let origin = handle_origin_below(
                field.visuals.horizontal_padding.get() + caret_x,
                caret_top + field.visuals.caret_height,
            );
            // `WidgetTree::layout` devuelve el layout final con snap a píxel
            // entero: la expectativa analítica fraccionaria se redondea al
            // mismo grid. La tolerancia estricta sigue detectando fórmulas
            // incorrectas.
            let expected = [origin[0].round(), origin[1].round()];
            assert!((location.x - expected[0]).abs() <= 1.0e-3, "{label}: x");
            assert!((location.y - expected[1]).abs() <= 1.0e-3, "{label}: top");
            let expected_bottom =
                (caret_top + field.visuals.caret_height + HANDLE_TEXT_GAP).round();
            assert!(
                (location.y - expected_bottom).abs() <= 1.0e-3,
                "{label}: gap del helper"
            );
            assert!(
                tree.widget_data(id).scroll_clip_escape(),
                "{label}: el caret single-line visible escapa ambos tiradores"
            );
        }

        let end = handles.end;
        let layout = tree.layout(end).expect("layout del fin");
        let point = [
            tree.layout(field.widget()).expect("contenedor").location.x + layout.location.x + 9.0
                - tree.scroll_offset(field.widget())[0],
            tree.layout(field.widget()).expect("contenedor").location.y + layout.location.y + 9.0,
        ];
        let container_bottom =
            tree.layout(field.widget()).expect("contenedor").location.y + field.visuals.height;
        assert!(
            point[1] > container_bottom,
            "el centro del tirador cae fuera del content box"
        );
        assert_eq!(
            crate::input::hit_test(&tree, VIEWPORT, point),
            Some(end),
            "el tirador completo sigue siendo hittable"
        );
    }

    /// 42. Una selección más ancha que el viewport revela el extremo ACTIVO;
    ///     si cabe, ambos extremos quedan visibles.
    #[test]
    fn selection_reveal_prioritizes_active_endpoint_when_it_does_not_fit() {
        let text = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root, field) = long_field(80.0, text);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        assert!(tree.invoke_on_key(field.widget(), &key_cmd('a')));
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, text.len())),
            "cmd+a selecciona todo"
        );
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();

        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "selección extensa: el extremo activo (final) se revela"
        );
        let caret = field.state().borrow().cursor();
        assert!(
            caret_visible(&mut tree, &field, caret, text),
            "el extremo activo queda visible"
        );
        assert_eq!(tree.post_layout_hook_count(), 0);

        // Selección corta: entra completa y el reveal no necesita mover el
        // offset (0) porque ambos extremos ya caben.
        field.state().borrow_mut().set_selection(0, 3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        tree.set_scroll_offset(field.widget(), [0.0, 0.0]);
        field.arm_reveal(&mut tree);
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        assert_eq!(
            tree.scroll_offset(field.widget())[0],
            0.0,
            "una selección que cabe no desplaza el viewport"
        );
    }

    /// 43. S5/H1: en la selección táctil de una palabra larga el reveal corre
    ///     ANTES de medir/abrir el menú: fallback y rect usan el offset final
    ///     (no la geometría previa) y coinciden con la posición pintada.
    #[test]
    fn touch_selection_reveals_before_menu_geometry() {
        // Solo letras: `select_word_at` no puede partir el fixture en un
        // límite letra/dígito y la palabra seleccionada es todo el texto.
        let text = "abcdefghijklmnopqrstuvwxyzabcdefghij";
        let (mut tree, root, field) = long_field(80.0, text);
        field.state().borrow_mut().set_cursor_at_char(0);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        assert_eq!(tree.scroll_offset(field.widget())[0], 0.0);

        // Press sobre el último glifo: selecciona la palabra larga (todo el
        // texto) y el extremo activo cae fuera del viewport, forzando reveal.
        let x = window_x_for_char(&mut tree, &field, text, text.len() - 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, text.len())),
            "la palabra larga seleccionada es todo el texto"
        );
        let offset = tree.scroll_offset(field.widget())[0];
        assert!(
            offset > 0.0,
            "el reveal desplaza el viewport antes del menú"
        );

        // El menú engine se posiciona con el fallback: debe ser el POST-reveal.
        let fallback =
            super::selection_menu_position(&mut tree, &field.ids, &field.state, &field.visuals)
                .expect("fallback post-reveal");
        compute_field_layout(&mut tree, root);
        let menu = field.touch_selection.borrow().menu().expect("menú abierto");
        let menu_x = tree.layout(menu.root).expect("layout del menú").location.x;
        assert!(
            (menu_x - fallback[0]).abs() <= 0.5,
            "el menú usa el fallback post-reveal (menu_x={menu_x}, fallback={})",
            fallback[0]
        );
        let stale_x = fallback[0] + offset;
        assert!(
            (menu_x - stale_x).abs() > 1.0,
            "el menú NO usa la geometría del offset anterior"
        );

        // El rect del menú también descuenta el offset final y coincide con el
        // span pintado de la selección.
        let rect = field.touch_menu_rect(&mut tree).expect("rect del menú");
        let layout = field_text_layout(&mut tree, &field, text);
        let (local_x, _) = layout.selection_span(0, text.len());
        let origin = tree
            .layout(field.widget())
            .expect("layout del contenedor")
            .location;
        let painted_x = origin.x + field.visuals.horizontal_padding.get() + local_x
            - tree.scroll_offset(field.widget())[0];
        // 1G: el rect del menú se recorta a la zona visible.
        let visible = crate::text_selection::visible_window_rect(&tree, field.widget())
            .expect("zona visible del campo");
        let expected_x = painted_x.max(visible[0]);
        assert!(
            (rect.x - expected_x).abs() <= 0.5,
            "el rect usa el offset post-reveal y se recorta a lo visible \
             (rect={}, pintado={painted_x}, esperado={expected_x})",
            rect.x
        );
    }

    /// 44. S5/H2: el fallback del menú se ancla al extremo ACTIVO, no al máximo
    ///     del rango, en una selección inversa (`anchor > caret`).
    #[test]
    fn selection_menu_fallback_uses_active_caret_for_reverse_selection() {
        let text = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root, field) = long_field(80.0, text);
        compute_field_layout(&mut tree, root);
        field.state().borrow_mut().set_selection(30, 6);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        // `selection()` devuelve el rango ORDENADO; la dirección ancla→caret
        // vive en `anchored_selection()`. Fijamos ambos contratos.
        assert_eq!(
            field.state().borrow().anchored_selection(),
            (30, 6),
            "fixture: selección inversa (anchor > caret)"
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((6, 30)),
            "fixture: rango ordenado"
        );
        let fallback =
            super::selection_menu_position(&mut tree, &field.ids, &field.state, &field.visuals)
                .expect("fallback del menú");
        let layout = field_text_layout(&mut tree, &field, text);
        let origin = tree
            .layout(field.widget())
            .expect("layout del contenedor")
            .location;
        let offset = tree.scroll_offset(field.widget())[0];
        let active_x =
            origin.x + field.visuals.horizontal_padding.get() + layout.caret_x(6) - offset;
        let far_x = origin.x + field.visuals.horizontal_padding.get() + layout.caret_x(30) - offset;
        assert!(
            (fallback[0] - active_x).abs() <= 0.5,
            "el fallback apunta al caret activo izquierdo (x={}, esperado={active_x})",
            fallback[0]
        );
        assert!(
            (fallback[0] - far_x).abs() > 1.0,
            "no apunta al extremo máximo del rango"
        );
    }

    /// 45. S5/H3: foco por teclado (Tab/click) sobre texto largo con el caret
    ///     final fuera del viewport revela sin esperar la primera tecla; el hook
    ///     post-layout queda limpio (sin hooks perpetuos).
    #[test]
    fn focus_reveals_offscreen_caret_without_keypress() {
        let text = "abcdefghijklmnopqrstuvwxyz0123456789";
        let (mut tree, root, field) = long_field(80.0, text);
        field.state().borrow_mut().set_cursor_at_char(text.len());
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let _ = tree.run_post_layout_hooks();
        assert_eq!(
            tree.scroll_offset(field.widget())[0],
            0.0,
            "sin foco no se revela"
        );
        assert_eq!(tree.post_layout_hook_count(), 0);

        // Tab/click: `set_focus` dispara `on_focus` → `sync_visuals` público.
        tree.set_focus(Some(field.widget()));
        assert!(
            tree.scroll_offset(field.widget())[0] > 0.0,
            "el foco revela el caret final sin teclas"
        );
        assert!(
            caret_visible(&mut tree, &field, text.len(), text),
            "el caret final queda visible"
        );
        assert_eq!(
            tree.post_layout_hook_count(),
            0,
            "el reveal por foco no deja hooks pendientes"
        );
    }

    /// 46. Regresión S-E: un `Started` sobre OTRA palabra (la central "desde")
    ///     con menú/selección previos abiertos reemplaza el gesto completo. La
    ///     selección resultante NO queda colapsada, nacen DOS tiradores nuevos
    ///     (los previos mueren), el menú engine se reabre y la base/ancla
    ///     describen el gesto nuevo recordando la selección anterior.
    #[test]
    fn long_press_started_on_new_word_with_engine_menu_open_replaces_gesture() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let text = "Ana desde María";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        let x_ana = window_x_for_char(&mut tree, &field, text, 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_ana, 10.0]);
        let (old_menu, old_handles) = {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "fixture: gesto previo abierto");
            let menu = selection.menu().expect("menú previo abierto");
            let handles = selection.handles().expect("tiradores previos");
            (menu, handles)
        };
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert!(tree.contains(old_menu.root));

        // Segundo long press REAL sobre la palabra CENTRAL "desde": el gesto
        // previo se cierra y la selección nueva se aplica sobre el modelo.
        let x_desde = window_x_for_char(&mut tree, &field, text, 6);
        assert_ne!(x_desde, x_ana, "fixture: press en otra palabra");
        long_press(&mut tree, &field, LongPressPhase::Started, [x_desde, 10.0]);

        let (start, end) = field
            .state()
            .borrow()
            .selection()
            .expect("la selección nueva NO debe colapsar");
        assert_eq!(
            (start, end),
            (4, 9),
            "long press selecciona la palabra UAX bajo el dedo"
        );
        assert_ne!(start, end, "selección no colapsada");
        assert_eq!(
            field
                .text()
                .chars()
                .skip(start)
                .take(end - start)
                .collect::<String>(),
            "desde",
            "la palabra central queda seleccionada completa"
        );
        assert_eq!(
            field.state().borrow().anchored_selection(),
            (4, 9),
            "el ancla nueva es el inicio de 'desde', no la selección previa"
        );

        let selection = field.touch_selection.borrow();
        assert!(selection.is_active(), "el gesto nuevo queda activo");
        assert_eq!(
            selection.base_selection().map(SelectionEndpoints::ordered),
            Some((0, 3)),
            "la base recuerda la selección previa para Cancelled"
        );
        assert_eq!(
            selection.word_anchor(),
            Some(start),
            "el ancla del gesto coincide con el inicio de la palabra nueva"
        );
        let handles = selection.handles().expect("dos tiradores del gesto nuevo");
        let menu = selection
            .menu()
            .expect("menú reabierto para la palabra nueva");
        assert_ne!(handles.start, handles.end, "dos tiradores distintos");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(
            !tree.contains(old_handles.start) && !tree.contains(old_handles.end),
            "los tiradores del gesto previo mueren"
        );
        assert_ne!(menu.root, old_menu.root);
        assert!(!tree.contains(old_menu.root), "el menú previo se destruye");
        assert!(tree.contains(menu.root), "el menú nuevo queda vivo");
        assert!(menu.items[0].is_some(), "Copy para la nueva selección");
        assert!(menu.items[1].is_some(), "Cut para la nueva selección");
        assert!(menu.items[2].is_none(), "Paste sin clipboard");
        assert!(menu.items[3].is_some(), "SelectAll disponible");
        drop(selection);

        assert_eq!(
            tree.touch_drag_ancestor_or_self(handles.start),
            Some(handles.start),
            "el tirador inicial captura drag táctil"
        );
        assert_eq!(
            tree.touch_drag_ancestor_or_self(handles.end),
            Some(handles.end),
            "el tirador final captura drag táctil"
        );
        assert!(
            tree.touch_drag_ancestor_or_self(field.widget()).is_none(),
            "el contenedor NO tiene on_touch_drag"
        );
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), None, "el gesto conserva el IME apagado");
        assert_eq!(changes.get(), 0, "seleccionar/abrir menú no edita");

        // Sin ruta nativa el pump no debe cerrar el menú engine recién abierto.
        assert!(!poll_platform_selection_menu(&mut tree));
        assert_eq!(field.state().borrow().selection(), Some((4, 9)));
        assert!(tree.contains(menu.root));
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
    }

    /// 47. Regresión S-E (ruta nativa, D1): cada `Started` prepara el gesto y
    ///     cierra la sesión anterior programáticamente; el `show` de cada token
    ///     ocurre una sola vez en su `Ended`. Queda UNA sola ruta nativa
    ///     vigente, dos tiradores vivos y una base/ancla coherentes. Un
    ///     `Dismiss` de la sesión vieja no colapsa la selección nueva ni oculta
    ///     su menú; solo el token nuevo cierra el gesto.
    #[test]
    fn long_press_started_on_new_word_with_native_menu_open_keeps_single_route() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let text = "Ana desde María";
        field.state().borrow_mut().insert_str(text);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        let x_ana = window_x_for_char(&mut tree, &field, text, 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_ana, 10.0]);
        {
            let selection = field.touch_selection.borrow();
            assert!(
                selection.native_token().is_none(),
                "D1: el Started no muestra el ActionMode"
            );
            assert!(selection.pending_long_press().is_some(), "pending D1");
            assert!(selection.handles().is_some(), "tiradores previos listos");
        }
        assert_eq!(guard.fake().borrow().shows.len(), 0);
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));

        long_press(&mut tree, &field, LongPressPhase::Ended, [x_ana, 10.0]);
        let (first_token, old_handles) = {
            let selection = field.touch_selection.borrow();
            let token = selection.native_token().expect("sesión nativa previa");
            let handles = selection.handles().expect("tiradores previos");
            (token, handles)
        };
        {
            let fake = guard.fake();
            let fake = fake.borrow();
            assert_eq!(fake.shows.len(), 1, "primer gesto: una sola ruta nativa");
            assert_eq!(fake.shows[0].token, first_token);
            assert_eq!(fake.shows[0].owner, field.widget());
        }
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));

        let x_desde = window_x_for_char(&mut tree, &field, text, 6);
        assert_ne!(x_desde, x_ana, "fixture: press en otra palabra");
        long_press(&mut tree, &field, LongPressPhase::Started, [x_desde, 10.0]);

        let (start, end) = field
            .state()
            .borrow()
            .selection()
            .expect("la selección nueva NO debe colapsar");
        assert_eq!(
            (start, end),
            (4, 9),
            "long press selecciona la palabra UAX bajo el dedo"
        );
        assert_ne!(start, end, "selección no colapsada");
        assert_eq!(
            field
                .text()
                .chars()
                .skip(start)
                .take(end - start)
                .collect::<String>(),
            "desde",
            "la palabra central queda seleccionada completa"
        );
        assert_eq!(
            field.state().borrow().anchored_selection(),
            (4, 9),
            "el ancla nueva es el inicio de 'desde', no la selección previa"
        );

        {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "el gesto nuevo queda activo");
            assert_eq!(
                selection.base_selection().map(SelectionEndpoints::ordered),
                Some((0, 3)),
                "la base recuerda la selección previa para Cancelled"
            );
            assert_eq!(
                selection.word_anchor(),
                Some(start),
                "el ancla del gesto coincide con el inicio de la palabra nueva"
            );
            assert!(
                selection.menu().is_none(),
                "la ruta nativa no monta menú custom"
            );
            assert!(
                selection.native_token().is_none(),
                "D1: el Started del segundo gesto no muestra todavía"
            );
            assert!(selection.pending_long_press().is_some(), "pending nuevo");
            let handles = selection.handles().expect("dos tiradores del gesto nuevo");
            assert_ne!(handles.start, handles.end, "dos tiradores distintos");
            assert!(tree.contains(handles.start) && tree.contains(handles.end));
            assert!(
                !tree.contains(old_handles.start) && !tree.contains(old_handles.end),
                "los tiradores del gesto previo mueren"
            );
        }
        {
            let fake = guard.fake();
            let fake = fake.borrow();
            assert_eq!(fake.shows.len(), 1, "el segundo Started no duplica el show");
            assert_eq!(fake.hides, 1, "solo se ocultó la sesión anterior");
            assert!(
                fake.events.is_empty(),
                "el reemplazo del gesto no encola Dismiss"
            );
        }

        long_press(&mut tree, &field, LongPressPhase::Ended, [x_desde, 10.0]);
        let (second_token, handles) = {
            let selection = field.touch_selection.borrow();
            let token = selection.native_token().expect("segunda sesión nativa");
            let handles = selection.handles().expect("tiradores del gesto nuevo");
            (token, handles)
        };
        assert_ne!(second_token, first_token, "token nuevo");
        {
            let fake = guard.fake();
            let fake = fake.borrow();
            assert_eq!(fake.shows.len(), 2, "un show por gesto, sin duplicados");
            assert_eq!(fake.shows[1].token, second_token);
            assert_eq!(fake.shows[1].owner, field.widget());
            assert!(fake.shows[1].mask.contains(SelectionAction::Copy));
            assert!(fake.shows[1].mask.contains(SelectionAction::Cut));
            assert!(fake.shows[1].mask.contains(SelectionAction::SelectAll));
            assert_eq!(fake.hides, 1, "solo se ocultó la sesión anterior");
            assert!(
                fake.events.is_empty(),
                "el reemplazo del gesto no encola Dismiss"
            );
        }
        assert_eq!(
            tree.children(root).len(),
            2,
            "contenedor + watcher único; ningún menú custom"
        );
        assert_eq!(
            tree.touch_drag_ancestor_or_self(handles.start),
            Some(handles.start)
        );
        assert_eq!(
            tree.touch_drag_ancestor_or_self(handles.end),
            Some(handles.end)
        );
        assert!(tree.touch_drag_ancestor_or_self(field.widget()).is_none());
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), None, "el gesto conserva el IME apagado");
        assert_eq!(changes.get(), 0, "seleccionar/abrir menú no edita");

        // El presenter puede seguir entregando el `Dismiss` de la sesión
        // anterior: su token ya no es la ruta vigente y NO debe cerrar,
        // colapsar ni ocultar el gesto nuevo.
        let hides_before = guard.fake().borrow().hides;
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: first_token });
        assert!(
            !poll_platform_selection_menu(&mut tree),
            "un Dismiss de la sesión vieja no pertenece al gesto actual"
        );
        assert_eq!(guard.fake().borrow().hides, hides_before);
        assert_eq!(
            field.state().borrow().selection(),
            Some((4, 9)),
            "el Dismiss viejo no colapsa ni deselecciona"
        );
        {
            let selection = field.touch_selection.borrow();
            assert!(selection.is_active(), "la ruta nueva sigue activa");
            assert_eq!(selection.native_token(), Some(second_token));
            assert!(selection.handles().is_some());
            assert!(selection.base_selection().is_some());
            assert_eq!(selection.word_anchor(), Some(4));
        }
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(guard.fake().borrow().events.is_empty());

        // El `Dismiss` del token VIGENTE sí cierra la UI, sin deseleccionar.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss {
                token: second_token,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(
            field.state().borrow().selection(),
            Some((4, 9)),
            "Dismiss legítimo no colapsa ni deselecciona"
        );
        let selection = field.touch_selection.borrow();
        assert!(!selection.is_active());
        assert!(selection.native_token().is_none());
        assert!(selection.handles().is_none());
        assert!(selection.menu().is_none());
        assert!(selection.base_selection().is_none());
        assert!(selection.word_anchor().is_none());
        drop(selection);
        assert_eq!(tree.children(root).len(), 1, "solo el contenedor");
        assert_eq!(changes.get(), 0);
    }

    // ------------------------------------------------------------------
    // S1/S2: long press con preedit y gate D5 sobre UI táctil ACTIVA
    // ------------------------------------------------------------------

    /// S1: si el long press cae sobre una palabra VISIBLE que vive dentro del
    /// preedit, la composición se CONFIRMA y se selecciona la palabra completa
    /// (prefijo confirmado + preedit), no solo el prefijo. `on_change` corre
    /// una vez y el snapshot canónico sale una sola vez con `composing = None`.
    #[test]
    fn long_press_commits_preedit_and_selects_visible_word() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        {
            let mut state = field.state.borrow_mut();
            state.insert_str("jo");
            state.set_composition((2, 2), "se".to_string(), None);
        }
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        while tree.take_text_input_update().is_some() {}

        // Press sobre la 'e' del preedit "se" (presentación "jose", char 3).
        let x = window_x_for_cell_fraction(&mut tree, &field, "jose", 3, 0.5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(field.text(), "jose", "el commit materializa el preedit");
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 4)),
            "selecciona la palabra completa, no el prefijo confirmado 'jo'"
        );
        assert_eq!(field.state().borrow().selected_str(), Some("jose"));
        assert!(
            field.state().borrow().preedit().is_none(),
            "no queda preedit durante la selección"
        );
        assert_eq!(changes.get(), 1, "un commit = una notificación");
        assert!(!tree.text_input_composing());
        let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
        assert_eq!(snapshot.editor.text, "jose");
        assert_eq!(snapshot.editor.selection, Utf16Selection::new(0, 4));
        assert_eq!(snapshot.editor.composing, None);

        let updates: Vec<_> = std::iter::from_fn(|| tree.take_text_input_update()).collect();
        assert_eq!(updates.len(), 1, "un único snapshot tras confirmar");
        assert!(matches!(
            &updates[0],
            TextInputUpdate::Snapshot(snapshot)
                if snapshot.editor.composing.is_none()
                    && snapshot.editor.selection == Utf16Selection::new(0, 4)
        ));
    }

    /// S1: confirmado VACÍO + preedit "jose": el long press confirma y
    /// selecciona 0..4, sin dejar el prefijo vacío como única referencia.
    #[test]
    fn long_press_commits_preedit_over_empty_confirmed_and_selects_word() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        {
            let mut state = field.state.borrow_mut();
            state.set_composition((0, 0), "jose".to_string(), None);
        }
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        let x = window_x_for_cell_fraction(&mut tree, &field, "jose", 2, 0.5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(field.text(), "jose");
        assert_eq!(field.state().borrow().selection(), Some((0, 4)));
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(changes.get(), 1, "el confirmado vacío → 'jose' notifica");
    }

    /// S1: `Cancelled` después del commit restaura la base REMAPEADA al texto
    /// confirmado nuevo, sin índices stale ni pánico. La base (4..6) sobre
    /// "abcdef" no puede sobrevivir tal cual cuando el commit deja "Zef".
    #[test]
    fn cancelled_after_preedit_commit_restores_remapped_base_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        {
            let mut state = field.state.borrow_mut();
            state.insert_str("abcdef");
            state.set_selection(4, 6);
            state.set_composition((0, 4), "Z".to_string(), None);
        }
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        // Presentación "Zef"; press en la 'e' (char 1) confirma "Z".
        let x = window_x_for_cell_fraction(&mut tree, &field, "Zef", 1, 0.5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        assert_eq!(field.text(), "Zef");
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        assert_eq!(
            field
                .touch_selection
                .borrow()
                .base_selection()
                .map(SelectionEndpoints::ordered),
            Some((1, 3)),
            "la base se remapea con el delta del commit"
        );

        long_press(&mut tree, &field, LongPressPhase::Cancelled, [x, 10.0]);

        let state = field.state.borrow();
        let char_len = state.char_len();
        let restored = state.selection();
        assert_eq!(
            restored,
            Some((1, 3)),
            "Cancelled restaura la base remapeada, no índices stale"
        );
        let (start, end) = restored.expect("selección restaurada");
        assert!(
            start <= char_len && end <= char_len,
            "extremos clampados al texto confirmado nuevo"
        );
    }

    /// S1: fuera de palabra/padding se conserva el `clear` actual: el preedit
    /// se descarta, NO se materializa texto, no hay selección ni `on_change`.
    #[test]
    fn long_press_outside_word_clears_preedit_without_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        {
            let mut state = field.state.borrow_mut();
            state.insert_str("Ana María");
            state.set_cursor_at_char(3);
            state.set_composition((3, 3), "zz".to_string(), None);
        }
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);
        let origin = tree
            .layout(field.ids.container)
            .expect("layout del contenedor")
            .location;

        // Padding izquierdo puro: no hay celda de palabra bajo el dedo.
        long_press(
            &mut tree,
            &field,
            LongPressPhase::Started,
            [origin.x + 2.0, 10.0],
        );

        assert_eq!(field.text(), "Ana María", "fuera de palabra no materializa");
        assert!(
            field.state().borrow().preedit().is_none(),
            "el preedit se descarta como antes"
        );
        assert!(
            field.state().borrow().selection().is_none(),
            "no se inventa selección"
        );
        assert!(
            field.touch_selection.borrow().handles().is_none(),
            "sin rango no hay tiradores"
        );
        assert!(
            field.touch_selection.borrow().menu().is_some(),
            "la rama colapsada conserva su menú"
        );
        assert_eq!(changes.get(), 0, "descartar preedit no notifica");
    }

    /// S1: pulsar otra palabra CONFIRMADA que no intersecta el preedit NO lo
    /// confirma: se conserva el `clear` vigente, el texto no se materializa y
    /// `on_change` no corre. La palabra pulsada sí queda seleccionada.
    #[test]
    fn long_press_on_non_intersecting_word_clears_preedit_without_commit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        {
            let mut state = field.state.borrow_mut();
            state.insert_str("hola ");
            state.set_composition((5, 5), "adios".to_string(), None);
        }
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let changes = change_counter(&field);

        // Presentación "hola adios": press en la 'o' de "hola" (char 1), fuera
        // del rango presentacional del preedit (5..10).
        let x = window_x_for_cell_fraction(&mut tree, &field, "hola adios", 1, 0.5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);

        assert_eq!(
            field.text(),
            "hola ",
            "el preedit de otra palabra no se materializa"
        );
        assert!(
            field.state().borrow().preedit().is_none(),
            "se conserva el clear vigente"
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 4)),
            "la palabra pulsada sí se selecciona"
        );
        assert_eq!(field.state().borrow().selected_str(), Some("hola"));
        assert_eq!(changes.get(), 0, "un clear no emite on_change");
    }

    /// S2/D5: con el gesto YA cerrado en `Ended` (menú, tiradores y selección
    /// activos), cada comando solo-estado de IME conserva la UI y REPUBLICA el
    /// snapshot canónico sin repintado ni `on_change`.
    #[test]
    fn ended_active_touch_ui_survives_state_only_ime_commands() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);
        let word = field.state().borrow().selection();
        assert_eq!(word, Some((0, 3)));
        let handles = field.touch_selection.borrow().handles().expect("handles");
        let menu = field.touch_selection.borrow().menu().expect("menú engine");
        while tree.take_text_input_update().is_some() {}

        let collapsed = Utf16Selection::new(7, 7);
        let region = Utf16Range::new(0, 3);
        let events = [
            command(
                session,
                1,
                TextInputOp::SetSelection {
                    selection: collapsed,
                },
                shadow("Ana María", collapsed, None),
            ),
            command(
                session,
                2,
                TextInputOp::SetComposingRegion { range: region },
                shadow("Ana María", collapsed, Some(region)),
            ),
            command(
                session,
                3,
                TextInputOp::FinishComposing,
                shadow("Ana María", collapsed, None),
            ),
            command(
                session,
                4,
                TextInputOp::SetComposingText {
                    text: String::new(),
                },
                shadow("Ana María", collapsed, None),
            ),
        ];
        for event in events {
            assert_eq!(
                tree.apply_text_input(&event),
                Disposition::Applied {
                    repaint: false,
                    text_changed: false,
                },
                "un comando solo-estado no cierra el gesto activo"
            );
            assert_eq!(
                field.state().borrow().selection(),
                word,
                "la selección de palabra no se pisa"
            );
            {
                let selection = field.touch_selection.borrow();
                assert!(selection.is_active(), "gesto activo");
                assert_eq!(selection.handles(), Some(handles), "handles vivos");
                assert_eq!(selection.menu(), Some(menu), "mismo menú");
            }
            assert!(
                tree.contains(handles.start)
                    && tree.contains(handles.end)
                    && tree.contains(menu.root),
                "menu e ids siguen vivos"
            );
            assert_eq!(changes.get(), 0, "reafirmar no notifica");

            let snapshot = tree.text_input_snapshot().expect("snapshot canónico");
            assert_eq!(snapshot.editor.selection, Utf16Selection::new(0, 3));
            assert_eq!(snapshot.editor.composing, None);
            let mut updates = 0;
            while let Some(update) = tree.take_text_input_update() {
                // 1G: sin cambio de texto el puente recibe `SelectionOnly`;
                // el contrato sigue siendo UN update por comando.
                if matches!(
                    update,
                    TextInputUpdate::Snapshot(_) | TextInputUpdate::SelectionOnly { .. }
                ) {
                    updates += 1;
                }
            }
            assert_eq!(updates, 1, "el gate republica un update por comando");
        }
        assert_eq!(field.text(), "Ana María");
    }

    /// S2/D5: tras `Ended`, tres ciclos completos Started/Moved/Ended sobre el
    /// tirador final siguen aceptando comandos solo-estado sin perder ids ni
    /// desalinear la geometría de los tiradores.
    #[test]
    fn three_handle_drag_cycles_survive_state_only_ime_commands() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);
        let changes = change_counter(&field);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        long_press(&mut tree, &field, LongPressPhase::Ended, [x_start, 10.0]);
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));
        let handles = field.touch_selection.borrow().handles().expect("handles");
        let collapsed = Utf16Selection::new(7, 7);
        let padding = field.visuals.horizontal_padding.get();
        let handle_offset = HANDLE_SIZE * 0.5;

        for (cycle, target) in [5usize, 6, 4].into_iter().enumerate() {
            let x_target = window_x_for_char(&mut tree, &field, "abc def", target);
            tree.invoke_on_touch_drag(
                handles.end,
                &drag_info(DragPhase::Started, [x_target, 10.0]),
            );
            tree.invoke_on_touch_drag(handles.end, &drag_info(DragPhase::Moved, [x_target, 10.0]));
            compute_field_layout(&mut tree, root);
            let _ = tree.run_post_layout_hooks();
            assert_eq!(field.state().borrow().selection(), Some((0, target)));
            tree.invoke_on_touch_drag(handles.end, &drag_info(DragPhase::Ended, [x_target, 10.0]));
            compute_field_layout(&mut tree, root);
            let _ = tree.run_post_layout_hooks();
            assert_eq!(field.state().borrow().selection(), Some((0, target)));

            assert_eq!(
                tree.apply_text_input(&command(
                    session,
                    cycle as u64 + 1,
                    TextInputOp::SetSelection {
                        selection: collapsed,
                    },
                    shadow("abc def", collapsed, None),
                )),
                Disposition::Applied {
                    repaint: false,
                    text_changed: false,
                },
                "el comando solo-estado no cierra el gesto"
            );
            assert_eq!(
                field.state().borrow().selection(),
                Some((0, target)),
                "el shadow no pisa el rango del drag"
            );
            {
                let selection = field.touch_selection.borrow();
                assert!(selection.is_active(), "ciclo {cycle}: gesto activo");
                assert_eq!(
                    selection.handles(),
                    Some(handles),
                    "ciclo {cycle}: mismos handles"
                );
                assert!(selection.menu().is_some(), "ciclo {cycle}: menú vivo");
            }
            for id in [
                handles.start,
                handles.end,
                handles.touch_start.expect("caja táctil inicial"),
                handles.touch_end.expect("caja táctil final"),
            ] {
                assert!(tree.contains(id), "ciclo {cycle}: tirador vivo");
            }
            let layout = field_text_layout(&mut tree, &field, "abc def");
            assert_eq!(
                tree.style(handles.start).inset.left,
                length(padding + layout.caret_x(0) - handle_offset),
                "ciclo {cycle}: geometría del extremo fijo"
            );
            assert_eq!(
                tree.style(handles.end).inset.left,
                length(padding + layout.caret_x(target) - handle_offset),
                "ciclo {cycle}: geometría del extremo arrastrado"
            );
            assert_eq!(changes.get(), 0);
        }
    }

    /// S2/D5: un `CommitText` REAL sigue desactivando la UI táctil ya abierta
    /// tras el `Ended` y aplica la edición con `on_change` una sola vez.
    #[test]
    fn real_commit_after_ended_closes_active_touch_ui() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);
        let changes = change_counter(&field);
        let x = window_x_for_char(&mut tree, &field, "Ana María", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x, 10.0]);
        long_press(&mut tree, &field, LongPressPhase::Ended, [x, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        assert!(field.touch_selection.borrow().menu().is_some());

        assert_eq!(
            tree.apply_text_input(&command(
                session,
                1,
                TextInputOp::CommitText {
                    text: "Z".to_string(),
                },
                shadow("Z María", Utf16Selection::new(1, 1), None),
            )),
            Disposition::Applied {
                repaint: true,
                text_changed: true,
            },
            "un commit real no se ignora"
        );

        assert_eq!(field.text(), "Z María");
        assert_eq!(changes.get(), 1, "el commit notifica una vez");
        assert!(!field.touch_selection.borrow().is_active());
        assert!(field.touch_selection.borrow().handles().is_none());
        assert!(field.touch_selection.borrow().menu().is_none());
        assert!(!tree.contains(handles.start) && !tree.contains(handles.end));
        assert_eq!(field.state().borrow().selection(), None);
        assert!(!selection_gesture_pending(&tree));
    }

    // ------------------------------------------------------------------
    // CP-1 (ime-field-auto): el TextField opta al margen de revelado del IME.
    // Sin hook post-layout: solo registra el metadato en su contenedor.
    // ------------------------------------------------------------------

    /// Viewport alto de los tests de evitación: deja espacio para que el
    /// teclado (300) y el fallback (2×37) desplacen el centrado sin colapsar
    /// el content box de la raíz.
    const IME_VIEWPORT: [f32; 2] = [400.0, 600.0];

    fn compute_ime_layout(tree: &mut WidgetTree, root: WidgetId) {
        assert!(
            tree.compute_layout(
                root,
                taffy::Size {
                    width: IME_VIEWPORT[0],
                    height: IME_VIEWPORT[1],
                }
            ),
            "el layout del campo debe computar"
        );
    }

    /// Raíz CENTRADA sin scroller (padding base 24) con el `TextField` como
    /// único hijo: el caso del fallback de raíz del core. El contenedor del
    /// campo es scrolleable en X, pero no es ancestro de sí mismo, así que
    /// `nearest_scroll_ancestor(focus)` no lo cuenta.
    fn centered_root_with_field() -> (WidgetTree, WidgetId, TextField) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                justify_content: taffy::JustifyContent::CENTER,
                align_items: AlignItems::CENTER,
                padding: Rect::length(24.0),
                ..Style::default()
            },
            Paint::None,
        );
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        (tree, root, field)
    }

    /// Raíz SCROLLEABLE (padding top 16) con un spacer de 500 antes del campo y
    /// otro de 200 después: el foco tiene scroller ancestro y hay rango
    /// suficiente para observar el reveal vertical con su margen.
    fn scrollable_root_with_field() -> (WidgetTree, WidgetId, TextField) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(
            None,
            Style {
                flex_direction: FlexDirection::Column,
                padding: Rect {
                    left: length(0.0),
                    top: length(16.0),
                    right: length(0.0),
                    bottom: length(0.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(root, true);
        tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(VIEWPORT[0]),
                    height: length(500.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(VIEWPORT[0]),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        (tree, root, field)
    }

    /// CP-1: la construcción registra el margen del envelope de los tiradores
    /// en el contenedor (owner de foco/IME y `focus` que recibe
    /// `reveal_focus`) y deja en `0` a los ids que no son relevantes.
    #[test]
    fn new_registers_selection_reveal_margin_on_focus_owner_only() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());

        assert_eq!(
            tree.ime_reveal_bottom(field.widget()),
            SELECTION_REVEAL_MARGIN,
            "el owner de foco/IME pide el margen de revelado"
        );
        assert_eq!(
            tree.ime_reveal_bottom(field.widget()),
            37.0,
            "el margen deriva del envelope del tirador"
        );
        for decoration in [
            field.ids.selection,
            field.ids.label,
            field.ids.placeholder,
            field.ids.caret,
        ] {
            assert_eq!(
                tree.ime_reveal_bottom(decoration),
                0.0,
                "los hijos decorativos no piden margen"
            );
        }
        assert_eq!(
            tree.ime_reveal_bottom(root),
            0.0,
            "la raíz no hereda margen"
        );
        assert_eq!(
            tree.ime_active(),
            None,
            "registrar el margen no enciende el IME"
        );
    }

    /// CP-1 (fallback de raíz): sin scroller ancestro el core reserva
    /// `2 × margen` y el centrado sube el campo exactamente el margen (37). El
    /// baseline se toma con el teclado visible y margen `0`, para aislar la
    /// reserva del propio fallback del inset del teclado.
    #[test]
    fn ime_fallback_lifts_centered_field_by_the_margin() {
        let (mut tree, root, field) = centered_root_with_field();
        tree.set_ime_reveal_bottom(field.widget(), 0.0);
        tree.set_focus(Some(field.widget()));
        assert_eq!(
            tree.ime_active(),
            Some(field.widget()),
            "fixture: el foco pide el IME"
        );

        tree.set_ime_keyboard_inset(300.0);
        assert!(
            tree.ime_keyboard_visible(),
            "teclado visible con auto-avoidance"
        );
        compute_ime_layout(&mut tree, root);
        let baseline = tree
            .layout(field.widget())
            .expect("layout del campo con teclado y sin margen")
            .location
            .y;

        tree.set_ime_reveal_bottom(field.widget(), SELECTION_REVEAL_MARGIN);
        // Mismo inset: el core recalcula el fallback con el margen vigente.
        tree.set_ime_keyboard_inset(300.0);
        compute_ime_layout(&mut tree, root);
        let lifted = tree
            .layout(field.widget())
            .expect("layout del campo con fallback de raíz")
            .location
            .y;

        assert!(
            (baseline - lifted - SELECTION_REVEAL_MARGIN).abs() <= 0.5,
            "el fallback sube el campo media reserva (2×37): {baseline} → {lifted}"
        );
    }

    /// CP-1 (scroller ancestro): con un scroller por encima del foco el fallback
    /// de raíz NO reserva (`scroll_max` no incorpora `2 × margen`) y el reveal
    /// externo infla el borde inferior del caret con el margen; la caja del
    /// campo puede seguir debajo del teclado cuando es más alta que el viewport.
    #[test]
    fn scroll_ancestor_reveal_includes_margin_without_root_fallback() {
        let (mut tree, root, field) = scrollable_root_with_field();
        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        tree.set_ime_keyboard_inset(300.0);
        assert!(tree.ime_keyboard_visible());
        compute_ime_layout(&mut tree, root);
        assert_eq!(
            tree.ime_reveal_bottom(field.widget()),
            SELECTION_REVEAL_MARGIN,
            "fixture: margen registrado por la construcción"
        );

        let field_height = tree
            .layout(field.widget())
            .expect("layout del campo")
            .size
            .height;
        // Con fallback 0, el overflow scrolleable solo suma contenido + insets
        // del teclado. Con fallback (2×37) el máximo crecería 74.
        let expected_max = 16.0 + 500.0 + field_height + 200.0 + 300.0 - IME_VIEWPORT[1];
        let scroll_max = tree.scroll_max(root)[1];
        assert!(
            (scroll_max - expected_max).abs() <= 0.5,
            "sin fallback de raíz con scroller ancestro: {scroll_max} vs {expected_max}"
        );

        tree.run_ime_avoidance_post_layout(IME_VIEWPORT);
        assert!(
            tree.scroll_offset(root)[1] > 0.0,
            "el reveal mueve el scroller ancestro"
        );
        let caret_rect = tree
            .absolute_rect(field.ids.caret)
            .expect("caret absoluto del campo");
        let visible_bottom = caret_rect[1] + caret_rect[3];
        assert!(
            visible_bottom + SELECTION_REVEAL_MARGIN <= 300.5,
            "caret + margen quedan arriba del teclado: {} (altura del editor {field_height})",
            visible_bottom + SELECTION_REVEAL_MARGIN
        );
    }

    /// CP-1 (sin efecto): con el teclado cerrado (inset `0`) o la evitación
    /// automática desactivada no hay fallback ni desplazamiento del campo.
    #[test]
    fn closed_keyboard_or_auto_avoidance_off_keeps_field_in_place() {
        let (mut tree, root, field) = centered_root_with_field();
        tree.set_focus(Some(field.widget()));
        compute_ime_layout(&mut tree, root);
        let baseline = tree
            .layout(field.widget())
            .expect("layout baseline")
            .location
            .y;

        tree.set_ime_keyboard_inset(0.0);
        assert!(
            !tree.ime_keyboard_visible(),
            "teclado cerrado: sin evitación"
        );
        let _ = tree.compute_layout(
            root,
            taffy::Size {
                width: IME_VIEWPORT[0],
                height: IME_VIEWPORT[1],
            },
        );
        let closed = tree
            .layout(field.widget())
            .expect("layout con teclado cerrado")
            .location
            .y;
        assert!(
            (closed - baseline).abs() <= 0.5,
            "teclado cerrado no mueve el campo: {baseline} → {closed}"
        );

        tree.set_ime_auto_avoidance(false);
        tree.set_ime_keyboard_inset(300.0);
        assert!(
            !tree.ime_keyboard_visible(),
            "opt-out ignora el canal del teclado"
        );
        let _ = tree.compute_layout(
            root,
            taffy::Size {
                width: IME_VIEWPORT[0],
                height: IME_VIEWPORT[1],
            },
        );
        let opted_out = tree
            .layout(field.widget())
            .expect("layout con auto-avoidance off")
            .location
            .y;
        assert!(
            (opted_out - baseline).abs() <= 0.5,
            "auto-avoidance off no mueve el campo: {baseline} → {opted_out}"
        );
    }

    /// U2c-2: los slots públicos `set_on_focus`/`set_on_blur` del usuario
    /// conviven con el comportamiento INTERNAL del editor: el foco activa el
    /// IME y el blur lo apaga, deselecciona y corre `handle_blur`, además de
    /// los handlers de usuario.
    #[test]
    fn text_field_listener_user_focus_blur_slots_keep_ime_and_handle_blur() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("uno dos");

        let focus_calls = Rc::new(Cell::new(0_u32));
        let blur_calls = Rc::new(Cell::new(0_u32));
        let focus_sink = Rc::clone(&focus_calls);
        let blur_sink = Rc::clone(&blur_calls);
        tree.set_on_focus(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                focus_sink.set(focus_sink.get() + 1);
            }),
        );
        tree.set_on_blur(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                blur_sink.set(blur_sink.get() + 1);
            }),
        );

        tree.set_focus(Some(field.widget()));
        assert_eq!(
            tree.ime_active(),
            Some(field.widget()),
            "el foco interno sigue activando el IME"
        );
        assert_eq!(focus_calls.get(), 1, "el slot de foco de usuario corre");

        field.state().borrow_mut().select_all();
        assert!(field.state().borrow().selection().is_some());

        tree.set_focus(None);
        assert_eq!(tree.ime_active(), None, "el blur interno apaga el IME");
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "handle_blur deselecciona en un blur real"
        );
        assert_eq!(blur_calls.get(), 1, "el slot de blur de usuario corre");
    }

    /// U2c-2: listeners aditivos de foco no pisan la edición: corren y el
    /// tecleo sigue insertando texto y avanzando el caret.
    #[test]
    fn text_field_listener_focus_listener_runs_and_editing_continues() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());

        let focus_calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&focus_calls);
        let _ = tree.add_focus_listener(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                sink.set(sink.get() + 1);
            }),
        );

        tree.set_focus(Some(field.widget()));
        assert_eq!(focus_calls.get(), 1, "el listener de foco corre");

        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert!(tree.invoke_on_key(field.widget(), &key_char('b')));
        assert_eq!(field.text(), "ab");
        assert_eq!(field.state().borrow().cursor(), 2);
    }

    /// U2c-2: el slot `set_on_key` del usuario queda libre y solo ve las
    /// teclas NO consumidas por el handler interno del editor.
    #[test]
    fn text_field_listener_user_key_slot_only_sees_unconsumed_keys() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let seen = Rc::new(RefCell::new(Vec::<EngineKey>::new()));
        let sink = Rc::clone(&seen);
        tree.set_on_key(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, info: &KeyInfo| {
                sink.borrow_mut().push(info.key);
                false
            }),
        );

        assert!(tree.invoke_on_key(field.widget(), &key_char('a')));
        assert_eq!(field.text(), "a");
        assert!(
            seen.borrow().is_empty(),
            "una tecla consumida por el editor no llega al slot de usuario"
        );

        assert!(
            !tree.invoke_on_key(field.widget(), &key_named(EngineKey::Escape)),
            "Escape no lo consume el editor de una línea"
        );
        assert_eq!(
            *seen.borrow(),
            vec![EngineKey::Escape],
            "la tecla no consumida sí llega al slot de usuario"
        );
    }

    /// U2c-2: un `set_post_layout_hook` del usuario coexiste con el listener
    /// one-shot INTERNAL de reveal: ambos corren una vez, el reveal se
    /// auto-remueve (el contador vuelve al previo) y el hook de usuario sigue
    /// corriendo en el siguiente pase.
    #[test]
    fn text_field_listener_user_post_layout_hook_coexists_with_one_shot_reveal() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        assert!(
            tree.layout_is_dirty(),
            "layout inicial sucio para armar reveal"
        );

        let prev = tree.post_layout_listener_count();
        let user_calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&user_calls);
        tree.set_post_layout_hook(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, _id: WidgetId| {
                sink.set(sink.get() + 1);
            }),
        );
        field.arm_reveal(&mut tree);
        assert_eq!(
            tree.post_layout_listener_count(),
            prev + 1,
            "el reveal one-shot se registra como listener PostLayout"
        );

        assert!(tree.compute_layout(
            root,
            taffy::Size {
                width: VIEWPORT[0],
                height: VIEWPORT[1],
            },
        ));
        assert_eq!(
            tree.run_post_layout_hooks(),
            2,
            "reveal interno + hook de usuario corren en el mismo pase"
        );
        assert_eq!(user_calls.get(), 1, "el hook de usuario corre");
        assert_eq!(
            tree.post_layout_listener_count(),
            prev,
            "el reveal one-shot se auto-remueve tras correr"
        );

        assert_eq!(
            tree.run_post_layout_hooks(),
            1,
            "el hook de usuario persiste en el siguiente pase"
        );
        assert_eq!(user_calls.get(), 2);
    }

    /// U2c-2: armar el reveal dos veces sin despachar no duplica listeners:
    /// el re-armado retira el one-shot anterior antes de registrar el nuevo.
    #[test]
    fn text_field_listener_rearm_reveal_does_not_duplicate() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        assert!(tree.layout_is_dirty());

        let prev = tree.post_layout_listener_count();
        field.arm_reveal(&mut tree);
        assert_eq!(tree.post_layout_listener_count(), prev + 1);

        field.arm_reveal(&mut tree);
        assert_eq!(
            tree.post_layout_listener_count(),
            prev + 1,
            "re-armar reemplaza el one-shot en vez de duplicarlo"
        );
    }

    #[test]
    fn autoscroll_1e_text_field_horizontal_extends_and_stops() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, &"a".repeat(400));
        // Fixture: caret en 0 como tras el click previo al drag, no al final
        // (el reveal de foco del `Started` volvería a llevar el scroll X al
        // final y el puntero "fuera" caería más allá del texto).
        field.set_caret(&mut tree, 0);
        assert!(tree.compute_layout(
            root,
            crate::taffy::prelude::Size {
                width: VIEWPORT[0],
                height: VIEWPORT[1],
            }
        ));
        tree.run_post_layout_hooks();
        let field_id = field.widget();
        // Fixture: el reveal de `set_value` puede dejar el scroll X al final;
        // partir de 0 para que el arrastre recorra el texto.
        tree.scroll_to_start(field_id, crate::tree::Axis::X);
        assert_eq!(
            tree.scroll_offset(field_id)[0],
            0.0,
            "fixture: scroll X inicial en 0"
        );
        let origin = crate::text_editor_common::absolute_origin(&tree, field_id)
            .expect("origen del contenedor");
        let layout = tree.layout(field_id).expect("layout del contenedor");
        let left = origin[0] + layout.border.left + layout.padding.left;
        let right = left + layout.content_box_width();
        let y =
            origin[1] + layout.border.top + layout.padding.top + layout.content_box_height() * 0.5;
        let press = [left + 2.0, y];
        let target = [right + 20.0, y];
        let total = [target[0] - press[0], target[1] - press[1]];
        tree.invoke_on_drag(
            field_id,
            &mouse_drag_info(DragPhase::Started, press, [0.0, 0.0]),
        );
        assert_eq!(
            tree.scroll_offset(field_id)[0],
            0.0,
            "fixture: el Started no mueve el scroll"
        );
        let moved = mouse_drag_info(DragPhase::Moved, target, total);
        tree.invoke_on_drag(field_id, &moved);
        assert!(
            tree.next_autoscroll_deadline().is_some(),
            "salir por la derecha arranca el autoscroll horizontal"
        );
        let end_before = field.state().borrow().selection().expect("selección").1;
        assert!(tree.poll_autoscroll(Instant::now() + Duration::from_millis(200)));
        assert!(
            tree.scroll_offset(field_id)[0] > 0.0,
            "el campo scrollea horizontalmente"
        );
        let end_after = field.state().borrow().selection().expect("selección").1;
        assert!(end_after > end_before, "la selección se extiende por ticks");
        tree.invoke_on_drag(
            field_id,
            &DragInfo {
                phase: DragPhase::Ended,
                ..moved
            },
        );
        assert_eq!(tree.next_autoscroll_deadline(), None);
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

    /// MD-1: arrastre hacia la DERECHA: Started enfoca y marca pending; el
    /// primer Moved reconstruye el ancla con `position - total` y selecciona
    /// el rango; Ended conserva la selección y limpia el gesto.
    #[test]
    fn mouse_drag_right_selects_range_and_ended_keeps_it() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        let x_end = window_x_for_char(&mut tree, &field, "abc def", 5);
        let total = [x_end - x_start, 0.0];

        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Started, [x_start, 10.0], [0.0, 0.0]),
        );
        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "Started enfoca el contenedor"
        );
        assert!(field.mouse_pending.get(), "gesto de ratón pendiente");
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "Started deselecciona el gesto previo"
        );

        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Moved, [x_end, 10.0], total),
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((1, 5)),
            "arrastre derecha selecciona press→puntero"
        );
        assert_eq!(field.state().borrow().cursor(), 5, "caret activo al final");
        assert_eq!(field.mouse_anchor.get(), Some(1), "ancla reconstruida");

        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Ended, [x_end, 10.0], total),
        );
        assert_eq!(
            field.state().borrow().selection(),
            Some((1, 5)),
            "Ended CONSERVA la selección"
        );
        assert!(!field.mouse_pending.get(), "Ended limpia pending");
        assert!(field.mouse_anchor.get().is_none(), "Ended limpia el ancla");
    }

    /// MD-2: arrastre hacia la IZQUIERDA: la selección es inversa (ancla >
    /// caret). `selection()` devuelve el rango ordenado y `cursor` prueba que
    /// el extremo activo quedó a la izquierda.
    #[test]
    fn mouse_drag_left_keeps_inverted_direction() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 5);
        let x_end = window_x_for_char(&mut tree, &field, "abc def", 1);
        let total = [x_end - x_start, 0.0];

        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Started, [x_start, 10.0], [0.0, 0.0]),
        );
        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Moved, [x_end, 10.0], total),
        );

        assert_eq!(
            field.state().borrow().selection(),
            Some((1, 5)),
            "el rango ordenado es el mismo"
        );
        assert_eq!(
            field.state().borrow().cursor(),
            1,
            "el extremo activo es el puntero (izquierda)"
        );
        assert_eq!(
            field.mouse_anchor.get(),
            Some(5),
            "el ancla queda a la derecha del caret"
        );
    }

    /// MD-3: `enabled == false` no selecciona ni enfoca: el gesto de ratón se
    /// ignora completo y un Moved posterior tampoco reconstruye selección.
    #[test]
    fn mouse_drag_disabled_does_not_select_or_focus() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        field.set_enabled(&mut tree, false);
        let before_cursor = field.state().borrow().cursor();
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        let x_end = window_x_for_char(&mut tree, &field, "abc def", 5);
        let total = [x_end - x_start, 0.0];

        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Started, [x_start, 10.0], [0.0, 0.0]),
        );
        assert_eq!(tree.focused(), None, "enabled=false NO enfoca");
        assert_eq!(tree.ime_active(), None, "enabled=false NO pide IME");
        assert!(!field.mouse_pending.get(), "no se arranca el gesto");

        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Moved, [x_end, 10.0], total),
        );
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "enabled=false NO selecciona"
        );
        assert_eq!(
            field.state().borrow().cursor(),
            before_cursor,
            "el caret no se mueve"
        );
    }

    // ==================================================================
    // Mouse double/triple click (desktop): el input fija
    // `tree.pointer_click_count()` durante click_at. El campo NO usa la UI
    // táctil (menú/tiradores) para estas rutas.
    // ==================================================================

    #[test]
    fn mouse_double_click_selects_word_under_pointer() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana Maria");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let point = [window_x_for_char(&mut tree, &field, "Ana Maria", 1), 10.0];

        let clicks = Rc::new(RefCell::new(0u32));
        let sink = Rc::clone(&clicks);
        field.set_on_change(Some(Box::new(move |_text: &str| {
            *sink.borrow_mut() += 1;
        })));
        tree.set_pointer_click_count(2);
        tree.invoke_on_click_at(field.widget(), point);
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 3)),
            "doble click selecciona la palabra UAX #29 bajo el puntero"
        );
        assert_eq!(*clicks.borrow(), 0, "seleccionar no emite on_change");
        assert!(
            !field.touch_selection.borrow().is_active(),
            "sin UI táctil en la ruta de ratón"
        );
    }

    #[test]
    fn mouse_triple_click_selects_all_text() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana Maria");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let point = [window_x_for_char(&mut tree, &field, "Ana Maria", 1), 10.0];

        tree.set_pointer_click_count(3);
        tree.invoke_on_click_at(field.widget(), point);
        assert_eq!(
            field.state().borrow().selection(),
            Some((0, 9)),
            "triple click selecciona todo el texto"
        );
        assert_eq!(field.state().borrow().cursor(), 9);
    }

    #[test]
    fn mouse_double_click_simple_click_still_positions_caret() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana Maria");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let point = [window_x_for_char(&mut tree, &field, "Ana Maria", 1), 10.0];

        assert_eq!(
            tree.pointer_click_count(),
            1,
            "sin multi-click el árbol expone 1"
        );
        tree.invoke_on_click_at(field.widget(), point);
        assert_eq!(
            field.state().borrow().cursor(),
            1,
            "el click simple sigue colocando el caret"
        );
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "sin multi-click no hay selección"
        );
    }

    #[test]
    fn mouse_double_click_disabled_does_not_select() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana Maria");
        field.state().borrow_mut().set_cursor_at_char(2);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        field.set_enabled(&mut tree, false);
        let point = [window_x_for_char(&mut tree, &field, "Ana Maria", 1), 10.0];

        tree.set_pointer_click_count(2);
        tree.invoke_on_click_at(field.widget(), point);
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "enabled=false no selecciona palabra"
        );
        tree.set_pointer_click_count(3);
        tree.invoke_on_click_at(field.widget(), point);
        assert_eq!(
            field.state().borrow().selection(),
            None,
            "enabled=false no selecciona todo"
        );
        assert_eq!(
            field.state().borrow().cursor(),
            2,
            "enabled=false conserva el caret"
        );
    }

    // ==================================================================
    // U6a: el slot `set_on_*` del consumidor convive con el listener
    // INTERNAL del editor (misma política que Click: corren todas las capas).
    // ==================================================================

    #[test]
    fn gesture_1d_text_field_long_press_slot_keeps_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_cursor_at_char(6);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_long_press(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, _info: &LongPressInfo| {
                sink.set(sink.get() + 1);
            }),
        );

        let x_word = window_x_for_char(&mut tree, &field, "Ana María", 5);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_word, 10.0]);

        assert_eq!(
            field.state().borrow().selection(),
            Some((4, 9)),
            "el long press interno sigue seleccionando su palabra"
        );
        assert_eq!(
            calls.get(),
            1,
            "el slot del consumidor también corre una vez"
        );
    }

    #[test]
    fn gesture_1d_text_field_double_tap_slot_keeps_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_double_tap(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, _info: &DoubleTapInfo| {
                sink.set(sink.get() + 1);
            }),
        );

        let x_word = window_x_for_char(&mut tree, &field, "Ana María", 5);
        double_tap(&mut tree, &field, [x_word, 10.0]);

        assert_eq!(
            field.state().borrow().selection(),
            Some((4, 9)),
            "el doble tap interno sigue seleccionando su palabra"
        );
        assert_eq!(
            calls.get(),
            1,
            "el slot del consumidor también corre una vez"
        );
    }

    #[test]
    fn gesture_1d_text_field_context_menu_slot_opens_menu() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("Ana María");
        field.state().borrow_mut().set_selection(0, 3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        tree.set_focus(None);
        let selection_before = field.state().borrow().selection();

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_context_menu(
            field.widget(),
            Box::new(
                move |_tree: &mut WidgetTree, _id: WidgetId, _pos: [f32; 2]| {
                    sink.set(sink.get() + 1);
                },
            ),
        );

        assert!(tree.try_invoke_on_context_menu(field.widget(), [40.0, 12.0]));
        assert_eq!(
            field.state().borrow().selection(),
            selection_before,
            "el menú interno se abre sin mover la selección"
        );
        assert!(
            field.touch_selection.borrow().native_token().is_some(),
            "el menú contextual se abrió"
        );
        assert_eq!(
            calls.get(),
            1,
            "el slot del consumidor también corre una vez"
        );
    }

    #[test]
    fn gesture_1d_text_field_drag_slot_keeps_mouse_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        let x_end = window_x_for_char(&mut tree, &field, "abc def", 5);
        let total = [x_end - x_start, 0.0];

        let calls = Rc::new(Cell::new(0_u32));
        let sink = Rc::clone(&calls);
        tree.set_on_drag(
            field.widget(),
            Box::new(move |_tree: &mut WidgetTree, _info: &DragInfo| {
                sink.set(sink.get() + 1);
            }),
        );

        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Started, [x_start, 10.0], [0.0, 0.0]),
        );
        tree.invoke_on_drag(
            field.widget(),
            &mouse_drag_info(DragPhase::Moved, [x_end, 10.0], total),
        );

        assert_eq!(
            field.state().borrow().selection(),
            Some((1, 5)),
            "el arrastre interno sigue seleccionando el rango"
        );
        assert_eq!(
            calls.get(),
            2,
            "el slot del consumidor corre una vez por fase"
        );
    }

    #[test]
    fn gesture_1d_text_field_touch_drag_slot_keeps_handle_selection() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        compute_field_layout(&mut tree, root);
        let x_target = window_x_for_char(&mut tree, &field, "abc def", 5);
        // Base explícita: el long press selecciona la palabra completa ("abc");
        // fijamos (1, 2) para que el extremo FIJO del tirador Start sea 2 y la
        // aserción no dependa de la heurística de palabra.
        field.state().borrow_mut().set_selection(1, 2);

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
            &drag_info(DragPhase::Started, [x_start, 10.0]),
        );
        tree.invoke_on_touch_drag(
            handles.start,
            &drag_info(DragPhase::Moved, [x_target, 10.0]),
        );

        assert_eq!(
            field.state().borrow().selection(),
            Some((2, 5)),
            "el drag del tirador mueve el extremo Start conservando el fijo 2"
        );
        assert_eq!(
            calls.get(),
            2,
            "el slot del consumidor corre una vez por fase"
        );
    }

    #[test]
    fn gesture_1d_text_field_touch_drag_internal_does_not_accumulate() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abc def");
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let x_start = window_x_for_char(&mut tree, &field, "abc def", 1);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");

        assert_eq!(
            tree.listener_count(handles.start, crate::listeners::EventKind::TouchDrag),
            1,
            "un listener interno por tirador"
        );
        // Reinstalar sobre los MISMOS ids (ruta real de reattach) debe
        // reemplazar, no acumular: `remove_internal_listeners` corre antes.
        field.install_handle_drag(&mut tree, handles);
        assert_eq!(
            tree.listener_count(handles.start, crate::listeners::EventKind::TouchDrag),
            1,
            "reinstalar sobre los mismos tiradores no acumula"
        );

        for _ in 0..3 {
            field.set_editable(&mut tree, false);
            field.set_enabled(&mut tree, false);
            field.set_enabled(&mut tree, true);
            field.set_editable(&mut tree, true);
        }
        // Contrato: deshabilitar/desactivar el gesto elimina los tiradores.
        assert!(
            !tree.contains(handles.start),
            "el toggle destruye los tiradores viejos (no se consultan ids muertos)"
        );

        // Una nueva activación crea tiradores frescos con UN listener cada uno.
        compute_field_layout(&mut tree, root);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        assert_eq!(
            tree.listener_count(handles.start, crate::listeners::EventKind::TouchDrag),
            1,
            "una nueva activación no acumula listeners internos"
        );

        // Segundo bloque: SOLO set_enabled(false)/(true), sin tocar
        // `editable`. Debe eliminar los tiradores y no acumular al reinstalar.
        for _ in 0..3 {
            field.set_enabled(&mut tree, false);
            field.set_enabled(&mut tree, true);
        }
        assert!(
            !tree.contains(handles.start),
            "solo set_enabled(false) destruye los tiradores"
        );
        compute_field_layout(&mut tree, root);
        long_press(&mut tree, &field, LongPressPhase::Started, [x_start, 10.0]);
        let handles = field.touch_selection.borrow().handles().expect("handles");
        assert_eq!(
            tree.listener_count(handles.start, crate::listeners::EventKind::TouchDrag),
            1,
            "reinstalar tras set_enabled no acumula listeners internos"
        );
    }

    // ==================================================================
    // Fase 1B / U2a: estados ReadOnly (editable=false) y Disabled
    // (enabled=false). Contrato independiente de estilos visuales.
    // ==================================================================

    /// ReadOnly conserva foco/Tab, permite selección y copia, y rechaza
    /// edición, pegar/cortar e IME.
    #[test]
    fn editor_state_readonly_keeps_focus_tab_selection_copy_and_rejects_editing_ime() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        field.attach_text_input(&mut tree);
        field.state().borrow_mut().insert_str("Ana");
        field.sync_visuals(&mut tree);
        let changes = change_counter(&field);

        tree.set_focus(Some(field.widget()));
        assert!(tree.text_input_session().is_some());
        assert_eq!(tree.ime_active(), Some(field.widget()));

        field.set_editable(&mut tree, false);
        assert_eq!(
            tree.focused(),
            Some(field.widget()),
            "ReadOnly conserva el foco"
        );
        assert_eq!(tree.focus_policy(field.widget()), FocusPolicy::ALL);
        assert_eq!(tree.ime_active(), None, "ReadOnly no pide IME");
        assert_eq!(tree.text_input_session(), None);
        assert_eq!(
            tree.focus_next(crate::tree::FocusDirection::Forward, Some(root)),
            Some(other),
            "Tab sigue avanzando desde ReadOnly"
        );

        // Shift+flecha selecciona; no muta el texto.
        field.state().borrow_mut().set_cursor_at_char(0);
        assert!(tree.invoke_on_key(
            field.widget(),
            &KeyInfo {
                key: EngineKey::ArrowRight,
                text: None,
                modifiers: KeyModifiers {
                    shift: true,
                    ..KeyModifiers::default()
                },
            }
        ));
        assert_eq!(field.state().borrow().selection(), Some((0, 1)));
        assert!(tree.invoke_on_key(field.widget(), &key_cmd('c')), "copiar");
        assert!(tree.invoke_on_key(field.widget(), &key_cmd('a')), "cmd+a");
        assert_eq!(field.state().borrow().selection(), Some((0, 3)));

        // Edición, borrado, pegar y cortar: rechazados.
        for key in [
            key_char('z'),
            key_named(EngineKey::Backspace),
            key_named(EngineKey::Delete),
            key_cmd('x'),
            key_cmd('v'),
        ] {
            assert!(
                !tree.invoke_on_key(field.widget(), &key),
                "ReadOnly rechaza {key:?}"
            );
        }
        assert_eq!(field.text(), "Ana");

        // IME preedit/commit rechazados sin tocar el modelo.
        assert!(!field.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "ñ".to_string(),
                cursor: Some((0, 2)),
            }
        ));
        assert!(!field.handle_ime_event(&mut tree, &ImeEvent::Commit("x".to_string())));
        assert_eq!(field.text(), "Ana");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(changes.get(), 0);
        assert_eq!(tree.ime_active(), None);
    }

    /// ReadOnly durante composición: cancela el preedit y termina la sesión
    /// sin `on_change`.
    #[test]
    fn editor_state_readonly_during_composition_cancels_and_ends_session() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        assert!(field.state().borrow().preedit().is_some());

        field.set_editable(&mut tree, false);

        assert_eq!(tree.text_input_session(), None, "la sesión termina");
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(field.text(), "");
        assert_eq!(changes.get(), 0, "cancelar no emite on_change");
        assert!(!tree.text_input_composing());
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.focused(), Some(field.widget()), "conserva el foco");
    }

    /// Disabled libera el foco, deja la política NONE, Tab lo salta y el click
    /// no enfoca ni selecciona.
    #[test]
    fn editor_state_disabled_releases_focus_policy_tab_and_click() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        field.state().borrow_mut().insert_str("Ana");
        field.state().borrow_mut().set_cursor_at_char(1);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));

        field.set_enabled(&mut tree, false);

        assert_eq!(tree.focused(), None, "Disabled libera el foco");
        assert_eq!(tree.focus_policy(field.widget()), FocusPolicy::NONE);
        assert!(!tree.can_focus(field.widget()));
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.text_input_session(), None);
        assert_eq!(
            tree.focus_next(crate::tree::FocusDirection::Forward, Some(root)),
            Some(other),
            "Tab salta el campo Disabled"
        );

        let point = [window_x_for_char(&mut tree, &field, "Ana", 1), 10.0];
        tree.invoke_on_click_at(field.widget(), point);
        assert_eq!(tree.focused(), None, "el click no enfoca un Disabled");
        assert!(field.state().borrow().selection().is_none());
        assert_eq!(field.state().borrow().cursor(), 1, "el caret no se mueve");
    }

    /// Disabled durante composición: cancela y termina la sesión.
    #[test]
    fn editor_state_disabled_during_composition_cancels_and_ends_session() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);

        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        field.set_enabled(&mut tree, false);

        assert_eq!(tree.focused(), None);
        assert_eq!(tree.text_input_session(), None);
        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(field.text(), "");
        assert_eq!(changes.get(), 0);
        assert_eq!(tree.ime_active(), None);
    }

    /// Re-enable restaura FocusPolicy::ALL pero no re-enfoca; un foco
    /// programático posterior reabre sesión/IME.
    #[test]
    fn editor_state_reenable_restores_policy_without_refocus() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));

        field.set_enabled(&mut tree, false);
        field.set_enabled(&mut tree, true);

        assert_eq!(tree.focus_policy(field.widget()), FocusPolicy::ALL);
        assert_eq!(tree.focused(), None, "re-enable NO re-enfoca");
        assert_eq!(tree.ime_active(), None);
        assert_eq!(tree.text_input_session(), None);

        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.focused(), Some(field.widget()));
        assert!(tree.text_input_session().is_some());
        assert_eq!(tree.ime_active(), Some(field.widget()));
    }

    /// La escritura programática (`set_value`) sigue funcionando en ReadOnly y
    /// Disabled.
    #[test]
    fn editor_state_programmatic_set_value_works_in_readonly_and_disabled() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);

        field.set_editable(&mut tree, false);
        field.set_value(&mut tree, "uno");
        assert_eq!(field.text(), "uno");
        assert_eq!(changes.get(), 1);

        field.set_enabled(&mut tree, false);
        field.set_value(&mut tree, "dos");
        assert_eq!(field.text(), "dos");
        assert_eq!(changes.get(), 2);
        assert_eq!(field.state().borrow().cursor(), 3);
    }

    // ==================================================================
    // Fase 1D / U3: estados ReadOnly/Disabled, getters y FocusPolicy.
    // ==================================================================

    fn custom_policy() -> FocusPolicy {
        FocusPolicy {
            programmatic: true,
            pointer: false,
            tab_navigation: false,
        }
    }

    #[test]
    fn editor_state_1d_transitions_and_getters() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        assert!(field.is_editable() && field.is_enabled());

        // Editable → ReadOnly.
        field.set_editable(&mut tree, false);
        assert!(!field.is_editable(), "ReadOnly baja editable");
        assert!(field.is_enabled(), "ReadOnly no toca enabled");

        // Editable → Disabled.
        field.set_editable(&mut tree, true);
        field.set_enabled(&mut tree, false);
        assert!(field.is_editable(), "Disabled no toca editable");
        assert!(!field.is_enabled());
        assert_eq!(tree.focus_policy(field.widget()), FocusPolicy::NONE);

        field.set_enabled(&mut tree, true);
        assert!(field.is_editable() && field.is_enabled());
        assert_eq!(tree.focus_policy(field.widget()), FocusPolicy::ALL);
    }

    #[test]
    fn editor_state_1d_readonly_survives_disable_enable() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());

        field.set_editable(&mut tree, false);
        field.set_enabled(&mut tree, false);
        field.set_enabled(&mut tree, true);

        assert!(!field.is_editable(), "rehabilitar conserva ReadOnly");
        assert!(field.is_enabled());
        assert_eq!(tree.focus_policy(field.widget()), FocusPolicy::ALL);
    }

    #[test]
    fn editor_state_1d_disable_twice_restores_original_policy() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let custom = custom_policy();
        field.set_focus_policy(&mut tree, custom);
        assert_eq!(tree.focus_policy(field.widget()), custom);

        field.set_enabled(&mut tree, false);
        field.set_enabled(&mut tree, false);
        field.set_enabled(&mut tree, true);

        assert_eq!(
            tree.focus_policy(field.widget()),
            custom,
            "la segunda deshabilitación no pisa la política original"
        );
        assert_eq!(tree.focused(), None, "rehabilitar no enfoca");
    }

    #[test]
    fn editor_state_1d_set_focus_policy_while_disabled_applies_on_enable() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let custom = custom_policy();

        field.set_enabled(&mut tree, false);
        field.set_focus_policy(&mut tree, custom);
        assert_eq!(
            tree.focus_policy(field.widget()),
            FocusPolicy::NONE,
            "mientras está Disabled no se aplica ya"
        );

        field.set_enabled(&mut tree, true);
        assert_eq!(tree.focus_policy(field.widget()), custom);
        assert_eq!(tree.focused(), None);
    }

    /// Cierre 1D: con el editor Disabled, un `set_focus_policy(ALL)` directo
    /// no devuelve foco por set_focus, Tab ni click real; sin sesión/IME y sin
    /// edición. Al rehabilitar se aplica la política elegida durante Disabled.
    #[test]
    fn disabled_1d_direct_policy_lock_blocks_all_focus_paths_and_restores() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        field.state().borrow_mut().insert_str("Ana");
        field.state().borrow_mut().set_cursor_at_char(1);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        assert!(tree.text_input_session().is_some());

        field.set_enabled(&mut tree, false);
        tree.set_focus_policy(field.widget(), FocusPolicy::ALL);
        assert_eq!(
            tree.focus_policy(field.widget()),
            FocusPolicy::NONE,
            "la efectiva sigue NONE mientras está bloqueado"
        );
        assert!(!tree.can_focus(field.widget()));

        tree.set_focus(Some(field.widget()));
        assert_eq!(tree.focused(), None, "set_focus no enfoca un Disabled");
        assert_eq!(
            tree.focus_next(crate::tree::FocusDirection::Forward, Some(root)),
            Some(other),
            "Tab salta el campo Disabled"
        );
        assert_eq!(tree.text_input_session(), None);
        assert_eq!(tree.ime_active(), None);

        let point = [window_x_for_char(&mut tree, &field, "Ana", 1), 10.0];
        tree.invoke_on_click_at(field.widget(), point);
        assert_eq!(tree.focused(), None, "el click real no enfoca un Disabled");
        assert!(field.state().borrow().selection().is_none());
        assert_eq!(field.state().borrow().cursor(), 1);

        assert!(
            !tree.invoke_on_key(field.widget(), &key_char('z')),
            "las teclas no editan un Disabled"
        );
        assert_eq!(field.text(), "Ana");

        field.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(field.widget()),
            FocusPolicy::ALL,
            "se aplica la política seteada durante Disabled"
        );
        assert_eq!(tree.focused(), None, "rehabilitar no enfoca");
    }

    /// `set_focusable` durante Disabled actualiza la política guardada; el
    /// doble disable no pisa la original.
    #[test]
    fn disabled_1d_set_focusable_and_double_disable_keep_saved_policy() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let custom = custom_policy();
        field.set_focus_policy(&mut tree, custom);

        field.set_enabled(&mut tree, false);
        field.set_enabled(&mut tree, false);
        field.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(field.widget()),
            custom,
            "el doble disable no pisa la política original"
        );

        field.set_enabled(&mut tree, false);
        tree.set_focusable(field.widget(), true);
        assert_eq!(tree.focus_policy(field.widget()), FocusPolicy::NONE);
        field.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(field.widget()),
            FocusPolicy::ALL,
            "set_focusable durante Disabled se aplica al rehabilitar"
        );

        field.set_enabled(&mut tree, false);
        tree.set_focusable(field.widget(), false);
        field.set_enabled(&mut tree, true);
        assert_eq!(
            tree.focus_policy(field.widget()),
            FocusPolicy::NONE,
            "set_focusable(false) durante Disabled también se guarda"
        );
    }

    #[test]
    fn editor_state_1d_disabled_cancels_composition_and_session() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);
        field.attach_text_input(&mut tree);
        tree.set_focus(Some(field.widget()));
        let session = active_session(&tree);
        assert!(matches!(
            tree.apply_text_input(&composing_event(session, 1, "k")),
            Disposition::Applied { .. }
        ));
        assert!(field.state().borrow().preedit().is_some());

        field.set_enabled(&mut tree, false);

        assert!(field.state().borrow().preedit().is_none());
        assert_eq!(tree.text_input_session(), None, "la sesión termina");
        assert_eq!(field.text(), "");
        assert_eq!(changes.get(), 0);
        assert_eq!(tree.ime_active(), None);
    }

    #[test]
    fn editor_state_1d_programmatic_set_value_works_in_readonly_and_disabled() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());

        field.set_editable(&mut tree, false);
        field.set_value(&mut tree, "uno");
        assert_eq!(field.text(), "uno");

        field.set_enabled(&mut tree, false);
        field.set_value(&mut tree, "dos");
        assert_eq!(field.text(), "dos");
    }

    #[test]
    fn editor_state_1d_interactive_editing_blocked() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, "Ana");
        tree.set_focus(Some(field.widget()));

        field.set_editable(&mut tree, false);
        for key in [
            key_char('z'),
            key_named(EngineKey::Backspace),
            key_named(EngineKey::Delete),
        ] {
            assert!(
                !tree.invoke_on_key(field.widget(), &key),
                "ReadOnly rechaza {key:?}"
            );
        }
        assert_eq!(field.text(), "Ana");

        field.set_enabled(&mut tree, false);
        for key in [key_char('y'), key_named(EngineKey::Backspace)] {
            assert!(
                !tree.invoke_on_key(field.widget(), &key),
                "Disabled rechaza {key:?}"
            );
        }
        assert_eq!(field.text(), "Ana");
    }

    #[test]
    fn editor_state_1d_clipboard_readonly_copies_disabled_does_not() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: Some(Rc::clone(&clipboard)),
                ..TextFieldOpts::default()
            },
        );
        field.set_value(&mut tree, "Ana");
        tree.set_focus(Some(field.widget()));
        field.set_editable(&mut tree, false);
        // `set_editable(false)` deselecciona: la selección debe crearse ya en
        // ReadOnly (mismo patrón que el test 1B de copia).
        field.state().borrow_mut().select_all();

        if clipboard.borrow_mut().set_text("PREV".to_string()).is_err() {
            return;
        }
        assert!(tree.invoke_on_key(field.widget(), &key_cmd('c')), "copiar");
        assert_eq!(
            clipboard.borrow_mut().get_text().ok().as_deref(),
            Some("Ana")
        );
        assert!(!tree.invoke_on_key(field.widget(), &key_cmd('x')), "cortar");
        assert_eq!(field.text(), "Ana");
        if clipboard.borrow_mut().set_text("Z".to_string()).is_err() {
            return;
        }
        assert!(!tree.invoke_on_key(field.widget(), &key_cmd('v')), "pegar");
        assert_eq!(field.text(), "Ana");

        field.set_enabled(&mut tree, false);
        if clipboard.borrow_mut().set_text("KEEP".to_string()).is_err() {
            return;
        }
        assert!(!tree.invoke_on_key(field.widget(), &key_cmd('c')));
        assert_eq!(
            clipboard.borrow_mut().get_text().ok().as_deref(),
            Some("KEEP"),
            "Disabled no copia"
        );
    }

    fn border_opts() -> TextFieldOpts {
        TextFieldOpts {
            horizontal_padding: 12.0,
            border: Some(Border {
                width: 3.0,
                color: [0.2, 0.3, 0.4, 1.0],
            }),
            ..TextFieldOpts::default()
        }
    }

    #[test]
    fn text_field_center_end_keep_caret_hit_test_and_horizontal_scroll() {
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        for align in [crate::text::TextAlign::Center, crate::text::TextAlign::End] {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(
                &mut tree,
                root,
                TextFieldOpts {
                    width: 90.0,
                    horizontal_padding: 0.0,
                    border: None,
                    ..TextFieldOpts::default()
                },
            );
            field.set_value(&mut tree, "corto");
            field.set_text_style(
                &mut tree,
                Some(700.0),
                TextLayoutOptions {
                    line_height: Some(1.6),
                    align,
                    wrap: false,
                    max_lines: None,
                },
            );
            tree.set_focus(Some(field.widget()));
            compute_field_layout(&mut tree, root);

            let short_layout = layout_field_text(&mut tree, &field.ids, &field.visuals, "corto");
            let content_width = tree
                .layout(field.widget())
                .expect("viewport del campo")
                .content_box_width();
            let first_x = short_layout.caret_x(0);
            assert!(
                first_x > 0.0,
                "la alineación {align:?} desplaza un texto corto dentro del viewport"
            );
            if align == crate::text::TextAlign::End {
                assert!(
                    first_x > content_width * 0.25,
                    "end alinea el inicio del texto hacia el borde derecho: {first_x}"
                );
            }

            field.set_caret(&mut tree, 2);
            compute_field_layout(&mut tree, root);
            let short_layout = layout_field_text(&mut tree, &field.ids, &field.visuals, "corto");
            let scroll_x = tree.scroll_offset(field.widget())[0];
            let caret_abs = tree
                .absolute_rect(field.ids.caret)
                .expect("rectángulo del caret");
            let origin = absolute_origin(&tree, field.widget()).expect("origen del viewport");
            let (border_left, padding_left) = {
                let layout = tree.layout(field.widget()).expect("layout del viewport");
                (layout.border.left, layout.padding.left)
            };
            let expected_caret_x =
                origin[0] + border_left + padding_left + short_layout.caret_x(2) - scroll_x;
            assert!(
                (caret_abs[0] - expected_caret_x).abs() <= 0.5,
                "el caret usa la x alineada para {align:?}: {} vs {expected_caret_x}",
                caret_abs[0]
            );
            let hit_index = 3;
            let hit_x =
                origin[0] + border_left + padding_left + short_layout.caret_x(hit_index) - scroll_x;
            assert_eq!(
                presentation_index_at_window_x(
                    &mut tree,
                    &field.ids,
                    &field.state,
                    &field.visuals,
                    [hit_x, origin[1] + 10.0],
                ),
                Some(hit_index),
                "hit-testing usa el mismo layout alineado ({align:?})"
            );

            field.set_value(&mut tree, long);
            field.set_caret(&mut tree, long.chars().count());
            compute_field_layout(&mut tree, root);
            let _ = tree.run_post_layout_hooks();
            compute_field_layout(&mut tree, root);
            let long_layout = layout_field_text(&mut tree, &field.ids, &field.visuals, long);
            let offset = tree.scroll_offset(field.widget())[0];
            let content_width = tree
                .layout(field.widget())
                .expect("viewport del campo")
                .content_box_width();
            let (border_left, padding_left) = {
                let layout = tree.layout(field.widget()).expect("layout del viewport");
                (layout.border.left, layout.padding.left)
            };
            let origin = absolute_origin(&tree, field.widget()).expect("origen del viewport");
            let caret_x = long_layout.caret_x(long.chars().count());
            assert!(
                offset > 0.0,
                "el texto largo desplaza el viewport para {align:?}"
            );
            assert!(
                caret_x >= offset - 0.5
                    && caret_x + field.visuals.caret_width <= offset + content_width + 0.5,
                "el caret final sigue visible tras scroll para {align:?}: \
                 x={caret_x}, offset={offset}, ancho={content_width}"
            );

            let target = long.chars().count() - 2;
            let hit_x =
                origin[0] + border_left + padding_left + long_layout.caret_x(target) - offset;
            assert_eq!(
                presentation_index_at_window_x(
                    &mut tree,
                    &field.ids,
                    &field.state,
                    &field.visuals,
                    [hit_x, origin[1] + 10.0],
                ),
                Some(target),
                "hit-testing descuenta el scroll y conserva la alineación {align:?}"
            );
        }
    }

    /// U4: con borde, el texto y el caret arrancan en el content box
    /// (exterior + borde + padding), no en padding + padding.
    #[test]
    fn text_field_border_caret_and_text_start_at_content_box() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, border_opts());
        tree.set_focus(Some(field.widget()));
        field.state().borrow_mut().insert_str("abc");
        field.state().borrow_mut().set_cursor_at_char(0);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let (origin, border, padding) = {
            let layout = tree.layout(field.widget()).expect("contenedor");
            (
                layout.location,
                [layout.border.left, layout.border.top],
                [layout.padding.left, layout.padding.top],
            )
        };
        let label = tree.layout(field.ids.label).expect("label").location;
        let caret = tree.layout(field.ids.caret).expect("caret").location;
        let content_x = origin.x + border[0] + padding[0];
        let content_y = origin.y + border[1] + padding[1];
        let caret_abs = absolute_origin(&tree, field.ids.caret).expect("origen del caret");
        let label_abs = absolute_origin(&tree, field.ids.label).expect("origen del label");
        let caret_size = tree.layout(field.ids.caret).expect("caret").size.height;
        let label_size = tree.layout(field.ids.label).expect("label").size.height;

        assert!(
            (origin.x + label.x - content_x).abs() <= 0.5,
            "el texto arranca en el content box (x={}, esperado={content_x})",
            origin.x + label.x
        );
        assert!(
            (origin.x + caret.x - content_x).abs() <= 0.5,
            "el caret 0 arranca en el content box (x={}, esperado={content_x})",
            origin.x + caret.x
        );
        let caret_center = caret_abs[1] + caret_size * 0.5;
        let label_center = label_abs[1] + label_size * 0.5;
        assert!(
            (caret_center - label_center).abs() <= 0.5,
            "el caret queda centrado con el texto (caret={caret_center}, texto={label_center}, content_y={content_y})"
        );
    }

    /// U4 (BAJO): el centrado vertical del caret usa el alto interior
    /// (height − border.top − border.bottom), no el border box completo.
    #[test]
    fn text_field_border_caret_is_vertically_centered_with_text() {
        for border_width in [2.0_f32, 6.0] {
            let (mut tree, root) = tree_with_root();
            let field = TextField::new(
                &mut tree,
                root,
                TextFieldOpts {
                    horizontal_padding: 12.0,
                    border: Some(Border {
                        width: border_width,
                        color: [0.2, 0.3, 0.4, 1.0],
                    }),
                    ..TextFieldOpts::default()
                },
            );
            tree.set_focus(Some(field.widget()));
            field.state().borrow_mut().insert_str("abc");
            field.state().borrow_mut().set_cursor_at_char(0);
            field.sync_visuals(&mut tree);
            compute_field_layout(&mut tree, root);

            let (container_origin, border_top, inner_height) = {
                let layout = tree.layout(field.widget()).expect("contenedor");
                (
                    layout.location.y,
                    layout.border.top,
                    (layout.size.height - layout.border.top - layout.border.bottom).max(0.0),
                )
            };
            let caret_abs = absolute_origin(&tree, field.ids.caret).expect("origen del caret");
            let caret_size = tree.layout(field.ids.caret).expect("caret").size.height;
            let caret_center = caret_abs[1] + caret_size * 0.5;
            let content_center = container_origin + border_top + inner_height * 0.5;
            let label_abs = absolute_origin(&tree, field.ids.label).expect("origen del label");
            let label_size = tree.layout(field.ids.label).expect("label").size.height;
            let label_center = label_abs[1] + label_size * 0.5;

            assert!(
                (caret_center - content_center).abs() <= 0.5,
                "borde {border_width}: caret centrado en el content box (caret={caret_center}, content={content_center})"
            );
            assert!(
                (caret_center - label_center).abs() <= 0.5,
                "borde {border_width}: caret centrado con el texto (caret={caret_center}, texto={label_center})"
            );
        }
    }

    /// U4: el hit-test del click descuenta borde + padding y acierta el índice.
    #[test]
    fn text_field_border_click_hit_tests_correct_index() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, border_opts());
        field.state().borrow_mut().insert_str("abcdef");
        tree.set_focus(Some(field.widget()));
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let style = TextStyle {
            font_size: field.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        let text_layout = tree.text_system_mut().layout_text("abcdef", &style, None);
        let local_x = (text_layout.caret_x(2) + text_layout.caret_x(3)) * 0.5;
        let container = tree.layout(field.widget()).expect("contenedor");
        let click = [
            container.location.x + container.border.left + container.padding.left + local_x,
            container.location.y + container.size.height * 0.5,
        ];
        tree.invoke_on_click_at(field.widget(), click);
        assert_eq!(
            field.state().borrow().cursor(),
            3,
            "el click en la celda del char 3 mueve el caret a ese índice"
        );
    }

    /// U4: cambiar el color del borde no invalida layout ni toca caret,
    /// selección, foco/IME ni ids.
    #[test]
    fn text_field_border_color_change_keeps_layout_caret_ime() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, border_opts());
        tree.set_focus(Some(field.widget()));
        field.state().borrow_mut().insert_str("abcdef");
        field.state().borrow_mut().set_selection(1, 3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);
        let caret_id = field.ids.caret;
        let caret_location = tree.layout(caret_id).expect("caret").location;

        let new_color = [1.0, 0.0, 0.0, 1.0];
        tree.set_border_color(field.widget(), new_color);

        assert!(!tree.layout_is_dirty(), "cambiar color no invalida layout");
        assert_eq!(tree.border_color(field.widget()), Some(new_color));
        assert_eq!(tree.focused(), Some(field.widget()));
        assert_eq!(tree.ime_active(), Some(field.widget()));
        assert_eq!(field.state().borrow().selection(), Some((1, 3)));
        assert!(tree.contains(caret_id), "el caret conserva su WidgetId");
        let after = tree.layout(caret_id).expect("caret").location;
        assert_eq!((after.x, after.y), (caret_location.x, caret_location.y));
    }

    /// U4: cambiar el grosor durante la edición relaya out y conserva el índice
    /// del caret, moviéndolo a la nueva x del content box.
    #[test]
    fn text_field_border_width_change_relayouts_keeps_index() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, border_opts());
        tree.set_focus(Some(field.widget()));
        field.state().borrow_mut().insert_str("abcdef");
        field.state().borrow_mut().set_cursor_at_char(3);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        tree.set_border_width(field.widget(), 6.0);
        assert!(tree.layout_is_dirty(), "el grosor invalida layout");
        compute_field_layout(&mut tree, root);

        let style = TextStyle {
            font_size: field.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        let text_layout = tree.text_system_mut().layout_text("abcdef", &style, None);
        let container = tree.layout(field.widget()).expect("contenedor");
        let caret = tree.layout(field.ids.caret).expect("caret");
        let expected_x = container.location.x
            + container.border.left
            + container.padding.left
            + text_layout.caret_x(3);
        assert_eq!(field.state().borrow().cursor(), 3, "el índice no cambia");
        assert_eq!(tree.border_width(field.widget()), Some(6.0));
        assert!(
            (container.location.x + caret.location.x - expected_x).abs() <= 0.5,
            "el caret sigue al nuevo content box"
        );
    }

    // ------------------------------------------------------------------
    // Fase 1D / U2: placeholder (nodo interno del editor).
    // ------------------------------------------------------------------

    fn placeholder_text(tree: &WidgetTree, field: &TextField) -> String {
        match tree.paint(field.ids.placeholder) {
            Paint::Text { content, .. } => content.clone(),
            _ => String::new(),
        }
    }

    fn placeholder_color(tree: &WidgetTree, field: &TextField) -> Option<[f32; 4]> {
        match tree.paint(field.ids.placeholder) {
            Paint::Text { color, .. } => Some(*color),
            _ => None,
        }
    }

    fn placeholder_opts() -> TextFieldOpts {
        TextFieldOpts {
            placeholder: "Escribe".to_string(),
            clipboard: None,
            ..TextFieldOpts::default()
        }
    }

    #[test]
    fn placeholder_visible_empty_focused_hidden_with_text_and_preedit() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, placeholder_opts());
        assert_eq!(
            placeholder_text(&tree, &field),
            "Escribe",
            "visible con el texto confirmado vacío"
        );

        tree.set_focus(Some(field.widget()));
        field.sync_visuals(&mut tree);
        assert_eq!(
            placeholder_text(&tree, &field),
            "Escribe",
            "sigue visible con foco y sin texto"
        );

        field.set_value(&mut tree, "hola");
        assert_eq!(placeholder_text(&tree, &field), "", "oculto con texto");

        field.set_value(&mut tree, "");
        assert_eq!(
            placeholder_text(&tree, &field),
            "Escribe",
            "vuelve al borrar todo"
        );

        field
            .state()
            .borrow_mut()
            .set_preedit("k".to_string(), None);
        field.sync_visuals(&mut tree);
        assert_eq!(
            placeholder_text(&tree, &field),
            "",
            "oculto durante el preedit"
        );
        assert_eq!(field.text(), "", "el preedit no toca el confirmado");

        field.state().borrow_mut().clear_preedit();
        field.sync_visuals(&mut tree);
        assert_eq!(
            placeholder_text(&tree, &field),
            "Escribe",
            "visible al cancelar la composición vacía"
        );
    }

    #[test]
    fn placeholder_dynamic_and_empty_hides_without_value_change_caret_or_on_change() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let changes = change_counter(&field);

        assert_eq!(field.placeholder(), "");
        field.set_placeholder(&mut tree, "Hola");
        assert_eq!(field.placeholder(), "Hola");
        assert_eq!(placeholder_text(&tree, &field), "Hola");
        assert_eq!(field.text(), "", "el placeholder no forma parte del valor");
        assert_eq!(changes.get(), 0, "set_placeholder no emite on_change");

        field.set_placeholder(&mut tree, "");
        assert_eq!(placeholder_text(&tree, &field), "", "vacío = oculto");
        assert_eq!(changes.get(), 0);

        field.set_value(&mut tree, "abc");
        assert_eq!(changes.get(), 1, "solo set_value notifica");
        let cursor_before = field.state().borrow().cursor();
        let selection_before = field.state().borrow().selection();

        field.set_placeholder(&mut tree, "Ignorado");
        assert_eq!(
            placeholder_text(&tree, &field),
            "",
            "sin texto vacío permanece oculto"
        );
        assert_eq!(field.text(), "abc", "el valor no cambia");
        assert_eq!(
            field.state().borrow().cursor(),
            cursor_before,
            "el caret no se mueve"
        );
        assert_eq!(
            field.state().borrow().selection(),
            selection_before,
            "la selección no cambia"
        );
        assert_eq!(changes.get(), 1, "no se emite on_change");

        let color = [1.0, 0.0, 0.0, 1.0];
        field.set_placeholder_color(&mut tree, color);
        assert_eq!(placeholder_color(&tree, &field), Some(color));
    }

    #[test]
    fn placeholder_select_all_with_empty_text_keeps_empty_range() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, placeholder_opts());
        field.state().borrow_mut().select_all();
        assert_eq!(field.state().borrow().selection(), None);
        assert_eq!(field.state().borrow().cursor(), 0);
        assert_eq!(field.text(), "");
        assert_eq!(
            placeholder_text(&tree, &field),
            "Escribe",
            "el placeholder sigue visible"
        );
    }

    #[test]
    fn placeholder_is_anchored_to_content_box_with_border_and_padding() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 200.0,
                horizontal_padding: 12.0,
                placeholder: "Escribe".to_string(),
                border: Some(Border {
                    width: 3.0,
                    color: [0.2, 0.3, 0.4, 1.0],
                }),
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        compute_field_layout(&mut tree, root);

        let container = absolute_origin(&tree, field.widget()).expect("contenedor");
        let placeholder = absolute_origin(&tree, field.ids.placeholder).expect("placeholder");
        assert!(
            (placeholder[0] - container[0] - (3.0 + 12.0)).abs() <= 0.5,
            "x = borde + padding ({} vs {})",
            placeholder[0] - container[0],
            15.0
        );
        assert!(
            placeholder[1] >= container[1] + 3.0,
            "el placeholder queda dentro del borde superior"
        );
    }

    #[test]
    fn placeholder_longer_than_field_does_not_scroll_or_resize() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                width: 120.0,
                horizontal_padding: 10.0,
                placeholder: "un placeholder mucho más largo que el ancho total del campo"
                    .to_string(),
                clipboard: None,
                ..TextFieldOpts::default()
            },
        );
        compute_field_layout(&mut tree, root);
        let size = tree.layout(field.widget()).expect("contenedor").size;
        assert_eq!(
            tree.scroll_max(field.widget())[0],
            0.0,
            "el placeholder no participa de la extensión scrolleable"
        );
        compute_field_layout(&mut tree, root);
        let size_after = tree.layout(field.widget()).expect("contenedor").size;
        assert_eq!(
            size, size_after,
            "el placeholder no altera el tamaño del campo"
        );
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
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, &ops_family_text());
        assert_eq!(field.text().chars().count(), 7);

        field.set_selection(&mut tree, 999, 999);
        assert_eq!(field.selection(), None, "clamp al final colapsa");
        assert_eq!(field.caret(), 7);

        field.set_selection(&mut tree, 3, 4);
        assert_eq!(
            field.selection(),
            None,
            "ambos índices retroceden al inicio del clúster"
        );

        field.set_selection(&mut tree, 6, 3);
        assert_eq!(
            field.selection(),
            Some((6, 1)),
            "conserva la dirección inversa"
        );
        assert_eq!(field.selection_range(), Some(1..6));

        field.set_value(&mut tree, "xe\u{301}y");
        field.set_selection(&mut tree, 2, 3);
        assert_eq!(field.selection(), Some((1, 3)), "é combinada no se parte");
        assert_eq!(field.selection_range(), Some(1..3));
    }

    #[test]
    fn ops_1d_set_caret_clears_selection_without_notification() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, "Ana");
        let changes = change_counter(&field);
        tree.set_focus(Some(field.widget()));

        field.select_all(&mut tree);
        assert_eq!(field.selection(), Some((0, 3)));
        field.set_caret(&mut tree, 999);
        assert_eq!(field.caret(), 3, "clamp a len");
        assert_eq!(field.selection(), None, "set_caret limpia la selección");
        assert_eq!(changes.get(), 0, "set_caret no notifica");
    }

    #[test]
    fn ops_1d_insert_text_replaces_selection_notifies_once_and_works_in_readonly_disabled() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, "Ana");
        let changes = change_counter(&field);

        field.set_selection(&mut tree, 0, 3);
        field.insert_text(&mut tree, "B");
        assert_eq!(field.text(), "B", "reemplaza la selección");
        assert_eq!(changes.get(), 1, "una sola notificación");

        field.insert_text(&mut tree, "a\nb\rc");
        assert_eq!(field.text(), "Ba b c", "sanea \\n/\\r a espacio");
        assert_eq!(changes.get(), 2);

        field.set_editable(&mut tree, false);
        changes.set(0);
        field.select_all(&mut tree);
        field.insert_text(&mut tree, "Ro");
        assert_eq!(field.text(), "Ro", "funciona en ReadOnly");
        assert_eq!(changes.get(), 1);

        field.set_enabled(&mut tree, false);
        changes.set(0);
        field.select_all(&mut tree);
        field.insert_text(&mut tree, "D");
        assert_eq!(field.text(), "D", "funciona en Disabled");
        assert_eq!(changes.get(), 1);
    }

    #[test]
    fn ops_1d_copy_cut_paste_respect_states() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: Some(Rc::clone(&clipboard)),
                ..TextFieldOpts::default()
            },
        );
        field.set_value(&mut tree, "Ana");
        tree.set_focus(Some(field.widget()));
        let changes = change_counter(&field);

        field.select_all(&mut tree);
        assert!(field.copy(&mut tree), "Editable copia");
        assert_eq!(
            clipboard.borrow_mut().get_text().ok().as_deref(),
            Some("Ana")
        );
        assert_eq!(changes.get(), 0, "copiar no notifica");

        assert!(field.cut(&mut tree), "Editable corta");
        assert_eq!(field.text(), "");
        assert_eq!(changes.get(), 1, "cortar notifica una vez");

        field.set_value(&mut tree, "Ana");
        changes.set(0);
        field.set_editable(&mut tree, false);
        field.select_all(&mut tree);
        assert!(field.copy(&mut tree), "ReadOnly copia");
        assert_eq!(
            clipboard.borrow_mut().get_text().ok().as_deref(),
            Some("Ana")
        );
        assert!(!field.cut(&mut tree), "ReadOnly no corta");
        assert!(!field.paste(&mut tree), "ReadOnly no pega");
        assert_eq!(field.text(), "Ana");

        field.set_enabled(&mut tree, false);
        assert!(!field.copy(&mut tree), "Disabled no copia");
        assert!(!field.cut(&mut tree), "Disabled no corta");
        assert!(!field.paste(&mut tree), "Disabled no pega");
        assert_eq!(field.text(), "Ana");
    }

    #[test]
    fn ops_1d_paste_replaces_selection_with_unicode_and_notifies_once() {
        let Some((_clipboard_guard, clipboard)) = host_clipboard() else {
            return;
        };
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(
            &mut tree,
            root,
            TextFieldOpts {
                clipboard: Some(Rc::clone(&clipboard)),
                ..TextFieldOpts::default()
            },
        );
        field.set_value(&mut tree, "abc");
        tree.set_focus(Some(field.widget()));
        let changes = change_counter(&field);

        let pasted = "ñ👨\u{200D}👩\u{200D}👧".to_string();
        if clipboard.borrow_mut().set_text(pasted.clone()).is_err() {
            return;
        }
        field.set_selection(&mut tree, 1, 2);
        assert!(field.paste(&mut tree));
        assert_eq!(field.text(), format!("a{pasted}c"), "Unicode intacto");
        assert_eq!(changes.get(), 1, "pegar notifica una vez");
    }

    #[test]
    fn ops_1d_operations_keep_widget_id_and_focus() {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        field.set_value(&mut tree, "Ana");
        tree.set_focus(Some(field.widget()));
        let id = field.widget();

        field.set_selection(&mut tree, 0, 3);
        assert_eq!(tree.focused(), Some(id));
        field.set_caret(&mut tree, 1);
        assert_eq!(tree.focused(), Some(id));
        field.select_all(&mut tree);
        assert_eq!(tree.focused(), Some(id));
        field.clear_selection(&mut tree);
        assert_eq!(tree.focused(), Some(id));
        field.insert_text(&mut tree, "x");
        assert_eq!(tree.focused(), Some(id));
        field.focus(&mut tree);
        assert_eq!(tree.focused(), Some(id));

        assert_eq!(field.widget(), id, "el WidgetId no cambia");
    }

    // ------------------------------------------------------------------
    // Parpadeo del caret: one-shot interno, fase, reinicios y cancelación.
    // ------------------------------------------------------------------

    const BLINK_HALF_MS: u64 = 530;
    const BLINK_FULL_MS: u64 = 1060;

    /// Campo enfocado con reloj controlado en `t0`: el listener de foco
    /// sincroniza las visuales y arma el one-shot del blink.
    fn focused_blink_field() -> (WidgetTree, WidgetId, TextField, Instant) {
        let (mut tree, root) = tree_with_root();
        let field = TextField::new(&mut tree, root, TextFieldOpts::default());
        let t0 = Instant::now();
        tree.set_clock_now(t0);
        tree.set_focus(Some(field.widget()));
        (tree, root, field, t0)
    }

    #[test]
    fn blink_foco_muestra_caret_y_arma_un_wake() {
        let (tree, _root, field, _t0) = focused_blink_field();

        assert!(matches!(tree.paint(field.ids.caret), Paint::Solid { .. }));
        assert_eq!(tree.pending_wakes(), 1, "el foco arma un único one-shot");
    }

    #[test]
    fn blink_alterna_a_530_y_1060() {
        let (mut tree, _root, field, t0) = focused_blink_field();

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(field.ids.caret), Paint::None));

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_FULL_MS));
        assert!(matches!(tree.paint(field.ids.caret), Paint::Solid { .. }));
    }

    #[test]
    fn blink_entrega_tardia_calcula_fase() {
        let (mut tree, _root, field, t0) = focused_blink_field();

        tree.deliver_due_wakes(t0 + Duration::from_millis(1700));
        assert!(matches!(tree.paint(field.ids.caret), Paint::None));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(2120)),
            "la entrega tardía salta a la siguiente mitad del período"
        );
    }

    #[test]
    fn blink_edicion_reinicia_fase() {
        let (mut tree, _root, field, t0) = focused_blink_field();

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(field.ids.caret), Paint::None));

        tree.set_clock_now(t0 + Duration::from_millis(600));
        field.set_value(&mut tree, "x");

        assert!(matches!(tree.paint(field.ids.caret), Paint::Solid { .. }));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(600 + BLINK_HALF_MS))
        );
    }

    #[test]
    fn blink_mover_caret_reinicia() {
        let (mut tree, _root, field, t0) = focused_blink_field();
        field.set_value(&mut tree, "ab");

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(field.ids.caret), Paint::None));

        tree.set_clock_now(t0 + Duration::from_millis(700));
        field.set_caret(&mut tree, 0);
        assert_eq!(field.state().borrow().cursor(), 0);

        assert!(matches!(tree.paint(field.ids.caret), Paint::Solid { .. }));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(700 + BLINK_HALF_MS))
        );
    }

    #[test]
    fn blink_sync_sin_cambios_no_reinicia() {
        let (mut tree, _root, field, t0) = focused_blink_field();
        let expected = Some(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert_eq!(tree.next_wake_deadline(), expected);

        tree.set_clock_now(t0 + Duration::from_millis(200));
        field.sync_visuals(&mut tree);

        assert_eq!(
            tree.next_wake_deadline(),
            expected,
            "una sincronización sin cambios de instantánea no reinicia la fase"
        );
        assert_eq!(tree.pending_wakes(), 1);
    }

    #[test]
    fn blink_blur_cancela() {
        let (mut tree, _root, field, _t0) = focused_blink_field();
        assert_eq!(tree.pending_wakes(), 1);

        tree.set_focus(None);

        assert_eq!(tree.pending_wakes(), 0, "sin foco no queda one-shot");
        assert!(
            matches!(tree.paint(field.ids.caret), Paint::None),
            "sin foco el caret no se pinta"
        );
    }

    #[test]
    fn blink_ventana_inactiva() {
        let (mut tree, _root, field, t0) = focused_blink_field();
        assert_eq!(tree.pending_wakes(), 1);

        tree.set_clock_now(t0 + Duration::from_millis(100));
        tree.set_window_active(false, t0 + Duration::from_millis(100));
        assert_eq!(tree.pending_wakes(), 0, "ventana inactiva detiene el blink");
        assert!(matches!(tree.paint(field.ids.caret), Paint::Solid { .. }));

        tree.set_clock_now(t0 + Duration::from_millis(200));
        tree.set_window_active(true, t0 + Duration::from_millis(200));
        assert_eq!(tree.pending_wakes(), 1, "reactivar rearma el one-shot");
        assert!(matches!(tree.paint(field.ids.caret), Paint::Solid { .. }));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(200 + BLINK_HALF_MS))
        );
    }

    #[test]
    fn blink_no_invalida_layout() {
        let (mut tree, root, field, t0) = focused_blink_field();
        compute_field_layout(&mut tree, root);
        let viewport = Size {
            width: VIEWPORT[0],
            height: VIEWPORT[1],
        };
        assert!(
            !tree.needs_layout(viewport),
            "el compute deja el layout limpio"
        );

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(field.ids.caret), Paint::None));
        assert!(
            !tree.needs_layout(viewport),
            "el tick de blink solo repinta el caret, no ensucia el layout"
        );
    }

    #[test]
    fn blink_readonly_respeta_regla_existente() {
        let (mut tree, _root, field, _t0) = focused_blink_field();

        field.set_editable(&mut tree, false);
        field.sync_visuals(&mut tree);

        assert!(!field.is_editable());
        let pending = tree.pending_wakes();
        let solid = matches!(tree.paint(field.ids.caret), Paint::Solid { .. });
        assert_eq!(
            pending == 1,
            solid,
            "con foco el blink debe acompañar la regla de pintado del caret"
        );
    }

    #[test]
    fn blink_disabled_cancela() {
        let (mut tree, _root, field, _t0) = focused_blink_field();

        field.set_enabled(&mut tree, false);

        assert!(!field.is_enabled());
        assert_eq!(tree.pending_wakes(), 0, "Disabled detiene el blink");
        assert!(matches!(tree.paint(field.ids.caret), Paint::None));
    }

    #[test]
    fn blink_ime_preedit_reinicia_fase() {
        let (mut tree, _root, field, t0) = focused_blink_field();

        tree.deliver_due_wakes(t0 + Duration::from_millis(BLINK_HALF_MS));
        assert!(matches!(tree.paint(field.ids.caret), Paint::None));

        tree.set_clock_now(t0 + Duration::from_millis(600));
        assert!(field.handle_ime_event(
            &mut tree,
            &ImeEvent::Preedit {
                text: "á".into(),
                cursor: Some((2, 2)),
            }
        ));

        assert!(matches!(tree.paint(field.ids.caret), Paint::Solid { .. }));
        assert_eq!(
            tree.next_wake_deadline(),
            Some(t0 + Duration::from_millis(600 + BLINK_HALF_MS))
        );
    }

    #[test]
    fn blink_varios_editores_un_solo_wake() {
        let (mut tree, root) = tree_with_root();
        let t0 = Instant::now();
        tree.set_clock_now(t0);

        let first = TextField::new(&mut tree, root, TextFieldOpts::default());
        let second = TextField::new(&mut tree, root, TextFieldOpts::default());
        let _third = TextField::new(&mut tree, root, TextFieldOpts::default());

        tree.set_focus(Some(first.widget()));
        assert_eq!(tree.pending_wakes(), 1, "solo el campo enfocado parpadea");

        tree.set_focus(Some(second.widget()));
        assert_eq!(tree.pending_wakes(), 1, "el foco transfiere el único wake");

        tree.set_focus(None);
        assert_eq!(tree.pending_wakes(), 0, "sin foco no queda ninguno");
    }

    // ------------------------------------------------------------------
    // U3-E1: coordenadas de editores bajo un ancestro `Position::Fixed`.
    // ------------------------------------------------------------------

    /// Scroller vertical (200×100) con contenido de 400 px de alto; devuelve
    /// `(scroller, content)` para poder montar el editor dentro del contenido
    /// (regresión sin `Fixed`) o un hijo fijo anclado a la raíz.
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
                    height: length(60.0),
                },
                ..Style::default()
            },
            Paint::None,
        )
    }

    #[test]
    fn e1_text_field_caret_under_fixed_ignores_ancestor_scroll() {
        let (mut tree, root) = tree_with_root();
        let (scroller, _content) = e1_scroller(&mut tree, root);
        let fixed = e1_fixed_node(&mut tree, scroller);
        let field = TextField::new(&mut tree, fixed, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abcdef");
        field.state().borrow_mut().set_cursor_at_char(2);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        assert_eq!(
            tree.set_scroll_offset(scroller, [0.0, 20.0]),
            [0.0, 20.0],
            "fixture: el scroller ancestro admite offset"
        );

        let container_abs = tree.absolute_rect(field.widget()).expect("rect del campo");
        assert!(
            (container_abs[1] - 15.0).abs() <= 0.5,
            "el campo cuelga del nodo fijo anclado a la raíz: {}",
            container_abs[1]
        );
        let origin = absolute_origin(&tree, field.widget()).expect("origen del campo");
        assert!(
            (origin[0] - container_abs[0]).abs() <= 0.5
                && (origin[1] - container_abs[1]).abs() <= 0.5,
            "absolute_origin del campo coincide con absolute_rect: {origin:?} vs {container_abs:?}"
        );

        let caret_abs = tree.absolute_rect(field.ids.caret).expect("rect del caret");
        let caret_rect = field.caret_rect(&mut tree).expect("caret colapsado");
        assert!(
            (caret_rect.x - caret_abs[0]).abs() <= 0.5
                && (caret_rect.y - caret_abs[1]).abs() <= 0.5,
            "caret de ventana {:?} no coincide con absolute_rect {caret_abs:?}",
            (caret_rect.x, caret_rect.y)
        );

        let text_x = window_x_to_text_x(&tree, &field.ids, [caret_abs[0], caret_abs[1]])
            .expect("hit-test x del caret");
        let style = TextStyle {
            font_size: field.visuals.font_size.get(),
            family: None,
            weight: None,
        };
        let layout = tree.text_system_mut().layout_text("abcdef", &style, None);
        assert!(
            (text_x - layout.caret_x(2)).abs() <= 0.5,
            "hit-test bajo Fixed: x local {text_x} vs caret_x(2) {}",
            layout.caret_x(2)
        );
    }

    #[test]
    fn e1_text_field_scroll_without_fixed_keeps_previous_geometry() {
        let (mut tree, root) = tree_with_root();
        let (scroller, content) = e1_scroller(&mut tree, root);
        let field = TextField::new(&mut tree, content, TextFieldOpts::default());
        field.state().borrow_mut().insert_str("abcdef");
        field.state().borrow_mut().set_cursor_at_char(2);
        tree.set_focus(Some(field.widget()));
        compute_field_layout(&mut tree, root);
        field.sync_visuals(&mut tree);
        compute_field_layout(&mut tree, root);

        let before = tree.absolute_rect(field.widget()).expect("rect sin scroll")[1];
        assert_eq!(
            tree.set_scroll_offset(scroller, [0.0, 4.0]),
            [0.0, 4.0],
            "fixture: scroll aplicado"
        );
        let after = tree.absolute_rect(field.widget()).expect("rect con scroll");

        assert!(
            (after[1] - (before - 4.0)).abs() <= 0.5,
            "sin Fixed el scroll ancestro resta 4 px: {before} → {}",
            after[1]
        );
        let origin = absolute_origin(&tree, field.widget()).expect("origen con scroll");
        assert!(
            (origin[0] - after[0]).abs() <= 0.5 && (origin[1] - after[1]).abs() <= 0.5,
            "sin Fixed absolute_origin conserva la semántica previa: {origin:?} vs {after:?}"
        );

        let caret_abs = tree.absolute_rect(field.ids.caret).expect("rect del caret");
        let caret_rect = field.caret_rect(&mut tree).expect("caret colapsado");
        assert!(
            (caret_rect.x - caret_abs[0]).abs() <= 0.5
                && (caret_rect.y - caret_abs[1]).abs() <= 0.5,
            "caret de ventana {:?} no coincide con absolute_rect {caret_abs:?}",
            (caret_rect.x, caret_rect.y)
        );
    }
}
