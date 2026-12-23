//! Núcleo privado de selección táctil: menú contextual engine-owned,
//! tiradores de selección, watcher de liveness y mapeo puro acción→atajo.
//!
//! Este módulo NO implementa handlers de editor, snapshots, `on_change`, foco
//! ni IME. Expone piezas pequeñas para que un consumidor (`text_field`/
//! `text_area` o la capa que los componga) las conecte:
//!
//! * [`SelectionAction`] y [`SelectionAction::key_info`] — mapeo exacto
//!   `Copiar/Cortar/Pegar/Seleccionar todo` → `cmd+c/x/v/a`. [`SelectionAction`]
//!   expone además su bit interno estable (`1/2/4/8`) y
//!   [`SelectionAction::from_bit`].
//! * [`TouchSelection`] — estado compartible (`Rc<RefCell<_>>`) de un gesto:
//!   owner, endpoints base, ancla de palabra, tirador activo, ids del menú,
//!   del watcher, de los tiradores, la sesión nativa opcional y el contexto
//!   pending D0 (press, intención IME y rama). No guarda callbacks, texto ni
//!   índices.
//! * [`open_engine_menu`] — el menú contextual engine-owned de siempre:
//!   cierra el anterior, crea el menú como hijo ABSOLUTO de `tree.root()` y
//!   crea/instala un watcher de liveness automáticamente.
//! * [`open_menu_with_context`] — ruta neutral: si hay un
//!   [`SelectionMenuPresenter`] instalado en el hilo UI, delega en la
//!   plataforma; si no hay presenter o responde `Unavailable`, cae al menú
//!   engine sin cambiar la geometría/semántica de [`open_engine_menu`].
//! * [`TouchSelection::attach_handles`] — dos tiradores visuales 18×18, no
//!   enfocables e inicialmente ocultos, cuyo `set_on_touch_drag` instala el
//!   consumidor. [`TouchSelection::attach_handles_with_touch_target`] añade
//!   además una caja táctil transparente de hasta 48×48 por tirador (mismo
//!   centro, sin agrandar el círculo ni entrar en el flujo).
//!
//! # Menú nativo (W1)
//!
//! La abstracción es PRIVADA (`pub(crate)`): los módulos de plataforma del
//! engine instalan un [`SelectionMenuPresenter`] con
//! [`install_selection_menu_presenter`] y lo retiran con
//! [`remove_selection_menu_presenter`]. El presenter recibe una
//! [`SelectionMenuRequest`] con token/generación, owner, rect lógico de
//! ventana ya saneado y [`SelectionMenuMask`] (bits Copy/Cut/Paste/SelectAll);
//! NO recibe texto, selección ni índices. Sus callbacks de plataforma solo
//! encolan eventos: [`poll_platform_selection_menu`] los drena en el hilo UI,
//! valida
//! token/owner vivo y limpia la sesión ANTES de despachar una acción una sola
//! vez. Un token viejo o un owner muerto se ignoran sin tocar otro gesto.
//!
//! [`poll_platform_selection_menu_for_drag`] recibe además el widget bajo el
//! dedo (`drag_target`). Un `Dismiss` causado por tocar un tirador o su caja
//! táctil cierra SOLO la sesión nativa (oculta el presenter para no dejarlo
//! `Busy`) y conserva owner, watcher, tiradores, flags, `active` y la ruta, de
//! modo que el `Ended` del drag pueda reabrir el menú. Sin target, o con un
//! target ajeno, se mantiene el teardown/reopen normal.
//!
//! Ese cierre por drag guarda además un pending correlacionado con el widget
//! tocado. [`poll_platform_selection_menu_with_capture`] lo resuelve con la
//! señal `TouchCaptureEnd`: un tap/cancel sin slop (`started = false`) reabre
//! el menú UNA vez con token nuevo (tras `hide` idempotente); un drag normal
//! (`started = true, cancelled = false`) NO reabre aquí (lo hace el `Ended` del
//! handler) y una cancelación con drag (`started = true, cancelled = true`)
//! reabre igual que un tap para no perder la selección ya restaurada por el
//! handler `Cancelled`. Una señal no correlacionada o un widget muerto hacen
//! teardown fail-closed. En la variante capture-aware, un pending sin cierre de
//! captura y sin target espera (no infiere que el dedo se levantó); los
//! wrappers legacy conservan la política histórica de reabrir. Mientras el dedo
//! siga abajo sobre el mismo widget y no haya cierre de captura, el pending
//! espera sin reabrir ni destruir el gesto.
//!
//! La rama `Dismiss` también intenta la captura cerrada cuando no hay
//! `drag_target`: un cierre correlacionado con cualquiera de los cuatro handles
//! vivos se clasifica como tap propio y se resuelve en el mismo poll (reabrir o
//! delegar al handler según `started`/`cancelled`), sin `detach_all`.
//!
//! Reglas de fallback: `Show::Busy` NO abre el menú custom (el presenter sigue
//! siendo dueño del gesto); `Show::Unavailable` y un `ShowFailed` posterior
//! abren [`open_engine_menu`] una vez, en el mismo gesto y solo si owner/raíz
//! siguen vivos. El reintento acotado por serial oculta el presenter ANTES del
//! `show` para que una sesión aún no ocultada no responda `Busy`. El registro
//! es thread-local (hilo UI) y los tests lo limpian con un guard para no
//! filtrar estado entre casos.
//!
//! # Contrato de blur (H2)
//!
//! El contenedor del menú es focusable para que el tap táctil real enfoque el
//! MENÚ antes de despachar el click. Cuando el editor/owner pierde el foco en
//! ese instante, su `on_blur` DEBE consultar
//! [`TouchSelection::is_focus_inside`] y, si devuelve `true`, NO desactivar la
//! selección ni destruir el menú: el click del item todavía está por llegar.
//! Si el foco se fue fuera del menú, el consumidor puede llamar a
//! [`TouchSelection::deactivate`].
//!
//! Además, [`open_menu`] instala un `on_blur` en el PROPIO contenedor del menú
//! con un [`Weak`] al estado (sin ciclo). Si el foco abandona el menú hacia
//! `None` o hacia otro widget FUERA de su subárbol, el handler desactiva el
//! gesto completo (menú, watcher, tiradores, selección base, ancla, `active`)
//! sin esperar al hook post-layout. Si el nuevo foco es el menú o un
//! descendiente suyo, no cierra nada. El handler usa `try_borrow_mut` (un
//! blur reentrante se descarta) y guards de liveness: ids ya eliminados se
//! ignoran. Esto cubre el caso en que el owner ya no recibe `blur` porque el
//! foco estaba en el menú.
//!
//! # Flujo one-shot de un item
//!
//! El `on_click` de cada item NO mantiene préstamos de `TouchSelection` ni del
//! dispatcher a través de callbacks:
//!
//! 1. Obtiene owner/ids del `Weak` al estado y los DESACOPLA en un préstamo
//!    corto (`detach_all`).
//! 2. Elimina el menú, tiradores y watcher restantes (guards `contains`).
//! 3. Si el owner sigue vivo, restaura su foco.
//! 4. Invoca `dispatch(tree, action)` una sola vez para que el consumidor
//!    aplique `handle_key`/acción y deje `ime_active` en `false`.
//!
//! Si el owner murió, la UI se limpia pero la acción NO se aplica. Un click
//! reentrante mientras el dispatcher ya está prestado se descarta con
//! `try_borrow_mut` (nunca panic); un click normal despacha exactamente una vez.
//!
//! # Watcher de liveness (H3)
//!
//! El hook post-layout NO vive en el menú ni en el owner. `open_menu` crea un
//! sentinel invisible (`Display::None`, `Paint::None`, no enfocable) como hijo
//! de `tree.root()`, separado del menú, y le instala un hook con `Weak` al
//! estado.
//!
//! * Con el estado VIVO (`Weak` hace upgrade), el watcher limpia el gesto
//!   completo: menú restante, tiradores, sesión nativa (oculta el presenter),
//!   `active` y watcher.
//! * Si el `Weak` ya no hace upgrade (estado liberado), el watcher solo conoce
//!   los ids EXACTOS que creó esta sesión: retira con guards de
//!   identidad/liveness el menú engine que creó y a sí mismo. NO promete
//!   limpiar los tiradores ni el presenter nativo: esos ids y su vida viven en
//!   el estado liberado y ya no son alcanzables desde el watcher.
//!
//! El hook no reemplaza hooks del owner. `close_menu`/`cleanup`/`deactivate`
//! eliminan el watcher de forma idempotente. Si el watcher mismo desaparece,
//! el consumidor puede llamar a [`TouchSelection::cleanup`] manualmente.
//!
//! # Sin raíz no hay menú
//!
//! [`open_menu`] falla cerrado si `tree.root()` es `None` o el owner no está
//! vivo: devuelve `None`, no crea widgets y limpia el estado previo. El menú
//! intenta ajustar `x`/`y` contra el layout de la raíz cuando está disponible
//! (160 px de ancho × 144 px de alto). Si la raíz es más pequeña que el menú,
//! el clamp cae a `0` y el contenido puede desbordar: no se escala el menú.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::{Rc, Weak};

use taffy::prelude::{AlignItems, FlexDirection, Position, Rect, Size, auto, length};
use taffy::{Display, JustifyContent};

use crate::input::TouchCaptureEnd;
use crate::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use crate::text_editor_common::absolute_origin;
use crate::tree::{FocusPolicy, OverflowContribution, Paint, WidgetId, WidgetTree};

/// Tirador de selección: extremo inicial (menor índice) o final (mayor).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandleKind {
    /// Extremo inicial de la selección ordenada.
    Start,
    /// Extremo final de la selección ordenada.
    End,
}

/// Acción del menú contextual de selección.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectionAction {
    /// Copiar la selección al portapapeles (el consumidor lee/escribe).
    Copy,
    /// Cortar la selección (el consumidor borra y copia).
    Cut,
    /// Pegar desde el portapapeles (el consumidor lee).
    Paste,
    /// Seleccionar todo el contenido editable.
    SelectAll,
}

impl SelectionAction {
    /// Char del atajo `cmd+<char>` de la acción.
    pub(crate) fn shortcut_char(self) -> char {
        match self {
            Self::Copy => 'c',
            Self::Cut => 'x',
            Self::Paste => 'v',
            Self::SelectAll => 'a',
        }
    }

    /// Etiqueta en español del item del menú.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copiar",
            Self::Cut => "Cortar",
            Self::Paste => "Pegar",
            Self::SelectAll => "Seleccionar todo",
        }
    }

    /// [`KeyInfo`] exacta del atajo: `Character(<char>)`, `text` con el mismo
    /// char y SOLO `cmd` activo (`ctrl`/`shift`/`alt` en `false`).
    pub(crate) fn key_info(self) -> KeyInfo {
        let ch = self.shortcut_char();
        KeyInfo {
            key: EngineKey::Character(ch),
            text: Some(ch),
            modifiers: KeyModifiers {
                cmd: true,
                ..KeyModifiers::default()
            },
        }
    }

    /// Bit estable del contrato neutral del menú: `Copy = 1`, `Cut = 2`,
    /// `Paste = 4`, `SelectAll = 8`.
    pub(crate) const fn bit(self) -> u8 {
        match self {
            Self::Copy => 1,
            Self::Cut => 2,
            Self::Paste => 4,
            Self::SelectAll => 8,
        }
    }

    /// Acción correspondiente a un bit EXACTO (no una máscara combinada).
    /// Devuelve `None` si el byte no representa una sola acción.
    #[cfg_attr(not(test), allow(dead_code))] // Contrato neutral para W2/W5.
    pub(crate) const fn from_bit(bit: u8) -> Option<Self> {
        match bit {
            1 => Some(Self::Copy),
            2 => Some(Self::Cut),
            4 => Some(Self::Paste),
            8 => Some(Self::SelectAll),
            _ => None,
        }
    }
}

/// Acciones del menú, en orden de creación/lectura.
pub(crate) const MENU_ACTIONS: [SelectionAction; 4] = [
    SelectionAction::Copy,
    SelectionAction::Cut,
    SelectionAction::Paste,
    SelectionAction::SelectAll,
];

/// Número de items del menú.
pub(crate) const MENU_ACTION_COUNT: usize = MENU_ACTIONS.len();

/// Token/generación de una sesión del menú nativo.
///
/// Lo asigna el core al abrir y se incluye en [`SelectionMenuRequest`]; los
/// eventos de plataforma deben devolverlo para que
/// [`poll_platform_selection_menu`] descarte callbacks viejos. No es un
/// identificador de widget ni expone estado del editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SelectionMenuToken(u64);

impl SelectionMenuToken {
    /// Valor opaco (solo diagnóstico/tests).
    #[cfg_attr(not(test), allow(dead_code))] // Usado por tests/diagnóstico W2/W5.
    pub(crate) const fn get(self) -> u64 {
        self.0
    }
}

/// Máscara de acciones visibles del menú.
///
/// Los bits son parte del contrato neutral con plataforma:
/// `Copy = 1`, `Cut = 2`, `Paste = 4`, `SelectAll = 8`. Un valor combinado es
/// una máscara, no una acción: para eventos usa
/// [`SelectionAction::from_bit`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectionMenuMask(u8);

impl SelectionMenuMask {
    /// Bit de [`SelectionAction::Copy`].
    pub(crate) const COPY: u8 = 1;
    /// Bit de [`SelectionAction::Cut`].
    pub(crate) const CUT: u8 = 2;
    /// Bit de [`SelectionAction::Paste`].
    pub(crate) const PASTE: u8 = 4;
    /// Bit de [`SelectionAction::SelectAll`].
    pub(crate) const SELECT_ALL: u8 = 8;
    /// Todas las acciones.
    #[cfg_attr(not(test), allow(dead_code))] // Contrato neutral para W2/W5.
    pub(crate) const ALL: Self = Self(Self::COPY | Self::CUT | Self::PASTE | Self::SELECT_ALL);

    /// Construye una máscara desde bits, ignorando bits desconocidos.
    pub(crate) const fn from_bits(bits: u8) -> Self {
        Self(bits & (Self::COPY | Self::CUT | Self::PASTE | Self::SELECT_ALL))
    }

    /// Bits crudos de la máscara.
    #[cfg_attr(not(test), allow(dead_code))] // Contrato neutral para W2/W5.
    pub(crate) const fn bits(self) -> u8 {
        self.0
    }

    /// Ninguna acción.
    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// ¿Contiene `action`?
    pub(crate) const fn contains(self, action: SelectionAction) -> bool {
        self.0 & action.bit() != 0
    }

    /// Deriva la máscara del contexto lógico del editor.
    ///
    /// * `Copy`: hay texto y selección no colapsada (solo lectura permitida).
    /// * `Cut`: editable, hay texto y selección no colapsada (mutación).
    /// * `Paste`: editable y hay backend de clipboard disponible. NO lee el
    ///   clipboard: la disponibilidad la aporta el editor.
    /// * `SelectAll`: hay texto. Es una acción de selección, no una mutación,
    ///   así que sigue visible en solo lectura.
    pub(crate) fn from_context(context: SelectionMenuContext) -> Self {
        let mut bits = 0;
        let has_range = context.has_text && context.has_selection;
        if has_range {
            bits |= Self::COPY;
        }
        if has_range && context.editable {
            bits |= Self::CUT;
        }
        if context.editable && context.clipboard_available {
            bits |= Self::PASTE;
        }
        if context.has_text {
            bits |= Self::SELECT_ALL;
        }
        Self::from_bits(bits)
    }
}

/// Contexto puro que el editor aporta para calcular [`SelectionMenuMask`].
///
/// No transporta texto, selección ni índices: solo booleanos de capacidad.
/// `clipboard_available` debe venir de `Clipboard::is_supported()` (no lee el
/// portapapeles); con `None` el editor pasa `false`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectionMenuContext {
    /// El texto confirmado del editor no está vacío.
    pub(crate) has_text: bool,
    /// Hay una selección no colapsada.
    pub(crate) has_selection: bool,
    /// El editor acepta mutaciones (Cut/Paste).
    pub(crate) editable: bool,
    /// Hay backend de clipboard disponible (sin leerlo).
    pub(crate) clipboard_available: bool,
}

/// Rectángulo lógico de VENTANA donde se ancla el menú nativo.
///
/// Todos los campos se sanean en [`Self::new`]/[`Self::sanitized`]:
/// `NaN`/`∞` → `0`; ancho/alto negativos → `0`. Es geometría puramente lógica:
/// no transporta `scale`; la plataforma la obtiene de su `Window`/`AndroidApp`
/// (Android) o trata puntos (macOS).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SelectionMenuRect {
    /// x lógica de ventana.
    pub(crate) x: f32,
    /// y lógica de ventana.
    pub(crate) y: f32,
    /// Ancho lógico.
    pub(crate) width: f32,
    /// Alto lógico.
    pub(crate) height: f32,
}

impl SelectionMenuRect {
    /// Construye un rect saneado.
    pub(crate) fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x: finite_or_zero(x),
            y: finite_or_zero(y),
            width: finite_non_negative(width),
            height: finite_non_negative(height),
        }
    }

    /// Rect degenerado en un punto (fallback cuando aún no hay geometría).
    pub(crate) fn point(position: [f32; 2]) -> Self {
        Self::new(position[0], position[1], 0.0, 0.0)
    }

    /// Copia saneada (por si un caller mutó campos públicos).
    pub(crate) fn sanitized(self) -> Self {
        Self::new(self.x, self.y, self.width, self.height)
    }
}

/// ¿`owner` puede tener una sesión de selección? Vive y se ve: el menú cuelga de
/// la raíz (o es nativo), así que no desaparece solo cuando se oculta su página.
fn owner_usable(tree: &WidgetTree, owner: WidgetId) -> bool {
    tree.contains(owner) && !tree.is_display_hidden(owner)
}

/// Zona VISIBLE (px lógicos de ventana) para `id`: viewport de la raíz
/// intersectado con el content box de cada ancestro que recorta
/// (`scrollable` u overflow no visible), incluido el propio `id`.
///
/// `None` sin layout completo o sin viewport positiva. El resultado puede ser
/// un rect de tamaño CERO (clip vacío): el caller decide el fallback. Nunca
/// devuelve `NaN`/`∞`; el rect de la raíz ya limita al tamaño de la ventana.
pub(crate) fn visible_window_rect(tree: &WidgetTree, id: WidgetId) -> Option<[f32; 4]> {
    let root = tree.root()?;
    let root_layout = tree.layout(root)?;
    let root_origin = absolute_origin(tree, root)?;
    let mut clip = [
        root_origin[0],
        root_origin[1],
        root_layout.size.width.max(0.0),
        root_layout.size.height.max(0.0),
    ];
    if !clip.iter().all(|value| value.is_finite()) || clip[2] <= 0.0 || clip[3] <= 0.0 {
        return None;
    }
    let mut current = Some(id);
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(widget) = current else {
            break;
        };
        let layout = tree.layout(widget)?;
        let style = tree.style(widget);
        let clips = tree.scrollable(widget)
            || style.overflow.x != taffy::Overflow::Visible
            || style.overflow.y != taffy::Overflow::Visible;
        if clips {
            let origin = absolute_origin(tree, widget)?;
            let content = crate::tree::content_box_at(origin, layout);
            let left = clip[0].max(content[0]);
            let top = clip[1].max(content[1]);
            let right = (clip[0] + clip[2]).min(content[0] + content[2]);
            let bottom = (clip[1] + clip[3]).min(content[1] + content[3]);
            clip = [left, top, (right - left).max(0.0), (bottom - top).max(0.0)];
            if clip[2] <= 0.0 || clip[3] <= 0.0 {
                return Some(clip);
            }
        }
        current = tree.parent(widget);
    }
    Some(clip)
}

/// Recorta el rect de anclaje del menú a la zona visible de `id`.
///
/// Si la intersección es no vacía, devuelve ese recorte (fin finito, dentro de
/// la ventana y nunca mayor que la pantalla). Si es vacía, cae al CENTRO de la
/// zona visible (punto de tamaño cero) para que la plataforma ancle el menú en
/// un lugar válido en vez de descartarlo por estar fuera de pantalla.
pub(crate) fn clamp_menu_rect_to_visible(
    tree: &WidgetTree,
    id: WidgetId,
    rect: SelectionMenuRect,
) -> SelectionMenuRect {
    let rect = rect.sanitized();
    let Some(clip) = visible_window_rect(tree, id) else {
        return rect;
    };
    if !clip.iter().all(|value| value.is_finite()) || clip[2] <= 0.0 || clip[3] <= 0.0 {
        return rect;
    }
    let left = rect.x.max(clip[0]);
    let top = rect.y.max(clip[1]);
    let right = (rect.x + rect.width).min(clip[0] + clip[2]);
    let bottom = (rect.y + rect.height).min(clip[1] + clip[3]);
    if right > left && bottom > top {
        SelectionMenuRect::new(left, top, right - left, bottom - top)
    } else {
        // Intersección vacía: anclar al borde visible más cercano (tirador
        // fuera de pantalla) o al centro visible si el rect cae dentro del
        // clip en ese eje.
        let clip_right = clip[0] + clip[2];
        let clip_bottom = clip[1] + clip[3];
        let x = if rect.x + rect.width < clip[0] {
            clip[0]
        } else if rect.x > clip_right {
            clip_right
        } else {
            clip[0] + clip[2] * 0.5
        };
        let y = if rect.y + rect.height < clip[1] {
            clip[1]
        } else if rect.y > clip_bottom {
            clip_bottom
        } else {
            clip[1] + clip[3] * 0.5
        };
        SelectionMenuRect::new(x, y, 0.0, 0.0)
    }
}

/// Slop táctil (px lógicos) alrededor del rect del caret para decidir si un
/// long press nace "junto al caret" en vez de sobre una palabra.
///
/// Reutiliza [`crate::input::TOUCH_TAP_MAX_DISTANCE`] (8 px): es el mismo
/// umbral que separa tap de pan, así que un dedo que no se movió más que un
/// tap se considera sobre el caret. No se exporta ni se mueve la constante
/// pública de `input`.
pub(crate) const CARET_NEAR_SLOP: f32 = crate::input::TOUCH_TAP_MAX_DISTANCE;

/// ¿`point` (px lógicos de ventana) cae dentro del rect de caret `caret`
/// inflado por [`CARET_NEAR_SLOP`] en sus cuatro lados?
///
/// Heurística PURA y geométrica para los editores: no conoce texto, índices ni
/// dirección de escritura. El rect lo aporta cada control con su `TextLayout`
/// real (padding, scroll y afinidad incluidos), así que RTL no necesita una
/// rama distinta: solo se compara la caja visual. Un caret de ancho o alto
/// cero se trata como una banda de `±slop` alrededor de su punto. Cualquier
/// coordenada `NaN`/`∞` (punto o rect) devuelve `false`: nunca se clasifica
/// "near" con geometría inválida. Los bordes son inclusivos.
pub(crate) fn point_near_caret(caret: SelectionMenuRect, point: [f32; 2]) -> bool {
    if !point[0].is_finite() || !point[1].is_finite() {
        return false;
    }
    if !caret.x.is_finite()
        || !caret.y.is_finite()
        || !caret.width.is_finite()
        || !caret.height.is_finite()
        || caret.width < 0.0
        || caret.height < 0.0
    {
        return false;
    }
    let left = caret.x - CARET_NEAR_SLOP;
    let right = caret.x + caret.width + CARET_NEAR_SLOP;
    let top = caret.y - CARET_NEAR_SLOP;
    let bottom = caret.y + caret.height + CARET_NEAR_SLOP;
    point[0] >= left && point[0] <= right && point[1] >= top && point[1] <= bottom
}

/// Petición neutral al presenter de plataforma.
///
/// Contiene token/generación, identidad del owner, rect saneado y máscara.
/// NO contiene texto, índices de caret/selección ni callbacks que muten el
/// árbol: los eventos vuelven por [`SelectionMenuPresenter::poll`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))] // Campos consumidos por presenter W2/W5.
pub(crate) struct SelectionMenuRequest {
    /// Token de la sesión.
    pub(crate) token: SelectionMenuToken,
    /// Editor que abrió el menú (puede morir entre frames).
    pub(crate) owner: WidgetId,
    /// Geometría lógica ya saneada.
    pub(crate) rect: SelectionMenuRect,
    /// Acciones permitidas.
    pub(crate) mask: SelectionMenuMask,
}

/// Resultado de [`SelectionMenuPresenter::show`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectionMenuShow {
    /// El presenter mostró la sesión. Debe ecoar el token de la petición; un
    /// token distinto se trata como `Unavailable` para no aceptar eventos
    /// ambiguos.
    Shown(SelectionMenuToken),
    /// El presenter ya tiene otra sesión/menú: NO se abre fallback custom.
    Busy,
    /// El presenter no puede mostrar (p. ej. plataforma sin soporte): el core
    /// abre el menú engine en el mismo gesto.
    Unavailable,
}

/// Evento de plataforma drenado en el hilo UI.
///
/// Los callbacks nativos NO mutan el árbol: solo encolan uno de estos eventos.
/// [`poll_platform_selection_menu`] valida token/owner y consume el evento.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectionMenuEvent {
    /// Acción elegida por el usuario.
    Action {
        /// Token de la sesión que originó el evento.
        token: SelectionMenuToken,
        /// Acción exacta (no una máscara).
        action: SelectionAction,
    },
    /// El usuario descartó el menú sin elegir acción.
    Dismiss {
        /// Token de la sesión.
        token: SelectionMenuToken,
    },
    /// El presenter mostró el menú pero luego falló; el core debe intentar el
    /// fallback custom una vez.
    ShowFailed {
        /// Token de la sesión.
        token: SelectionMenuToken,
    },
}

impl SelectionMenuEvent {
    /// Token transportado por el evento.
    pub(crate) const fn token(self) -> SelectionMenuToken {
        match self {
            Self::Action { token, .. } | Self::Dismiss { token } | Self::ShowFailed { token } => {
                token
            }
        }
    }
}

/// Presenter privado de menú nativo, instalable por módulos de plataforma.
///
/// El trait se ejecuta en el hilo UI. `show`/`update`/`hide` no reciben el
/// árbol y no deben mutar widgets: solo hablan con la plataforma y encolan
/// eventos para `poll`. `poll` devuelve como máximo un evento por llamada.
pub(crate) trait SelectionMenuPresenter {
    /// Muestra (o reposiciona) la sesión. Debe ecoar `request.token`.
    fn show(&mut self, request: &SelectionMenuRequest) -> SelectionMenuShow;
    /// Actualiza geometría/máscara de una sesión ya mostrada.
    fn update(&mut self, request: &SelectionMenuRequest);
    /// Oculta la sesión actual, si existe. Idempotente y **no debe entrar en
    /// pánico**: el engine instala el presenter nuevo antes de ocultar el
    /// anterior y un pánico de `hide` no debe hacer perder el nuevo. Si la
    /// plataforma puede fallar, debe tragarse el error y dejar la sesión
    /// oculta/descartada.
    fn hide(&mut self);
    /// Drena un evento pendiente (acción/dismiss/show_failed).
    fn poll(&mut self) -> Option<SelectionMenuEvent>;
}

/// Opciones para [`open_menu_with_context`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SelectionMenuOptions {
    /// Rect lógico de anclaje para el presenter.
    pub(crate) rect: SelectionMenuRect,
    /// Posición de respaldo para [`open_engine_menu`] (fallback/custom).
    pub(crate) fallback_position: [f32; 2],
    /// Acciones visibles.
    pub(crate) mask: SelectionMenuMask,
    /// El flujo del caller adjunta tiradores custom (Android long press).
    /// El core solo lo guarda como metadato para reabrir/drags.
    pub(crate) attach_handles: bool,
    /// El caller conserva la intención de IME (right-click de macOS).
    pub(crate) preserve_ime: bool,
}

/// Resultado de abrir el menú por la ruta neutral.
#[derive(Debug)]
#[cfg_attr(not(test), allow(dead_code))] // Variantes de diagnóstico W2/W5.
pub(crate) enum SelectionMenuOutcome {
    /// Se creó el menú engine (sin presenter o con fallback). En fallback solo
    /// contiene las acciones de `SelectionMenuMask`.
    EngineMenu(MenuIds),
    /// El presenter nativo mostró la sesión.
    NativeShown(SelectionMenuToken),
    /// El presenter está ocupado: no hay menú custom ni fallback.
    NativeBusy,
    /// No se pudo abrir ningún menú (owner/raíz muertos o reentrancia).
    Failed,
    /// Máscara vacía: no hay acciones que ofrecer. No-op deliberado: sin
    /// presenter, sin menú y sin watcher.
    Unavailable,
}

impl SelectionMenuOutcome {
    /// ¿No quedó menú utilizable?
    pub(crate) fn is_failed(&self) -> bool {
        matches!(self, Self::Failed | Self::Unavailable)
    }
}

/// Identidad/generación del presenter instalado.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SelectionMenuPresenterId(u64);

struct StoredSelectionMenuPresenter {
    id: SelectionMenuPresenterId,
    presenter: Box<dyn SelectionMenuPresenter>,
}

/// Routing global (hilo UI) de la ÚNICA sesión nativa activa.
#[derive(Clone)]
struct ActiveSelectionRoute {
    token: SelectionMenuToken,
    tree_id: u64,
    owner: WidgetId,
    state: Weak<RefCell<TouchSelection>>,
    mask: SelectionMenuMask,
    fallback_position: [f32; 2],
    attach_handles: bool,
    preserve_ime: bool,
    dispatch: WeakMenuActionHandler,
}

/// Interacción de selección EN CURSO que debe sobrevivir a una pérdida de foco
/// transitoria: un pending D0 instalado por `Started` (aún sin consumir por
/// `Ended`) o un arrastre de tirador (`dragging`). Se registra APARTE de la
/// ruta nativa (no hay token: aún no se mostró ningún ActionMode) para que una
/// pérdida de foco transitoria no cancele el gesto táctil que sostiene la
/// selección.
#[derive(Clone)]
struct PendingSelectionGesture {
    tree_id: u64,
    owner: WidgetId,
    state: Weak<RefCell<TouchSelection>>,
}

impl PendingSelectionGesture {
    /// ¿La entrada identifica exactamente el mismo gesto registrado?
    fn is_same_gesture(&self, other: &Self) -> bool {
        self.tree_id == other.tree_id
            && self.owner == other.owner
            && Weak::ptr_eq(&self.state, &other.state)
    }
}

/// Metadatos del gesto diferido en `Cell` (sin `RefCell`): permiten responder
/// de forma conservadora cuando el registro o el `TouchSelection` están
/// prestados reentrantemente.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PendingSelectionGestureMeta {
    tree_id: u64,
    owner: WidgetId,
}

thread_local! {
    /// Presenter instalado en el hilo UI. `None` = no hay plataforma nativa.
    static SELECTION_MENU_PRESENTER: RefCell<Option<StoredSelectionMenuPresenter>> =
        const { RefCell::new(None) };
    /// Generador monótono de tokens de sesión (nunca reutiliza el 0).
    static SELECTION_MENU_TOKEN: Cell<u64> = const { Cell::new(1) };
    /// Generador monótono de ids de presenter.
    static SELECTION_MENU_PRESENTER_ID: Cell<u64> = const { Cell::new(1) };
    /// Sesión nativa activa para el pump global.
    static ACTIVE_SELECTION_ROUTE: RefCell<Option<ActiveSelectionRoute>> =
        const { RefCell::new(None) };
    /// Interacción de selección en curso (pending D0 o arrastre de tirador).
    /// Se reemplaza al registrar una nueva; nunca retiene al editor (`Weak`).
    static PENDING_SELECTION_GESTURE: RefCell<Option<PendingSelectionGesture>> =
        const { RefCell::new(None) };
    /// Copia `Copy` de la identidad del registro, legible sin préstamo para la
    /// respuesta conservadora en reentrancia.
    static PENDING_SELECTION_GESTURE_META: Cell<Option<PendingSelectionGestureMeta>> =
        const { Cell::new(None) };
    /// Profundidad de callback de plataforma (show/update/hide/poll). Permite
    /// reentrancia fail-closed sin mantener el registro prestado.
    static PRESENTER_CALL_DEPTH: Cell<u32> = const { Cell::new(0) };
}

fn presenter_call_active() -> bool {
    PRESENTER_CALL_DEPTH.with(|depth| depth.get() > 0)
}

struct PresenterCallGuard;

impl PresenterCallGuard {
    fn enter() -> Option<Self> {
        PRESENTER_CALL_DEPTH.with(|depth| {
            if depth.get() > 0 {
                None
            } else {
                depth.set(1);
                Some(Self)
            }
        })
    }
}

impl Drop for PresenterCallGuard {
    fn drop(&mut self) {
        PRESENTER_CALL_DEPTH.with(|depth| depth.set(0));
    }
}

/// Cancela/limpia la sesión nativa activa de ESTE árbol (widgets, tiradores,
/// watcher, native, active y ruta). Idempotente; no toca una ruta de otro
/// `WidgetTree`.
#[cfg_attr(not(test), allow(dead_code))] // API de plataforma W2/W5.
pub(crate) fn cancel_active_selection_route(tree: &mut WidgetTree) -> bool {
    cancel_active_selection_route_inner(tree, true)
}

fn cancel_active_selection_route_inner(tree: &mut WidgetTree, hide_presenter: bool) -> bool {
    let Some(route) = active_route() else {
        return false;
    };
    if route.tree_id != tree.instance_id() {
        return false;
    }
    let Some(state) = route.state.upgrade() else {
        clear_active_route_if_token(route.token);
        if hide_presenter {
            hide_selection_menu_presenter();
        }
        return true;
    };
    let detached = {
        let Ok(mut selection) = state.try_borrow_mut() else {
            return false;
        };
        selection.detach_all()
    };
    clear_active_route_if_token(route.token);
    let had_native = detached.native.is_some();
    if hide_presenter {
        remove_detached_selection(tree, detached);
        if !had_native {
            hide_selection_menu_presenter();
        }
    } else {
        remove_detached(tree, detached);
    }
    true
}

/// Toma el presenter del slot sin mantener el `RefCell` durante `hide`.
fn take_presenter_slot() -> Option<StoredSelectionMenuPresenter> {
    SELECTION_MENU_PRESENTER
        .try_with(|slot| slot.try_borrow_mut().ok().and_then(|mut slot| slot.take()))
        .ok()
        .flatten()
}

/// Restaura un presenter tomado (p. ej. si el id no coincidía).
fn restore_presenter_slot(stored: StoredSelectionMenuPresenter) -> bool {
    SELECTION_MENU_PRESENTER
        .try_with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            if slot.is_none() {
                *slot = Some(stored);
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
}

/// Instala (reemplaza) el presenter nativo del hilo UI.
///
/// Cancela primero la sesión activa de `tree` (limpieza explícita de widgets/
/// tiradores/watcher/native/active/ruta) para que no queden handles huérfanos.
/// Devuelve la identidad del presenter recién instalado. El nuevo presenter se
/// instala ANTES de ocultar el anterior: un pánico en `hide` no pierde el
/// nuevo. Reentrancia (`try_borrow_mut` falla) → `None`, sin pánico.
#[cfg_attr(not(test), allow(dead_code))] // API de plataforma W2/W5.
pub(crate) fn install_selection_menu_presenter(
    tree: &mut WidgetTree,
    presenter: Box<dyn SelectionMenuPresenter>,
) -> Option<SelectionMenuPresenterId> {
    if presenter_call_active() {
        return None;
    }
    if !active_route_matches_tree(tree) {
        return None; // otro árbol es dueño de la sesión activa.
    }
    let _ = cancel_active_selection_route_inner(tree, false);
    let id = SELECTION_MENU_PRESENTER_ID.with(|counter| {
        let raw = counter.get().max(1);
        counter.set(raw.wrapping_add(1).max(1));
        SelectionMenuPresenterId(raw)
    });
    let previous = take_presenter_slot();
    let installed = SELECTION_MENU_PRESENTER
        .try_with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return None;
            };
            *slot = Some(StoredSelectionMenuPresenter { id, presenter });
            Some(id)
        })
        .ok()
        .flatten();
    let Some(installed) = installed else {
        if let Some(previous) = previous {
            let _ = restore_presenter_slot(previous);
        }
        return None;
    };
    // Sin préstamo del slot durante `hide`; se instala el nuevo ANTES y un
    // pánico/reentrancia de `hide` no pierde el nuevo.
    if let Some(mut previous) = previous
        && let Some(_guard) = PresenterCallGuard::enter()
    {
        previous.presenter.hide();
    }
    Some(installed)
}

/// Retira el presenter SOLO si su identidad coincide (idempotente).
///
/// Cancela primero la sesión activa de `tree` y oculta el presenter fuera del
/// `RefCell`. Un id viejo no toca un presenter nuevo; una reentrancia devuelve
/// `false` sin pánico.
#[cfg_attr(not(test), allow(dead_code))] // API de plataforma W2/W5.
pub(crate) fn remove_selection_menu_presenter(
    tree: &mut WidgetTree,
    id: SelectionMenuPresenterId,
) -> bool {
    if presenter_call_active() {
        return false;
    }
    let Some(mut stored) = take_presenter_slot() else {
        return false;
    };
    if stored.id != id {
        let _ = restore_presenter_slot(stored);
        return false; // id ajeno: no cancela ruta/sesión.
    }
    if !active_route_matches_tree(tree) {
        let _ = restore_presenter_slot(stored);
        return false;
    }
    let _ = cancel_active_selection_route_inner(tree, false);
    if let Some(_guard) = PresenterCallGuard::enter() {
        stored.presenter.hide();
    }
    true
}

/// Apagado explícito del presenter del hilo UI (idempotente).
///
/// Cancela la sesión activa de `tree` antes de soltar el presenter; `hide`
/// corre sin préstamo del registro.
#[cfg_attr(not(test), allow(dead_code))] // Shutdown explícito W2/W5.
pub(crate) fn shutdown_selection_menu_presenter(tree: &mut WidgetTree) -> bool {
    if presenter_call_active() {
        return false;
    }
    if !active_route_matches_tree(tree) {
        return false;
    }
    let _ = cancel_active_selection_route_inner(tree, false);
    let Some(mut stored) = take_presenter_slot() else {
        return false;
    };
    if let Some(_guard) = PresenterCallGuard::enter() {
        stored.presenter.hide();
    }
    true
}

/// Variante SOLO de tests: retira por id sin árbol (los guards no poseen uno).
#[cfg(test)]
pub(crate) fn remove_selection_menu_presenter_for_test(id: SelectionMenuPresenterId) -> bool {
    if presenter_call_active() {
        return false;
    }
    let Some(mut stored) = take_presenter_slot() else {
        return false;
    };
    if stored.id == id {
        if let Some(_guard) = PresenterCallGuard::enter() {
            stored.presenter.hide();
        }
        true
    } else {
        let _ = restore_presenter_slot(stored);
        false
    }
}

/// ¿Hay un presenter instalado en este hilo?
#[cfg_attr(not(test), allow(dead_code))] // Diagnóstico/API W2/W5.
pub(crate) fn selection_menu_presenter_installed() -> bool {
    if presenter_call_active() {
        return true;
    }
    SELECTION_MENU_PRESENTER
        .try_with(|slot| slot.try_borrow().is_ok_and(|slot| slot.is_some()))
        .unwrap_or(false)
}

/// Siguiente token de sesión (nunca 0; el wrap salta a 1).
fn next_selection_menu_token() -> SelectionMenuToken {
    SELECTION_MENU_TOKEN.with(|counter| {
        let raw = counter.get().max(1);
        counter.set(raw.wrapping_add(1).max(1));
        SelectionMenuToken(raw)
    })
}

enum PresenterShowAttempt {
    Missing,
    Busy,
    Result(SelectionMenuShow),
}

/// Muestra en el presenter SIN mantener el registro prestado durante `show`.
fn show_with_presenter(request: &SelectionMenuRequest) -> PresenterShowAttempt {
    let Some(_guard) = PresenterCallGuard::enter() else {
        return PresenterShowAttempt::Busy;
    };
    let Some(stored) = take_presenter_slot() else {
        return PresenterShowAttempt::Missing;
    };
    let mut restore = RestorePresenterOnDrop::new(stored);
    let Some(presenter) = restore.presenter_mut() else {
        return PresenterShowAttempt::Busy;
    };
    let result = presenter.show(request);
    let restored = restore.restore();
    if !restored {
        // Un callback reentrante instaló otro presenter: no se pisa.
        return PresenterShowAttempt::Busy;
    }
    PresenterShowAttempt::Result(result)
}

/// Actualiza el presenter sin mantener el registro prestado durante `update`.
fn update_with_presenter(request: &SelectionMenuRequest) {
    let Some(_guard) = PresenterCallGuard::enter() else {
        return;
    };
    let Some(stored) = take_presenter_slot() else {
        return;
    };
    let mut restore = RestorePresenterOnDrop::new(stored);
    if let Some(presenter) = restore.presenter_mut() {
        presenter.update(request);
    }
    let _ = restore.restore();
}

/// Oculta el presenter sin mantener el registro prestado durante `hide`.
fn hide_selection_menu_presenter() {
    let Some(_guard) = PresenterCallGuard::enter() else {
        return; // reentrancia desde callback: no-op.
    };
    let Some(stored) = take_presenter_slot() else {
        return;
    };
    let mut restore = RestorePresenterOnDrop::new(stored);
    if let Some(presenter) = restore.presenter_mut() {
        presenter.hide();
    }
    let _ = restore.restore();
}

/// Drena como máximo un evento sin mantener el registro prestado durante `poll`.
fn poll_with_presenter() -> Option<SelectionMenuEvent> {
    let _guard = PresenterCallGuard::enter()?;
    let stored = take_presenter_slot()?;
    let mut restore = RestorePresenterOnDrop::new(stored);
    let event = restore
        .presenter_mut()
        .and_then(|presenter| presenter.poll());
    let _ = restore.restore();
    event
}

struct RestorePresenterOnDrop {
    stored: Option<StoredSelectionMenuPresenter>,
}

impl RestorePresenterOnDrop {
    fn new(stored: StoredSelectionMenuPresenter) -> Self {
        Self {
            stored: Some(stored),
        }
    }

    fn presenter_mut(&mut self) -> Option<&mut (dyn SelectionMenuPresenter + '_)> {
        match self.stored.as_mut() {
            Some(stored) => Some(stored.presenter.as_mut()),
            None => None,
        }
    }

    /// Restaura ya y desactiva el Drop.
    fn restore(&mut self) -> bool {
        match self.stored.take() {
            Some(stored) => restore_presenter_slot(stored),
            None => true,
        }
    }
}

impl Drop for RestorePresenterOnDrop {
    fn drop(&mut self) {
        if let Some(stored) = self.stored.take() {
            let _ = restore_presenter_slot(stored);
        }
    }
}

/// Registra la sesión nativa activa (routing global).
fn register_active_route(route: ActiveSelectionRoute) -> bool {
    ACTIVE_SELECTION_ROUTE
        .try_with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            *slot = Some(route);
            true
        })
        .unwrap_or(false)
}

/// Copia de la ruta activa, si existe.
fn active_route() -> Option<ActiveSelectionRoute> {
    ACTIVE_SELECTION_ROUTE
        .try_with(|slot| slot.try_borrow().ok().and_then(|slot| (*slot).clone()))
        .ok()
        .flatten()
}

/// Token de la sesión activa.
fn active_route_token() -> Option<SelectionMenuToken> {
    ACTIVE_SELECTION_ROUTE
        .try_with(|slot| {
            slot.try_borrow()
                .ok()
                .and_then(|slot| slot.as_ref().map(|r| r.token))
        })
        .ok()
        .flatten()
}

/// Borra la ruta SOLO si pertenece a `token` (idempotente).
fn clear_active_route_if_token(token: SelectionMenuToken) -> bool {
    ACTIVE_SELECTION_ROUTE
        .try_with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            if slot.as_ref().is_some_and(|route| route.token == token) {
                *slot = None;
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
}

/// Borra la ruta si pertenece a `tree_id`+`owner` (scoped al caller).
fn clear_active_route_for_owner(tree_id: u64, owner: WidgetId) -> bool {
    ACTIVE_SELECTION_ROUTE
        .try_with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            if slot
                .as_ref()
                .is_some_and(|route| route.tree_id == tree_id && route.owner == owner)
            {
                *slot = None;
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
}

/// Oculta el presenter solo si NO hay otra ruta activa (p. ej. otro editor).
fn hide_presenter_if_no_active_route() {
    if active_route_token().is_none() {
        hide_selection_menu_presenter();
    }
}

/// ¿La ruta activa (si existe) pertenece a `tree`? Operaciones de presenter
/// solo se permiten sobre el árbol dueño.
fn active_route_matches_tree(tree: &WidgetTree) -> bool {
    active_route().is_none_or(|route| route.tree_id == tree.instance_id())
}

/// ¿Hay una ruta de selección táctil ACTIVA cuyo owner pertenece a `tree`?
///
/// Es una consulta de solo lectura para decidir si una pérdida de foco puede
/// conservar la selección en curso. Sin ruta, con árbol ajeno o con owner/
/// estado muerto devuelve `false`. Si el routing o el `TouchSelection` están
/// prestados de forma reentrante, devuelve `true` de forma conservadora: es
/// preferible NO cancelar una selección que podría estar activa.
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn selection_route_active(tree: &WidgetTree) -> bool {
    ACTIVE_SELECTION_ROUTE
        .try_with(|slot| {
            let Ok(slot) = slot.try_borrow() else {
                // Reentrancia del routing: no se puede inspeccionar.
                return true;
            };
            let Some(route) = slot.as_ref() else {
                return false;
            };
            if route.tree_id != tree.instance_id() {
                return false;
            }
            let Some(state) = route.state.upgrade() else {
                return false;
            };
            let Ok(selection) = state.try_borrow() else {
                // Reentrancia del estado: conservar por si hay selección.
                return true;
            };
            selection.is_active() && selection.owner_alive(tree)
        })
        .unwrap_or(false)
}

/// Registra (reemplazando) la interacción de selección en curso de
/// `tree`/`owner`.
///
/// Se llama cuando un control instaló con éxito el pending D0 de un `Started`
/// con presenter nativo (nunca para máscara vacía, `begin` rechazado ni la ruta
/// engine, que ya muestra el menú en `Started`) y en el `Started` de un
/// arrastre de tirador. No hay token: el ActionMode todavía no existe. La
/// reentrancia del registro es un no-op conservador (no se pisa un gesto ya
/// registrado desde un callback). El cierre simétrico es
/// [`unregister_pending_selection_gesture`].
pub(crate) fn register_pending_selection_gesture(
    tree: &WidgetTree,
    owner: WidgetId,
    state: &Rc<RefCell<TouchSelection>>,
) {
    let tree_id = tree.instance_id();
    let registered = PENDING_SELECTION_GESTURE
        .try_with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            *slot = Some(PendingSelectionGesture {
                tree_id,
                owner,
                state: Rc::downgrade(state),
            });
            true
        })
        .unwrap_or(false);
    if registered {
        let meta = PendingSelectionGestureMeta { tree_id, owner };
        let _ = PENDING_SELECTION_GESTURE_META.try_with(|slot| slot.set(Some(meta)));
    }
}

/// Desregistra la interacción en curso de `tree`/`owner` (idempotente).
///
/// Solo borra la entrada si sigue siendo EXACTAMENTE la de ese árbol/owner:
/// un registro más nuevo (otro owner o árbol) no se toca. La reentrancia
/// (`try_borrow_mut` falla) es un no-op conservador; la limpieza oportunista de
/// [`selection_gesture_pending`] retirará la entrada cuando el pending/drag ya
/// no exista. Debe llamarse en el `Ended`/`Cancelled` del gesto (long press o
/// arrastre) para que la pérdida de foco vuelva a la política normal.
pub(crate) fn unregister_pending_selection_gesture(tree: &WidgetTree, owner: WidgetId) {
    let tree_id = tree.instance_id();
    let cleared = PENDING_SELECTION_GESTURE
        .try_with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            if slot
                .as_ref()
                .is_some_and(|entry| entry.tree_id == tree_id && entry.owner == owner)
            {
                *slot = None;
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if cleared {
        let _ = PENDING_SELECTION_GESTURE_META.try_with(|slot| slot.set(None));
    }
}

/// ¿La copia `Copy` de metadatos identifica este árbol con owner vivo?
fn pending_gesture_meta_matches(tree: &WidgetTree) -> bool {
    PENDING_SELECTION_GESTURE_META
        .try_with(|slot| {
            slot.get()
                .is_some_and(|meta| meta.tree_id == tree.instance_id() && tree.contains(meta.owner))
        })
        .unwrap_or(false)
}

/// Borra el registro solo si sigue siendo EXACTAMENTE el gesto observado
/// (una limpieza oportunista nunca descarta un pending recién registrado).
fn clear_pending_selection_gesture_if_same(observed: &PendingSelectionGesture) {
    let cleared = PENDING_SELECTION_GESTURE
        .try_with(|slot| {
            let Ok(mut slot) = slot.try_borrow_mut() else {
                return false;
            };
            if slot
                .as_ref()
                .is_some_and(|entry| entry.is_same_gesture(observed))
            {
                *slot = None;
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if cleared {
        let _ = PENDING_SELECTION_GESTURE_META.try_with(|slot| slot.set(None));
    }
}

/// ¿Hay una interacción de selección EN CURSO cuyo owner pertenece a `tree`?
///
/// Es la consulta simétrica de [`selection_route_active`] para el tramo entre
/// el `Started` y el `Ended`/`Cancelled`: cubre el pending D0 diferido Y un
/// arrastre de tirador (`dragging`). Devuelve `true` solo con el MISMO árbol,
/// owner vivo, `Weak` al estado todavía vivo, `TouchSelection` activo y
/// `pending_long_press` o `dragging` presentes. Un árbol ajeno, owner muerto,
/// estado liberado o interacción ya cerrada devuelven `false`. En reentrancia
/// (registro o estado prestados) responde de forma conservadora `true` solo si
/// los metadatos `Copy` coinciden con este árbol y el owner sigue vivo; nunca
/// conserva gestos ajenos ni sin interacción conocida.
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn selection_gesture_pending(tree: &WidgetTree) -> bool {
    enum Verdict {
        Pending,
        Stale(PendingSelectionGesture),
        Absent,
        Reentrant,
    }

    let verdict = PENDING_SELECTION_GESTURE
        .try_with(|slot| {
            let Ok(slot) = slot.try_borrow() else {
                return Verdict::Reentrant;
            };
            let Some(entry) = slot.as_ref() else {
                return Verdict::Absent;
            };
            if entry.tree_id != tree.instance_id() {
                return Verdict::Absent;
            }
            if !tree.contains(entry.owner) {
                return Verdict::Stale(entry.clone());
            }
            let Some(state) = entry.state.upgrade() else {
                return Verdict::Stale(entry.clone());
            };
            let Ok(selection) = state.try_borrow() else {
                // El control está mutando el gesto en este instante.
                return Verdict::Reentrant;
            };
            if selection.is_active()
                && selection.owner_alive(tree)
                && (selection.pending_long_press().is_some() || selection.dragging().is_some())
            {
                Verdict::Pending
            } else {
                Verdict::Stale(entry.clone())
            }
        })
        .unwrap_or(Verdict::Reentrant);

    match verdict {
        Verdict::Pending => true,
        Verdict::Absent => false,
        Verdict::Stale(observed) => {
            // Pending consumido/desactivado/owner muerto: la entrada es
            // inofensiva (solo un `Weak`), pero se retira sin tocar un registro
            // más nuevo.
            clear_pending_selection_gesture_if_same(&observed);
            false
        }
        Verdict::Reentrant => pending_gesture_meta_matches(tree),
    }
}

/// Oculta el presenter de una sesión SOLO si esa sesión sigue siendo la activa
/// (o no hay otra ruta). Evita que el cleanup de un editor viejo cierre el menú
/// nativo de otro editor nuevo.
fn hide_presenter_for_session(token: Option<SelectionMenuToken>) {
    let should_hide = match token {
        Some(token) => clear_active_route_if_token(token) || active_route_token().is_none(),
        None => false,
    };
    if should_hide {
        hide_selection_menu_presenter();
    }
}

/// Sanea `NaN`/`∞` a `0`.
fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// Sanea a `>= 0`; `NaN`/`∞` → `0`.
fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Atajos de tirador: `Start` es el extremo menor y `End` el mayor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectionEndpoints {
    start: usize,
    end: usize,
}

impl SelectionEndpoints {
    /// Construye endpoints ORDENADOS: `start = min(a, b)`,
    /// `end = max(a, b)`. La dirección original (ancla→caret) no se conserva:
    /// el consumidor la guarda en su propio `TextEditState` si la necesita.
    pub(crate) fn new(a: usize, b: usize) -> Self {
        if a <= b {
            Self { start: a, end: b }
        } else {
            Self { start: b, end: a }
        }
    }

    /// Rango ordenado `(start, end)`.
    pub(crate) fn ordered(self) -> (usize, usize) {
        (self.start, self.end)
    }

    /// ¿Selección colapsada (ambos extremos iguales)?
    pub(crate) fn is_collapsed(self) -> bool {
        self.start == self.end
    }

    /// Índice del extremo que representa `kind` en el rango ordenado.
    pub(crate) fn handle_index(self, kind: HandleKind) -> usize {
        match kind {
            HandleKind::Start => self.start,
            HandleKind::End => self.end,
        }
    }

    /// Extremo OPUESTO a `kind`: el punto fijo mientras se arrastra el tirador
    /// `kind`.
    pub(crate) fn fixed_endpoint(self, kind: HandleKind) -> usize {
        match kind {
            HandleKind::Start => self.end,
            HandleKind::End => self.start,
        }
    }

    /// Nuevos endpoints con el tirador `kind` movido a `position`, conservando
    /// el extremo opuesto. El resultado vuelve a quedar ordenado (si el
    /// tirador cruza el punto fijo, los extremos se intercambian).
    pub(crate) fn with_moved_handle(self, kind: HandleKind, position: usize) -> Self {
        match kind {
            HandleKind::Start => Self::new(position, self.end),
            HandleKind::End => Self::new(self.start, position),
        }
    }
}

/// Ids del menú contextual creado por `open_menu`/`open_menu_with_context`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MenuIds {
    /// Editor/owner que abrió el menú.
    pub(crate) owner: WidgetId,
    /// Contenedor del menú (hijo absoluto de la raíz, enfocable). El módulo es
    /// dueño de su `on_blur` (limpieza one-shot al perder el foco): reemplazarlo
    /// desactiva esa garantía.
    pub(crate) root: WidgetId,
    /// Items clickeables por acción. `None` = acción ausente por máscara.
    /// El menú legacy `open_menu` produce `Some` para las cuatro acciones; el
    /// fallback masked solo para las presentes. Nunca se usa como alias de
    /// `root`.
    pub(crate) items: [Option<WidgetId>; MENU_ACTION_COUNT],
}

/// Dispatcher de acciones del menú: recibe el árbol y la acción elegida.
///
/// El handler se invoca UNA vez por click normal, DESPUÉS de eliminar el menú y
/// restaurar el foco del owner. El consumidor decide cómo aplicar la acción
/// (normalmente mapeando [`SelectionAction::key_info`] a `handle_key` del
/// editor y dejando `ime_active = false`; D2). Si el owner murió no se invoca.
///
/// Toda acción del menú termina la UI táctil ONE-SHOT antes del dispatcher:
/// menú, watcher, tiradores, selección base, ancla de palabra y `active` ya
/// están limpios. El módulo NO altera por sí mismo `TextEditState` ni el rango
/// de selección del editor: `Copy`/`SelectAll` pueden dejar la selección
/// pintada sin tiradores hasta un nuevo long press.
pub(crate) type MenuActionHandler = Rc<RefCell<dyn FnMut(&mut WidgetTree, SelectionAction)>>;

/// Referencia débil al dispatcher de una sesión. El árbol/routing NO mantiene
/// vivo al editor: el dueño fuerte es el `TouchSelection` mientras la sesión
/// existe, y el pump hace `upgrade` antes del cleanup.
pub(crate) type WeakMenuActionHandler = Weak<RefCell<dyn FnMut(&mut WidgetTree, SelectionAction)>>;

/// Crea un [`MenuActionHandler`] a partir de una closure `'static`.
pub(crate) fn action_handler<F>(handler: F) -> MenuActionHandler
where
    F: FnMut(&mut WidgetTree, SelectionAction) + 'static,
{
    Rc::new(RefCell::new(handler))
}

/// Ids de los dos tiradores de selección.
///
/// Los ids `start`/`end` son el CÍRCULO VISUAL de 18×18: conservan su tamaño,
/// color, z y geometría históricos. Cuando el consumidor usa
/// [`TouchSelection::attach_handles_with_touch_target`], la pareja incluye
/// además una caja táctil transparente de [`HANDLE_TOUCH_TARGET`] px por
/// tirador (`touch_start`/`touch_end`), hermana del círculo y con z inferior
/// para no robarle el hit-test al centro visual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SelectionHandles {
    /// Tirador VISUAL del extremo inicial.
    pub(crate) start: WidgetId,
    /// Tirador VISUAL del extremo final.
    pub(crate) end: WidgetId,
    /// Caja táctil expandida del extremo inicial (solo la crea la variante
    /// con touch target).
    pub(crate) touch_start: Option<WidgetId>,
    /// Caja táctil expandida del extremo final.
    pub(crate) touch_end: Option<WidgetId>,
}

impl SelectionHandles {
    /// Todos los ids vivos que forman la pareja: círculos visuales y, si
    /// existen, sus cajas táctiles.
    fn all_ids(self) -> [Option<WidgetId>; 4] {
        [
            Some(self.start),
            Some(self.end),
            self.touch_start,
            self.touch_end,
        ]
    }

    /// Marca/desmarca los CÍRCULOS visuales de la pareja con escape del clip del
    /// scroller ancestro más cercano ([`WidgetTree::set_scroll_clip_escape`]).
    ///
    /// Las cajas TÁCTILES ampliadas NO escapan del clip: amplían el hit-test
    /// cerca del caret, pero un pad no debe capturar toques invisibles fuera
    /// del viewport del owner. El escape visual se conserva donde ya se
    /// requiere (círculo completo pintable/hitteable al mostrarse el gesto).
    ///
    /// Es un cambio SOLO de paint/hit-test: no mueve los tiradores, ni cambia
    /// su estilo/`z`/orden ni el layout de sus ancestros. Los ids muertos se
    /// ignoran (no-op por tirador). Devuelve cuántos círculos VIVOS quedaron
    /// marcados (`0..=2`) para diagnóstico/tests.
    pub(crate) fn set_scroll_clip_escape(self, tree: &mut WidgetTree, escape: bool) -> usize {
        let mut marked = 0;
        for handle in [Some(self.start), Some(self.end)].into_iter().flatten() {
            if tree.contains(handle) {
                tree.set_scroll_clip_escape(handle, escape);
                marked += 1;
            }
        }
        marked
    }
}

/// Lado del tirador visual en px lógicos.
pub(crate) const HANDLE_SIZE: f32 = 18.0;

/// Lado MÁXIMO de la caja TÁCTIL transparente de cada tirador en px lógicos
/// (dp en Android). El pad se crea con este tamaño y su ALTO se conserva; si
/// dos pads se solapan, el ancho se reparte por debajo de este máximo. Es un
/// objetivo de toque cercano al mínimo recomendado de 48; NO cambia el círculo
/// visual ([`HANDLE_SIZE`]) ni su paint/color.
pub(crate) const HANDLE_TOUCH_TARGET: f32 = 48.0;

/// Separación vertical (px lógicos) entre el `bottom` del caret y el `top` del
/// tirador colocado con [`handle_origin_below`].
#[cfg_attr(not(test), allow(dead_code))] // Lo conectan TextField/TextArea (2ª ola).
pub(crate) const HANDLE_TEXT_GAP: f32 = 4.0;

/// Margen inferior (px lógicos) que un editor debe reservar para que sus
/// tiradores de selección queden COMPLETOS dentro del área revelada por la
/// evitación del IME.
///
/// Se deriva de la geometría de [`handle_origin_below`]: el tirador empieza en
/// `caret_bottom + HANDLE_TEXT_GAP`, mide `HANDLE_SIZE` de alto y su caja
/// táctil mide `HANDLE_TOUCH_TARGET`, ambos centrados en el mismo punto. Desde
/// el `bottom` del caret, el punto más bajo de la caja táctil está a
/// `HANDLE_TEXT_GAP + HANDLE_SIZE / 2 + HANDLE_TOUCH_TARGET / 2` px, es decir
/// `4 + 9 + 24 = 37` px. Es un valor INTERNO: el consumidor lo pasa al engine
/// (margen de revelado por widget) en vez de fijar px a mano, y el fallback de
/// raíz solo se activa cuando hay teclado y foco sin scroller ancestro.
#[cfg_attr(not(test), allow(dead_code))] // Lo conectan TextField/TextArea (2ª ola).
pub(crate) const SELECTION_REVEAL_MARGIN: f32 =
    HANDLE_TEXT_GAP + HANDLE_SIZE * 0.5 + HANDLE_TOUCH_TARGET * 0.5;

/// Ancho del menú en px lógicos.
const MENU_WIDTH: f32 = 160.0;
/// Alto de cada item del menú en px lógicos.
const MENU_ITEM_HEIGHT: f32 = 36.0;
/// Alto total del menú (cuatro items en columna).
const MENU_HEIGHT: f32 = MENU_ITEM_HEIGHT * MENU_ACTION_COUNT as f32;
/// Radio de esquina del contenedor del menú.
const MENU_CORNER_RADIUS: f32 = 8.0;
/// Tamaño de fuente de los labels del menú.
const MENU_FONT_SIZE: f32 = 13.0;
/// Color de fondo del menú (sRGB).
const MENU_BACKGROUND: [f32; 4] = [0.11, 0.12, 0.14, 0.96];
/// Color de texto de los items (sRGB).
const MENU_TEXT_COLOR: [f32; 4] = [0.93, 0.94, 0.96, 1.0];
/// Color de los tiradores (sRGB).
const HANDLE_COLOR: [f32; 4] = [0.22, 0.56, 0.90, 1.0];
/// z-index de los tiradores (por encima del contenido).
const HANDLE_Z_INDEX: i32 = 9_000;
/// z-index del menú (por encima de los tiradores).
const MENU_Z_INDEX: i32 = 10_000;
/// Cota defensiva de saltos al buscar un ancestro.
const MAX_ANCESTOR_HOPS: usize = 1024;

/// Origen lógico del tirador para un caret: `x` CENTRADA sobre `caret_left`
/// (`caret_left − HANDLE_SIZE / 2`) e `y = caret_bottom + HANDLE_TEXT_GAP`.
///
/// Geometría pura, sin saneo ni knowledge del árbol: el tirador queda 4 px
/// por debajo del caret y simétrico respecto a su borde izquierdo, con el
/// mismo tamaño que [`HANDLE_SIZE`]. El consumidor decide después si el
/// resultado encaja en su viewport y lo aplica con
/// [`TouchSelection::place_handles`].
#[cfg_attr(not(test), allow(dead_code))] // Lo conectan TextField/TextArea (2ª ola).
pub(crate) fn handle_origin_below(caret_left: f32, caret_bottom: f32) -> [f32; 2] {
    [
        caret_left - HANDLE_SIZE * 0.5,
        caret_bottom + HANDLE_TEXT_GAP,
    ]
}

/// Rama del long press que decidió el `Started` y que el `Ended` debe
/// reproducir.
#[cfg_attr(not(test), allow(dead_code))] // Contrato D0; lo conecta la 2ª ola.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingLongPressBranch {
    /// Press junto al caret colapsado/`None`: no selecciona palabra.
    Caret,
    /// Press sobre una palabra: selección por palabra.
    Word,
}

/// Contexto mínimo para diferir el ActionMode nativo de `Started` a `Ended`.
///
/// Es deliberadamente pequeño: el `Ended` recalcula caret, rects y máscara
/// desde el modelo vivo y `start_position`. No guarda geometría de
/// caret/tiradores, máscara ni ids de widgets del menú. `ime_intent` usa el
/// MISMO tipo que el dispatcher del menú: el `Option` exterior distingue
/// "intención capturada" (`Some`) de "política legacy sin captura" (`None`), y
/// el interior es el widget con IME activo antes del gesto (`None` = apagado).
#[cfg_attr(not(test), allow(dead_code))] // Contrato D0; lo conecta la 2ª ola.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PendingLongPress {
    /// Punto de ventana (px lógicos) del `LongPressPhase::Started`.
    pub(crate) start_position: [f32; 2],
    /// Intención EXACTA de IME capturada antes de limpiar/focalizar.
    pub(crate) ime_intent: Option<Option<WidgetId>>,
    /// Rama caret/word elegida por el `Started`.
    pub(crate) branch: PendingLongPressBranch,
}

/// Estado de un gesto de selección táctil.
///
/// Es `Rc<RefCell<_>>`-compartible por el consumidor; no contiene callbacks ni
/// préstamos del árbol. Los ids pueden morir entre frames: consúltalos con
/// [`Self::owner_alive`]/[`Self::menu`] y ejecuta [`Self::cleanup`] desde el
/// watcher post-layout.
#[derive(Default)]
pub(crate) struct TouchSelection {
    active: bool,
    base_selection: Option<SelectionEndpoints>,
    word_anchor: Option<usize>,
    dragging: Option<HandleKind>,
    owner: Option<WidgetId>,
    menu: Option<MenuIds>,
    watcher: Option<WidgetId>,
    handles: Option<SelectionHandles>,
    /// Sesión mostrada por el presenter nativo. `None` también cubre
    /// `NativeBusy`: no hay token válido al que aceptar eventos.
    native: Option<NativeSelectionSession>,
    /// Dispatcher fuerte de la sesión nativa. La ruta global solo guarda un
    /// `Weak`: si este estado muere, el routing no retiene al editor.
    menu_handler: Option<MenuActionHandler>,
    /// Metadatos del último flujo: Android long press adjunta tiradores; el
    /// right-click de macOS conserva el IME. Sobreviven a `close_menu` para
    /// que el drag de tiradores reabra con el mismo contrato.
    menu_attach_handles: bool,
    menu_preserve_ime: bool,
    /// Serial del gesto de long press para el que YA se reintentó una vez la
    /// reapertura tras un `Dismiss` espontáneo del presenter nativo con el
    /// gesto aún DOWN. Evita bucles: un segundo `Dismiss` del MISMO gesto
    /// ejecuta el teardown normal. Se limpia en `begin` (nueva selección) y en
    /// `detach_all` (deactivate/cleanup/teardown).
    last_reopened_long_press: Option<u64>,
    /// Reapertura diferida de un `DismissForDrag`: la sesión nativa ya se
    /// ocultó porque el dedo tocó un tirador, pero el gesto sigue vivo. Se
    /// resuelve con [`TouchCaptureEnd`]: tap/cancel sin slop o cancelación tras
    /// slop ⇒ re-show con token nuevo; drag normal `started` ⇒ lo reabre el
    /// handler `Ended`; señal no correlacionada ⇒ teardown fail-closed. Se
    /// limpia en toda apertura/desacople que sustituya la ruta vigente.
    pending_touch_reopen: Option<PendingTouchReopen>,
    /// Contexto D0 para diferir el ActionMode nativo desde `Started` hasta
    /// `Ended`. NO guarda caret/rects ni máscara: el `Ended` los recalcula
    /// desde `start_position` y el modelo vivo. Se limpia en un `begin`
    /// exitoso, en `detach_all` (`deactivate`/`cleanup` completo) y al
    /// consumirse; un `Moved` u otra operación no terminal lo preserva.
    #[cfg_attr(not(test), allow(dead_code))] // Contrato D0; lo conecta la 2ª ola.
    pending_long_press: Option<PendingLongPress>,
}

impl fmt::Debug for TouchSelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TouchSelection")
            .field("active", &self.active)
            .field("owner", &self.owner)
            .field("menu", &self.menu)
            .field("watcher", &self.watcher)
            .field("handles", &self.handles)
            .field("native", &self.native)
            .field("dragging", &self.dragging)
            .finish_non_exhaustive()
    }
}

/// Sesión nativa mostrada: token y datos estables para validar callbacks.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NativeSelectionSession {
    token: SelectionMenuToken,
    owner: WidgetId,
    rect: SelectionMenuRect,
    mask: SelectionMenuMask,
}

/// Reapertura diferida de un menú nativo cerrado por `DismissForDrag`.
///
/// Un tap sobre un tirador/pad inicia un gesto de drag y el presenter cierra el
/// menú, pero el gesto debe sobrevivir: se oculta SOLO la sesión nativa y se
/// guarda esta entrada para decidir, con la señal [`TouchCaptureEnd`], si
/// reabrir (tap/cancel sin slop o cancelación tras slop) o dejar el re-show al
/// handler `Ended` (drag normal). `token` es el de la sesión ocultada (y el de
/// la ruta conservada); `widget` es el tirador/pad tocado; `rect`/`mask`
/// permiten re-mostrar sin recalcular geometría.
///
/// La correlación del cierre de captura es por identidad de widget/ancestro
/// ([`capture_matches_widget`]), no por serial: el serial del gesto puede no
/// estar disponible al crear el pending (end-before-Dismiss) y el widget vive
/// mientras la ruta y el gesto siguen registrados.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PendingTouchReopen {
    token: SelectionMenuToken,
    widget: WidgetId,
    rect: SelectionMenuRect,
    mask: SelectionMenuMask,
}

impl TouchSelection {
    /// Estado inactivo, sin owner, menú, watcher ni tiradores.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// ¿Hay un gesto de selección activo?
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// Inicia un gesto para `owner`.
    ///
    /// Devuelve `false` si ya hay menú, watcher o tiradores vivos registrados:
    /// el consumidor debe cerrar/desactivar el gesto anterior antes de abrir
    /// otro. Así `begin` NUNCA deja `owner`/`menu` inconsistentes ni ids
    /// huérfanos. En éxito limpia selección base, ancla, tirador activo, flags
    /// de flujo y el pending D0; un `begin` rechazado conserva intacto el gesto
    /// vigente (incluido su pending).
    #[must_use]
    pub(crate) fn begin(&mut self, owner: WidgetId) -> bool {
        if self.menu.is_some()
            || self.watcher.is_some()
            || self.handles.is_some()
            || self.native.is_some()
        {
            return false;
        }
        self.active = true;
        self.owner = Some(owner);
        self.base_selection = None;
        self.word_anchor = None;
        self.dragging = None;
        self.native = None;
        self.menu_handler = None;
        self.menu_attach_handles = false;
        self.menu_preserve_ime = false;
        self.last_reopened_long_press = None;
        self.pending_long_press = None;
        self.pending_touch_reopen = None;
        true
    }

    /// Owner actual (puede estar muerto; ver [`Self::owner_alive`]).
    pub(crate) fn owner(&self) -> Option<WidgetId> {
        self.owner
    }

    /// ¿El owner guardado sigue vivo en `tree`?
    pub(crate) fn owner_alive(&self, tree: &WidgetTree) -> bool {
        self.owner.is_some_and(|owner| tree.contains(owner))
    }

    /// Selección base (ordenada) al iniciar el gesto.
    pub(crate) fn base_selection(&self) -> Option<SelectionEndpoints> {
        self.base_selection
    }

    /// Guarda la selección base (ordenada) del gesto.
    pub(crate) fn set_base_selection(&mut self, selection: Option<SelectionEndpoints>) {
        self.base_selection = selection;
    }

    /// Ancla de la palabra seleccionada por long press.
    pub(crate) fn word_anchor(&self) -> Option<usize> {
        self.word_anchor
    }

    /// Guarda el ancla de palabra.
    pub(crate) fn set_word_anchor(&mut self, anchor: Option<usize>) {
        self.word_anchor = anchor;
    }

    /// Tirador que se está arrastrando, si hay uno.
    pub(crate) fn dragging(&self) -> Option<HandleKind> {
        self.dragging
    }

    /// Marca/desmarca el tirador activo.
    pub(crate) fn set_dragging(&mut self, kind: Option<HandleKind>) {
        self.dragging = kind;
    }

    /// Ids del menú abierto, si sigue registrado (puede haber muerto).
    pub(crate) fn menu(&self) -> Option<MenuIds> {
        self.menu
    }

    /// Id del watcher de liveness, si existe (puede haber muerto).
    pub(crate) fn watcher(&self) -> Option<WidgetId> {
        self.watcher
    }

    /// Ids de los tiradores, si existen.
    pub(crate) fn handles(&self) -> Option<SelectionHandles> {
        self.handles
    }

    /// ¿`id` es uno de los ids registrados de la pareja de tiradores?
    ///
    /// Cubre los dos círculos visuales y, si existen, las dos cajas táctiles
    /// ampliadas. Sin pareja registrada devuelve `false`; un `Option` ausente
    /// (p. ej. sin touch target) se ignora. No consulta el árbol: la liveness
    /// de cada id la comprueban los callers con [`WidgetTree::contains`].
    pub(crate) fn owns_handle(&self, id: WidgetId) -> bool {
        self.handles.is_some_and(|handles| {
            handles
                .all_ids()
                .into_iter()
                .flatten()
                .any(|handle| handle == id)
        })
    }

    /// Token de la sesión nativa mostrada, si existe (puede ser stale).
    pub(crate) fn native_token(&self) -> Option<SelectionMenuToken> {
        self.native.map(|native| native.token)
    }

    /// Flags del flujo vigente: `(attach_handles, preserve_ime)`.
    pub(crate) fn menu_flags(&self) -> (bool, bool) {
        (self.menu_attach_handles, self.menu_preserve_ime)
    }

    /// Guarda los flags del flujo ANTES de abrir el menú, para que el
    /// consumidor pueda leerlos/derivarlos sin esperar a `mark_open`. Abrir
    /// después los reemplaza con los de las opciones de la nueva sesión.
    #[cfg_attr(not(test), allow(dead_code))] // Contrato D0; lo conecta la 2ª ola.
    pub(crate) fn set_menu_flags(&mut self, attach_handles: bool, preserve_ime: bool) {
        self.menu_attach_handles = attach_handles;
        self.menu_preserve_ime = preserve_ime;
    }

    /// Contexto pending D0 del long press, si existe.
    #[cfg_attr(not(test), allow(dead_code))] // Contrato D0; lo conecta la 2ª ola.
    pub(crate) fn pending_long_press(&self) -> Option<&PendingLongPress> {
        self.pending_long_press.as_ref()
    }

    /// Instala el contexto pending D0 (reemplaza cualquier pending anterior).
    #[cfg_attr(not(test), allow(dead_code))] // Contrato D0; lo conecta la 2ª ola.
    pub(crate) fn set_pending_long_press(&mut self, pending: PendingLongPress) {
        self.pending_long_press = Some(pending);
    }

    /// Consume el pending D0: lo devuelve UNA SOLA vez y lo deja en `None`.
    ///
    /// Es la lectura natural del `Ended`: tras reconstruir el ActionMode, el
    /// contexto ya no debe reutilizarse. Un segundo `take` devuelve `None`.
    #[cfg_attr(not(test), allow(dead_code))] // Contrato D0; lo conecta la 2ª ola.
    pub(crate) fn take_pending_long_press(&mut self) -> Option<PendingLongPress> {
        self.pending_long_press.take()
    }

    /// Descarta el pending D0 sin consumirlo (p. ej. `Cancelled`).
    #[cfg_attr(not(test), allow(dead_code))] // Contrato D0; lo conecta la 2ª ola.
    pub(crate) fn clear_pending_long_press(&mut self) {
        self.pending_long_press = None;
    }

    /// Cierra y destruye el menú y el watcher actuales si siguen vivos.
    /// Devuelve `true` si eliminó algún widget. NO desactiva la selección ni
    /// elimina los tiradores (el consumidor decide si sigue el gesto).
    pub(crate) fn close_menu(&mut self, tree: &mut WidgetTree) -> bool {
        let (menu, watcher, native) = self.detach_menu();
        let mut removed = false;
        hide_presenter_for_session(native.map(|native| native.token));
        if let Some(menu) = menu {
            removed |= remove_if_alive(tree, menu.root);
        }
        if let Some(watcher) = watcher {
            removed |= remove_if_alive(tree, watcher);
        }
        removed
    }

    /// Reposiciona el menú actual con clamp al layout de la raíz si existe.
    /// Devuelve `false` si no hay menú o su raíz murió. En ese segundo caso
    /// limpia todo el gesto (menú restante, tiradores, watcher y `active`) de
    /// forma coherente.
    pub(crate) fn reposition_menu(&mut self, tree: &mut WidgetTree, position: [f32; 2]) -> bool {
        let Some(menu) = self.menu else {
            return false;
        };
        if !tree.contains(menu.root) {
            let detached = self.detach_all();
            remove_detached_selection(tree, detached);
            return false;
        }
        let position = clamp_menu_position(tree, position, MENU_HEIGHT);
        set_absolute_position(tree, menu.root, position);
        true
    }

    /// ¿El foco actual está en el menú o en un descendiente suyo?
    ///
    /// Contrato de blur (H2): el `on_blur` del owner consulta este método; con
    /// `true` NO debe desactivar la selección, porque el foco se movió al menú
    /// para que llegue el click del item. El `on_blur` instalado por
    /// [`open_menu`] en el propio menú usa el mismo criterio: durante un blur
    /// [`WidgetTree::focused`] ya devuelve el foco NUEVO, así que la respuesta
    /// distingue "sigue dentro" de "se fue a `None`/otro widget".
    pub(crate) fn is_focus_inside(&self, tree: &WidgetTree) -> bool {
        let Some(menu) = self.menu else {
            return false;
        };
        if !tree.contains(menu.root) {
            return false;
        }
        let Some(mut current) = tree.focused() else {
            return false;
        };
        for _ in 0..MAX_ANCESTOR_HOPS {
            if !tree.contains(current) {
                return false;
            }
            if current == menu.root {
                return true;
            }
            let Some(parent) = tree.parent(current) else {
                return false;
            };
            current = parent;
        }
        false
    }

    /// Crea dos tiradores visuales 18×18 ocultos como hijos de `parent`, no
    /// enfocables. Reemplaza (y elimina) los tiradores anteriores del estado.
    ///
    /// Devuelve `None` sin tocar el estado si `parent` murió (o no pertenece al
    /// árbol). El consumidor los posiciona con [`Self::place_handles`], los
    /// muestra/oculta con [`Self::set_handles_visible`] y puede instalar
    /// `set_on_touch_drag` cuando quiera.
    pub(crate) fn attach_handles(
        &mut self,
        tree: &mut WidgetTree,
        parent: WidgetId,
    ) -> Option<SelectionHandles> {
        if !tree.contains(parent) {
            return None;
        }
        self.remove_handles(tree);
        let handles = create_handles(tree, parent);
        self.handles = Some(handles);
        Some(handles)
    }

    /// Igual que [`Self::attach_handles`], pero cada tirador añade una caja
    /// TÁCTIL transparente de [`HANDLE_TOUCH_TARGET`] px centrada en el mismo
    /// punto que su círculo visual.
    ///
    /// El círculo sigue midiendo [`HANDLE_SIZE`] y conserva su paint/color; la
    /// caja ampliada es un hermano absoluto (`Paint::None`) con z inferior, así
    /// que el centro visual sigue siendo el objetivo topmost y la zona extra
    /// solo amplía el hit-test. La caja no entra en el flujo flexbox ni cambia
    /// el tamaño del tirador visual. Los consumidores que no necesiten el área
    /// ampliada (o el contrato histórico de dos ids) siguen usando
    /// [`Self::attach_handles`].
    pub(crate) fn attach_handles_with_touch_target(
        &mut self,
        tree: &mut WidgetTree,
        parent: WidgetId,
    ) -> Option<SelectionHandles> {
        if !tree.contains(parent) {
            return None;
        }
        self.remove_handles(tree);
        let handles = create_handles_with_touch_target(tree, parent);
        self.handles = Some(handles);
        Some(handles)
    }

    /// Posiciona ambos tiradores (extremo inicial y final). Ignora ids muertos.
    ///
    /// Los círculos visuales usan exactamente las posiciones recibidas. Si la
    /// pareja tiene cajas táctiles, se centran en el MISMO punto y, cuando se
    /// solapan (selecciones cortas), reparten el hueco disponible en dos zonas
    /// adyacentes de ancho positivo y como máximo [`HANDLE_TOUCH_TARGET`], de
    /// modo que ambas siguen siendo alcanzables sin mover ni agrandar el
    /// círculo visual.
    pub(crate) fn place_handles(
        &self,
        tree: &mut WidgetTree,
        start_position: [f32; 2],
        end_position: [f32; 2],
    ) {
        self.place_handles_with_limit(tree, start_position, end_position, None);
    }

    /// Igual que [`Self::place_handles`], pero posiciona las cajas táctiles
    /// (si existen) acotadas horizontalmente a `[min_left, max_right]` en px
    /// relativos al padding box del contenedor.
    ///
    /// Los clamps DESPLAZAN el pad conservando su ancho (48) y nunca mueven el
    /// círculo visual. `min_left` se aplica a ambos pads y luego `max_right`:
    /// si el intervalo mide menos de [`HANDLE_TOUCH_TARGET`], el borde derecho
    /// manda y el pad no amplía el overflow por la derecha. Si tras los clamps
    /// los dos pads se solapan en 2D, el hueco disponible se reparte en dos
    /// zonas adyacentes de ancho positivo y como máximo
    /// [`HANDLE_TOUCH_TARGET`] (idealmente simétricas), con la zona izquierda
    /// para el tirador cuyo centro original está a la izquierda. Los valores no
    /// finitos se ignoran y un `min_left > max_right` no paniquea.
    /// `None`/`None` conserva el comportamiento histórico.
    pub(crate) fn place_handles_with_bounds(
        &self,
        tree: &mut WidgetTree,
        start_position: [f32; 2],
        end_position: [f32; 2],
        min_left: Option<f32>,
        max_right: Option<f32>,
    ) {
        let Some(handles) = self.handles else {
            return;
        };
        place_handle(tree, handles.start, start_position);
        place_handle(tree, handles.end, end_position);
        place_touch_targets(
            tree,
            handles,
            start_position,
            end_position,
            min_left,
            max_right,
        );
    }

    /// Igual que [`Self::place_handles`], pero acota el borde DERECHO de cada
    /// caja táctil a `max_right` (px relativos al padding box del contenedor).
    ///
    /// Delega en [`Self::place_handles_with_bounds`] con `min_left = None`: el
    /// borde derecho sigue mandando y, si los pads se solapan, se aplica la
    /// misma política de reparto de hueco.
    pub(crate) fn place_handles_with_limit(
        &self,
        tree: &mut WidgetTree,
        start_position: [f32; 2],
        end_position: [f32; 2],
        max_right: Option<f32>,
    ) {
        self.place_handles_with_bounds(tree, start_position, end_position, None, max_right);
    }

    /// Muestra u oculta ambos tiradores y sus cajas táctiles. Ignora ids
    /// muertos.
    pub(crate) fn set_handles_visible(&self, tree: &mut WidgetTree, visible: bool) {
        let Some(handles) = self.handles else {
            return;
        };
        for handle in handles.all_ids().into_iter().flatten() {
            set_handle_visible(tree, handle, visible);
        }
    }

    /// Elimina los tiradores vivos y OLVIDA sus ids.
    pub(crate) fn remove_handles(&mut self, tree: &mut WidgetTree) {
        let Some(handles) = self.handles.take() else {
            return;
        };
        for handle in handles.all_ids().into_iter().flatten() {
            remove_if_alive(tree, handle);
        }
    }

    /// Limpieza de liveness invocada por el hook del watcher.
    ///
    /// * Owner muerto u oculto, menú eliminado externamente o watcher eliminado
    ///   externamente → elimina menú/tiradores/watcher restantes, `active` y
    ///   todos los ids del estado, sin usar ids stale.
    /// * Un tirador muerto → elimina el otro si vive y olvida la pareja.
    ///
    /// Ningún `remove` se ejecuta sobre un id stale. El watcher puede
    /// eliminarse a sí mismo desde su propio hook; el despachador post-layout
    /// no restaura hooks de ids muertos.
    pub(crate) fn cleanup(&mut self, tree: &mut WidgetTree) {
        let owner_dead = match self.owner {
            Some(owner) => !owner_usable(tree, owner),
            None => self.menu.is_some() || self.watcher.is_some() || self.native.is_some(),
        };
        let menu_dead = self.menu.is_some_and(|menu| !tree.contains(menu.root));
        let watcher_dead = self.watcher.is_some_and(|watcher| !tree.contains(watcher));
        if owner_dead || menu_dead || watcher_dead {
            let detached = self.detach_all();
            remove_detached_selection(tree, detached);
            return;
        }
        if let Some(handles) = self.handles {
            let mut all_alive = true;
            for handle in handles.all_ids().into_iter().flatten() {
                if !tree.contains(handle) {
                    all_alive = false;
                }
            }
            if !all_alive {
                for handle in handles.all_ids().into_iter().flatten() {
                    remove_if_alive(tree, handle);
                }
                self.handles = None;
            }
        }
    }

    /// Desactiva el gesto, cierra el menú nativo/engine, elimina el watcher y
    /// los tiradores vivos.
    pub(crate) fn deactivate(&mut self, tree: &mut WidgetTree) {
        let detached = self.detach_all();
        remove_detached_selection(tree, detached);
    }

    /// Desacopla TODOS los ids y reinicia el estado sin tocar el árbol.
    fn detach_all(&mut self) -> DetachedSelection {
        let detached = DetachedSelection {
            owner: self.owner.take(),
            menu: self.menu.take(),
            watcher: self.watcher.take(),
            handles: self.handles.take(),
            native: self.native.take(),
        };
        self.active = false;
        self.base_selection = None;
        self.word_anchor = None;
        self.dragging = None;
        self.menu_handler = None;
        self.menu_attach_handles = false;
        self.menu_preserve_ime = false;
        self.last_reopened_long_press = None;
        self.pending_long_press = None;
        self.pending_touch_reopen = None;
        detached
    }

    /// Desacopla SOLO menú + watcher + sesión nativa, preservando
    /// owner/tiradores/estado y flags del flujo.
    fn detach_menu(
        &mut self,
    ) -> (
        Option<MenuIds>,
        Option<WidgetId>,
        Option<NativeSelectionSession>,
    ) {
        self.menu_handler = None;
        self.pending_touch_reopen = None;
        (self.menu.take(), self.watcher.take(), self.native.take())
    }

    /// Registra un menú engine recién creado y su watcher/flags de flujo.
    fn mark_open(
        &mut self,
        owner: WidgetId,
        menu: MenuIds,
        watcher: WidgetId,
        attach_handles: bool,
        preserve_ime: bool,
    ) {
        self.active = true;
        self.owner = Some(owner);
        self.menu = Some(menu);
        self.watcher = Some(watcher);
        self.native = None;
        self.pending_touch_reopen = None;
        self.menu_attach_handles = attach_handles;
        self.menu_preserve_ime = preserve_ime;
    }

    /// Guarda el dispatcher fuerte de la sesión nativa. La ruta global solo
    /// conserva su `Weak`.
    fn set_menu_handler(&mut self, handler: MenuActionHandler) {
        self.menu_handler = Some(handler);
    }

    /// Registra una sesión nativa mostrada y su watcher.
    fn mark_native_open(
        &mut self,
        owner: WidgetId,
        token: SelectionMenuToken,
        options: SelectionMenuOptions,
        watcher: WidgetId,
    ) {
        self.active = true;
        self.owner = Some(owner);
        self.menu = None;
        self.native = Some(NativeSelectionSession {
            token,
            owner,
            rect: options.rect.sanitized(),
            mask: options.mask,
        });
        self.watcher = Some(watcher);
        self.menu_attach_handles = options.attach_handles;
        self.menu_preserve_ime = options.preserve_ime;
        self.pending_touch_reopen = None;
    }

    /// Registra un presenter ocupado: sin sesión/token, pero con owner,
    /// watcher y flags para que el gesto (y sus tiradores) siga vivo.
    fn mark_native_busy(
        &mut self,
        owner: WidgetId,
        options: SelectionMenuOptions,
        watcher: WidgetId,
    ) {
        self.active = true;
        self.owner = Some(owner);
        self.menu = None;
        self.native = None;
        self.watcher = Some(watcher);
        self.menu_attach_handles = options.attach_handles;
        self.menu_preserve_ime = options.preserve_ime;
        self.pending_touch_reopen = None;
    }
}

/// Ids engine-owned desacoplados del estado para eliminarlos FUERA del préstamo
/// de `TouchSelection`.
#[derive(Debug, Default)]
struct DetachedSelection {
    owner: Option<WidgetId>,
    menu: Option<MenuIds>,
    watcher: Option<WidgetId>,
    handles: Option<SelectionHandles>,
    native: Option<NativeSelectionSession>,
}

/// Abre el menú contextual bajo `tree.root()` e instala el watcher de liveness.
///
/// Cierra/elimina el menú y watcher anteriores. Si el owner es el MISMO,
/// conserva tiradores, selección base y ancla; si cambia, limpia el estado
/// anterior completo. Falla cerrado (devuelve `None`, sin menú, y limpia el
/// estado) si no hay raíz o el owner no vive.
///
/// Antes de crear/mostrar el menú FIJA EL FOCO en `owner` (D2), de modo que el
/// owner sea el foco previo por contrato. No activa el IME: el consumidor apaga
/// `ime_active` al aplicar la acción. Un `on_focus` puede mutar el árbol; por
/// eso owner/raíz se revalidan después de `set_focus` antes de crear widgets.
/// En éxito marca el estado activo.
///
/// El menú es ONE-SHOT: cada acción limpia menú, watcher, tiradores, selección
/// base, ancla de palabra y `active` ANTES del dispatcher, sin tocar por sí
/// misma la selección del `TextEditState`.
///
/// El contenedor del menú instala un `on_blur` con `Weak` al estado: si el
/// foco lo abandona hacia `None` o un widget fuera de su subárbol, el gesto se
/// desactiva por completo sin esperar al hook post-layout. El `blur` no se
/// dispara al eliminar el menú (el árbol limpia el foco en silencio), así que
/// el flujo one-shot no lo reentra.
/// Parámetros cohesivos de apertura del menú engine.
struct EngineMenuOpen {
    owner: WidgetId,
    position: [f32; 2],
    dispatch: MenuActionHandler,
    attach_handles: bool,
    preserve_ime: bool,
}

#[cfg_attr(not(test), allow(dead_code))] // Compatibilidad/tests.
pub(crate) fn open_engine_menu(
    tree: &mut WidgetTree,
    state: &Rc<RefCell<TouchSelection>>,
    owner: WidgetId,
    position: [f32; 2],
    dispatch: MenuActionHandler,
) -> Option<MenuIds> {
    open_engine_menu_with_flags(
        tree,
        state,
        EngineMenuOpen {
            owner,
            position,
            dispatch,
            attach_handles: false,
            preserve_ime: false,
        },
    )
}

/// Igual que [`open_engine_menu`], registrando SIEMPRE los flags del flujo y
/// TODAS las acciones (compatibilidad legacy).
#[cfg_attr(not(test), allow(dead_code))]
fn open_engine_menu_with_flags(
    tree: &mut WidgetTree,
    state: &Rc<RefCell<TouchSelection>>,
    open: EngineMenuOpen,
) -> Option<MenuIds> {
    open_engine_menu_actions(tree, state, open, &MENU_ACTIONS)
}

/// Menú engine limitado a las acciones de `mask`.
fn open_engine_menu_masked(
    tree: &mut WidgetTree,
    state: &Rc<RefCell<TouchSelection>>,
    open: EngineMenuOpen,
    mask: SelectionMenuMask,
) -> Option<MenuIds> {
    let actions: Vec<SelectionAction> = MENU_ACTIONS
        .into_iter()
        .filter(|action| mask.contains(*action))
        .collect();
    if actions.is_empty() {
        return None;
    }
    open_engine_menu_actions(tree, state, open, &actions)
}

fn open_engine_menu_actions(
    tree: &mut WidgetTree,
    state: &Rc<RefCell<TouchSelection>>,
    open: EngineMenuOpen,
    actions: &[SelectionAction],
) -> Option<MenuIds> {
    if actions.is_empty() {
        return None;
    }
    let EngineMenuOpen {
        owner,
        position,
        dispatch,
        attach_handles,
        preserve_ime,
    } = open;
    let previous = {
        let Ok(mut selection) = state.try_borrow_mut() else {
            return None; // estado prestado: no se toca nada (reentrancia segura).
        };
        if selection.owner() == Some(owner) {
            let (menu, watcher, native) = selection.detach_menu();
            DetachedSelection {
                menu,
                watcher,
                native,
                ..DetachedSelection::default()
            }
        } else {
            selection.detach_all()
        }
    };
    remove_detached_selection(tree, previous);

    if tree.root().is_none() || !owner_usable(tree, owner) {
        let detached = {
            let Ok(mut selection) = state.try_borrow_mut() else {
                return None;
            };
            selection.detach_all()
        };
        remove_detached_selection(tree, detached);
        return None;
    }

    // D2/F5: el owner es el foco previo por contrato. `on_focus` puede mutar el
    // árbol (incluso matar owner/raíz), así que se revalida antes de crear.
    tree.set_focus(Some(owner));
    if tree.root().is_none() || !owner_usable(tree, owner) {
        let detached = {
            let Ok(mut selection) = state.try_borrow_mut() else {
                return None;
            };
            selection.detach_all()
        };
        remove_detached_selection(tree, detached);
        return None;
    }
    let root = tree.root()?;
    let weak = Rc::downgrade(state);
    let menu = {
        // Préstamo corto: crear widgets/handlers no invoca callbacks de usuario.
        let Ok(mut selection) = state.try_borrow_mut() else {
            return None;
        };
        let Some(menu) = build_menu(tree, owner, position, dispatch, &weak, actions) else {
            let detached = selection.detach_all();
            drop(selection);
            remove_detached_selection(tree, detached);
            return None;
        };
        let watcher = create_watcher(tree, root, Some(menu.root), &weak);
        selection.mark_open(owner, menu, watcher, attach_handles, preserve_ime);
        menu
    };
    Some(menu)
}

/// Compatibilidad: el menú engine de siempre, SIN consultar presenters.
///
/// Los consumidores que quieran la ruta nativa usan
/// [`open_menu_with_context`]. Mantener este wrapper permite que los tests y
/// call sites existentes conserven el comportamiento bit-idéntico.
#[cfg_attr(not(test), allow(dead_code))] // Compatibilidad con tests.
pub(crate) fn open_menu(
    tree: &mut WidgetTree,
    state: &Rc<RefCell<TouchSelection>>,
    owner: WidgetId,
    position: [f32; 2],
    dispatch: MenuActionHandler,
) -> Option<MenuIds> {
    open_engine_menu(tree, state, owner, position, dispatch)
}

/// Abre el menú por la ruta neutral (nativo si hay presenter).
///
/// * Sin presenter instalado: delega en el builder engine MASKED con
///   `options.mask`/`fallback_position` y devuelve `EngineMenu` (solo acciones
///   presentes).
/// * `Show::Shown`: NO crea widgets de menú custom; crea el watcher de
///   liveness y registra la sesión nativa.
/// * `Show::Busy`: tampoco abre fallback; mantiene el gesto (watcher) para que
///   los tiradores/liveness sigan vivos.
/// * `Show::Unavailable` o un `Shown` con token ajeno: no toca la ruta de otro
///   editor y cae al builder MASKED una vez.
/// * `options.mask` vacía: `Unavailable`, sin presenter/menú/watcher; no-op
///   deliberado (la selección del editor puede permanecer).
/// * Owner/raíz muertos o estado prestado: `Failed`, sin menú.
///
/// Con `preserve_ime = true` se capturan foco e `ime_active` antes de abrir y
/// se restaura su intención EXACTA (incluido `None`/apagado); con fallback
/// custom se conserva el foco del owner y se restaura solo el IME para no
/// cerrar el menú por blur. Sin `preserve_ime`, Android apaga el IME al abrir.
pub(crate) fn open_menu_with_context(
    tree: &mut WidgetTree,
    state: &Rc<RefCell<TouchSelection>>,
    owner: WidgetId,
    options: SelectionMenuOptions,
    dispatch: MenuActionHandler,
) -> SelectionMenuOutcome {
    if options.mask.is_empty() {
        return SelectionMenuOutcome::Unavailable;
    }
    let previous_focus = tree.focused();
    let previous_ime = tree.ime_active();
    let outcome = open_menu_with_context_impl(tree, state, owner, options, dispatch);
    if options.preserve_ime {
        match &outcome {
            SelectionMenuOutcome::NativeShown(_) | SelectionMenuOutcome::NativeBusy => {
                restore_focus_and_ime(tree, previous_focus, previous_ime);
            }
            SelectionMenuOutcome::EngineMenu(_) => {
                // El menú custom necesita el foco del owner para el click del
                // item; se conserva y solo se restaura la INTENCIÓN exacta de
                // IME (incluido None).
                restore_ime(tree, previous_ime);
            }
            SelectionMenuOutcome::Failed | SelectionMenuOutcome::Unavailable => {
                restore_focus_and_ime(tree, previous_focus, previous_ime);
            }
        }
    }
    outcome
}

fn open_menu_with_context_impl(
    tree: &mut WidgetTree,
    state: &Rc<RefCell<TouchSelection>>,
    owner: WidgetId,
    options: SelectionMenuOptions,
    dispatch: MenuActionHandler,
) -> SelectionMenuOutcome {
    let previous = {
        let Ok(mut selection) = state.try_borrow_mut() else {
            return SelectionMenuOutcome::Failed;
        };
        if selection.owner() == Some(owner) {
            let (menu, watcher, native) = selection.detach_menu();
            DetachedSelection {
                menu,
                watcher,
                native,
                ..DetachedSelection::default()
            }
        } else {
            selection.detach_all()
        }
    };
    remove_detached_selection(tree, previous);

    if tree.root().is_none() || !owner_usable(tree, owner) {
        let detached = {
            let Ok(mut selection) = state.try_borrow_mut() else {
                return SelectionMenuOutcome::Failed;
            };
            selection.detach_all()
        };
        remove_detached_selection(tree, detached);
        clear_active_route_for_owner(tree.instance_id(), owner);
        hide_presenter_if_no_active_route();
        return SelectionMenuOutcome::Failed;
    }

    // Mismo contrato D2/F5 que el menú engine, salvo right-click con
    // preserve_ime: no se toca el foco (así no se dispara blur ni IME).
    if !options.preserve_ime {
        tree.set_focus(Some(owner));
        if tree.root().is_none() || !owner_usable(tree, owner) {
            let detached = {
                let Ok(mut selection) = state.try_borrow_mut() else {
                    return SelectionMenuOutcome::Failed;
                };
                selection.detach_all()
            };
            remove_detached_selection(tree, detached);
            clear_active_route_for_owner(tree.instance_id(), owner);
            hide_presenter_if_no_active_route();
            return SelectionMenuOutcome::Failed;
        }
    }
    let Some(root) = tree.root() else {
        clear_active_route_for_owner(tree.instance_id(), owner);
        hide_presenter_if_no_active_route();
        return SelectionMenuOutcome::Failed;
    };

    let token = next_selection_menu_token();
    let rect = options.rect.sanitized();
    let request = SelectionMenuRequest {
        token,
        owner,
        rect,
        mask: options.mask,
    };
    let weak = Rc::downgrade(state);

    match show_with_presenter(&request) {
        PresenterShowAttempt::Missing => {
            match open_engine_menu_masked(
                tree,
                state,
                EngineMenuOpen {
                    owner,
                    position: options.fallback_position,
                    dispatch,
                    attach_handles: options.attach_handles,
                    preserve_ime: options.preserve_ime,
                },
                options.mask,
            ) {
                Some(menu) => SelectionMenuOutcome::EngineMenu(menu),
                None => SelectionMenuOutcome::Failed,
            }
        }
        PresenterShowAttempt::Busy | PresenterShowAttempt::Result(SelectionMenuShow::Busy) => {
            // Reentrancia/ocupado: no hay show real, NO se abre fallback y NO
            // se toca la ruta de otro editor.
            let watcher = create_watcher(tree, root, None, &weak);
            let Ok(mut selection) = state.try_borrow_mut() else {
                remove_if_alive(tree, watcher);
                return SelectionMenuOutcome::Failed;
            };
            selection.mark_native_busy(owner, options, watcher);
            SelectionMenuOutcome::NativeBusy
        }
        PresenterShowAttempt::Result(SelectionMenuShow::Shown(shown)) if shown == token => {
            let watcher = create_watcher(tree, root, None, &weak);
            let Ok(mut selection) = state.try_borrow_mut() else {
                remove_if_alive(tree, watcher);
                hide_presenter_if_no_active_route();
                return SelectionMenuOutcome::Failed;
            };
            selection.mark_native_open(owner, token, options, watcher);
            selection.set_menu_handler(Rc::clone(&dispatch));
            drop(selection);
            let registered = register_active_route(ActiveSelectionRoute {
                token,
                tree_id: tree.instance_id(),
                owner,
                state: Rc::downgrade(state),
                mask: options.mask,
                fallback_position: options.fallback_position,
                attach_handles: options.attach_handles,
                preserve_ime: options.preserve_ime,
                dispatch: Rc::downgrade(&dispatch),
            });
            if !registered {
                clear_active_route_if_token(token);
                let detached = {
                    let Ok(mut selection) = state.try_borrow_mut() else {
                        return SelectionMenuOutcome::Failed;
                    };
                    selection.detach_all()
                };
                remove_detached_selection(tree, detached);
                hide_presenter_if_no_active_route();
                return SelectionMenuOutcome::Failed;
            }
            SelectionMenuOutcome::NativeShown(token)
        }
        PresenterShowAttempt::Result(SelectionMenuShow::Unavailable)
        | PresenterShowAttempt::Result(SelectionMenuShow::Shown(_)) => {
            // Un token ajeno/plataforma sin soporte: fallback local SIN tocar
            // la ruta nativa de otro editor (solo efectos scoped al caller).
            hide_presenter_if_no_active_route();
            match open_engine_menu_masked(
                tree,
                state,
                EngineMenuOpen {
                    owner,
                    position: options.fallback_position,
                    dispatch,
                    attach_handles: options.attach_handles,
                    preserve_ime: options.preserve_ime,
                },
                options.mask,
            ) {
                Some(menu) => SelectionMenuOutcome::EngineMenu(menu),
                None => SelectionMenuOutcome::Failed,
            }
        }
    }
}

/// Restaura foco e intención de IME EXACTOS (incluido `None`).
fn restore_focus_and_ime(
    tree: &mut WidgetTree,
    previous_focus: Option<WidgetId>,
    previous_ime: Option<WidgetId>,
) {
    if tree.focused() != previous_focus {
        let target = previous_focus.filter(|id| tree.contains(*id));
        tree.set_focus(target);
    }
    restore_ime(tree, previous_ime);
}

/// Restaura exactamente la intención de IME previa (incluido apagarla).
fn restore_ime(tree: &mut WidgetTree, previous_ime: Option<WidgetId>) {
    if let Some(current) = tree.ime_active() {
        tree.set_ime_active(current, false);
    }
    if let Some(id) = previous_ime.filter(|id| tree.contains(*id)) {
        tree.set_ime_active(id, true);
    }
}

/// Actualiza el rect de la sesión nativa cuando la geometría/scroll se mueve.
///
/// Solo actúa si hay una sesión SHOWN con owner vivo y routing activo. El
/// token/máscara no cambian; un presenter ausente o reentrante es no-op. No
/// toca el árbol.
///
/// Se llama desde la sincronización visual (tiradores/scroll): si la app no
/// ejecuta esa sincronización no hay promesa de seguimiento del rect; el
/// presenter de plataforma puede cerrar el menú al detectar scroll.
pub(crate) fn update_selection_menu_rect(
    tree: &WidgetTree,
    state: &Rc<RefCell<TouchSelection>>,
    rect: SelectionMenuRect,
) {
    let request = {
        let Ok(mut selection) = state.try_borrow_mut() else {
            return;
        };
        let Some(native) = selection.native.as_mut() else {
            return;
        };
        if !tree.contains(native.owner) || active_route_token() != Some(native.token) {
            return;
        }
        if active_route().is_none_or(|route| route.tree_id != tree.instance_id()) {
            return;
        }
        let rect = rect.sanitized();
        if native.rect == rect {
            return;
        }
        native.rect = rect;
        SelectionMenuRequest {
            token: native.token,
            owner: native.owner,
            rect,
            mask: native.mask,
        }
    };
    update_with_presenter(&request);
}

/// Wrapper compatible para callsites sin serial de gesto ni drag target
/// (tests de edición y otros módulos): equivale a `None`/`None`, por lo que un
/// `Dismiss` nunca reabre y conserva el teardown clásico.
#[cfg_attr(not(test), allow(dead_code))] // Compatibilidad de callsites W1.
pub(crate) fn poll_platform_selection_menu(tree: &mut WidgetTree) -> bool {
    poll_platform_selection_menu_for_drag(tree, None, None)
}

/// Wrapper compatible para callsites que solo aportan el serial del gesto:
/// equivale a `drag_target = None`, conservando el comportamiento previo de
/// reapertura/teardown.
#[cfg_attr(not(test), allow(dead_code))] // Compatibilidad de callsites W1.
pub(crate) fn poll_platform_selection_menu_with_serial(
    tree: &mut WidgetTree,
    gesture_serial: Option<u64>,
) -> bool {
    poll_platform_selection_menu_for_drag(tree, gesture_serial, None)
}

/// Pump GLOBAL del menú nativo en el hilo UI, con soporte de drag de tiradores.
///
/// Wrapper histórico: equivale a `capture_end = None`. La app que ya dispone de
/// [`crate::input::InputState::touch_capture_end`] usa
/// [`poll_platform_selection_menu_with_capture`] para completar la reapertura
/// de un tap/cancel sin slop sobre un tirador.
#[cfg_attr(not(test), allow(dead_code))] // Pump de App W2/W5.
pub(crate) fn poll_platform_selection_menu_for_drag(
    tree: &mut WidgetTree,
    gesture_serial: Option<u64>,
    drag_target: Option<WidgetId>,
) -> bool {
    // Wrapper LEGACY: sin señal de captura. Conserva la política histórica de
    // reabrir un pending cuando no hay target ni captura.
    poll_platform_selection_menu_inner(tree, gesture_serial, drag_target, None, false)
}

/// Pump GLOBAL del menú nativo en el hilo UI, con drag de tiradores y cierre de
/// captura táctil.
///
/// La app lo llama una vez por frame. No itera editores: consulta la ÚNICA
/// ruta activa registrada al abrir y el presenter instalado. `gesture_serial`
/// es el serial del long press activo (`None` sin gesto confirmado).
///
/// `drag_target` es el widget que el gesto táctil EN CURSO tiene bajo el dedo
/// (tirador visual o caja táctil). Solo cambia el tratamiento de un `Dismiss`
/// del token vigente: si pertenece a los handles del gesto activo, la
/// plataforma cerró el menú porque el usuario empezó a arrastrar, así que se
/// libera SOLO la sesión nativa (hide del presenter) conservando owner,
/// watcher, handles, flags, `active` y la ruta; no hay re-show durante el drag
/// (lo hará el `Ended`) ni teardown. Sin target, o con un target ajeno, el
/// `Dismiss` conserva el flujo actual (reapertura acotada o teardown).
///
/// `capture_end` es la señal [`TouchCaptureEnd`] del último cierre de captura
/// de `on_touch_drag`. Resuelve el pending que dejó un `DismissForDrag` aunque
/// no haya evento nuevo:
///
/// * matching con `started = false` (`Ended` o `Cancelled`/segundo dedo sin
///   superar el slop) → hide idempotente + `show` con token nuevo UNA vez y
///   re-registro de ruta/native. La sesión oculta no puede quedar permanente.
/// * matching con `started = true, cancelled = false` (drag normal): no se
///   re-muestra aquí: el `Ended` del handler de drag es el dueño del re-show.
///   Solo se limpia el pending y la ruta oculta.
/// * matching con `started = true, cancelled = true` (cancelación real tras
///   slop): se reabre UNA vez, porque el handler `Cancelled` no reabre.
/// * mismatch (otro widget/gesto), widget tocado muerto, owner muerto o pending
///   sin correlación → teardown fail-closed.
/// * sin cierre de captura: si el target sigue siendo el widget del pending se
///   espera sin tocar nada. Sin target, la variante capture-aware espera (no
///   infiere que el dedo se levantó); los wrappers legacy reabren como antes.
/// * `Dismiss` sin `drag_target` pero con un `capture_end` correlacionado con
///   cualquiera de los cuatro handles vivos: se clasifica como tap propio,
///   guarda el pending y lo resuelve en el MISMO poll (nunca `detach_all`).
///
/// * Sin evento ni pending resoluble → `false`.
/// * Token/owner/sesión inválidos o owner muerto → limpia routing/UI y
///   devuelve `true` (fail-closed, sin despachar).
/// * `Action` fuera de la máscara → se trata como `Dismiss` (no despacha).
/// * `Action` válida → limpia sesión/tiradores/watcher, restaura foco y ejecuta
///   el [`MenuActionHandler`] guardado en la ruta exactamente una vez, con la
///   misma semántica que el menú custom.
/// * `Dismiss` → limpia UI sin editar ni tocar la selección pintada.
/// * `Dismiss` con `drag_target` perteneciente a los handles del gesto activo:
///   oculta el presenter, guarda el [`PendingTouchReopen`] correlacionado y
///   conserva el gesto completo (owner, watcher, tiradores, flags, `active` y
///   ruta) para resolverlo con `capture_end`.
/// * `Dismiss` del token vigente con un long press confirmado AÚN DOWN y una
///   ruta táctil viva que conserva IME (`attach_handles` + `preserve_ime`):
///   oculta el presenter y reintenta el show UNA sola vez por serial con token
///   nuevo (el hide evita un `Busy` real), sin teardown ni dispatch. Un segundo
///   `Dismiss` del mismo serial cae al teardown normal.
/// * `ShowFailed` → oculta la sesión nativa y abre el menú engine UNA vez si
///   owner/raíz siguen vivos, respetando flags. `Busy` nunca cae a fallback.
///
/// Nunca ejecuta callbacks de plataforma dentro del `RefCell` del presenter:
/// drena el evento primero y aplica el árbol después. La fase del pending corre
/// con préstamos cortos y `show`/`hide` fuera de ellos.
#[cfg_attr(not(test), allow(dead_code))] // Pump de App W2/W5.
pub(crate) fn poll_platform_selection_menu_with_capture(
    tree: &mut WidgetTree,
    gesture_serial: Option<u64>,
    drag_target: Option<WidgetId>,
    capture_end: Option<TouchCaptureEnd>,
) -> bool {
    poll_platform_selection_menu_inner(tree, gesture_serial, drag_target, capture_end, true)
}

/// Implementación común del pump con un flag PRIVADO que distingue la variante
/// capture-aware del wrapper legacy.
///
/// El flag solo cambia cómo se interpreta un pending sin `capture_end` ni
/// `drag_target`: capture-aware espera una señal positiva (no infiere que el
/// dedo se levantó); legacy conserva la reapertura histórica. La clasificación
/// de un `capture_end` correlacionado es la misma en ambas variantes.
fn poll_platform_selection_menu_inner(
    tree: &mut WidgetTree,
    gesture_serial: Option<u64>,
    drag_target: Option<WidgetId>,
    capture_end: Option<TouchCaptureEnd>,
    capture_aware: bool,
) -> bool {
    // Fase A (sin evento): un `DismissForDrag` deja el gesto oculto y un
    // pending correlacionado. Un `Ended`/`Cancelled` sin slop NO despacha
    // fases de drag, así que `touch_capture_end` es la única señal disponible.
    let mut progressed = false;
    if !presenter_call_active()
        && let Some(route) = active_route()
        && route.tree_id == tree.instance_id()
        && let Some(state) = route.state.upgrade()
    {
        progressed = resolve_pending_touch_reopen(
            tree,
            &route,
            &state,
            capture_end,
            drag_target,
            capture_aware,
        );
    }

    let Some(route) = active_route() else {
        return progressed; // no hay routing activo.
    };
    if route.tree_id != tree.instance_id() {
        // Árbol no dueño: NO consumir el evento del presenter.
        return progressed;
    }
    let Some(event) = poll_with_presenter() else {
        return progressed;
    };
    let token = event.token();
    if route.token != token {
        return progressed; // callback viejo: no tocar la sesión actual.
    }
    // Upgrade ANTES del cleanup: si el editor ya murió, se limpia fail-closed
    // sin ejecutar acción; si vive, el Rc local mantiene el handler durante el
    // dispatch aunque el estado se detache.
    let dispatch = route.dispatch.upgrade();
    let Some(state) = route.state.upgrade() else {
        clear_active_route_if_token(token);
        hide_selection_menu_presenter();
        return true;
    };

    enum PumpDecision {
        FailClosed,
        Dismiss,
        Action(SelectionAction),
        ShowFailed,
        /// Reintento acotado de show tras un `Dismiss` espontáneo con el gesto
        /// vivo: la sesión nativa vieja ya se invalidó y el serial quedó
        /// marcado; falta re-mostrar con este request (token nuevo).
        Reopen(SelectionMenuRequest),
        /// `Dismiss` causado por tocar un tirador/pad del gesto activo: cierra
        /// SOLO la sesión nativa (hide) y CONSERVA la ruta, owner, watcher,
        /// handles, flags y `active`, además del pending de reapertura. El
        /// cierre de captura decidirá entre reabrir o dejar el re-show al
        /// handler `Ended`.
        DismissForDrag,
    }

    let mut detached = None;
    // `capture_end` correlacionado con el pending creado en este mismo poll.
    // Solo se resuelve si la captura pertenece al widget elegido: una señal
    // stale/ajena nunca debe destruir ni reabrir el gesto.
    let mut dismiss_capture: Option<TouchCaptureEnd> = None;
    let decision = {
        let Ok(mut selection) = state.try_borrow_mut() else {
            // Reentrancia: no panic, no dispatch. El evento ya se consumió.
            return progressed;
        };
        // Evento de una sesión YA ocultada por `DismissForDrag`: es stale (no
        // hay `native` válido que lo origine). No debe destruir el gesto que
        // espera el cierre de captura para decidir su reapertura.
        if selection
            .pending_touch_reopen
            .is_some_and(|pending| pending.token == token)
        {
            return progressed;
        }
        let valid_session = selection
            .native
            .is_some_and(|native| native.token == token && native.owner == route.owner);
        if !valid_session || !owner_usable(tree, route.owner) {
            detached = Some(selection.detach_all());
            PumpDecision::FailClosed
        } else {
            match event {
                SelectionMenuEvent::Action { action, .. } => {
                    if !route.mask.contains(action) {
                        // Mutación/acción no permitida: fail-closed como dismiss.
                        detached = Some(selection.detach_all());
                        PumpDecision::FailClosed
                    } else {
                        detached = Some(selection.detach_all());
                        PumpDecision::Action(action)
                    }
                }
                SelectionMenuEvent::Dismiss { .. } => {
                    // Tap sobre un tirador/pad con el gesto vivo: el presenter
                    // cerró el menú porque empieza un drag, no porque el gesto
                    // termine. Se cierra SOLO la sesión nativa (para liberar el
                    // presenter y evitar `Busy`) preservando owner/watcher/
                    // tiradores/flags/`active`/ruta. El pending correlaciona el
                    // cierre de captura que decidirá el re-show.
                    let dismiss = if selection.is_active() {
                        match drag_target.filter(|target| {
                            tree.contains(*target) && selection.owns_handle(*target)
                        }) {
                            Some(target) => Some((
                                target,
                                capture_end
                                    .filter(|end| capture_matches_widget(tree, target, *end)),
                            )),
                            // End-before-Dismiss: el dedo soltó la captura
                            // antes de drenar este `Dismiss`, así que no hay
                            // `drag_target`. Un cierre sobre cualquiera de los
                            // cuatro handles vivos identifica el tap propio y
                            // evita el `detach_all` espontáneo.
                            None => capture_end.and_then(|end| {
                                selection.handles().and_then(|handles| {
                                    capture_handle_for(tree, handles, end)
                                        .map(|target| (target, Some(end)))
                                })
                            }),
                        }
                    } else {
                        None
                    };
                    if let Some((target, capture)) = dismiss {
                        dismiss_capture = capture;
                        match selection.native.take() {
                            Some(native) => {
                                selection.pending_touch_reopen = Some(PendingTouchReopen {
                                    token: native.token,
                                    widget: target,
                                    rect: native.rect,
                                    mask: native.mask,
                                });
                                PumpDecision::DismissForDrag
                            }
                            None => {
                                // Sin sesión nativa no hay nada que ocultar ni
                                // reabrir: teardown clásico.
                                detached = Some(selection.detach_all());
                                PumpDecision::Dismiss
                            }
                        }
                    } else {
                        // Dismiss ESPONTÁNEO con el long press confirmado aún
                        // DOWN y una ruta que conserva IME + tiradores: reabrir
                        // UNA sola vez por serial (token nuevo) en vez de
                        // destruir el gesto. Sin gesto None, sin flags, o con
                        // el serial ya reintentado se conserva el teardown
                        // clásico.
                        let reopen_serial = gesture_serial.filter(|serial| {
                            selection.last_reopened_long_press != Some(*serial)
                                && selection.is_active()
                                && route.attach_handles
                                && route.preserve_ime
                        });
                        match (reopen_serial, selection.native) {
                            (Some(serial), Some(native)) => {
                                // Invalidar SOLO la sesión nativa vieja: se
                                // conservan owner/tiradores/watcher/flags/
                                // dispatcher.
                                selection.native = None;
                                selection.last_reopened_long_press = Some(serial);
                                PumpDecision::Reopen(SelectionMenuRequest {
                                    token: next_selection_menu_token(),
                                    owner: native.owner,
                                    rect: native.rect,
                                    mask: native.mask,
                                })
                            }
                            _ => {
                                detached = Some(selection.detach_all());
                                PumpDecision::Dismiss
                            }
                        }
                    }
                }
                SelectionMenuEvent::ShowFailed { .. } => {
                    selection.native = None;
                    PumpDecision::ShowFailed
                }
            }
        }
    };

    // Reintento de reapertura: NO limpia la ruta todavía (se reescribe con el
    // token nuevo si el show tiene éxito). Falla cerrado al teardown si no.
    if let PumpDecision::Reopen(request) = &decision {
        return finish_transient_reopen(tree, &route, &state, *request);
    }

    // Un `DismissForDrag` CONSERVA la ruta: la sesión nativa está oculta, pero
    // el pending necesita la ruta para correlacionar el cierre de captura y
    // reabrir/re-registrar con token nuevo. El resto de decisiones desmontan la
    // ruta como antes.
    if !matches!(decision, PumpDecision::DismissForDrag) {
        clear_active_route_if_token(token);
    }
    let had_native = detached
        .as_ref()
        .is_some_and(|detached| detached.native.is_some());
    if let Some(detached) = detached {
        remove_detached_selection(tree, detached);
    }

    match decision {
        // Ya se atendió arriba con su propio flujo de re-show.
        PumpDecision::Reopen(_) => true,
        PumpDecision::FailClosed => {
            if !had_native {
                hide_selection_menu_presenter();
            }
            true
        }
        PumpDecision::Dismiss => true,
        PumpDecision::DismissForDrag => {
            // Ocultar el presenter libera su sesión actual para que no
            // responda `Busy` cuando se reabra. No se elimina ningún widget ni
            // se desactiva el gesto; la ruta queda registrada para el pending.
            hide_selection_menu_presenter();
            // Si el cierre de captura ya está en este mismo frame (tap
            // down+up sin slop entre dos pumps) y correlaciona con el pending
            // recién creado, se completa la reapertura sin esperar al
            // siguiente. Una señal stale/ajena no entra aquí: el pending la
            // resolverá (o hará teardown) en el poll siguiente.
            if let Some(end) = dismiss_capture {
                let _ = resolve_pending_touch_reopen(
                    tree,
                    &route,
                    &state,
                    Some(end),
                    drag_target,
                    capture_aware,
                );
            }
            true
        }
        PumpDecision::Action(action) => {
            let previous_ime = tree.ime_active();
            if let Some(dispatch) = &dispatch {
                if tree.contains(route.owner) {
                    tree.set_focus(Some(route.owner));
                }
                if let Ok(mut handler) = dispatch.try_borrow_mut() {
                    handler(tree, action);
                }
            }
            if route.preserve_ime {
                restore_ime(tree, previous_ime);
            } else if tree.contains(route.owner) {
                tree.set_ime_active(route.owner, false);
            }
            true
        }
        PumpDecision::ShowFailed => {
            hide_selection_menu_presenter();
            let Some(dispatch) = &dispatch else {
                cleanup_session(tree, &state);
                return true;
            };
            if tree.contains(route.owner) && tree.root().is_some() {
                let previous_ime = tree.ime_active();
                let dispatch = Rc::clone(dispatch);
                let opened = open_engine_menu_masked(
                    tree,
                    &state,
                    EngineMenuOpen {
                        owner: route.owner,
                        position: route.fallback_position,
                        dispatch,
                        attach_handles: route.attach_handles,
                        preserve_ime: route.preserve_ime,
                    },
                    route.mask,
                );
                if opened.is_some() {
                    if route.preserve_ime {
                        // El menú custom necesita el foco; se restaura solo la
                        // intención de IME para no cerrar el menú por blur.
                        restore_ime(tree, previous_ime);
                    } else if tree.contains(route.owner) {
                        tree.set_ime_active(route.owner, false);
                    }
                } else {
                    cleanup_session(tree, &state);
                }
            } else {
                cleanup_session(tree, &state);
            }
            true
        }
    }
}

/// Limpieza dura de una sesión sin menú (fallback imposible).
fn cleanup_session(tree: &mut WidgetTree, state: &Rc<RefCell<TouchSelection>>) {
    let detached = {
        let Ok(mut selection) = state.try_borrow_mut() else {
            return;
        };
        selection.detach_all()
    };
    remove_detached_selection(tree, detached);
}

/// Reintenta UNA vez mostrar la sesión nativa tras un `Dismiss` espontáneo del
/// token vigente, con el long press confirmado aún DOWN y la ruta táctil viva
/// que conserva IME (condición ya evaluada por el caller).
///
/// El caller YA invalidó la sesión nativa vieja y marcó el serial. Aquí solo
/// se vuelve a llamar al presenter con el request actual (rect/mask/token
/// NUEVO) y, si ecoa el token, se reescribe la ruta y la sesión en el estado
/// conservando owner/tiradores/watcher/flags/dispatcher.
///
/// `Busy`/`Missing`/`Unavailable`/token ajeno: falla cerrado al teardown normal
/// (sin abrir menú engine durante el poll ni dejar una ruta zombie).
///
/// Antes del `show` se oculta el presenter de forma idempotente: si la sesión
/// anterior no llegó a ocultarse de verdad (p. ej. un presenter stateful que
/// conserva su menú), un `show` directo respondería `Busy` y la reapertura
/// fallaría dejando el menú oculto.
fn finish_transient_reopen(
    tree: &mut WidgetTree,
    route: &ActiveSelectionRoute,
    state: &Rc<RefCell<TouchSelection>>,
    request: SelectionMenuRequest,
) -> bool {
    hide_selection_menu_presenter();
    let shown = match show_with_presenter(&request) {
        PresenterShowAttempt::Result(SelectionMenuShow::Shown(shown)) if shown == request.token => {
            shown
        }
        _ => {
            teardown_transient_route(tree, route.token, state);
            return true;
        }
    };
    // Otro flujo pudo reemplazar la ruta entre el poll y el show: no se pisa.
    let still_ours = active_route().is_some_and(|current| {
        current.token == route.token
            && current.tree_id == route.tree_id
            && current.owner == route.owner
    });
    if !still_ours {
        // Con una ruta nueva (mismo owner, token distinto) el helper NO la toca;
        // sin ruta, o si sigue siendo la vieja, limpia fail-closed.
        teardown_transient_route(tree, route.token, state);
        return true;
    }
    if !register_active_route(ActiveSelectionRoute {
        token: shown,
        ..ActiveSelectionRoute::clone(route)
    }) {
        teardown_transient_route(tree, route.token, state);
        return true;
    }
    // Re-basar la sesión nativa en el estado con el token nuevo. Un gesto que
    // murió entre show y este punto falla cerrado. La ruta ya es la del token
    // `shown`; el helper solo la desmonta si nadie la reemplazó entretanto.
    let Ok(mut selection) = state.try_borrow_mut() else {
        teardown_transient_route(tree, shown, state);
        return true;
    };
    if !selection.is_active() || !owner_usable(tree, route.owner) {
        drop(selection);
        teardown_transient_route(tree, shown, state);
        return true;
    }
    selection.native = Some(NativeSelectionSession {
        token: shown,
        owner: route.owner,
        rect: request.rect,
        mask: request.mask,
    });
    selection.pending_touch_reopen = None;
    true
}

/// Teardown fail-closed cuando el reintento de reapertura no se completa.
///
/// Solo desmonta si la ruta activa sigue siendo la esperada (`expected_token`)
/// o ya NO existe. Si otro flujo registró una ruta NUEVA (token distinto)
/// durante `presenter.show`, el `TouchSelection`/widgets/presenter ahora
/// pertenecen a ese flujo y NO se tocan: borrarlos destruiría una selección
/// viva del mismo owner en reentrancia. Por eso NO se limpia por owner (un
/// owner puede tener una ruta nueva con otro token).
fn teardown_transient_route(
    tree: &mut WidgetTree,
    expected_token: SelectionMenuToken,
    state: &Rc<RefCell<TouchSelection>>,
) {
    if let Some(active) = active_route_token()
        && active != expected_token
    {
        return; // ruta nueva de otro flujo: no se destruye.
    }
    clear_active_route_if_token(expected_token);
    // Un préstamo reentrante impediría desmontar; aun así se oculta el presenter
    // (la ruta ya quedó limpia) y el watcher/cleanup hará el resto cuando sea
    // seguro.
    let detached = state
        .try_borrow_mut()
        .ok()
        .map(|mut selection| selection.detach_all());
    if let Some(detached) = detached {
        remove_detached_selection(tree, detached);
    }
    hide_presenter_if_no_active_route();
}

/// Teardown fail-closed de un pending de drag que no puede reabrir.
///
/// Reutiliza [`teardown_transient_route`]: si otro flujo ya reemplazó la ruta,
/// no toca nada; si la ruta sigue siendo `expected_token` o desapareció,
/// desmonta el gesto completo y oculta el presenter. Devuelve siempre `true`
/// para que el pump señale que consumió/progresó el estado.
fn teardown_pending_touch_route(
    tree: &mut WidgetTree,
    expected_token: SelectionMenuToken,
    state: &Rc<RefCell<TouchSelection>>,
) -> bool {
    teardown_transient_route(tree, expected_token, state);
    true
}

/// ¿La captura cerrada pertenece al widget del pending?
///
/// Acepta el widget tocado o un ANCESTRO suyo: el capturador de `on_touch_drag`
/// se resuelve al ancestro más cercano con handler, que puede ser el owner
/// aunque el dedo estuviera sobre el tirador/pad. Un id muerto no correlaciona.
fn capture_matches_widget(tree: &WidgetTree, widget: WidgetId, end: TouchCaptureEnd) -> bool {
    if !tree.contains(widget) || !tree.contains(end.widget) {
        return false;
    }
    end.widget == widget || is_ancestor_widget(tree, end.widget, widget)
}

/// Identifica el handle VIVO al que corresponde un cierre de captura.
///
/// Prefiere el objetivo crudo (`target`) y después el widget resuelto; si la
/// captura se resolvió a un ancestro (owner), cae al primer handle que
/// correlacione por ancestro. Devuelve `None` si ningún handle vive o si el
/// cierre pertenece a otro widget.
fn capture_handle_for(
    tree: &WidgetTree,
    handles: SelectionHandles,
    end: TouchCaptureEnd,
) -> Option<WidgetId> {
    let ids = handles.all_ids();
    for id in ids.into_iter().flatten() {
        if tree.contains(id) && id == end.target {
            return Some(id);
        }
    }
    for id in ids.into_iter().flatten() {
        if tree.contains(id) && id == end.widget {
            return Some(id);
        }
    }
    ids.into_iter()
        .flatten()
        .find(|id| tree.contains(*id) && capture_matches_widget(tree, *id, end))
}

/// ¿`ancestor` es `descendant` o un ancestro suyo en `tree`?
fn is_ancestor_widget(tree: &WidgetTree, ancestor: WidgetId, descendant: WidgetId) -> bool {
    if ancestor == descendant {
        return true;
    }
    if !tree.contains(ancestor) || !tree.contains(descendant) {
        return false;
    }
    let mut current = descendant;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(parent) = tree.parent(current) else {
            return false;
        };
        if parent == ancestor {
            return true;
        }
        current = parent;
    }
    false
}

/// Resolución de un [`PendingTouchReopen`] en un frame del pump.
enum PendingTouchResolution {
    /// El dedo sigue abajo sobre el mismo widget y no hay cierre de captura, o
    /// la variante capture-aware todavía no recibió una señal positiva.
    Wait,
    /// Tap/cancel sin slop (`started = false`) o cancelación real tras slop
    /// (`started = true, cancelled = true`): reabrir una vez con token nuevo.
    Reopen,
    /// Drag normal (`started = true, cancelled = false`): el `Ended` del
    /// handler es dueño del re-show; aquí solo se suelta el pending y la ruta
    /// oculta.
    ReleaseToDragHandler,
    /// Señal no correlacionada, nuevo gesto o widget/owner muerto.
    Teardown,
}

/// Resuelve el pending que dejó un `DismissForDrag` sin mantener préstamos del
/// estado a través de `show`/`hide`.
///
/// `capture_end` manda cuando existe: matching `started = false` reabre UNA vez;
/// matching `started = true, cancelled = false` suelta el pending al handler
/// `Ended`; matching `started = true, cancelled = true` reabre (el handler
/// `Cancelled` no lo hace); mismatch o ids muertos hacen teardown. Sin cierre
/// de captura, un `drag_target` igual al widget tocado mantiene la espera (dedo
/// abajo). Sin target, `capture_aware` espera una señal positiva y el wrapper
/// legacy conserva la reapertura histórica. Devuelve `true` solo si cambió
/// estado/ruta; esperar no consume nada.
fn resolve_pending_touch_reopen(
    tree: &mut WidgetTree,
    route: &ActiveSelectionRoute,
    state: &Rc<RefCell<TouchSelection>>,
    capture_end: Option<TouchCaptureEnd>,
    drag_target: Option<WidgetId>,
    capture_aware: bool,
) -> bool {
    let pending = {
        let Ok(selection) = state.try_borrow() else {
            return false; // reentrancia: se reintenta en el próximo frame.
        };
        let Some(pending) = selection.pending_touch_reopen else {
            return false;
        };
        if pending.token != route.token
            || selection.owner != Some(route.owner)
            || !selection.is_active()
        {
            drop(selection);
            // Pending desalineado con la ruta: no hay nada que reabrir.
            return teardown_pending_touch_route(tree, route.token, state);
        }
        pending
    };
    if !owner_usable(tree, route.owner) || !tree.contains(pending.widget) {
        return teardown_pending_touch_route(tree, route.token, state);
    }
    let resolution = match capture_end {
        Some(end) => {
            if !capture_matches_widget(tree, pending.widget, end) {
                PendingTouchResolution::Teardown
            } else if end.started && !end.cancelled {
                PendingTouchResolution::ReleaseToDragHandler
            } else {
                // Incluye `started = false` (tap/cancel sin slop) y
                // `started = true, cancelled = true` (cancelación tras slop):
                // en ambos el handler de drag no reabre el menú.
                PendingTouchResolution::Reopen
            }
        }
        None => match drag_target {
            Some(target) if target == pending.widget => PendingTouchResolution::Wait,
            Some(_) => PendingTouchResolution::Teardown,
            None if capture_aware => PendingTouchResolution::Wait,
            None => PendingTouchResolution::Reopen,
        },
    };
    match resolution {
        PendingTouchResolution::Wait => false,
        PendingTouchResolution::Teardown => teardown_pending_touch_route(tree, route.token, state),
        PendingTouchResolution::ReleaseToDragHandler => {
            let Ok(mut selection) = state.try_borrow_mut() else {
                return false; // reentrancia: se reintenta en el próximo frame.
            };
            selection.pending_touch_reopen = None;
            drop(selection);
            clear_active_route_if_token(route.token);
            // El presenter ya estaba oculto; idempotente por contrato.
            hide_selection_menu_presenter();
            true
        }
        PendingTouchResolution::Reopen => reopen_pending_touch_menu(tree, route, state, pending),
    }
}

/// Reabre la sesión nativa de un pending con token NUEVO y re-registra ruta y
/// `native`, conservando owner/tiradores/watcher/flags/`active`.
///
/// `hide` idempotente antes del `show` (un presenter stateful aún con sesión
/// respondería `Busy`); cualquier fallo de `show`, ruta reemplazada por otro
/// flujo, gesto muerto o pending cambiado terminan en teardown fail-closed.
fn reopen_pending_touch_menu(
    tree: &mut WidgetTree,
    route: &ActiveSelectionRoute,
    state: &Rc<RefCell<TouchSelection>>,
    pending: PendingTouchReopen,
) -> bool {
    let still_pending = state.try_borrow().is_ok_and(|selection| {
        selection.is_active()
            && selection.owner == Some(route.owner)
            && selection.pending_touch_reopen == Some(pending)
    });
    if !still_pending {
        return teardown_pending_touch_route(tree, route.token, state);
    }
    hide_selection_menu_presenter();
    let request = SelectionMenuRequest {
        token: next_selection_menu_token(),
        owner: route.owner,
        rect: pending.rect,
        mask: pending.mask,
    };
    let shown = match show_with_presenter(&request) {
        PresenterShowAttempt::Result(SelectionMenuShow::Shown(shown)) if shown == request.token => {
            shown
        }
        _ => return teardown_pending_touch_route(tree, route.token, state),
    };
    // Otro flujo pudo reemplazar la ruta durante `show`: no se pisa.
    let still_ours = active_route().is_some_and(|current| {
        current.token == route.token
            && current.tree_id == route.tree_id
            && current.owner == route.owner
    });
    if !still_ours {
        return teardown_pending_touch_route(tree, route.token, state);
    }
    if !register_active_route(ActiveSelectionRoute {
        token: shown,
        ..ActiveSelectionRoute::clone(route)
    }) {
        return teardown_pending_touch_route(tree, route.token, state);
    }
    let Ok(mut selection) = state.try_borrow_mut() else {
        return teardown_pending_touch_route(tree, shown, state);
    };
    if !selection.is_active()
        || !owner_usable(tree, route.owner)
        || selection.pending_touch_reopen != Some(pending)
    {
        drop(selection);
        return teardown_pending_touch_route(tree, shown, state);
    }
    selection.native = Some(NativeSelectionSession {
        token: shown,
        owner: route.owner,
        rect: pending.rect,
        mask: pending.mask,
    });
    selection.pending_touch_reopen = None;
    true
}

/// Ejecuta el flujo one-shot de un click de item.
fn dispatch_menu_action(
    tree: &mut WidgetTree,
    weak: &Weak<RefCell<TouchSelection>>,
    action: SelectionAction,
    dispatch: &MenuActionHandler,
) {
    let Some(state) = weak.upgrade() else {
        return;
    };
    // Préstamo CORTO: solo se desacoplan ids. La eliminación de widgets y los
    // callbacks (restaurar foco, dispatcher) corren sin el RefCell prestado.
    let detached = {
        let Ok(mut selection) = state.try_borrow_mut() else {
            return; // reentrancia: click descartado sin panic.
        };
        selection.detach_all()
    };
    let owner = detached.owner;
    remove_detached_selection(tree, detached);
    let Some(owner) = owner.filter(|owner| owner_usable(tree, *owner)) else {
        return; // owner muerto u oculto: se limpia la UI pero NO se aplica la acción.
    };
    tree.set_focus(Some(owner));
    if let Ok(mut handler) = dispatch.try_borrow_mut() {
        handler(tree, action);
    }
}

/// Crea el menú contextual como hijo absoluto de `tree.root()`.
fn build_menu(
    tree: &mut WidgetTree,
    owner: WidgetId,
    position: [f32; 2],
    dispatch: MenuActionHandler,
    weak: &Weak<RefCell<TouchSelection>>,
    actions: &[SelectionAction],
) -> Option<MenuIds> {
    if actions.is_empty() {
        return None;
    }
    let root = tree.root()?;
    if !tree.contains(owner) {
        return None;
    }
    let height = MENU_ITEM_HEIGHT * actions.len() as f32;
    let position = clamp_menu_position(tree, position, height);

    let menu = tree.create_widget(Some(root), menu_style(position, height), menu_paint());
    tree.set_corner_radius(menu, MENU_CORNER_RADIUS);
    tree.set_overflow_contribution(menu, OverflowContribution::Exclude);
    // El contenedor del menú participa de las tres vías (programática, tap y
    // Tab), conservando el comportamiento previo al default NONE.
    tree.set_focus_policy(menu, FocusPolicy::ALL);
    tree.set_z_index(menu, MENU_Z_INDEX);
    install_menu_blur(tree, menu, weak);

    let mut items = [None; MENU_ACTION_COUNT];
    for action in actions.iter().copied() {
        let Some(index) = MENU_ACTIONS
            .iter()
            .position(|candidate| *candidate == action)
        else {
            continue;
        };
        let item = tree.create_widget(Some(menu), menu_item_style(), Paint::None);
        tree.create_widget(Some(item), menu_label_style(), menu_label_paint(action));
        // `item`/`label` conservan `FocusPolicy::NONE` (decorativos: el click
        // burbujea al item y el foco táctil resuelve al menú).

        let dispatch = Rc::clone(&dispatch);
        let state = Weak::clone(weak);
        tree.set_on_click(
            item,
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                dispatch_menu_action(tree, &state, action, &dispatch);
            }),
        );
        items[index] = Some(item);
    }

    Some(MenuIds {
        owner,
        root: menu,
        items,
    })
}

/// Instala en el contenedor del menú un `on_blur` con `Weak` al estado.
///
/// Cuando el foco sale del menú, el handler comprueba si el foco NUEVO sigue
/// dentro del subárbol (`is_focus_inside`); si es así no toca nada. Si el
/// foco se fue a `None` o a otro widget, desacopla TODOS los ids bajo un
/// préstamo corto y elimina menú/watcher/tiradores fuera de él: ningún
/// callback de eliminación puede reentrar el `RefCell` y un id ya muerto se
/// ignora con los guards de [`remove_detached`]. Si el estado está prestado
/// (`try_borrow_mut` falla), ese blur se descarta sin pánico ni doble
/// cleanup; la liveness sigue cubierta por el watcher post-layout.
fn install_menu_blur(tree: &mut WidgetTree, menu: WidgetId, weak: &Weak<RefCell<TouchSelection>>) {
    let state = Weak::clone(weak);
    tree.set_on_blur(
        menu,
        Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
            let Some(state) = state.upgrade() else {
                return; // estado liberado: nada que limpiar.
            };
            let detached = {
                let Ok(mut selection) = state.try_borrow_mut() else {
                    return; // reentrancia: no se toca nada.
                };
                if selection.menu().map(|open| open.root) != Some(menu) {
                    return; // handler de un menú ya desacoplado: no tocar otro gesto.
                }
                if selection.is_focus_inside(tree) {
                    return; // el foco sigue en el menú/descendiente: NO cerrar.
                }
                selection.detach_all()
            };
            remove_detached_selection(tree, detached);
        }),
    );
}

/// Crea el sentinel invisible y le instala el hook post-layout con `Weak`.
///
/// Si el `Weak` del estado ya no hace upgrade, nadie puede reclamar los ids:
/// el hook retira el menú engine que creó esta sesión (`engine_menu`) y el
/// propio watcher con guards de liveness. Ese fallback no toca presenters
/// nativos ni el dispatch normal (que solo corre con estado vivo).
fn create_watcher(
    tree: &mut WidgetTree,
    root: WidgetId,
    engine_menu: Option<WidgetId>,
    weak: &Weak<RefCell<TouchSelection>>,
) -> WidgetId {
    let watcher = tree.create_widget(Some(root), watcher_style(), Paint::None);
    tree.set_overflow_contribution(watcher, OverflowContribution::Exclude);
    let state = Weak::clone(weak);
    tree.set_post_layout_hook(
        watcher,
        Box::new(move |tree: &mut WidgetTree, id: WidgetId| {
            if let Some(state) = state.upgrade() {
                if let Ok(mut state) = state.try_borrow_mut() {
                    state.cleanup(tree);
                }
                return;
            }
            // Estado liberado: el menú/watcher ya no son alcanzables por su
            // dueño. Ids exactos + `contains` evitan tocar widgets ajenos.
            if let Some(menu) = engine_menu
                && tree.contains(menu)
            {
                tree.remove(menu);
            }
            if tree.contains(id) {
                tree.remove(id);
            }
        }),
    );
    watcher
}

/// Elimina los ids desacoplados con guards de liveness.
fn remove_detached(tree: &mut WidgetTree, detached: DetachedSelection) {
    if let Some(menu) = detached.menu {
        remove_if_alive(tree, menu.root);
    }
    if let Some(handles) = detached.handles {
        for handle in handles.all_ids().into_iter().flatten() {
            remove_if_alive(tree, handle);
        }
    }
    if let Some(watcher) = detached.watcher {
        remove_if_alive(tree, watcher);
    }
}

/// Oculta el presenter (si la sesión desacoplada era nativa) y elimina los
/// widgets con guards de liveness. Único punto de cleanup de ids desacoplados.
fn remove_detached_selection(tree: &mut WidgetTree, detached: DetachedSelection) {
    let native_token = detached.native.map(|native| native.token);
    hide_presenter_for_session(native_token);
    remove_detached(tree, detached);
}

/// Crea los dos tiradores visuales ocultos bajo `parent`.
fn create_handles(tree: &mut WidgetTree, parent: WidgetId) -> SelectionHandles {
    let start = tree.create_widget(
        Some(parent),
        handle_style([0.0, 0.0], false),
        handle_paint(),
    );
    let end = tree.create_widget(
        Some(parent),
        handle_style([0.0, 0.0], false),
        handle_paint(),
    );
    for handle in [start, end] {
        tree.set_z_index(handle, HANDLE_Z_INDEX);
        tree.set_corner_radius(handle, HANDLE_SIZE * 0.5);
        tree.set_overflow_contribution(handle, OverflowContribution::Exclude);
    }
    SelectionHandles {
        start,
        end,
        touch_start: None,
        touch_end: None,
    }
}

/// Crea los dos tiradores visuales y sus cajas táctiles transparentes.
///
/// Las cajas son hermanas absolutas del círculo, con z inferior para que un tap
/// en el centro visual siga resolviendo al id histórico (`start`/`end`). Fuera
/// de ese centro, la caja recibe el hit-test y amplía el área efectiva.
fn create_handles_with_touch_target(tree: &mut WidgetTree, parent: WidgetId) -> SelectionHandles {
    let handles = create_handles(tree, parent);
    let touch_start = tree.create_widget(
        Some(parent),
        touch_target_style([0.0, 0.0], false),
        Paint::None,
    );
    let touch_end = tree.create_widget(
        Some(parent),
        touch_target_style([0.0, 0.0], false),
        Paint::None,
    );
    for handle in [touch_start, touch_end] {
        tree.set_z_index(handle, HANDLE_Z_INDEX - 1);
        tree.set_overflow_contribution(handle, OverflowContribution::Exclude);
    }
    SelectionHandles {
        touch_start: Some(touch_start),
        touch_end: Some(touch_end),
        ..handles
    }
}

/// Rectángulo de una caja táctil en coordenadas del padding box del owner.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TouchTargetRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl TouchTargetRect {
    fn from_center(center: [f32; 2]) -> Self {
        let half = HANDLE_TOUCH_TARGET * 0.5;
        Self {
            x: center[0] - half,
            y: center[1] - half,
            width: HANDLE_TOUCH_TARGET,
            height: HANDLE_TOUCH_TARGET,
        }
    }

    fn right(self) -> f32 {
        self.x + self.width
    }

    /// Desplaza el pad a la DERECHA (sin encogerlo) para que su borde izquierdo
    /// no quede antes de `min_left`. Conserva el ancho de [`HANDLE_TOUCH_TARGET`].
    fn clamp_left(&mut self, min_left: f32) {
        if self.x < min_left {
            self.x = min_left;
        }
    }

    /// Desplaza el pad a la izquierda (sin encogerlo) para que su borde derecho
    /// no supere `max_right`.
    fn clamp_right(&mut self, max_right: f32) {
        let right = self.right();
        if right > max_right {
            self.x -= right - max_right;
        }
    }

    /// Solape 2D real (no solo X): dos pads en filas distintas no se estorban
    /// aunque compartan columna.
    fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

/// Geometría PURA de las dos cajas táctiles (48×48) a partir de los centros.
///
/// * `min_left`: acota el borde IZQUIERDO de cada pad desplazándolo a la
///   derecha (conserva el ancho); `None` o un valor no finito no acota.
/// * `max_right`: acota el borde DERECHO desplazándolo a la izquierda (conserva
///   el ancho); `None` o un valor no finito no acota. Se aplica DESPUÉS de
///   `min_left`: si `min_left > max_right` (o el intervalo entre ambos mide
///   menos de [`HANDLE_TOUCH_TARGET`]), el borde derecho manda y el pad no
///   amplía el overflow por la derecha.
/// * Sin solape 2D (hueco horizontal de al menos 96 px o filas separadas) cada
///   pad conserva los [`HANDLE_TOUCH_TARGET`] px completos.
/// * Con solape 2D se reparte el hueco horizontal real de los dos pads ya
///   clampados en dos zonas ADYACENTES de ancho positivo, como máximo
///   [`HANDLE_TOUCH_TARGET`] y simétricas (mitad del hueco). La zona izquierda
///   se asigna al tirador cuyo centro ORIGINAL está a la izquierda, sin asumir
///   que `start` lo está: así funcionan los centros invertidos (RTL/selección
///   invertida). El alto de ambos pads se conserva.
/// * El reparto usa ese hueco real y no reaplica `min_left`: los clamps ya
///   corrieron con el borde derecho mandando, así que en un intervalo menor de
///   48 px el pad puede quedar con su borde izquierdo antes de `min_left` sin
///   ampliar el overflow por la derecha. Los anchos nunca superan
///   [`HANDLE_TOUCH_TARGET`] ni quedan en `0` cuando el hueco es positivo.
fn touch_target_rects(
    start_center: [f32; 2],
    end_center: [f32; 2],
    min_left: Option<f32>,
    max_right: Option<f32>,
) -> (TouchTargetRect, TouchTargetRect) {
    let mut start = TouchTargetRect::from_center(start_center);
    let mut end = TouchTargetRect::from_center(end_center);
    if let Some(min_left) = min_left.filter(|value| value.is_finite()) {
        start.clamp_left(min_left);
        end.clamp_left(min_left);
    }
    if let Some(max_right) = max_right.filter(|value| value.is_finite()) {
        start.clamp_right(max_right);
        end.clamp_right(max_right);
    }
    if start.overlaps(end) {
        // Sin solape 2D ambos pads conservan 48 completos. Con solape, el
        // hueco horizontal real de los pads ya clampados se reparte en dos
        // zonas adyacentes; la izquierda corresponde al centro ORIGINAL menor
        // (también con centros invertidos).
        let start_is_left = start_center[0] <= end_center[0];
        let left_edge = start.x.min(end.x);
        let right_edge = start.right().max(end.right());
        let span = right_edge - left_edge;
        if span > 0.0 {
            let middle = left_edge + span * 0.5;
            let (left_rect, right_rect) = if start_is_left {
                (&mut start, &mut end)
            } else {
                (&mut end, &mut start)
            };
            left_rect.x = left_edge;
            left_rect.width = (middle - left_edge).min(HANDLE_TOUCH_TARGET);
            right_rect.x = middle;
            right_rect.width = (right_edge - middle).min(HANDLE_TOUCH_TARGET);
        }
    }
    (start, end)
}

/// Coloca las cajas táctiles (si existen) centradas en cada tirador visual.
///
/// Si ambas cajas se solapan en 2D (selección corta o centros invertidos) se
/// reparte su hueco horizontal real en dos zonas adyacentes de ancho positivo y
/// como máximo [`HANDLE_TOUCH_TARGET`]; cada extremo conserva el alto completo y
/// la zona izquierda va al tirador cuyo centro original está a la izquierda, así
/// que ninguno queda tapado por el otro. Con `min_left`/`max_right`, los pads se
/// desplazan (sin superar 48) para no salir de esos límites; el borde derecho se
/// aplica después del izquierdo y manda si el intervalo entre ambos es menor de
/// 48 px. Nunca modifica la geometría del círculo visual.
fn place_touch_targets(
    tree: &mut WidgetTree,
    handles: SelectionHandles,
    start_position: [f32; 2],
    end_position: [f32; 2],
    min_left: Option<f32>,
    max_right: Option<f32>,
) {
    let (Some(touch_start), Some(touch_end)) = (handles.touch_start, handles.touch_end) else {
        return;
    };
    let start_position = sanitize_position(start_position);
    let end_position = sanitize_position(end_position);
    let start_center = [
        start_position[0] + HANDLE_SIZE * 0.5,
        start_position[1] + HANDLE_SIZE * 0.5,
    ];
    let end_center = [
        end_position[0] + HANDLE_SIZE * 0.5,
        end_position[1] + HANDLE_SIZE * 0.5,
    ];
    let (start_rect, end_rect) = touch_target_rects(start_center, end_center, min_left, max_right);
    place_touch_target(
        tree,
        touch_start,
        [start_rect.x, start_rect.y],
        [start_rect.width, start_rect.height],
    );
    place_touch_target(
        tree,
        touch_end,
        [end_rect.x, end_rect.y],
        [end_rect.width, end_rect.height],
    );
}

/// Posiciona/redimensiona una caja táctil viva preservando su display/estilo.
fn place_touch_target(tree: &mut WidgetTree, id: WidgetId, position: [f32; 2], size: [f32; 2]) {
    if !tree.contains(id) {
        return;
    }
    let mut style = tree.style(id).clone();
    style.inset.left = length(position[0]);
    style.inset.top = length(position[1]);
    style.size.width = length(size[0]);
    style.size.height = length(size[1]);
    tree.set_style(id, style);
}

/// Posiciona un tirador vivo (no-op si murió).
fn place_handle(tree: &mut WidgetTree, handle: WidgetId, position: [f32; 2]) {
    if !tree.contains(handle) {
        return;
    }
    set_absolute_position(tree, handle, sanitize_position(position));
}

/// Muestra/oculta un tirador vivo (no-op si murió).
fn set_handle_visible(tree: &mut WidgetTree, handle: WidgetId, visible: bool) {
    if !tree.contains(handle) {
        return;
    }
    let mut style = tree.style(handle).clone();
    style.display = if visible {
        Display::Flex
    } else {
        Display::None
    };
    // Un tirador se oculta mientras su extremo queda fuera del viewport y el
    // dedo lo sigue arrastrando: no es perder el destino.
    tree.set_style_keeping_gesture(handle, style);
}

/// Cambia `left`/`top` de un widget absoluto preservando el resto del estilo.
fn set_absolute_position(tree: &mut WidgetTree, id: WidgetId, position: [f32; 2]) {
    if !tree.contains(id) {
        return;
    }
    let mut style = tree.style(id).clone();
    style.inset.left = length(position[0]);
    style.inset.top = length(position[1]);
    tree.set_style(id, style);
}

/// Elimina `id` solo si sigue vivo.
fn remove_if_alive(tree: &mut WidgetTree, id: WidgetId) -> bool {
    if !tree.contains(id) {
        return false;
    }
    tree.remove(id);
    true
}

/// Clamp del menú al layout de la raíz si ya existe. Sin layout, conserva la
/// posición saneada (el consumidor puede reposicionar tras el primer compute).
fn clamp_menu_position(tree: &WidgetTree, position: [f32; 2], height: f32) -> [f32; 2] {
    let mut position = sanitize_position(position);
    if let Some(root) = tree.root()
        && let Some(layout) = tree.layout(root)
    {
        let max_x = (layout.size.width - MENU_WIDTH).max(0.0);
        let max_y = (layout.size.height - height).max(0.0);
        position[0] = position[0].clamp(0.0, max_x);
        position[1] = position[1].clamp(0.0, max_y);
    }
    position
}

/// `NaN`/`∞` se aplastan a `0`; el resto se conserva (los negativos se ajustan
/// contra la raíz en [`clamp_menu_position`]).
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

/// Estilo del contenedor del menú: absoluto, columna de `height` lógico.
fn menu_style(position: [f32; 2], height: f32) -> taffy::Style {
    taffy::Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(position[0]),
            right: auto(),
            top: length(position[1]),
            bottom: auto(),
        },
        size: Size {
            width: length(MENU_WIDTH),
            height: length(height),
        },
        flex_direction: FlexDirection::Column,
        align_items: AlignItems::STRETCH,
        ..taffy::Style::default()
    }
}

/// Paint del contenedor del menú.
fn menu_paint() -> Paint {
    Paint::Solid {
        color: MENU_BACKGROUND,
    }
}

/// Estilo de un item clickeable (contenedor sin paint propio).
fn menu_item_style() -> taffy::Style {
    taffy::Style {
        size: Size {
            width: length(MENU_WIDTH),
            height: length(MENU_ITEM_HEIGHT),
        },
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::CENTER,
        justify_content: JustifyContent::CENTER,
        flex_shrink: 0.0,
        ..taffy::Style::default()
    }
}

/// Estilo del label de un item.
fn menu_label_style() -> taffy::Style {
    taffy::Style {
        flex_shrink: 0.0,
        ..taffy::Style::default()
    }
}

/// Paint de texto del label del item.
fn menu_label_paint(action: SelectionAction) -> Paint {
    Paint::Text {
        content: action.label().to_owned(),
        font_size: MENU_FONT_SIZE,
        color: MENU_TEXT_COLOR,
        family: None,
        weight: None,
    }
}

/// Estilo del sentinel: invisible, fuera del flujo, sin tamaño ni hit-test.
fn watcher_style() -> taffy::Style {
    taffy::Style {
        display: Display::None,
        position: Position::Absolute,
        size: Size {
            width: length(0.0),
            height: length(0.0),
        },
        ..taffy::Style::default()
    }
}

/// Estilo de un tirador cuadrado, absoluto y opcionalmente oculto.
fn handle_style(position: [f32; 2], visible: bool) -> taffy::Style {
    taffy::Style {
        display: if visible {
            Display::Flex
        } else {
            Display::None
        },
        position: Position::Absolute,
        inset: Rect {
            left: length(position[0]),
            right: auto(),
            top: length(position[1]),
            bottom: auto(),
        },
        size: Size {
            width: length(HANDLE_SIZE),
            height: length(HANDLE_SIZE),
        },
        ..taffy::Style::default()
    }
}

/// Paint sólido del tirador.
fn handle_paint() -> Paint {
    Paint::Solid {
        color: HANDLE_COLOR,
    }
}

/// Estilo de una caja táctil expandida: absoluta, transparente y oculta hasta
/// que el gesto se muestra. El tamaño se ajusta al colocar; este inicial cubre
/// el target completo por si el consumidor la muestra sin pasar por
/// [`place_touch_targets`].
fn touch_target_style(position: [f32; 2], visible: bool) -> taffy::Style {
    taffy::Style {
        display: if visible {
            Display::Flex
        } else {
            Display::None
        },
        position: Position::Absolute,
        inset: Rect {
            left: length(position[0]),
            right: auto(),
            top: length(position[1]),
            bottom: auto(),
        },
        size: Size {
            width: length(HANDLE_TOUCH_TARGET),
            height: length(HANDLE_TOUCH_TARGET),
        },
        ..taffy::Style::default()
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::collections::VecDeque;

    /// Modo de respuesta de `show` del presenter falso.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) enum FakeShowMode {
        #[default]
        Echo,
        Busy,
        Unavailable,
        WrongToken,
        /// Reentra en el registro mientras `show` está en curso; debe fallar
        /// sin pánico y no romper la sesión.
        ReentrantShutdown,
    }

    /// Presenter falso observable. Vive en `Rc<RefCell<_>>` para que el test
    /// inspeccione llamadas sin quedarse con el `Box<dyn>` del registro.
    #[derive(Default)]
    pub(crate) struct FakePresenter {
        pub(crate) show_mode: FakeShowMode,
        pub(crate) shows: Vec<SelectionMenuRequest>,
        pub(crate) updates: Vec<SelectionMenuRequest>,
        pub(crate) hides: usize,
        pub(crate) events: VecDeque<SelectionMenuEvent>,
        pub(crate) queued_show_modes: VecDeque<FakeShowMode>,
        pub(crate) panic_on_show: bool,
        pub(crate) panic_on_poll: bool,
        pub(crate) panic_on_hide: bool,
        pub(crate) panic_on_update: bool,
        /// Modela un presenter STATEFUL: mientras la sesión actual no haya
        /// pasado por `hide`, un `show` nuevo responde `Busy`. Permite fallar
        /// un re-show que olvide el hide previo.
        pub(crate) stateful_busy: bool,
        /// Hay una sesión mostrada y aún no ocultada.
        pub(crate) visible: bool,
        /// `show` rechazados con `Busy` por el modelo stateful.
        pub(crate) busy_shows: usize,
    }

    impl FakePresenter {
        fn new(show_mode: FakeShowMode) -> Self {
            Self {
                show_mode,
                ..Self::default()
            }
        }
    }

    struct InstalledPresenter(Rc<RefCell<FakePresenter>>);

    impl SelectionMenuPresenter for InstalledPresenter {
        fn show(&mut self, request: &SelectionMenuRequest) -> SelectionMenuShow {
            if self.0.borrow().panic_on_show {
                panic!("fake presenter: pánico en show");
            }
            let mut fake = self.0.borrow_mut();
            fake.shows.push(*request);
            if fake.stateful_busy && fake.visible {
                fake.busy_shows += 1;
                return SelectionMenuShow::Busy;
            }
            let mode = fake.queued_show_modes.pop_front().unwrap_or(fake.show_mode);
            match mode {
                FakeShowMode::Echo => {
                    fake.visible = true;
                    SelectionMenuShow::Shown(request.token)
                }
                FakeShowMode::Busy => SelectionMenuShow::Busy,
                FakeShowMode::Unavailable => SelectionMenuShow::Unavailable,
                FakeShowMode::WrongToken => {
                    fake.visible = true;
                    SelectionMenuShow::Shown(SelectionMenuToken(
                        request.token.get().wrapping_add(1).max(1),
                    ))
                }
                FakeShowMode::ReentrantShutdown => {
                    // Intento de lectura reentrante durante `show`: fail-closed
                    // sin pánico y la sesión sigue mostrándose.
                    let _ = selection_menu_presenter_installed();
                    fake.visible = true;
                    SelectionMenuShow::Shown(request.token)
                }
            }
        }

        fn update(&mut self, request: &SelectionMenuRequest) {
            if self.0.borrow().panic_on_update {
                panic!("fake presenter: pánico en update");
            }
            self.0.borrow_mut().updates.push(*request);
        }

        fn hide(&mut self) {
            if self.0.borrow().panic_on_hide {
                panic!("fake presenter: pánico en hide");
            }
            let mut fake = self.0.borrow_mut();
            fake.hides += 1;
            fake.visible = false;
        }

        fn poll(&mut self) -> Option<SelectionMenuEvent> {
            if self.0.borrow().panic_on_poll {
                panic!("fake presenter: pánico en poll");
            }
            self.0.borrow_mut().events.pop_front()
        }
    }

    /// Guard de test: retira el presenter al salir (incluso por pánico), para
    /// no filtrar el thread-local entre tests.
    pub(crate) struct PresenterGuard {
        fake: Rc<RefCell<FakePresenter>>,
        id: Option<SelectionMenuPresenterId>,
    }

    impl PresenterGuard {
        pub(crate) fn fake(&self) -> Rc<RefCell<FakePresenter>> {
            Rc::clone(&self.fake)
        }

        pub(crate) fn id(&self) -> Option<SelectionMenuPresenterId> {
            self.id
        }
    }

    impl Drop for PresenterGuard {
        fn drop(&mut self) {
            if let Some(id) = self.id {
                let _ = remove_selection_menu_presenter_for_test(id);
            }
        }
    }

    /// Instala un presenter falso usando un árbol descartable (la mayoría de
    /// tests no tienen sesión activa al instalar).
    pub(crate) fn install_fake(show_mode: FakeShowMode) -> PresenterGuard {
        let mut dummy = WidgetTree::new();
        install_fake_on(&mut dummy, show_mode)
    }

    /// Presenter falso STATEFUL: `show` responde `Busy` mientras la sesión
    /// mostrada no pase por `hide`. Sirve para verificar el orden hide→show de
    /// una reapertura sin cambiar la API pública.
    pub(crate) fn install_fake_stateful(show_mode: FakeShowMode) -> PresenterGuard {
        let guard = install_fake(show_mode);
        guard.fake().borrow_mut().stateful_busy = true;
        guard
    }

    /// Instala un presenter falso sobre un árbol real (tests que necesitan
    /// cancelar una sesión viva al instalar).
    pub(crate) fn install_fake_on(
        tree: &mut WidgetTree,
        show_mode: FakeShowMode,
    ) -> PresenterGuard {
        let fake = Rc::new(RefCell::new(FakePresenter::new(show_mode)));
        let id =
            install_selection_menu_presenter(tree, Box::new(InstalledPresenter(Rc::clone(&fake))));
        PresenterGuard { fake, id }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{FakeShowMode, install_fake, install_fake_on, install_fake_stateful};
    use super::*;

    use std::cell::Cell;
    use std::time::Instant;

    use taffy::Style;
    use winit::dpi::PhysicalPosition;
    use winit::event::{DeviceId, Touch, TouchPhase, WindowEvent};

    use crate::input::InputState;
    use crate::input::TouchCaptureEnd;
    use crate::scene::Scene;

    const VIEWPORT: [f32; 2] = [400.0, 300.0];

    fn viewport() -> Size<f32> {
        Size {
            width: VIEWPORT[0],
            height: VIEWPORT[1],
        }
    }

    fn fixture() -> (WidgetTree, WidgetId, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let owner = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(owner, true);
        (tree, root, owner)
    }

    fn noop_handler() -> MenuActionHandler {
        action_handler(|_tree, _action| {})
    }

    /// Pending D0 de ejemplo: press fijo e intención IME "apagado capturado".
    fn sample_pending(branch: PendingLongPressBranch) -> PendingLongPress {
        PendingLongPress {
            start_position: [12.5, 40.0],
            ime_intent: Some(None),
            branch,
        }
    }

    /// Registra una ruta global de selección de prueba para `tree`/`owner`.
    /// Devuelve el token (para limpiarla) y el estado compartido.
    fn install_selection_route(
        tree: &WidgetTree,
        owner: WidgetId,
        active: bool,
    ) -> (SelectionMenuToken, Rc<RefCell<TouchSelection>>) {
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        if active {
            assert!(state.borrow_mut().begin(owner), "gesto de prueba");
        }
        let dispatch = noop_handler();
        let token = next_selection_menu_token();
        let registered = register_active_route(ActiveSelectionRoute {
            token,
            tree_id: tree.instance_id(),
            owner,
            state: Rc::downgrade(&state),
            mask: SelectionMenuMask::ALL,
            fallback_position: [0.0, 0.0],
            attach_handles: true,
            preserve_ime: false,
            dispatch: Rc::downgrade(&dispatch),
        });
        assert!(registered, "ruta de prueba registrada");
        (token, state)
    }

    fn item_label(tree: &WidgetTree, item: WidgetId) -> String {
        let label = tree.children(item)[0];
        match tree.paint(label) {
            Paint::Text { content, .. } => content.clone(),
            other => panic!("el label del item debe ser Paint::Text, fue {other:?}"),
        }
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

    fn tap(input: &mut InputState, tree: &mut WidgetTree, x: f64, y: f64, id: u64) {
        let now = Instant::now();
        input.handle_window_event_at(
            tree,
            VIEWPORT,
            &touch(TouchPhase::Started, id, x, y),
            1.0,
            now,
        );
        input.handle_window_event_at(
            tree,
            VIEWPORT,
            &touch(TouchPhase::Ended, id, x, y),
            1.0,
            now,
        );
    }

    #[test]
    fn action_key_mapping_is_exact_cmd_shortcuts() {
        for action in MENU_ACTIONS {
            let info = action.key_info();
            let ch = action.shortcut_char();
            assert_eq!(info.key, EngineKey::Character(ch), "{action:?}");
            assert_eq!(info.text, Some(ch), "{action:?}");
            assert_eq!(
                info.modifiers,
                KeyModifiers {
                    cmd: true,
                    shift: false,
                    ctrl: false,
                    alt: false,
                },
                "{action:?}: SOLO cmd"
            );
        }
        assert_eq!(SelectionAction::Copy.key_info().text, Some('c'));
        assert_eq!(SelectionAction::Cut.key_info().text, Some('x'));
        assert_eq!(SelectionAction::Paste.key_info().text, Some('v'));
        assert_eq!(SelectionAction::SelectAll.key_info().text, Some('a'));
    }

    #[test]
    fn menu_has_four_actions_click_once_and_removes_menu_watcher() {
        let (mut tree, _root, owner) = fixture();
        tree.set_focus(Some(owner));
        let log = Rc::new(RefCell::new(Vec::new()));
        let sink = {
            let log = Rc::clone(&log);
            action_handler(move |_tree, action| log.borrow_mut().push(action))
        };
        let state = Rc::new(RefCell::new(TouchSelection::new()));

        let menu = open_menu(&mut tree, &state, owner, [12.0, 20.0], sink)
            .expect("menú con raíz y owner vivos");
        let watcher = state.borrow().watcher().expect("watcher instalado");
        assert_eq!(menu.items.len(), MENU_ACTION_COUNT);
        assert!(state.borrow().is_active());
        assert_eq!(state.borrow().owner(), Some(owner));
        assert_eq!(state.borrow().menu(), Some(menu));
        assert!(state.borrow().owner_alive(&tree));

        let root_style = tree.style(menu.root);
        assert_eq!(root_style.position, Position::Absolute);
        assert_eq!(root_style.size.width, length(MENU_WIDTH));
        assert_eq!(root_style.size.height, length(MENU_HEIGHT));
        assert!(tree.widget_data(menu.root).focusable());
        assert_eq!(tree.z_index(menu.root), MENU_Z_INDEX);
        assert!(!tree.widget_data(watcher).focusable());
        assert_eq!(tree.style(watcher).display, Display::None);

        for (item, action) in menu.items.iter().zip(MENU_ACTIONS) {
            let item = item.expect("legacy all-actions");
            assert!(
                !tree.widget_data(item).focusable(),
                "{action:?} no enfocable"
            );
            assert_eq!(item_label(&tree, item), action.label());
        }

        assert!(state.borrow_mut().reposition_menu(&mut tree, [30.0, 40.0]));
        assert_eq!(tree.style(menu.root).inset.left, length(30.0));
        assert_eq!(tree.style(menu.root).inset.top, length(40.0));

        // Un click CIERRA el menú/watcher/foco y despacha exactamente una vez.
        tree.invoke_on_click(menu.items[0].expect("legacy Copy"));
        assert_eq!(&log.borrow()[..], &[SelectionAction::Copy][..]);
        assert!(!tree.contains(menu.root));
        assert!(!tree.contains(watcher));
        assert!(state.borrow().menu().is_none());
        assert!(state.borrow().watcher().is_none());
        assert!(!state.borrow().is_active());
        assert_eq!(tree.focused(), Some(owner));
        assert_eq!(tree.post_layout_hook_count(), 0);
    }

    /// El menú cuelga de la raíz: al ocultar la página de su editor se cierra,
    /// no aplica acciones pendientes y no se puede volver a abrir.
    #[test]
    fn p049_hiding_the_owner_closes_the_menu_and_discards_its_actions() {
        for with_layout in [false, true] {
            let (mut tree, root, owner) = fixture();
            let page = tree.create_widget(Some(root), Style::default(), Paint::None);
            tree.set_children(page, &[owner]);
            tree.set_focusable(owner, true);
            let log = Rc::new(RefCell::new(Vec::new()));
            let sink = {
                let log = Rc::clone(&log);
                action_handler(move |_tree, action| log.borrow_mut().push(action))
            };
            let state = Rc::new(RefCell::new(TouchSelection::new()));
            let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], Rc::clone(&sink))
                .expect("menú abierto");
            let mut style = tree.style(page).clone();
            style.display = Display::None;
            tree.set_style(page, style);
            if with_layout {
                tree.compute_layout(
                    root,
                    taffy::Size {
                        width: 300.0,
                        height: 300.0,
                    },
                );
                tree.run_post_layout_hooks();
            } else {
                // Toque del menú que ya estaba en camino.
                tree.invoke_on_click(menu.items[3].expect("SelectAll"));
            }
            assert!(!tree.contains(menu.root), "with_layout={with_layout}");
            assert!(log.borrow().is_empty());
            assert!(!state.borrow().is_active());
            assert_eq!(tree.focused(), None);
            assert!(open_menu(&mut tree, &state, owner, [0.0, 0.0], sink).is_none());
            assert!(!state.borrow().is_active());
        }
    }

    #[test]
    fn real_tap_on_label_restores_owner_and_does_not_blur_deactivate() {
        let (mut tree, root, owner) = fixture();
        tree.set_focusable(owner, true);
        tree.set_focus(Some(owner));
        tree.set_ime_active(owner, true);

        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let blur_preserved = Rc::new(Cell::new(false));
        let blur_deactivated = Rc::new(Cell::new(false));
        let blur_state = Rc::downgrade(&state);
        let preserved = Rc::clone(&blur_preserved);
        let deactivated = Rc::clone(&blur_deactivated);
        tree.set_on_blur(
            owner,
            Box::new(move |tree: &mut WidgetTree, _id: WidgetId| {
                let inside = if let Some(state) = blur_state.upgrade() {
                    state
                        .try_borrow()
                        .is_ok_and(|state| state.is_focus_inside(tree))
                } else {
                    false
                };
                if inside {
                    preserved.set(true); // H2: el foco se fue al menú, NO desactivar.
                    return;
                }
                deactivated.set(true);
                if let Some(state) = blur_state.upgrade()
                    && let Ok(mut state) = state.try_borrow_mut()
                {
                    state.deactivate(tree);
                }
            }),
        );

        let log = Rc::new(RefCell::new(Vec::new()));
        let sink = {
            let log = Rc::clone(&log);
            action_handler(move |tree: &mut WidgetTree, action| {
                // F2: el dispatcher corre con el foco ya restaurado al owner.
                assert_eq!(tree.focused(), Some(owner), "dispatcher ve owner enfocado");
                tree.set_ime_active(owner, false);
                log.borrow_mut().push(action);
            })
        };
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], sink).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");
        assert!(tree.compute_layout(root, viewport()));

        let mut input = InputState::new();
        tap(&mut input, &mut tree, 80.0, 18.0, 41);

        assert_eq!(&log.borrow()[..], &[SelectionAction::Copy][..]);
        assert!(!tree.contains(menu.root), "el click elimina el menú");
        assert!(!tree.contains(watcher), "el click elimina el watcher");
        assert_eq!(tree.focused(), Some(owner), "foco restaurado al owner");
        assert!(blur_preserved.get(), "el blur vio el foco dentro del menú");
        assert!(!blur_deactivated.get(), "el blur NO desactivó la selección");
        assert!(tree.ime_active().is_none(), "consumidor dejó IME apagado");
        assert!(!state.borrow().is_active());
    }

    #[test]
    fn focus_leaving_menu_to_none_deactivates_whole_selection() {
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner));
        {
            let mut selection = state.borrow_mut();
            selection.set_base_selection(Some(SelectionEndpoints::new(1, 4)));
            selection.set_word_anchor(Some(1));
        }
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");
        assert_eq!(tree.post_layout_hook_count(), 1);

        // Transición real: owner → menú (el owner ya NO recibe el blur final).
        tree.set_focus(Some(menu.root));
        assert!(state.borrow().is_active());

        tree.set_focus(None);

        assert_eq!(tree.focused(), None);
        assert!(!tree.contains(menu.root), "blur del menú elimina el menú");
        assert!(!tree.contains(watcher), "blur del menú elimina el watcher");
        assert!(!tree.contains(handles.start), "blur elimina tirador start");
        assert!(!tree.contains(handles.end), "blur elimina tirador end");
        assert_eq!(
            tree.post_layout_hook_count(),
            0,
            "el hook post-layout del watcher ya no está instalado"
        );
        let state = state.borrow();
        assert!(state.menu().is_none(), "menú olvidado");
        assert!(state.watcher().is_none(), "watcher olvidado");
        assert!(state.handles().is_none(), "tiradores olvidados");
        assert!(state.owner().is_none(), "owner olvidado");
        assert!(state.base_selection().is_none(), "selección base limpia");
        assert!(state.word_anchor().is_none(), "ancla de palabra limpia");
        assert!(!state.is_active(), "one-shot terminado en el blur");
    }

    #[test]
    fn focus_leaving_menu_to_other_widget_deactivates_and_ignores_dead_ids() {
        let (mut tree, root, owner) = fixture();
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner));
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");

        tree.set_focus(Some(menu.root));
        // El consumidor ya eliminó un tirador: el blur debe tolerar el id stale.
        tree.remove(handles.start);

        tree.set_focus(Some(other));

        assert_eq!(tree.focused(), Some(other));
        assert!(!tree.contains(menu.root), "blur del menú elimina el menú");
        assert!(!tree.contains(watcher), "blur del menú elimina el watcher");
        assert!(
            !tree.contains(handles.end),
            "el tirador vivo restante se elimina"
        );
        assert_eq!(tree.post_layout_hook_count(), 0);
        let state = state.borrow();
        assert!(state.menu().is_none());
        assert!(state.watcher().is_none());
        assert!(
            state.handles().is_none(),
            "pareja olvidada aunque uno ya murió"
        );
        assert!(state.owner().is_none());
        assert!(!state.is_active(), "el foco se fue fuera del menú");
    }

    #[test]
    fn focus_into_menu_descendant_keeps_selection_open() {
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");
        let descendant = tree.create_widget(Some(menu.root), Style::default(), Paint::None);
        tree.set_focusable(descendant, true);

        tree.set_focus(Some(menu.root));
        tree.set_focus(Some(descendant));

        assert_eq!(tree.focused(), Some(descendant));
        assert!(
            tree.contains(menu.root),
            "foco en un descendiente del menú ⇒ no se cierra"
        );
        assert!(tree.contains(watcher));
        assert_eq!(tree.post_layout_hook_count(), 1);
        assert!(state.borrow().is_focus_inside(&tree));
        assert!(state.borrow().is_active());
        assert_eq!(state.borrow().menu(), Some(menu));
    }

    #[test]
    fn click_after_owner_death_cleans_ui_without_action() {
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner));
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let log = Rc::new(RefCell::new(Vec::new()));
        let sink = {
            let log = Rc::clone(&log);
            action_handler(move |_tree, action| log.borrow_mut().push(action))
        };
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], sink).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");

        // Muere el owner ANTES de que el watcher post-layout pueda limpiar.
        tree.remove(owner);
        assert!(tree.contains(menu.root));
        tree.invoke_on_click(menu.items[0].expect("legacy Copy"));

        assert!(
            log.borrow().is_empty(),
            "owner muerto ⇒ NO se aplica acción"
        );
        assert!(!tree.contains(menu.root));
        assert!(!tree.contains(watcher));
        assert!(!tree.contains(handles.start));
        assert!(!tree.contains(handles.end));
        let state = state.borrow();
        assert!(state.menu().is_none());
        assert!(state.watcher().is_none());
        assert!(state.handles().is_none());
        assert!(state.owner().is_none());
        assert!(!state.is_active());
    }

    #[test]
    fn menu_action_clears_touch_ui_before_dispatcher() {
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner));
        {
            let mut selection = state.borrow_mut();
            selection.set_base_selection(Some(SelectionEndpoints::new(2, 5)));
            selection.set_word_anchor(Some(2));
        }
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let seen = Rc::new(Cell::new(false));
        let state_weak = Rc::downgrade(&state);
        let seen_in = Rc::clone(&seen);
        let sink = action_handler(move |tree: &mut WidgetTree, action| {
            assert_eq!(action, SelectionAction::Copy);
            assert!(!tree.contains(handles.start), "tirador start ya murió");
            assert!(!tree.contains(handles.end), "tirador end ya murió");
            let state = state_weak.upgrade().expect("estado vivo");
            let state = state.try_borrow().expect("state sin préstamo");
            assert!(
                state.handles().is_none(),
                "handles olvidados antes del callback"
            );
            assert!(state.base_selection().is_none(), "base limpia");
            assert!(state.word_anchor().is_none(), "word_anchor limpio");
            assert!(!state.is_active(), "one-shot terminado");
            seen_in.set(true);
        });
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], sink).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");
        assert_eq!(state.borrow().handles(), Some(handles));

        tree.invoke_on_click(menu.items[0].expect("legacy Copy"));

        assert!(seen.get(), "el dispatcher corrió tras limpiar la UI táctil");
        assert!(!tree.contains(menu.root));
        assert!(!tree.contains(watcher));
        // El módulo no toca TextEditState/rango del editor: eso es del consumidor.
        let state = state.borrow();
        assert!(state.menu().is_none());
        assert!(state.watcher().is_none());
        assert!(state.handles().is_none());
        assert!(!state.is_active());
    }

    #[test]
    fn open_menu_focuses_owner_from_other_and_dispatcher_sees_owner() {
        let (mut tree, root, owner) = fixture();
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(other, true);
        tree.set_focus(Some(other));

        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let log = Rc::new(RefCell::new(Vec::new()));
        let sink = {
            let log = Rc::clone(&log);
            action_handler(move |tree: &mut WidgetTree, action| {
                assert_eq!(tree.focused(), Some(owner), "dispatcher ve owner A");
                log.borrow_mut().push(action);
            })
        };
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], sink).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");
        assert_eq!(tree.focused(), Some(owner), "open_menu enfoca el owner");
        assert!(tree.compute_layout(root, viewport()));

        let mut input = InputState::new();
        tap(&mut input, &mut tree, 80.0, 18.0, 42);

        assert_eq!(&log.borrow()[..], &[SelectionAction::Copy][..]);
        assert_eq!(tree.focused(), Some(owner), "acción deja owner enfocado");
        assert!(!tree.contains(menu.root));
        assert!(!tree.contains(watcher));
    }

    #[test]
    fn owner_removal_is_cleaned_by_watcher_post_layout_hook() {
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let menu =
            open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú creado");
        let watcher = state.borrow().watcher().expect("watcher");
        assert_eq!(tree.post_layout_hook_count(), 1);

        tree.remove(owner);
        assert!(tree.contains(menu.root), "el menú aún no se ha limpiado");
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);

        assert!(!tree.contains(menu.root), "owner muerto ⇒ menú eliminado");
        assert!(!tree.contains(watcher), "owner muerto ⇒ watcher eliminado");
        assert_eq!(tree.post_layout_hook_count(), 0);
        let state = state.borrow();
        assert_eq!(state.menu(), None);
        assert_eq!(state.watcher(), None);
        assert!(!state.is_active());
        assert!(!state.owner_alive(&tree));
    }

    #[test]
    fn dead_state_watcher_removes_engine_menu_and_itself() {
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let menu =
            open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú creado");
        let watcher = state.borrow().watcher().expect("watcher");
        assert_eq!(tree.post_layout_hook_count(), 1);

        // El único Rc fuerte desaparece: los handlers del menú y el watcher
        // solo conservan Weak y ya no pueden hacer upgrade.
        drop(state);

        assert!(tree.contains(menu.root));
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);

        assert!(
            !tree.contains(menu.root),
            "Weak muerto ⇒ menú retirado por el watcher"
        );
        assert!(
            !tree.contains(watcher),
            "Weak muerto ⇒ watcher se retira a sí mismo"
        );
        assert_eq!(tree.post_layout_hook_count(), 0);
    }

    #[test]
    fn external_menu_removal_cleans_handles_active_and_watcher() {
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner));
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");
        assert_eq!(state.borrow().handles(), Some(handles));

        tree.remove(menu.root);
        assert!(tree.compute_layout(root, viewport()));
        assert_eq!(tree.run_post_layout_hooks(), 1);

        assert!(!tree.contains(handles.start));
        assert!(!tree.contains(handles.end));
        assert!(!tree.contains(watcher));
        let state = state.borrow();
        assert_eq!(state.menu(), None);
        assert_eq!(state.watcher(), None);
        assert_eq!(state.handles(), None);
        assert!(!state.is_active());
    }

    #[test]
    fn watcher_removal_is_cleaned_by_manual_cleanup() {
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner));
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");

        tree.remove(watcher);
        state.borrow_mut().cleanup(&mut tree);

        assert!(!tree.contains(menu.root));
        assert!(!tree.contains(handles.start));
        assert!(!tree.contains(handles.end));
        let state = state.borrow();
        assert!(state.menu().is_none());
        assert!(state.watcher().is_none());
        assert!(state.handles().is_none());
        assert!(!state.is_active());
    }

    #[test]
    fn open_menu_without_root_fails_closed() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let owner = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.remove(root);
        assert!(tree.is_empty());

        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let menu = open_menu(&mut tree, &state, owner, [5.0, 5.0], noop_handler());
        assert!(menu.is_none());
        assert!(state.borrow().menu().is_none());
        assert!(state.borrow().watcher().is_none());
        assert!(!state.borrow().is_active());
        assert!(tree.is_empty(), "sin raíz no se crea ningún widget");
    }

    #[test]
    fn attach_handles_with_stale_parent_returns_none_without_panic() {
        let (mut tree, _root, owner) = fixture();
        let parent = tree.create_widget(Some(owner), Style::default(), Paint::None);
        tree.remove(parent);

        let mut state = TouchSelection::new();
        assert!(state.attach_handles(&mut tree, parent).is_none());
        assert!(state.handles().is_none());
    }

    #[test]
    fn second_open_closes_first_and_begin_rejects_open_state() {
        let (mut tree, root, owner) = fixture();
        assert!(tree.compute_layout(root, viewport()));
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let first = open_menu(&mut tree, &state, owner, [500.0, 500.0], noop_handler())
            .expect("primer menú");
        let first_watcher = state.borrow().watcher().expect("watcher 1");
        assert_eq!(
            tree.style(first.root).inset.left,
            length(VIEWPORT[0] - MENU_WIDTH),
            "clamp x al layout de la raíz"
        );
        assert_eq!(
            tree.style(first.root).inset.top,
            length(VIEWPORT[1] - MENU_HEIGHT),
            "clamp y al layout de la raíz"
        );

        let second =
            open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("segundo menú");
        let second_watcher = state.borrow().watcher().expect("watcher 2");
        assert!(!tree.contains(first.root));
        assert!(!tree.contains(first_watcher));
        assert!(tree.contains(second.root));
        assert!(tree.contains(second_watcher));

        assert!(
            !state.borrow_mut().begin(owner),
            "begin no debe pisar un owner con menú/watcher vivos"
        );
        assert_eq!(state.borrow().owner(), Some(owner));
        assert_eq!(state.borrow().menu(), Some(second));
    }

    #[test]
    fn pending_long_press_is_installed_read_once_with_exact_ime_intent() {
        let (_tree, _root, owner) = fixture();
        let mut state = TouchSelection::new();
        assert!(state.begin(owner));
        let pending = PendingLongPress {
            start_position: [12.5, 40.0],
            ime_intent: Some(Some(owner)),
            branch: PendingLongPressBranch::Caret,
        };

        state.set_pending_long_press(pending);

        assert_eq!(state.pending_long_press(), Some(&pending));
        assert_eq!(
            state.pending_long_press().map(|pending| pending.ime_intent),
            Some(Some(Some(owner))),
            "la intención de IME se conserva EXACTA (widget encendido)"
        );
        assert_eq!(state.take_pending_long_press(), Some(pending));
        assert!(
            state.pending_long_press().is_none(),
            "take consume el pending"
        );
        assert!(
            state.take_pending_long_press().is_none(),
            "la segunda lectura no repite el pending"
        );

        state.set_pending_long_press(pending);
        state.clear_pending_long_press();
        assert!(
            state.pending_long_press().is_none(),
            "clear descarta sin consumir"
        );
    }

    #[test]
    fn pending_long_press_survives_moved_menu_and_flags_pre_open() {
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner));
        let pending = sample_pending(PendingLongPressBranch::Word);
        state.borrow_mut().set_pending_long_press(pending);

        // Flags legibles ANTES de abrir: las opciones del Ended pueden
        // derivarse sin esperar a `mark_open`.
        state.borrow_mut().set_menu_flags(true, true);
        assert_eq!(state.borrow().menu_flags(), (true, true));

        // `Moved`/extensión: base, ancla y tirador activo no tocan el pending.
        {
            let mut selection = state.borrow_mut();
            selection.set_base_selection(Some(SelectionEndpoints::new(2, 6)));
            selection.set_word_anchor(Some(2));
            selection.set_dragging(Some(HandleKind::End));
        }
        assert_eq!(state.borrow().pending_long_press(), Some(&pending));

        // Abrir/cerrar el menú actual tampoco es terminal para el pending D0.
        let _menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú");
        assert_eq!(state.borrow().pending_long_press(), Some(&pending));
        assert!(state.borrow_mut().close_menu(&mut tree));
        assert_eq!(state.borrow().pending_long_press(), Some(&pending));

        let _handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        assert_eq!(state.borrow().pending_long_press(), Some(&pending));
    }

    #[test]
    fn pending_long_press_is_cleared_by_begin_deactivate_and_detach_all() {
        let (mut tree, _root, owner) = fixture();
        let mut state = TouchSelection::new();

        // Un `begin` exitoso inicia una selección NUEVA: limpia el pending.
        assert!(state.begin(owner));
        state.set_pending_long_press(sample_pending(PendingLongPressBranch::Caret));
        assert!(state.begin(owner));
        assert!(state.pending_long_press().is_none(), "begin limpia pending");

        // `deactivate` delega en `detach_all` (teardown terminal).
        state.set_pending_long_press(sample_pending(PendingLongPressBranch::Word));
        state.deactivate(&mut tree);
        assert!(
            state.pending_long_press().is_none(),
            "deactivate limpia pending"
        );

        // `detach_all` directo, como en cleanup/teardown completo.
        assert!(state.begin(owner));
        state.set_pending_long_press(sample_pending(PendingLongPressBranch::Word));
        let _detached = state.detach_all();
        assert!(
            state.pending_long_press().is_none(),
            "detach_all limpia pending"
        );
    }

    #[test]
    fn rejected_begin_keeps_pending_of_the_current_gesture() {
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner));
        let pending = sample_pending(PendingLongPressBranch::Caret);
        state.borrow_mut().set_pending_long_press(pending);
        let _menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú");

        assert!(
            !state.borrow_mut().begin(owner),
            "menú vivo ⇒ begin rechazado"
        );
        assert_eq!(
            state.borrow().pending_long_press(),
            Some(&pending),
            "un begin rechazado no destruye el gesto vigente"
        );
    }

    #[test]
    fn reposition_dead_menu_cleans_whole_selection() {
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let menu = open_menu(&mut tree, &state, owner, [0.0, 0.0], noop_handler()).expect("menú");
        let watcher = state.borrow().watcher().expect("watcher");
        tree.remove(menu.root);

        assert!(!state.borrow_mut().reposition_menu(&mut tree, [10.0, 10.0]));
        let state = state.borrow();
        assert!(state.menu().is_none());
        assert!(state.watcher().is_none());
        assert!(!state.is_active());
        assert!(!tree.contains(watcher));
    }

    #[test]
    fn handles_are_hidden_unfocusable_and_fixed_size() {
        let (mut tree, root, _owner) = fixture();
        let mut state = TouchSelection::new();
        let handles = state.attach_handles(&mut tree, root).expect("parent vivo");

        for handle in [handles.start, handles.end] {
            assert!(!tree.widget_data(handle).focusable());
            let style = tree.style(handle);
            assert_eq!(style.display, Display::None, "inicialmente oculto");
            assert_eq!(style.position, Position::Absolute);
            assert_eq!(style.size.width, length(HANDLE_SIZE));
            assert_eq!(style.size.height, length(HANDLE_SIZE));
            match tree.paint(handle) {
                Paint::Solid { .. } => {}
                other => panic!("el tirador debe ser Solid, fue {other:?}"),
            }
        }

        state.set_handles_visible(&mut tree, true);
        state.place_handles(&mut tree, [12.0, 34.0], [40.0, 56.0]);
        assert!(tree.compute_layout(root, viewport()));
        let start_layout = tree.layout(handles.start).expect("layout del tirador");
        assert_eq!(start_layout.location.x, 12.0);
        assert_eq!(start_layout.location.y, 34.0);
        assert_eq!(start_layout.size.width, HANDLE_SIZE);
        assert_eq!(start_layout.size.height, HANDLE_SIZE);
        let end_layout = tree.layout(handles.end).expect("layout del tirador");
        assert_eq!(end_layout.location.x, 40.0);
        assert_eq!(end_layout.location.y, 56.0);

        state.remove_handles(&mut tree);
        assert!(!tree.contains(handles.start));
        assert!(!tree.contains(handles.end));
        assert!(state.handles().is_none());
    }

    #[test]
    fn endpoints_are_ordered_and_fixed_handle_mapping_is_exact() {
        let endpoints = SelectionEndpoints::new(9, 3);
        assert_eq!(endpoints.ordered(), (3, 9));
        assert!(!endpoints.is_collapsed());
        assert_eq!(endpoints.handle_index(HandleKind::Start), 3);
        assert_eq!(endpoints.handle_index(HandleKind::End), 9);
        assert_eq!(endpoints.fixed_endpoint(HandleKind::Start), 9);
        assert_eq!(endpoints.fixed_endpoint(HandleKind::End), 3);

        let moved_start = endpoints.with_moved_handle(HandleKind::Start, 1);
        assert_eq!(moved_start.ordered(), (1, 9));
        assert_eq!(moved_start.fixed_endpoint(HandleKind::Start), 9);

        let moved_end = endpoints.with_moved_handle(HandleKind::End, 12);
        assert_eq!(moved_end.ordered(), (3, 12));
        assert_eq!(moved_end.fixed_endpoint(HandleKind::End), 3);

        let collapsed = SelectionEndpoints::new(4, 4);
        assert!(collapsed.is_collapsed());
        assert_eq!(collapsed.ordered(), (4, 4));
    }

    #[test]
    fn action_bits_are_stable_and_roundtrip() {
        for action in MENU_ACTIONS {
            assert_eq!(SelectionAction::from_bit(action.bit()), Some(action));
        }
        assert_eq!(SelectionAction::Copy.bit(), SelectionMenuMask::COPY);
        assert_eq!(SelectionAction::Cut.bit(), SelectionMenuMask::CUT);
        assert_eq!(SelectionAction::Paste.bit(), SelectionMenuMask::PASTE);
        assert_eq!(
            SelectionAction::SelectAll.bit(),
            SelectionMenuMask::SELECT_ALL
        );
        assert_eq!(SelectionAction::from_bit(0), None);
        assert_eq!(
            SelectionAction::from_bit(3),
            None,
            "3 es máscara, no acción"
        );
        assert_eq!(
            SelectionMenuMask::from_bits(0xFF).bits(),
            SelectionMenuMask::ALL.bits()
        );
    }

    #[test]
    fn mask_context_hides_mutations_read_only_and_requires_capabilities() {
        let all = SelectionMenuMask::from_context(SelectionMenuContext {
            has_text: true,
            has_selection: true,
            editable: true,
            clipboard_available: true,
        });
        assert!(all.contains(SelectionAction::Copy));
        assert!(all.contains(SelectionAction::Cut));
        assert!(all.contains(SelectionAction::Paste));
        assert!(all.contains(SelectionAction::SelectAll));

        // Read-only: Copy/SelectAll sí, Cut/Paste (mutaciones) no.
        let read_only = SelectionMenuMask::from_context(SelectionMenuContext {
            has_text: true,
            has_selection: true,
            editable: false,
            clipboard_available: true,
        });
        assert!(read_only.contains(SelectionAction::Copy));
        assert!(!read_only.contains(SelectionAction::Cut));
        assert!(!read_only.contains(SelectionAction::Paste));
        assert!(read_only.contains(SelectionAction::SelectAll));

        // Sin clipboard no hay Paste aunque sea editable.
        let no_clipboard = SelectionMenuMask::from_context(SelectionMenuContext {
            has_text: true,
            has_selection: true,
            editable: true,
            clipboard_available: false,
        });
        assert!(!no_clipboard.contains(SelectionAction::Paste));

        // Sin selección no hay Copy/Cut; sin texto no hay SelectAll ni Copy.
        let collapsed = SelectionMenuMask::from_context(SelectionMenuContext {
            has_text: true,
            has_selection: false,
            editable: true,
            clipboard_available: true,
        });
        assert!(!collapsed.contains(SelectionAction::Copy));
        assert!(!collapsed.contains(SelectionAction::Cut));
        assert!(collapsed.contains(SelectionAction::Paste));
        assert!(collapsed.contains(SelectionAction::SelectAll));

        let empty = SelectionMenuMask::from_context(SelectionMenuContext {
            has_text: false,
            has_selection: false,
            editable: true,
            clipboard_available: true,
        });
        assert!(!empty.contains(SelectionAction::SelectAll));
        assert!(!empty.contains(SelectionAction::Copy));
        assert!(empty.contains(SelectionAction::Paste), "pegar en vacío sí");
    }

    #[test]
    fn rect_sanitizes_non_finite_and_negative_sizes() {
        let rect = SelectionMenuRect::new(f32::NAN, f32::INFINITY, -4.0, f32::NEG_INFINITY);
        assert_eq!(rect.x, 0.0);
        assert_eq!(rect.y, 0.0);
        assert_eq!(rect.width, 0.0);
        assert_eq!(rect.height, 0.0);
        assert!(rect.x.is_finite() && rect.y.is_finite());
        assert!(rect.width.is_finite() && rect.height.is_finite());

        let point = SelectionMenuRect::point([f32::NAN, 7.0]);
        assert_eq!(point.x, 0.0);
        assert_eq!(point.y, 7.0);
    }

    fn native_options(rect: SelectionMenuRect) -> SelectionMenuOptions {
        SelectionMenuOptions {
            rect,
            fallback_position: [11.0, 22.0],
            mask: SelectionMenuMask::ALL,
            attach_handles: true,
            preserve_ime: false,
        }
    }

    /// Flujo Android de long press: adjunta tiradores y conserva el IME, los
    /// dos flags que habilitan la reapertura acotada por gesto.
    fn native_options_preserving_ime(rect: SelectionMenuRect) -> SelectionMenuOptions {
        SelectionMenuOptions {
            rect,
            fallback_position: [11.0, 22.0],
            mask: SelectionMenuMask::ALL,
            attach_handles: true,
            preserve_ime: true,
        }
    }

    /// Abre una sesión nativa "reabrible" (handles + IME) y adjunta tiradores.
    /// El caller mantiene vivo el `PresenterGuard`.
    fn open_reopenable_native(
        tree: &mut WidgetTree,
        root: WidgetId,
        owner: WidgetId,
        state: &Rc<RefCell<TouchSelection>>,
    ) -> (SelectionMenuToken, SelectionHandles) {
        let outcome = open_menu_with_context(
            tree,
            state,
            owner,
            native_options_preserving_ime(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let handles = state
            .borrow_mut()
            .attach_handles(tree, root)
            .expect("parent vivo");
        (token, handles)
    }

    /// Igual que [`open_reopenable_native`], pero adjunta las CUATRO áreas
    /// táctiles (dos círculos visuales + dos pads) para ejercitar el caso
    /// Android de tap sobre un pad. El caller mantiene vivo el `PresenterGuard`.
    fn open_reopenable_native_with_touch_targets(
        tree: &mut WidgetTree,
        root: WidgetId,
        owner: WidgetId,
        state: &Rc<RefCell<TouchSelection>>,
    ) -> (SelectionMenuToken, SelectionHandles) {
        let outcome = open_menu_with_context(
            tree,
            state,
            owner,
            native_options_preserving_ime(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let handles = state
            .borrow_mut()
            .attach_handles_with_touch_target(tree, root)
            .expect("parent vivo");
        assert!(handles.touch_start.is_some() && handles.touch_end.is_some());
        (token, handles)
    }

    /// Señal de cierre de una captura `on_touch_drag` para el pump con
    /// `capture_end`.
    fn capture_end(serial: u64, widget: WidgetId, started: bool) -> TouchCaptureEnd {
        TouchCaptureEnd {
            serial,
            widget,
            target: widget,
            started,
            cancelled: false,
        }
    }

    /// Cancelación real (segundo dedo/sistema) de una captura sin slop.
    fn capture_cancelled(serial: u64, widget: WidgetId) -> TouchCaptureEnd {
        TouchCaptureEnd {
            cancelled: true,
            ..capture_end(serial, widget, false)
        }
    }

    /// Cancelación real (segundo dedo/sistema o widget muerto) DESPUÉS de
    /// superar el slop: el handler ya observó fases y recibe `Cancelled`.
    fn capture_cancelled_started(serial: u64, widget: WidgetId) -> TouchCaptureEnd {
        TouchCaptureEnd {
            cancelled: true,
            ..capture_end(serial, widget, true)
        }
    }

    #[test]
    fn native_shown_creates_no_engine_menu_but_keeps_watcher_and_owner() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        tree.set_focus(Some(owner));

        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::new(10.0, 20.0, 30.0, 18.0)),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("el presenter debía mostrar la sesión nativa");
        };

        assert!(state.borrow().is_active());
        assert_eq!(state.borrow().owner(), Some(owner));
        assert!(state.borrow().menu().is_none(), "sin menú engine");
        assert_eq!(state.borrow().native_token(), Some(token));
        assert!(state.borrow().watcher().is_some());
        assert_eq!(tree.z_index(owner), 0, "no se creó el contenedor del menú");
        assert_eq!(
            tree.children(root).len(),
            2,
            "owner + watcher; ningún widget de menú custom"
        );
        assert_eq!(tree.focused(), Some(owner));
        assert_eq!(
            guard.fake().borrow().shows[0].mask,
            SelectionMenuMask::ALL,
            "la petición expone la máscara"
        );
    }

    #[test]
    fn native_busy_does_not_open_engine_fallback() {
        let guard = install_fake(FakeShowMode::Busy);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));

        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([1.0, 2.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::NativeBusy));
        assert!(state.borrow().menu().is_none());
        assert!(state.borrow().native_token().is_none());
        assert!(
            state.borrow().watcher().is_some(),
            "watcher conserva liveness"
        );
        assert_eq!(guard.fake().borrow().shows.len(), 1);
        assert_eq!(guard.fake().borrow().hides, 0);
        assert_eq!(tree.children(root).len(), 2);
    }

    #[test]
    fn native_unavailable_opens_engine_menu_once() {
        let guard = install_fake(FakeShowMode::Unavailable);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));

        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([1.0, 2.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::EngineMenu(menu) = outcome else {
            panic!("Unavailable debe caer al menú engine");
        };
        assert_eq!(state.borrow().menu(), Some(menu));
        assert!(state.borrow().native_token().is_none());
        assert_eq!(guard.fake().borrow().shows.len(), 1);
        assert_eq!(guard.fake().borrow().hides, 1);
    }

    #[test]
    fn native_wrong_token_falls_back_instead_of_accepting_ambiguous_events() {
        let guard = install_fake(FakeShowMode::WrongToken);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));

        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::EngineMenu(_)));
        assert_eq!(guard.fake().borrow().hides, 1);
    }

    #[test]
    fn native_update_reuses_token_and_deactivate_hides_once() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::new(0.0, 0.0, 10.0, 10.0)),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let rect = SelectionMenuRect::new(5.0, 6.0, 70.0, 18.0);
        update_selection_menu_rect(&tree, &state, rect);

        let fake = guard.fake();
        let fake = fake.borrow();
        assert_eq!(fake.updates.len(), 1);
        assert_eq!(fake.updates[0].token, token);
        assert_eq!(fake.updates[0].rect, rect);
        assert_eq!(fake.updates[0].owner, owner);
        drop(fake);

        state.borrow_mut().deactivate(&mut tree);
        assert_eq!(guard.fake().borrow().hides, 1);
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());

        state.borrow_mut().deactivate(&mut tree);
        assert_eq!(
            guard.fake().borrow().hides,
            1,
            "deactivate idempotente: no re-oculta"
        );
    }

    #[test]
    fn native_action_pump_dispatches_once_after_cleaning_session_and_handles() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let handles: Rc<Cell<Option<SelectionHandles>>> = Rc::new(Cell::new(None));
        let calls = Rc::new(Cell::new(0_u32));
        let dispatch = {
            let calls = Rc::clone(&calls);
            let handler_state = Rc::clone(&state);
            let handles = Rc::clone(&handles);
            action_handler(move |tree: &mut WidgetTree, action: SelectionAction| {
                // La sesión ya está limpia ANTES del handler guardado.
                assert!(!handler_state.borrow().is_active());
                assert!(handler_state.borrow().native_token().is_none());
                assert!(handler_state.borrow().handles().is_none());
                if let Some(handles) = handles.get() {
                    assert!(!tree.contains(handles.start));
                    assert!(!tree.contains(handles.end));
                }
                assert_eq!(action, SelectionAction::Copy);
                calls.set(calls.get() + 1);
            })
        };
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            dispatch,
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let attached = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        handles.set(Some(attached));

        let on_key_calls = Rc::new(Cell::new(0_u32));
        let on_key_sink = Rc::clone(&on_key_calls);
        tree.set_on_key(
            owner,
            Box::new(move |_tree: &mut WidgetTree, _info: &KeyInfo| {
                on_key_sink.set(on_key_sink.get() + 1);
                true
            }),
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
        assert_eq!(calls.get(), 1, "usa el handler pasado exactamente una vez");
        assert_eq!(on_key_calls.get(), 0, "NO usa on_key del owner");
        assert_eq!(guard.fake().borrow().hides, 1);
        assert_eq!(tree.focused(), Some(owner));
        assert!(!tree.contains(attached.start));
        assert!(!tree.contains(attached.end));
        assert!(!state.borrow().is_active());

        // Un segundo pump no repite el evento ni la acción.
        assert!(!poll_platform_selection_menu(&mut tree));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn native_action_outside_mask_is_fail_closed_dismiss() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let options = SelectionMenuOptions {
            rect: SelectionMenuRect::point([0.0, 0.0]),
            fallback_position: [0.0, 0.0],
            mask: SelectionMenuMask::from_bits(SelectionMenuMask::PASTE),
            attach_handles: true,
            preserve_ime: false,
        };
        let outcome = open_menu_with_context(&mut tree, &state, owner, options, noop_handler());
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let calls = Rc::new(Cell::new(0_u32));
        let key_calls = Rc::clone(&calls);
        tree.set_on_key(
            owner,
            Box::new(move |_tree: &mut WidgetTree, _info: &KeyInfo| {
                key_calls.set(key_calls.get() + 1);
                true
            }),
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
        assert_eq!(calls.get(), 0, "acción fuera de máscara no se despacha");
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert_eq!(guard.fake().borrow().hides, 1);
    }

    #[test]
    fn native_dismiss_pump_cleans_handles_and_watcher_without_editing() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let watcher = state.borrow().watcher().expect("watcher");
        let calls = Rc::new(Cell::new(0_u32));
        let key_calls = Rc::clone(&calls);
        tree.set_on_key(
            owner,
            Box::new(move |_tree: &mut WidgetTree, _info: &KeyInfo| {
                key_calls.set(key_calls.get() + 1);
                true
            }),
        );

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(calls.get(), 0, "dismiss no edita/despacha");
        assert!(!tree.contains(handles.start));
        assert!(!tree.contains(handles.end));
        assert!(!tree.contains(watcher));
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert_eq!(guard.fake().borrow().hides, 1);
    }

    /// Drag Android: un `Dismiss` del token vigente causado por tocar la caja
    /// táctil del extremo final cierra SOLO la sesión nativa. Conserva owner,
    /// watcher, las CUATRO áreas táctiles, flags y `active`; oculta el
    /// presenter una vez para no dejarlo `Busy` y NO hace re-show durante el
    /// gesto (tampoco la reapertura acotada por serial).
    #[test]
    fn drag_dismiss_on_touch_end_keeps_gesture_and_hides_without_reshow() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_end = handles.touch_end.expect("pad final");
        let watcher = state.borrow().watcher().expect("watcher");
        let shows_before = guard.fake().borrow().shows.len();
        let hides_before = guard.fake().borrow().hides;

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(31),
            Some(touch_end)
        ));

        let fake = guard.fake();
        assert_eq!(
            fake.borrow().shows.len(),
            shows_before,
            "el drag no reabre por sí solo"
        );
        assert_eq!(
            fake.borrow().hides,
            hides_before + 1,
            "hide una vez para liberar el presenter"
        );
        drop(fake);

        let selection = state.borrow();
        assert!(selection.is_active(), "el gesto sigue vivo para el Ended");
        assert_eq!(selection.owner(), Some(owner));
        assert_eq!(selection.handles(), Some(handles), "pareja intacta");
        assert!(
            selection.native_token().is_none(),
            "solo la sesión nativa se cierra"
        );
        assert_eq!(selection.menu_flags(), (true, true));
        assert_eq!(
            selection.last_reopened_long_press, None,
            "el drag no consume el reintento por serial"
        );
        drop(selection);

        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(
            tree.contains(handles.touch_start.expect("pad inicial")),
            "pad inicial conservado"
        );
        assert!(tree.contains(touch_end), "pad final conservado");
        assert!(tree.contains(watcher), "watcher de liveness conservado");
        assert_eq!(tree.post_layout_hook_count(), 1);
        assert_eq!(
            active_route_token(),
            Some(token),
            "la ruta se conserva hasta resolver el cierre de captura"
        );
        assert_eq!(
            state
                .borrow()
                .pending_touch_reopen
                .map(|pending| pending.widget),
            Some(touch_end),
            "pending correlacionado con el pad tocado"
        );
    }

    /// Igual que el caso del pad, pero el `Dismiss` nace al tocar un CÍRCULO
    /// visual (extremo inicial). Mismo contrato: hide una vez, sin re-show y
    /// conservando gesto/tiradores/flags/`active`.
    #[test]
    fn drag_dismiss_on_circle_keeps_gesture_and_hides_without_reshow() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let watcher = state.borrow().watcher().expect("watcher");
        let shows_before = guard.fake().borrow().shows.len();
        let hides_before = guard.fake().borrow().hides;

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(32),
            Some(handles.start)
        ));

        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before,
            "sin show durante el drag"
        );
        assert_eq!(guard.fake().borrow().hides, hides_before + 1);

        let selection = state.borrow();
        assert!(selection.is_active());
        assert_eq!(selection.owner(), Some(owner));
        assert_eq!(selection.handles(), Some(handles));
        assert!(selection.native_token().is_none());
        assert_eq!(selection.menu_flags(), (true, true));
        drop(selection);

        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(tree.contains(handles.touch_start.expect("pad inicial")));
        assert!(tree.contains(handles.touch_end.expect("pad final")));
        assert!(tree.contains(watcher));
        assert_eq!(tree.post_layout_hook_count(), 1);
        assert_eq!(
            active_route_token(),
            Some(token),
            "la ruta se conserva hasta resolver el cierre de captura"
        );
        assert_eq!(
            state
                .borrow()
                .pending_touch_reopen
                .map(|pending| pending.widget),
            Some(handles.start),
            "pending correlacionado con el círculo tocado"
        );
    }

    /// Sin target de drag, o con un target que NO pertenece a los handles, el
    /// `Dismiss` conserva el teardown actual: cierra gesto/UI y oculta el
    /// presenter (sin tocar widgets ajenos).
    #[test]
    fn dismiss_without_drag_target_or_foreign_target_keeps_teardown() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));

        // Caso 1: sin target (Back/toque fuera) ⇒ teardown completo.
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let watcher = state.borrow().watcher().expect("watcher");
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(&mut tree, None, None));
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert!(state.borrow().handles().is_none());
        assert!(
            state.borrow().pending_touch_reopen.is_none(),
            "un dismiss normal no deja pending de drag"
        );
        assert!(!tree.contains(handles.start));
        assert!(!tree.contains(handles.end));
        assert!(!tree.contains(handles.touch_start.expect("pad inicial")));
        assert!(!tree.contains(handles.touch_end.expect("pad final")));
        assert!(!tree.contains(watcher));
        assert!(active_route_token().is_none());
        assert_eq!(guard.fake().borrow().hides, 1);

        // Caso 2: target ajeno (otro widget del árbol) ⇒ teardown completo.
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let hides_before = guard.fake().borrow().hides;
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            None,
            Some(other)
        ));
        assert!(!state.borrow().is_active());
        assert!(state.borrow().handles().is_none());
        assert!(
            state.borrow().pending_touch_reopen.is_none(),
            "un target ajeno no crea pending de drag"
        );
        assert!(!tree.contains(handles.start));
        assert!(tree.contains(other), "el target ajeno no se toca");
        assert!(active_route_token().is_none());
        assert_eq!(guard.fake().borrow().hides, hides_before + 1);
    }

    /// Tras el drag-dismiss, el `Ended` puede reabrir con el mismo owner/flags:
    /// el hide previo liberó la sesión nativa, así que el show posterior no
    /// responde `Busy` y registra un token nuevo conservando los tiradores.
    #[test]
    fn drag_dismiss_releases_presenter_for_drag_end_reopen() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_start = handles.touch_start.expect("pad inicial");
        let shows_before = guard.fake().borrow().shows.len();

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(34),
            Some(touch_start)
        ));
        assert_eq!(guard.fake().borrow().hides, 1);
        assert_eq!(guard.fake().borrow().shows.len(), shows_before);
        assert!(state.borrow().is_active());

        // Drag Ended: el consumidor reabre el menú nativo con el mismo owner.
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options_preserving_ime(SelectionMenuRect::point([2.0, 3.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(new_token) = outcome else {
            panic!("el Ended reabre la sesión nativa, no Busy");
        };
        assert_ne!(new_token, token, "token nuevo para la nueva sesión");
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before + 1,
            "exactamente un show al reabrir"
        );
        assert_eq!(
            guard.fake().borrow().hides,
            1,
            "el re-show no requiere un hide extra"
        );

        let selection = state.borrow();
        assert!(selection.is_active());
        assert_eq!(selection.owner(), Some(owner));
        assert_eq!(selection.native_token(), Some(new_token));
        assert_eq!(selection.handles(), Some(handles));
        assert!(selection.watcher().is_some());
        assert!(selection.menu().is_none(), "ruta nativa, sin menú engine");
        assert_eq!(selection.menu_flags(), (true, true));
        drop(selection);
        assert_eq!(active_route_token(), Some(new_token));
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(tree.contains(touch_start));
        assert!(tree.contains(handles.touch_end.expect("pad final")));
        assert_eq!(tree.post_layout_hook_count(), 1);
    }

    /// End-before-Dismiss: el cierre de captura llega al mismo poll que el
    /// `Dismiss`, sin `drag_target`. El cierre sobre un pad propio se clasifica
    /// como tap, crea el pending y reabre en el MISMO poll; nunca `detach_all`.
    #[test]
    fn drag_dismiss_end_before_event_without_drag_target_reopens_same_poll() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_end = handles.touch_end.expect("pad final");
        let shows_before = guard.fake().borrow().shows.len();

        let end = capture_end(48, touch_end, false);
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(48),
            None,
            Some(end)
        ));

        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before + 1,
            "el tap propio reabre en el mismo poll"
        );
        let new_token = state.borrow().native_token().expect("sesión reabierta");
        assert_ne!(new_token, token, "token nuevo");
        let selection = state.borrow();
        assert!(selection.is_active(), "el gesto NO se desmonta");
        assert_eq!(selection.owner(), Some(owner));
        assert_eq!(selection.handles(), Some(handles), "handles vivos");
        assert!(selection.pending_touch_reopen.is_none());
        drop(selection);
        assert_eq!(active_route_token(), Some(new_token), "ruta re-registrada");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(tree.contains(touch_end));
        assert_eq!(tree.post_layout_hook_count(), 1);
    }

    /// Tap sin slop sobre un pad tras `DismissForDrag`: el `touch_capture_end`
    /// con `started = false` reabre la sesión nativa UNA vez con token nuevo,
    /// conservando owner/tiradores/watcher/flags/`active` y re-registrando ruta
    /// y `native`. La misma señal repetida no vuelve a reabrir.
    #[test]
    fn drag_dismiss_tap_capture_end_reopens_once_with_new_token() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_end = handles.touch_end.expect("pad final");
        let watcher = state.borrow().watcher().expect("watcher");
        let shows_before = guard.fake().borrow().shows.len();

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(41),
            Some(touch_end)
        ));
        assert_eq!(active_route_token(), Some(token), "ruta conservada");
        assert!(state.borrow().pending_touch_reopen.is_some());
        let hides_after_dismiss = guard.fake().borrow().hides;

        let end = capture_end(41, touch_end, false);
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(41),
            None,
            Some(end)
        ));

        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before + 1,
            "exactamente un show al reabrir"
        );
        assert!(
            guard.fake().borrow().hides > hides_after_dismiss,
            "hide idempotente antes del show"
        );
        let new_token = guard
            .fake()
            .borrow()
            .shows
            .last()
            .expect("show de reapertura")
            .token;
        assert_ne!(new_token, token, "token NUEVO");

        let selection = state.borrow();
        assert!(selection.is_active(), "gesto vivo");
        assert_eq!(selection.owner(), Some(owner));
        assert_eq!(selection.native_token(), Some(new_token));
        assert_eq!(selection.menu_flags(), (true, true));
        assert_eq!(selection.handles(), Some(handles), "pareja intacta");
        assert!(selection.pending_touch_reopen.is_none());
        drop(selection);
        assert_eq!(active_route_token(), Some(new_token), "ruta re-registrada");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(tree.contains(touch_end));
        assert!(tree.contains(watcher));
        assert_eq!(tree.post_layout_hook_count(), 1);

        // La misma señal ya no reabre otra vez.
        assert!(!poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(41),
            None,
            Some(end)
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before + 1,
            "una sola reapertura"
        );
        assert_eq!(state.borrow().native_token(), Some(new_token));
    }

    /// Segundo dedo/cancelación sin slop: la política es reabrir (no dejar el
    /// menú oculto de forma permanente); `cancelled` con `started = false` usa
    /// la misma rama que un `Ended` sin slop.
    #[test]
    fn drag_dismiss_cancel_without_slop_reopens_instead_of_staying_hidden() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_start = handles.touch_start.expect("pad inicial");
        let shows_before = guard.fake().borrow().shows.len();

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(42),
            Some(touch_start)
        ));

        let end = capture_cancelled(42, touch_start);
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(42),
            None,
            Some(end)
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before + 1,
            "cancelled sin slop reabre una vez"
        );
        assert!(
            state.borrow().native_token().is_some(),
            "la sesión no queda oculta permanentemente"
        );
        assert!(active_route_token().is_some(), "ruta viva");
        assert!(state.borrow().is_active());
        assert!(state.borrow().handles().is_some());
    }

    /// Drag real (`started = true`): el pump NO reabre para no duplicar el
    /// show; libera pending/ruta oculta y el handler `Ended` sigue siendo el
    /// dueño de la reapertura.
    #[test]
    fn drag_dismiss_started_capture_leaves_reopen_to_handler_ended() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_start = handles.touch_start.expect("pad inicial");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(43),
            Some(touch_start)
        ));
        let shows_after_dismiss = guard.fake().borrow().shows.len();

        let end = capture_end(43, touch_start, true);
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(43),
            None,
            Some(end)
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_dismiss,
            "el pump no duplica el show de un drag real"
        );
        assert!(state.borrow().pending_touch_reopen.is_none());
        assert!(state.borrow().is_active(), "el gesto sigue para el handler");
        assert!(state.borrow().native_token().is_none());
        assert_eq!(active_route_token(), None, "ruta oculta liberada");
        assert!(tree.contains(handles.start) && tree.contains(handles.end));

        // `Ended` del handler: reabre con token nuevo, un solo show.
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options_preserving_ime(SelectionMenuRect::point([3.0, 4.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(new_token) = outcome else {
            panic!("el handler Ended reabre la sesión nativa");
        };
        assert_ne!(new_token, token);
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_dismiss + 1,
            "el handler Ended es el dueño del único re-show"
        );
        assert_eq!(state.borrow().native_token(), Some(new_token));
        assert_eq!(active_route_token(), Some(new_token));
    }

    /// Cancelación real DESPUÉS del slop (`started = true, cancelled = true`):
    /// el handler `Cancelled` no reabre, así que el pump reabre la selección
    /// restaurada UNA vez. La misma señal repetida no duplica el show.
    #[test]
    fn drag_dismiss_started_cancel_reopens_once() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_start = handles.touch_start.expect("pad inicial");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(49),
            Some(touch_start)
        ));
        let shows_after_dismiss = guard.fake().borrow().shows.len();

        let end = capture_cancelled_started(49, touch_start);
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(49),
            None,
            Some(end)
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_dismiss + 1,
            "la cancelación tras slop reabre una vez"
        );
        let new_token = state.borrow().native_token().expect("sesión reabierta");
        assert_ne!(new_token, token, "token nuevo");
        let selection = state.borrow();
        assert!(selection.is_active());
        assert_eq!(selection.handles(), Some(handles));
        assert!(selection.pending_touch_reopen.is_none());
        drop(selection);
        assert_eq!(active_route_token(), Some(new_token));

        // La misma señal no vuelve a reabrir.
        assert!(!poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(49),
            None,
            Some(end)
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_dismiss + 1,
            "una sola reapertura"
        );
        assert_eq!(state.borrow().native_token(), Some(new_token));
    }

    /// Correlación estricta: un cierre de OTRO widget/gesto o un tirador ya
    /// muerto hacen teardown fail-closed; no se reabre ni se tocan widgets
    /// ajenos.
    #[test]
    fn drag_dismiss_capture_mismatch_or_dead_target_tears_down() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));

        // Mismatch: el cierre pertenece a un widget ajeno.
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_end = handles.touch_end.expect("pad final");
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(44),
            Some(touch_end)
        ));
        let end = capture_end(44, other, false);
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(44),
            None,
            Some(end)
        ));
        assert!(!state.borrow().is_active(), "mismatch desmonta el gesto");
        assert!(state.borrow().pending_touch_reopen.is_none());
        assert!(state.borrow().handles().is_none());
        assert!(!tree.contains(handles.start) && !tree.contains(handles.end));
        assert!(!tree.contains(handles.touch_start.expect("pad inicial")));
        assert!(!tree.contains(touch_end));
        assert_eq!(active_route_token(), None);
        assert!(tree.contains(other), "widget ajeno intacto");

        // Widget tocado muerto: teardown aunque el cierre tenga el mismo id.
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_end = handles.touch_end.expect("pad final");
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(45),
            Some(touch_end)
        ));
        tree.remove(touch_end);
        let end = capture_end(45, touch_end, false);
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(45),
            None,
            Some(end)
        ));
        assert!(!state.borrow().is_active(), "widget muerto desmonta");
        assert!(state.borrow().pending_touch_reopen.is_none());
        assert_eq!(active_route_token(), None);
        assert!(!tree.contains(handles.start));
    }

    /// Mientras el dedo siga abajo sobre el mismo widget y no haya cierre de
    /// captura, el pending espera: conserva ruta, sesión oculta y tiradores sin
    /// reabrir ni hacer teardown.
    #[test]
    fn drag_dismiss_keeps_route_and_pending_while_finger_is_down() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_start = handles.touch_start.expect("pad inicial");
        let shows_before = guard.fake().borrow().shows.len();

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(46),
            Some(touch_start)
        ));
        let hides_after_dismiss = guard.fake().borrow().hides;

        for _ in 0..3 {
            assert!(!poll_platform_selection_menu_with_capture(
                &mut tree,
                Some(46),
                Some(touch_start),
                None
            ));
        }
        assert_eq!(guard.fake().borrow().shows.len(), shows_before);
        assert_eq!(guard.fake().borrow().hides, hides_after_dismiss);
        assert_eq!(
            active_route_token(),
            Some(token),
            "ruta conservada mientras el dedo está abajo"
        );
        let selection = state.borrow();
        assert!(selection.is_active());
        assert!(selection.native_token().is_none());
        assert_eq!(
            selection.pending_touch_reopen.map(|pending| pending.widget),
            Some(touch_start)
        );
        drop(selection);
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert!(tree.contains(touch_start));
    }

    /// Capture-aware: con pending y sin target ni cierre de captura el pump NO
    /// infiere que el dedo se levantó; espera. Un cierre correlacionado
    /// posterior sí reabre UNA vez.
    #[test]
    fn capture_aware_pending_without_signal_waits_until_matching_end() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_start = handles.touch_start.expect("pad inicial");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(50),
            Some(touch_start),
            None
        ));
        let shows_after_dismiss = guard.fake().borrow().shows.len();
        let hides_after_dismiss = guard.fake().borrow().hides;
        assert!(state.borrow().pending_touch_reopen.is_some());

        for _ in 0..3 {
            assert!(!poll_platform_selection_menu_with_capture(
                &mut tree,
                Some(50),
                None,
                None
            ));
        }
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_dismiss,
            "sin señal positiva no se reabre por inferencia"
        );
        assert_eq!(guard.fake().borrow().hides, hides_after_dismiss);
        assert_eq!(active_route_token(), Some(token), "ruta conservada");
        assert!(state.borrow().pending_touch_reopen.is_some());

        let end = capture_end(50, touch_start, false);
        assert!(poll_platform_selection_menu_with_capture(
            &mut tree,
            Some(50),
            None,
            Some(end)
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_dismiss + 1,
            "el cierre correlacionado reabre una vez"
        );
        let new_token = state.borrow().native_token().expect("sesión reabierta");
        assert_ne!(new_token, token);
        assert!(state.borrow().pending_touch_reopen.is_none());
        assert_eq!(active_route_token(), Some(new_token));
    }

    /// Wrapper legacy: sin señal de captura conserva la reapertura histórica de
    /// un pending cuando el dedo ya no reporta target.
    #[test]
    fn legacy_for_drag_without_capture_reopens_pending() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) =
            open_reopenable_native_with_touch_targets(&mut tree, root, owner, &state);
        let touch_start = handles.touch_start.expect("pad inicial");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(51),
            Some(touch_start)
        ));
        let shows_after_dismiss = guard.fake().borrow().shows.len();
        assert!(state.borrow().pending_touch_reopen.is_some());

        assert!(poll_platform_selection_menu_for_drag(
            &mut tree,
            Some(51),
            None
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_dismiss + 1,
            "el wrapper legacy mantiene la reapertura histórica"
        );
        let new_token = state.borrow().native_token().expect("sesión reabierta");
        assert_ne!(new_token, token);
        assert!(state.borrow().pending_touch_reopen.is_none());
        assert_eq!(active_route_token(), Some(new_token));
    }

    /// Reapertura por serial (Dismiss espontáneo): el pump oculta el presenter
    /// ANTES del `show`. Un fake stateful que responde `Busy` mientras su
    /// sesión no fue ocultada demuestra que sin ese hide la reapertura
    /// fallaría.
    #[test]
    fn serial_reopen_hides_before_show_against_stateful_presenter() {
        let guard = install_fake_stateful(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) = open_reopenable_native(&mut tree, root, owner, &state);
        let shows_before = guard.fake().borrow().shows.len();
        assert!(
            guard.fake().borrow().visible,
            "el fake stateful tiene una sesión visible"
        );

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_serial(
            &mut tree,
            Some(47)
        ));

        let fake = guard.fake();
        assert_eq!(
            fake.borrow().shows.len(),
            shows_before + 1,
            "re-show tras el hide"
        );
        assert_eq!(
            fake.borrow().busy_shows,
            0,
            "el hide previo evita el Busy real"
        );
        assert_eq!(fake.borrow().hides, 1, "hide antes del show");
        drop(fake);

        let new_token = state.borrow().native_token().expect("sesión reabierta");
        assert_ne!(new_token, token);
        assert_eq!(active_route_token(), Some(new_token));
        assert!(state.borrow().is_active());
        assert!(state.borrow().handles().is_some());
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
    }

    /// S-D: un `Dismiss` espontáneo con el long press aún DOWN y la ruta viva
    /// que conserva IME reabre EXACTAMENTE una vez con token nuevo, sin
    /// destruir tiradores/route; un segundo Dismiss del mismo serial hace el
    /// teardown normal y un token viejo se ignora.
    #[test]
    fn transient_dismiss_with_active_long_press_reopens_once_with_new_token() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) = open_reopenable_native(&mut tree, root, owner, &state);
        let serial = 7_u64;
        let shows_before = guard.fake().borrow().shows.len();

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_serial(
            &mut tree,
            Some(serial)
        ));

        let fake = guard.fake();
        assert_eq!(
            fake.borrow().shows.len(),
            shows_before + 1,
            "exactamente un show adicional"
        );
        let reopened = *fake.borrow().shows.last().expect("show de reapertura");
        assert_ne!(reopened.token, token, "token NUEVO");
        assert_eq!(reopened.owner, owner, "mismo owner");
        assert_eq!(reopened.mask, SelectionMenuMask::ALL, "misma máscara");
        assert_eq!(
            guard.fake().borrow().hides,
            1,
            "hide antes del show evita Busy"
        );

        let new_token = state.borrow().native_token().expect("sesión reabierta");
        assert_eq!(new_token, reopened.token);
        assert_eq!(active_route_token(), Some(new_token));
        assert!(state.borrow().is_active());
        assert!(state.borrow().handles().is_some());
        assert!(tree.contains(handles.start) && tree.contains(handles.end));
        assert_eq!(
            state.borrow().last_reopened_long_press,
            Some(serial),
            "serial marcado para no reintentar dos veces"
        );

        // Token viejo: ignorado aunque llegue con serial.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(!poll_platform_selection_menu_with_serial(
            &mut tree,
            Some(serial)
        ));
        assert_eq!(state.borrow().native_token(), Some(new_token));
        assert!(state.borrow().is_active());

        // Segundo Dismiss del MISMO serial: teardown, sin nuevo show.
        let shows_after_reopen = guard.fake().borrow().shows.len();
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: new_token });
        assert!(poll_platform_selection_menu_with_serial(
            &mut tree,
            Some(serial)
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_after_reopen,
            "sin loop de reaperturas"
        );
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert!(state.borrow().last_reopened_long_press.is_none());
        assert!(!tree.contains(handles.start) && !tree.contains(handles.end));
        assert!(active_route_token().is_none());
    }

    /// S-D: sin serial de gesto (Back/toque fuera sin long press) se conserva
    /// el teardown actual, aunque los flags de reapertura estén activos.
    #[test]
    fn transient_dismiss_without_gesture_serial_keeps_teardown() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) = open_reopenable_native(&mut tree, root, owner, &state);
        let shows_before = guard.fake().borrow().shows.len();

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_serial(&mut tree, None));

        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before,
            "sin gesto no hay re-show"
        );
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert!(!tree.contains(handles.start) && !tree.contains(handles.end));
        assert!(active_route_token().is_none());
        assert_eq!(guard.fake().borrow().hides, 1);
    }

    /// S-D: sin `preserve_ime` no se reabre; la selección/IME no se tocan.
    #[test]
    fn transient_dismiss_without_preserve_ime_keeps_teardown() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        // `native_options` tiene attach_handles=true pero preserve_ime=false.
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let _ = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let shows_before = guard.fake().borrow().shows.len();

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_serial(&mut tree, Some(9)));

        assert_eq!(guard.fake().borrow().shows.len(), shows_before);
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert!(active_route_token().is_none());
    }

    /// S-D: sin el flag de tiradores no se reabre (aunque preserve_ime).
    #[test]
    fn transient_dismiss_without_handles_flag_keeps_teardown() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            SelectionMenuOptions {
                rect: SelectionMenuRect::point([0.0, 0.0]),
                fallback_position: [11.0, 22.0],
                mask: SelectionMenuMask::ALL,
                attach_handles: false,
                preserve_ime: true,
            },
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let shows_before = guard.fake().borrow().shows.len();

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_serial(&mut tree, Some(9)));

        assert_eq!(guard.fake().borrow().shows.len(), shows_before);
        assert!(!state.borrow().is_active());
        assert!(active_route_token().is_none());
    }

    /// S-D: un owner muerto no se reabre; cae al fail-closed actual.
    #[test]
    fn transient_dismiss_with_dead_owner_does_not_reopen() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) = open_reopenable_native(&mut tree, root, owner, &state);
        let shows_before = guard.fake().borrow().shows.len();
        tree.remove(owner);

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_serial(
            &mut tree,
            Some(11)
        ));

        assert_eq!(guard.fake().borrow().shows.len(), shows_before);
        assert!(!state.borrow().is_active());
        assert!(active_route_token().is_none());
        assert!(!tree.contains(handles.start));
    }

    /// S-D: si el re-show falla (Unavailable), se falla cerrado al teardown
    /// actual sin abrir menú engine ni dejar ruta zombie; no reintenta.
    #[test]
    fn transient_reopen_show_failure_tears_down_without_loop() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let (token, handles) = open_reopenable_native(&mut tree, root, owner, &state);
        let shows_before = guard.fake().borrow().shows.len();
        guard
            .fake()
            .borrow_mut()
            .queued_show_modes
            .push_back(FakeShowMode::Unavailable);

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(poll_platform_selection_menu_with_serial(
            &mut tree,
            Some(13)
        ));

        // Un único intento de re-show (el que falló) y teardown completo.
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before + 1,
            "un solo intento, sin loop"
        );
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert!(state.borrow().handles().is_none());
        assert!(state.borrow().last_reopened_long_press.is_none());
        assert!(!tree.contains(handles.start) && !tree.contains(handles.end));
        assert!(active_route_token().is_none());
        assert!(guard.fake().borrow().hides >= 1);

        // Sin ruta viva, un Dismiss posterior no hace nada más.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token });
        assert!(!poll_platform_selection_menu_with_serial(
            &mut tree,
            Some(13)
        ));
        assert_eq!(
            guard.fake().borrow().shows.len(),
            shows_before + 1,
            "no queda ruta zombie ni nuevos shows"
        );
    }

    /// S-D (defensivo): si durante `presenter.show` otro flujo registra una ruta
    /// NUEVA (mismo owner, token distinto), el teardown del token VIEJO NO debe
    /// borrar el `TouchSelection`/widgets/presenter de esa ruta viva.
    ///
    /// El fake no ejecuta callbacks arbitrarios durante `show`, así que se
    /// ejercita directamente el guard del helper con una ruta nueva registrada.
    #[test]
    fn transient_teardown_preserves_new_route_same_owner() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        // Ruta vieja (la que iba a reabrirse) con sus tiradores.
        let (old_token, old_state) = install_selection_route(&tree, owner, true);
        let old_handles = old_state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        // Reentrancia: nueva ruta mismo owner con token nuevo y estado propio.
        let (new_token, new_state) = install_selection_route(&tree, owner, true);
        let new_handles = new_state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        assert_ne!(new_token, old_token, "tokens distintos por sesión");

        // Teardown del token VIEJO: debe detectar la ruta nueva y no tocarla.
        teardown_transient_route(&mut tree, old_token, &old_state);

        assert_eq!(
            active_route_token(),
            Some(new_token),
            "la ruta nueva sobrevive"
        );
        assert!(new_state.borrow().is_active(), "el gesto nuevo sigue vivo");
        assert!(new_state.borrow().handles().is_some());
        assert!(
            tree.contains(new_handles.start) && tree.contains(new_handles.end),
            "widgets de la ruta nueva intactos"
        );
        assert_eq!(
            guard.fake().borrow().hides,
            0,
            "no se oculta el presenter de la ruta nueva"
        );
        // La ruta vieja tampoco se desmonta: con ruta nueva no se toca nada.
        assert!(old_state.borrow().is_active());
        assert!(tree.contains(old_handles.start));
    }

    /// S-D (defensivo): sin ruta nueva (ausente), el teardown del token esperado
    /// sigue siendo fail-closed: desmonta estado/widgets y oculta el presenter.
    #[test]
    fn transient_teardown_without_new_route_is_fail_closed() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let (token, state) = install_selection_route(&tree, owner, true);
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        // La ruta desaparece (otro cleanup la limpió): no hay ruta nueva.
        assert!(clear_active_route_if_token(token));

        teardown_transient_route(&mut tree, token, &state);

        assert!(active_route_token().is_none(), "sin ruta viva");
        assert!(!state.borrow().is_active(), "el estado viejo se desmonta");
        assert!(state.borrow().handles().is_none());
        assert!(!tree.contains(handles.start) && !tree.contains(handles.end));
        assert_eq!(guard.fake().borrow().hides, 1, "se oculta el presenter");
    }

    #[test]
    fn native_show_failed_pump_opens_engine_fallback_once_and_preserves_flags() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let options = SelectionMenuOptions {
            rect: SelectionMenuRect::point([0.0, 0.0]),
            fallback_position: [11.0, 22.0],
            mask: SelectionMenuMask::ALL,
            attach_handles: false,
            preserve_ime: true,
        };
        let outcome = open_menu_with_context(&mut tree, &state, owner, options, noop_handler());
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(poll_platform_selection_menu(&mut tree));
        let menu = state
            .borrow()
            .menu()
            .expect("fallback engine abierto una vez");
        assert!(tree.contains(menu.root));
        assert!(state.borrow().native_token().is_none());
        assert_eq!(state.borrow().menu_flags(), (false, true));
        assert!(state.borrow().handles().is_some());
        assert!(tree.contains(handles.start));
        assert_eq!(guard.fake().borrow().hides, 1);
        assert!(active_route_token().is_none());

        // El mismo token ya no pertenece a una sesión: se ignora.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(!poll_platform_selection_menu(&mut tree));
    }

    #[test]
    fn native_stale_callback_is_ignored_without_touching_current_gesture() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let stale = SelectionMenuToken(token.get().wrapping_add(999).max(1));
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Dismiss { token: stale });

        assert!(!poll_platform_selection_menu(&mut tree));
        assert!(state.borrow().is_active(), "el gesto actual no se toca");
        assert_eq!(state.borrow().native_token(), Some(token));
    }

    #[test]
    fn native_owner_removed_pump_cleans_session_without_dispatch() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let calls = Rc::new(Cell::new(0_u32));
        let key_calls = Rc::clone(&calls);
        tree.set_on_key(
            owner,
            Box::new(move |_tree: &mut WidgetTree, _info: &KeyInfo| {
                key_calls.set(key_calls.get() + 1);
                true
            }),
        );
        tree.remove(owner);

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Paste,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(calls.get(), 0, "owner muerto ⇒ sin dispatch");
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert!(state.borrow().handles().is_none());
        assert!(!tree.contains(handles.start));
        assert_eq!(guard.fake().borrow().hides, 1);
    }

    #[test]
    fn presenter_install_guard_only_removes_its_own_identity() {
        let first = install_fake(FakeShowMode::Echo);
        let first_id = first.id().expect("primer presenter instalado");
        assert!(selection_menu_presenter_installed());

        let second = install_fake(FakeShowMode::Echo);
        let second_id = second.id().expect("segundo presenter instalado");
        assert_ne!(first_id, second_id);

        drop(first);
        assert!(
            selection_menu_presenter_installed(),
            "dropear el guard viejo no debe retirar el presenter nuevo"
        );
        let mut tree = WidgetTree::new();
        assert!(!remove_selection_menu_presenter(&mut tree, first_id));
        assert!(remove_selection_menu_presenter(&mut tree, second_id));
        assert!(!selection_menu_presenter_installed());
        drop(second);
    }

    #[test]
    fn install_replace_and_shutdown_clean_live_session_and_allow_new_begin() {
        let (mut tree, root, owner) = fixture();
        let _first = install_fake_on(&mut tree, FakeShowMode::Echo);
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::NativeShown(_)));
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        assert!(state.borrow().is_active());
        assert!(tree.contains(handles.start));

        // Reemplazo del presenter con sesión viva: limpia estado/ruta.
        let _second = install_fake_on(&mut tree, FakeShowMode::Echo);
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert!(state.borrow().handles().is_none());
        assert!(!tree.contains(handles.start));
        assert!(active_route_token().is_none());
        assert!(
            state.borrow_mut().begin(owner),
            "begin posible tras cleanup"
        );

        // Shutdown con una nueva sesión viva también limpia.
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::NativeShown(_)));
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        assert!(shutdown_selection_menu_presenter(&mut tree));
        assert!(!state.borrow().is_active());
        assert!(state.borrow().handles().is_none());
        assert!(!tree.contains(handles.start));
        assert!(active_route_token().is_none());
        assert!(!selection_menu_presenter_installed());
        assert!(
            state.borrow_mut().begin(owner),
            "begin posible tras shutdown"
        );
    }

    #[test]
    fn reentrant_presenter_shutdown_does_not_panic_or_break_show() {
        let guard = install_fake(FakeShowMode::ReentrantShutdown);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::NativeShown(_)));
        assert!(selection_menu_presenter_installed());
        assert_eq!(guard.fake().borrow().shows.len(), 1);
    }

    #[test]
    fn busy_in_other_editor_does_not_touch_route_a() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree_a, _root_a, owner_a) = fixture();
        let state_a = Rc::new(RefCell::new(TouchSelection::new()));
        let calls = Rc::new(Cell::new(0_u32));
        let dispatch_a = {
            let calls = Rc::clone(&calls);
            action_handler(move |_tree: &mut WidgetTree, _action: SelectionAction| {
                calls.set(calls.get() + 1);
            })
        };
        let outcome = open_menu_with_context(
            &mut tree_a,
            &state_a,
            owner_a,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            dispatch_a,
        );
        let SelectionMenuOutcome::NativeShown(token_a) = outcome else {
            panic!("A debía mostrarse");
        };

        let (mut tree_b, _root_b, owner_b) = fixture();
        let state_b = Rc::new(RefCell::new(TouchSelection::new()));
        guard
            .fake()
            .borrow_mut()
            .queued_show_modes
            .push_back(FakeShowMode::Busy);
        let outcome_b = open_menu_with_context(
            &mut tree_b,
            &state_b,
            owner_b,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome_b, SelectionMenuOutcome::NativeBusy));
        assert_eq!(guard.fake().borrow().hides, 0, "B no oculta A");
        assert_eq!(active_route_token(), Some(token_a));
        assert_eq!(state_a.borrow().native_token(), Some(token_a));
        assert!(state_a.borrow().is_active());
        assert!(state_b.borrow().is_active(), "B conserva su gesto local");

        // El evento de A sigue siendo despachable y limpia A.
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token: token_a,
                action: SelectionAction::Copy,
            });
        assert!(poll_platform_selection_menu(&mut tree_a));
        assert_eq!(calls.get(), 1);
        assert!(!state_a.borrow().is_active());
        assert!(active_route_token().is_none());
        assert_eq!(guard.fake().borrow().hides, 1);
        assert!(state_b.borrow().is_active(), "B nunca se tocó");
    }

    #[test]
    fn unavailable_or_foreign_token_in_b_does_not_touch_route_a() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree_a, _root_a, owner_a) = fixture();
        let state_a = Rc::new(RefCell::new(TouchSelection::new()));
        let calls = Rc::new(Cell::new(0_u32));
        let dispatch_a = {
            let calls = Rc::clone(&calls);
            action_handler(move |_tree: &mut WidgetTree, _action: SelectionAction| {
                calls.set(calls.get() + 1);
            })
        };
        let outcome = open_menu_with_context(
            &mut tree_a,
            &state_a,
            owner_a,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            dispatch_a,
        );
        let SelectionMenuOutcome::NativeShown(token_a) = outcome else {
            panic!("A debía mostrarse");
        };

        let (mut tree_b, _root_b, owner_b) = fixture();
        let state_b = Rc::new(RefCell::new(TouchSelection::new()));
        guard
            .fake()
            .borrow_mut()
            .queued_show_modes
            .push_back(FakeShowMode::Unavailable);
        let outcome_b = open_menu_with_context(
            &mut tree_b,
            &state_b,
            owner_b,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome_b, SelectionMenuOutcome::EngineMenu(_)));
        assert_eq!(guard.fake().borrow().hides, 0, "B no oculta A");
        assert_eq!(active_route_token(), Some(token_a));
        assert_eq!(state_a.borrow().native_token(), Some(token_a));

        let (mut tree_c, _root_c, owner_c) = fixture();
        let state_c = Rc::new(RefCell::new(TouchSelection::new()));
        guard
            .fake()
            .borrow_mut()
            .queued_show_modes
            .push_back(FakeShowMode::WrongToken);
        let outcome_c = open_menu_with_context(
            &mut tree_c,
            &state_c,
            owner_c,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome_c, SelectionMenuOutcome::EngineMenu(_)));
        assert_eq!(guard.fake().borrow().hides, 0, "token ajeno no oculta A");
        assert_eq!(active_route_token(), Some(token_a));
        assert_eq!(state_a.borrow().native_token(), Some(token_a));

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token: token_a,
                action: SelectionAction::Copy,
            });
        assert!(poll_platform_selection_menu(&mut tree_a));
        assert_eq!(calls.get(), 1);
        assert_eq!(guard.fake().borrow().hides, 1);
    }

    #[test]
    fn tree_instance_ids_are_distinct_and_foreign_event_is_discarded() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree_a, _root_a, owner_a) = fixture();
        let (mut tree_b, _root_b, _owner_b) = fixture();
        assert_ne!(tree_a.instance_id(), tree_b.instance_id());

        let state_a = Rc::new(RefCell::new(TouchSelection::new()));
        let calls = Rc::new(Cell::new(0_u32));
        let dispatch_a = {
            let calls = Rc::clone(&calls);
            action_handler(move |_tree: &mut WidgetTree, _action: SelectionAction| {
                calls.set(calls.get() + 1);
            })
        };
        let outcome = open_menu_with_context(
            &mut tree_a,
            &state_a,
            owner_a,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            dispatch_a,
        );
        let SelectionMenuOutcome::NativeShown(token_a) = outcome else {
            panic!("A debía mostrarse");
        };

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token: token_a,
                action: SelectionAction::Copy,
            });
        assert!(
            !poll_platform_selection_menu(&mut tree_b),
            "evento de A en B se descarta"
        );
        assert_eq!(calls.get(), 0);
        assert_eq!(guard.fake().borrow().hides, 0);
        assert!(state_a.borrow().is_active(), "A sigue viva para cleanup");
        assert_eq!(active_route_token(), Some(token_a));

        // B NO consumió el evento: A lo bombea/aplica después.
        assert!(poll_platform_selection_menu(&mut tree_a));
        assert_eq!(calls.get(), 1);
        assert!(!state_a.borrow().is_active());
    }

    #[test]
    fn show_failed_fallback_builds_only_masked_actions() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let options = SelectionMenuOptions {
            rect: SelectionMenuRect::point([0.0, 0.0]),
            fallback_position: [11.0, 22.0],
            mask: SelectionMenuMask::from_bits(
                SelectionMenuMask::COPY | SelectionMenuMask::SELECT_ALL,
            ),
            attach_handles: true,
            preserve_ime: false,
        };
        let outcome = open_menu_with_context(&mut tree, &state, owner, options, noop_handler());
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(poll_platform_selection_menu(&mut tree));
        let menu = state.borrow().menu().expect("fallback engine");
        let labels: Vec<String> = tree
            .children(menu.root)
            .iter()
            .map(|item| item_label(&tree, *item))
            .collect();
        assert_eq!(
            labels,
            vec!["Copiar".to_string(), "Seleccionar todo".to_string()]
        );
        assert_eq!(tree.children(menu.root).len(), 2);
        assert!(menu.items[0].is_some(), "Copy presente");
        assert!(menu.items[1].is_none(), "Cut ausente");
        assert!(menu.items[2].is_none(), "Paste ausente");
        assert!(menu.items[3].is_some(), "SelectAll presente");
    }

    #[test]
    fn show_failed_with_dead_owner_cleans_once_without_fallback() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        tree.remove(owner);

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::ShowFailed { token });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(guard.fake().borrow().hides, 1);
        assert!(!state.borrow().is_active());
        assert!(state.borrow().native_token().is_none());
        assert!(state.borrow().handles().is_none());
        assert!(state.borrow().menu().is_none());
        assert!(!tree.contains(handles.start));
        assert!(active_route_token().is_none());
    }

    #[test]
    fn preserve_ime_action_pump_restores_off_and_on_exactly() {
        let guard = install_fake(FakeShowMode::Echo);
        for (action, ime_on) in [
            (SelectionAction::Copy, false),
            (SelectionAction::Cut, true),
            (SelectionAction::SelectAll, false),
            (SelectionAction::SelectAll, true),
        ] {
            let (mut tree, _root, owner) = fixture();
            let state = Rc::new(RefCell::new(TouchSelection::new()));
            let calls = Rc::new(Cell::new(0_u32));
            let dispatch = {
                let calls = Rc::clone(&calls);
                action_handler(move |_tree: &mut WidgetTree, got: SelectionAction| {
                    assert_eq!(got, action);
                    calls.set(calls.get() + 1);
                })
            };
            let options = SelectionMenuOptions {
                rect: SelectionMenuRect::point([0.0, 0.0]),
                fallback_position: [0.0, 0.0],
                mask: SelectionMenuMask::ALL,
                attach_handles: false,
                preserve_ime: true,
            };
            let outcome = open_menu_with_context(&mut tree, &state, owner, options, dispatch);
            let SelectionMenuOutcome::NativeShown(token) = outcome else {
                panic!("sesión nativa");
            };
            if ime_on {
                tree.set_ime_active(owner, true);
            }
            guard
                .fake()
                .borrow_mut()
                .events
                .push_back(SelectionMenuEvent::Action { token, action });
            assert!(poll_platform_selection_menu(&mut tree));
            assert_eq!(calls.get(), 1);
            assert_eq!(
                tree.ime_active(),
                if ime_on { Some(owner) } else { None },
                "preserve_ime exacto para {action:?}"
            );
        }
    }
    #[test]
    fn cancel_active_selection_route_is_tree_scoped_and_idempotent() {
        let _guard = install_fake(FakeShowMode::Echo);
        let (mut tree_a, root_a, owner_a) = fixture();
        let state_a = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree_a,
            &state_a,
            owner_a,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token_a) = outcome else {
            panic!("sesión nativa");
        };
        let handles = state_a
            .borrow_mut()
            .attach_handles(&mut tree_a, root_a)
            .expect("parent vivo");

        let (mut tree_b, _root_b, _owner_b) = fixture();
        assert!(
            !cancel_active_selection_route(&mut tree_b),
            "B no cancela la ruta de A"
        );
        assert_eq!(active_route_token(), Some(token_a));
        assert!(state_a.borrow().is_active());

        assert!(cancel_active_selection_route(&mut tree_a));
        assert!(!state_a.borrow().is_active());
        assert!(state_a.borrow().handles().is_none());
        assert!(!tree_a.contains(handles.start));
        assert!(active_route_token().is_none());
        assert!(!cancel_active_selection_route(&mut tree_a), "idempotente");
    }

    #[test]
    fn remove_old_presenter_id_does_not_touch_live_session() {
        let (mut tree, root, owner) = fixture();
        let first = install_fake_on(&mut tree, FakeShowMode::Echo);
        let old_id = first.id().expect("primer presenter");
        let second = install_fake_on(&mut tree, FakeShowMode::Echo);
        let current_id = second.id().expect("segundo presenter");

        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let calls = Rc::new(Cell::new(0_u32));
        let dispatch = {
            let calls = Rc::clone(&calls);
            action_handler(move |_tree: &mut WidgetTree, _action: SelectionAction| {
                calls.set(calls.get() + 1);
            })
        };
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            dispatch,
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        let handles = state
            .borrow_mut()
            .attach_handles(&mut tree, root)
            .expect("parent vivo");
        let hides_before = second.fake().borrow().hides;

        assert!(!remove_selection_menu_presenter(&mut tree, old_id));
        assert_eq!(second.fake().borrow().hides, hides_before);
        assert_eq!(active_route_token(), Some(token));
        assert_eq!(state.borrow().native_token(), Some(token));
        assert!(state.borrow().is_active());
        assert!(tree.contains(handles.start) && tree.contains(handles.end));

        second
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Copy,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert_eq!(calls.get(), 1);
        assert!(!state.borrow().is_active());
        assert!(remove_selection_menu_presenter(&mut tree, current_id));
    }

    #[test]
    fn install_remove_shutdown_on_foreign_tree_are_fail_closed() {
        let (mut tree_a, root_a, owner_a) = fixture();
        let first = install_fake_on(&mut tree_a, FakeShowMode::Echo);
        let current_id = first.id().expect("presenter A");
        let state_a = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree_a,
            &state_a,
            owner_a,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token_a) = outcome else {
            panic!("A debía mostrarse");
        };
        let handles = state_a
            .borrow_mut()
            .attach_handles(&mut tree_a, root_a)
            .expect("parent vivo");

        let (mut tree_b, _root_b, _owner_b) = fixture();
        let foreign = install_fake_on(&mut tree_b, FakeShowMode::Echo);
        assert!(foreign.id().is_none(), "install en árbol ajeno no instala");
        assert_eq!(active_route_token(), Some(token_a));
        assert!(state_a.borrow().is_active());
        assert!(tree_a.contains(handles.start));

        assert!(!remove_selection_menu_presenter(&mut tree_b, current_id));
        assert_eq!(active_route_token(), Some(token_a));
        assert!(state_a.borrow().is_active());
        assert!(tree_a.contains(handles.start));

        assert!(!shutdown_selection_menu_presenter(&mut tree_b));
        assert_eq!(active_route_token(), Some(token_a));
        assert!(state_a.borrow().is_active());
        assert!(tree_a.contains(handles.start));
    }

    #[test]
    fn selection_route_active_requires_active_state_in_same_tree() {
        let (tree, _root, owner) = fixture();
        let (token, state) = install_selection_route(&tree, owner, true);
        assert!(
            selection_route_active(&tree),
            "ruta activa + owner vivo => selección en curso"
        );

        // Estado muerto: la ruta queda huérfana y no hay selección que conservar.
        drop(state);
        assert!(
            !selection_route_active(&tree),
            "estado muerto => false (sin pánico)"
        );
        clear_active_route_if_token(token);
        assert!(!selection_route_active(&tree), "sin ruta => false");

        let (inactive_tree, _root, owner) = fixture();
        let (inactive_token, _state) = install_selection_route(&inactive_tree, owner, false);
        assert!(
            !selection_route_active(&inactive_tree),
            "ruta registrada pero TouchSelection inactivo => false"
        );
        clear_active_route_if_token(inactive_token);
    }

    #[test]
    fn selection_route_active_rejects_foreign_tree_and_dead_owner() {
        let (mut tree, _root, owner) = fixture();
        let (foreign_tree, _foreign_root, _foreign_owner) = fixture();
        let (token, state) = install_selection_route(&tree, owner, true);
        assert!(selection_route_active(&tree));
        assert!(
            !selection_route_active(&foreign_tree),
            "la ruta de otro árbol no cuenta como selección de este"
        );

        tree.remove(owner);
        assert!(
            !selection_route_active(&tree),
            "owner muerto => false aunque el estado siga activo"
        );
        assert!(state.borrow().is_active(), "el helper no muta el estado");
        drop(state);
        clear_active_route_if_token(token);
    }

    #[test]
    fn selection_route_active_is_conservative_when_state_is_borrowed() {
        let (tree, _root, owner) = fixture();
        let (token, state) = install_selection_route(&tree, owner, true);
        let guard = state.borrow_mut();
        assert!(
            selection_route_active(&tree),
            "borrow reentrante: no se puede inspeccionar, se conserva la selección"
        );
        drop(guard);
        assert!(selection_route_active(&tree));
        clear_active_route_if_token(token);
    }

    /// Limpia el registro D4 entre casos del mismo hilo de test (thread-local).
    fn reset_pending_selection_gesture() {
        PENDING_SELECTION_GESTURE.with(|slot| {
            *slot.borrow_mut() = None;
        });
        PENDING_SELECTION_GESTURE_META.with(|slot| slot.set(None));
    }

    /// Estado activo con pending D0 instalado en `owner`.
    fn state_with_pending(
        owner: WidgetId,
        branch: PendingLongPressBranch,
    ) -> Rc<RefCell<TouchSelection>> {
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner), "gesto de prueba");
        state
            .borrow_mut()
            .set_pending_long_press(sample_pending(branch));
        state
    }

    #[test]
    fn selection_gesture_pending_requires_active_pending_state_in_same_tree() {
        reset_pending_selection_gesture();
        let (tree, _root, owner) = fixture();
        assert!(
            !selection_gesture_pending(&tree),
            "sin registro no hay gesto diferido"
        );

        let inactive = Rc::new(RefCell::new(TouchSelection::new()));
        inactive
            .borrow_mut()
            .set_pending_long_press(sample_pending(PendingLongPressBranch::Caret));
        register_pending_selection_gesture(&tree, owner, &inactive);
        assert!(
            !selection_gesture_pending(&tree),
            "pending sin gesto activo => false"
        );

        let state = state_with_pending(owner, PendingLongPressBranch::Word);
        register_pending_selection_gesture(&tree, owner, &state);
        assert!(
            selection_gesture_pending(&tree),
            "activo + pending en el mismo árbol => true"
        );

        // Sin pending (aunque siga activo) no hay nada diferido que proteger.
        state.borrow_mut().take_pending_long_press();
        assert!(
            !selection_gesture_pending(&tree),
            "pending consumido => false"
        );
        reset_pending_selection_gesture();
    }

    #[test]
    fn selection_gesture_pending_rejects_foreign_tree_dead_owner_and_dead_state() {
        reset_pending_selection_gesture();
        let (mut tree, _root, owner) = fixture();
        let (foreign_tree, _foreign_root, _foreign_owner) = fixture();
        let state = state_with_pending(owner, PendingLongPressBranch::Word);
        register_pending_selection_gesture(&tree, owner, &state);
        assert!(selection_gesture_pending(&tree));
        assert!(
            !selection_gesture_pending(&foreign_tree),
            "el gesto de otro árbol no cuenta"
        );

        tree.remove(owner);
        assert!(
            !selection_gesture_pending(&tree),
            "owner muerto => false aunque el estado siga activo"
        );
        assert!(state.borrow().is_active(), "la query no muta el estado");

        reset_pending_selection_gesture();
        let (tree, _root, owner) = fixture();
        let state = state_with_pending(owner, PendingLongPressBranch::Word);
        register_pending_selection_gesture(&tree, owner, &state);
        drop(state);
        assert!(
            !selection_gesture_pending(&tree),
            "Weak muerto => false (sin pánico)"
        );
        reset_pending_selection_gesture();
    }

    #[test]
    fn selection_gesture_pending_falls_false_after_consume_or_deactivate() {
        reset_pending_selection_gesture();
        let (mut tree, _root, owner) = fixture();
        let state = state_with_pending(owner, PendingLongPressBranch::Word);
        register_pending_selection_gesture(&tree, owner, &state);
        assert!(selection_gesture_pending(&tree));

        assert!(state.borrow_mut().take_pending_long_press().is_some());
        assert!(!selection_gesture_pending(&tree), "taken pending => false");

        // Un registro nuevo sigue funcionando tras la limpieza oportunista.
        let state = state_with_pending(owner, PendingLongPressBranch::Caret);
        register_pending_selection_gesture(&tree, owner, &state);
        assert!(selection_gesture_pending(&tree));
        state.borrow_mut().deactivate(&mut tree);
        assert!(!selection_gesture_pending(&tree), "deactivate => false");
        reset_pending_selection_gesture();
    }

    /// Estado activo con un arrastre de tirador en curso (sin pending D0).
    fn state_with_dragging(owner: WidgetId, kind: HandleKind) -> Rc<RefCell<TouchSelection>> {
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        assert!(state.borrow_mut().begin(owner), "gesto de prueba");
        state.borrow_mut().set_dragging(Some(kind));
        state
    }

    #[test]
    fn selection_gesture_pending_accepts_dragging_without_pending() {
        reset_pending_selection_gesture();
        let (mut tree, _root, owner) = fixture();
        let (foreign_tree, _foreign_root, _foreign_owner) = fixture();
        let state = state_with_dragging(owner, HandleKind::End);
        assert!(
            state.borrow().pending_long_press().is_none(),
            "fixture: no hay pending D0"
        );
        register_pending_selection_gesture(&tree, owner, &state);
        assert!(
            selection_gesture_pending(&tree),
            "un dragging activo también es una interacción en curso"
        );
        assert!(
            !selection_gesture_pending(&foreign_tree),
            "el arrastre de otro árbol no cuenta"
        );

        tree.remove(owner);
        assert!(
            !selection_gesture_pending(&tree),
            "owner muerto => false aunque el drag siga en el estado"
        );
        assert!(
            state.borrow().dragging().is_some(),
            "la query no muta el estado"
        );

        reset_pending_selection_gesture();
        let (tree, _root, owner) = fixture();
        let state = state_with_dragging(owner, HandleKind::Start);
        register_pending_selection_gesture(&tree, owner, &state);
        drop(state);
        assert!(
            !selection_gesture_pending(&tree),
            "Weak muerto => false sin pánico"
        );
        reset_pending_selection_gesture();
    }

    #[test]
    fn unregister_pending_selection_gesture_clears_only_the_matching_gesture() {
        reset_pending_selection_gesture();
        let (tree, _root, owner) = fixture();
        let (mut foreign_tree, foreign_root, _) = fixture();
        // Dos `fixture()` son deterministas: sus owners comparten slot/Generación
        // numéricos. Un slot EXTRA en el árbol ajeno produce un `WidgetId`
        // realmente distinto para probar el mismatch de owner (si no, el id
        // "foráneo" coincidiría con `owner` y borraría el registro por error).
        let foreign_owner =
            foreign_tree.create_widget(Some(foreign_root), Style::default(), Paint::None);
        assert_ne!(
            foreign_owner, owner,
            "fixture: el owner foráneo debe diferir numéricamente"
        );
        let state = state_with_dragging(owner, HandleKind::End);
        register_pending_selection_gesture(&tree, owner, &state);
        assert!(selection_gesture_pending(&tree));

        unregister_pending_selection_gesture(&foreign_tree, owner);
        assert!(
            selection_gesture_pending(&tree),
            "un árbol ajeno no borra el registro"
        );
        unregister_pending_selection_gesture(&tree, foreign_owner);
        assert!(
            selection_gesture_pending(&tree),
            "un owner ajeno no borra el registro"
        );
        unregister_pending_selection_gesture(&tree, owner);
        assert!(
            !selection_gesture_pending(&tree),
            "el Ended/Cancelled desregistra el drag"
        );

        let first = state_with_dragging(owner, HandleKind::Start);
        register_pending_selection_gesture(&tree, owner, &first);
        let second = state_with_dragging(foreign_owner, HandleKind::End);
        register_pending_selection_gesture(&foreign_tree, foreign_owner, &second);
        unregister_pending_selection_gesture(&tree, owner);
        assert!(
            selection_gesture_pending(&foreign_tree),
            "desregistrar uno no toca un gesto más nuevo de otro árbol"
        );
        reset_pending_selection_gesture();
    }

    #[test]
    fn selection_gesture_pending_is_conservative_only_with_matching_metadata() {
        reset_pending_selection_gesture();
        let (tree, _root, owner) = fixture();
        let (foreign_tree, _foreign_root, _foreign_owner) = fixture();
        let state = state_with_pending(owner, PendingLongPressBranch::Word);
        register_pending_selection_gesture(&tree, owner, &state);
        assert!(selection_gesture_pending(&tree));

        let guard = state.borrow_mut();
        assert!(
            selection_gesture_pending(&tree),
            "estado prestado: conservador true con metadata coincidente y owner vivo"
        );
        assert!(
            !selection_gesture_pending(&foreign_tree),
            "estado prestado con árbol ajeno: la metadata no coincide => false"
        );
        drop(guard);
        assert!(selection_gesture_pending(&tree));
        reset_pending_selection_gesture();
    }

    #[test]
    fn registering_a_new_pending_gesture_replaces_the_previous_one() {
        reset_pending_selection_gesture();
        let (tree, _root, owner) = fixture();
        let (other_tree, _other_root, other_owner) = fixture();
        let first = state_with_pending(owner, PendingLongPressBranch::Word);
        register_pending_selection_gesture(&tree, owner, &first);
        assert!(selection_gesture_pending(&tree));

        let second = state_with_pending(other_owner, PendingLongPressBranch::Caret);
        register_pending_selection_gesture(&other_tree, other_owner, &second);
        assert!(
            !selection_gesture_pending(&tree),
            "un registro nuevo reemplaza al anterior"
        );
        assert!(selection_gesture_pending(&other_tree));
        reset_pending_selection_gesture();
    }

    #[test]
    fn presenter_panic_in_show_restores_slot_and_stays_usable() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        guard.fake().borrow_mut().panic_on_show = true;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = open_menu_with_context(
                &mut tree,
                &state,
                owner,
                native_options(SelectionMenuRect::point([0.0, 0.0])),
                noop_handler(),
            );
        }));
        assert!(panic.is_err());
        assert!(selection_menu_presenter_installed());

        guard.fake().borrow_mut().panic_on_show = false;
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::NativeShown(_)));
    }

    #[test]
    fn presenter_panic_in_poll_restores_slot_and_event_survives() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        guard.fake().borrow_mut().panic_on_poll = true;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = poll_platform_selection_menu(&mut tree);
        }));
        assert!(panic.is_err());
        assert!(selection_menu_presenter_installed());

        guard.fake().borrow_mut().panic_on_poll = false;
        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Copy,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert!(!state.borrow().is_active());
    }

    #[test]
    fn presenter_panic_in_hide_restores_slot_and_can_reopen() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::NativeShown(_)));
        guard.fake().borrow_mut().panic_on_hide = true;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            state.borrow_mut().deactivate(&mut tree);
        }));
        assert!(panic.is_err());
        assert!(selection_menu_presenter_installed());

        guard.fake().borrow_mut().panic_on_hide = false;
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::NativeShown(_)));
    }

    #[test]
    fn install_with_previous_hide_panic_keeps_new_presenter() {
        let (mut tree, _root, owner) = fixture();
        let first = install_fake_on(&mut tree, FakeShowMode::Echo);
        first.fake().borrow_mut().panic_on_hide = true;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = install_fake_on(&mut tree, FakeShowMode::Echo);
        }));
        assert!(panic.is_err());
        assert!(
            selection_menu_presenter_installed(),
            "el presenter nuevo sobrevive al pánico del hide anterior"
        );
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            noop_handler(),
        );
        assert!(matches!(outcome, SelectionMenuOutcome::NativeShown(_)));
    }

    #[test]
    fn route_dispatch_is_weak_and_does_not_retain_dead_editor() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let dispatch = action_handler(|_tree: &mut WidgetTree, _action: SelectionAction| {});
        let dispatch_weak = Rc::downgrade(&dispatch);
        let outcome = open_menu_with_context(
            &mut tree,
            &state,
            owner,
            native_options(SelectionMenuRect::point([0.0, 0.0])),
            dispatch,
        );
        let SelectionMenuOutcome::NativeShown(token) = outcome else {
            panic!("sesión nativa");
        };
        assert!(dispatch_weak.upgrade().is_some());
        drop(state);
        assert!(
            dispatch_weak.upgrade().is_none(),
            "la ruta Weak no retiene al editor"
        );
        let route_weak = active_route().expect("ruta viva").dispatch;
        assert!(route_weak.upgrade().is_none());

        guard
            .fake()
            .borrow_mut()
            .events
            .push_back(SelectionMenuEvent::Action {
                token,
                action: SelectionAction::Copy,
            });
        assert!(poll_platform_selection_menu(&mut tree));
        assert!(active_route_token().is_none());
    }

    #[test]
    fn empty_mask_is_unavailable_without_presenter_menu_or_watcher() {
        let guard = install_fake(FakeShowMode::Echo);
        let (mut tree, root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let options = SelectionMenuOptions {
            rect: SelectionMenuRect::point([0.0, 0.0]),
            fallback_position: [0.0, 0.0],
            mask: SelectionMenuMask::from_bits(0),
            attach_handles: true,
            preserve_ime: false,
        };
        let outcome = open_menu_with_context(&mut tree, &state, owner, options, noop_handler());
        assert!(matches!(outcome, SelectionMenuOutcome::Unavailable));
        assert!(outcome.is_failed());
        assert_eq!(guard.fake().borrow().shows.len(), 0);
        assert_eq!(tree.children(root).len(), 1, "solo el owner");
        assert!(!state.borrow().is_active());
        assert!(state.borrow().menu().is_none());
        assert!(state.borrow().watcher().is_none());
        assert!(state.borrow().handles().is_none());
        assert!(active_route_token().is_none());
    }

    #[test]
    fn without_presenter_open_menu_is_the_exact_engine_menu() {
        assert!(!selection_menu_presenter_installed());
        let (mut tree, _root, owner) = fixture();
        let state = Rc::new(RefCell::new(TouchSelection::new()));
        let menu = open_menu(&mut tree, &state, owner, [12.0, 20.0], noop_handler())
            .expect("menú engine sin presenter");
        assert_eq!(state.borrow().menu(), Some(menu));
        assert!(state.borrow().native_token().is_none());
        assert_eq!(tree.style(menu.root).size.width, length(MENU_WIDTH));
        assert_eq!(state.borrow().watcher().map(|_| ()), Some(()));
    }

    #[test]
    fn point_near_caret_uses_slop_band_and_is_nan_safe() {
        let caret = SelectionMenuRect::new(10.0, 20.0, 2.0, 18.0);
        assert!(point_near_caret(caret, [10.0, 20.0]), "esquina superior");
        assert!(
            point_near_caret(caret, [12.0 + CARET_NEAR_SLOP, 38.0 + CARET_NEAR_SLOP]),
            "borde inferior derecho inclusivo"
        );
        assert!(
            !point_near_caret(caret, [12.0 + CARET_NEAR_SLOP + 0.01, 28.0]),
            "un píxel fuera del slop derecho no es near"
        );
        assert!(
            !point_near_caret(caret, [10.0, 20.0 - CARET_NEAR_SLOP - 0.01]),
            "un píxel por encima del slop no es near"
        );

        assert!(
            !point_near_caret(caret, [f32::NAN, 28.0]),
            "punto NaN → no near"
        );
        assert!(
            !point_near_caret(caret, [10.0, f32::INFINITY]),
            "punto ∞ → no near"
        );
        assert!(
            !point_near_caret(
                SelectionMenuRect {
                    x: f32::NAN,
                    ..caret
                },
                [0.0, 0.0]
            ),
            "rect NaN no se sanea a 0 para clasificar near"
        );

        // Zero-width/zero-height: el caret se convierte en una banda de ±slop.
        let collapsed = SelectionMenuRect::new(100.0, 50.0, 0.0, 0.0);
        assert!(point_near_caret(collapsed, [100.0, 50.0]));
        assert!(point_near_caret(collapsed, [100.0 + CARET_NEAR_SLOP, 50.0]));
        assert!(!point_near_caret(
            collapsed,
            [100.0 + CARET_NEAR_SLOP + 0.01, 50.0]
        ));
    }

    #[test]
    fn handle_origin_below_uses_exact_size_and_gap() {
        // Contrato exacto: 18×18 y 4 px debajo del caret.
        assert_eq!(HANDLE_SIZE, 18.0);
        assert_eq!(HANDLE_TEXT_GAP, 4.0);
        assert_eq!(
            handle_origin_below(10.0, 28.0),
            [1.0, 32.0],
            "x centrada (10 − 18/2) e y = bottom + 4"
        );
        assert_eq!(handle_origin_below(0.0, 0.0), [-9.0, 4.0]);
        assert_eq!(
            handle_origin_below(-10.0, 100.5),
            [-19.0, 104.5],
            "sin saneo: la geometría negativa la decide el consumidor"
        );
    }

    #[test]
    fn selection_reveal_margin_derives_from_handle_geometry() {
        // 4 + 18/2 + 48/2 = 37: el punto más bajo de la caja táctil por debajo
        // del caret. Es la única fuente del valor; el engine no hardcodea 37.
        assert_eq!(SELECTION_REVEAL_MARGIN, 37.0);
        assert_eq!(
            SELECTION_REVEAL_MARGIN,
            HANDLE_TEXT_GAP + HANDLE_SIZE * 0.5 + HANDLE_TOUCH_TARGET * 0.5,
            "derivación exacta de HANDLE_TEXT_GAP + HANDLE_SIZE/2 + HANDLE_TOUCH_TARGET/2"
        );
    }

    #[test]
    fn touch_target_rects_split_inverted_centers_and_2d_overlap() {
        // Centros invertidos (start a la derecha de end): se dividen sin que
        // ninguno tape al otro y ambos conservan ancho positivo.
        let (start, end) = touch_target_rects([100.0, 10.0], [60.0, 10.0], None, None);
        assert!(!start.overlaps(end), "centros invertidos no se solapan");
        assert!(start.width > 0.0 && end.width > 0.0);
        assert!(end.right() <= start.x + 1.0e-3);
        assert_eq!(start.height, HANDLE_TOUCH_TARGET);
        assert_eq!(end.height, HANDLE_TOUCH_TARGET);
        assert!(start.width <= HANDLE_TOUCH_TARGET);
        assert!(end.width <= HANDLE_TOUCH_TARGET);
        assert!(
            (start.width + end.width - (start.right() - end.x)).abs() <= 1.0e-3,
            "las dos zonas reparten el hueco real sin excesos"
        );

        // Filas separadas >= 48 con la misma X: no hay solape ni split.
        let (start, end) = touch_target_rects([50.0, 10.0], [50.0, 70.0], None, None);
        assert!(!start.overlaps(end));
        assert_eq!(start.width, HANDLE_TOUCH_TARGET);
        assert_eq!(end.width, HANDLE_TOUCH_TARGET);

        // Filas cercanas: el solape es 2D y se resuelve en X.
        let (start, end) = touch_target_rects([50.0, 10.0], [50.0, 30.0], None, None);
        assert!(!start.overlaps(end));
        assert!(start.width > 0.0 && end.width > 0.0);

        // Centros invertidos con max_right: la zona izquierda sigue siendo del
        // pad con centro original menor y ninguno excede 48.
        let (start, end) = touch_target_rects([100.0, 0.0], [60.0, 0.0], None, Some(90.0));
        assert!(!start.overlaps(end));
        assert!(end.right() <= start.x + 1.0e-3, "end sigue a la izquierda");
        assert!(start.width > 0.0 && end.width > 0.0);
        assert!(start.width <= HANDLE_TOUCH_TARGET);
        assert!(end.width <= HANDLE_TOUCH_TARGET);
        assert!(start.right() <= 90.0 + 1.0e-3);
        assert!(end.right() <= 90.0 + 1.0e-3);
    }

    #[test]
    fn touch_target_rects_clamp_right_edge_without_shrinking() {
        let (start, end) = touch_target_rects([10.0, 0.0], [200.0, 0.0], None, Some(210.0));
        assert_eq!(start.width, HANDLE_TOUCH_TARGET);
        assert_eq!(
            end.width, HANDLE_TOUCH_TARGET,
            "el clamp desplaza, no encoge"
        );
        assert!((end.right() - 210.0).abs() <= 1.0e-3);
        assert!(!start.overlaps(end));
    }

    #[test]
    fn touch_target_rects_clamp_left_edge_without_shrinking() {
        let (start, end) = touch_target_rects([0.0, 0.0], [100.0, 0.0], Some(10.0), None);
        assert_eq!(start.width, HANDLE_TOUCH_TARGET, "no encoge");
        assert_eq!(end.width, HANDLE_TOUCH_TARGET);
        assert!(
            (start.x - 10.0).abs() <= 1.0e-3,
            "borde izquierdo = min_left"
        );
        assert!((end.x - 76.0).abs() <= 1.0e-3, "pad ya dentro no se mueve");
        assert!(!start.overlaps(end));
    }

    #[test]
    fn touch_target_rects_short_selection_keeps_order_and_positive_widths() {
        // Selección de solo 4 px con bounds estrechos: los clamps ya corrieron
        // (el borde derecho manda) y el solape se reparte en dos zonas
        // simétricas de 24 px; start sigue a la izquierda y ninguno queda a
        // cero.
        let (start, end) = touch_target_rects([50.0, 0.0], [54.0, 0.0], Some(40.0), Some(80.0));
        assert!(start.width > 0.0 && end.width > 0.0);
        assert!(start.x <= end.x, "start conserva el orden izquierdo");
        assert!(!start.overlaps(end));
        assert_eq!(start.height, HANDLE_TOUCH_TARGET);
        assert_eq!(end.height, HANDLE_TOUCH_TARGET);
        assert!(start.right() <= 80.0 + 1.0e-3);
        assert!(end.right() <= 80.0 + 1.0e-3);
        assert!((start.width - 24.0).abs() <= 1.0e-3, "mitad izquierda");
        assert!((end.width - 24.0).abs() <= 1.0e-3, "mitad derecha");
        assert!(
            (start.width + end.width - (end.right() - start.x)).abs() <= 1.0e-3,
            "las dos zonas reparten el hueco real"
        );
    }

    #[test]
    fn touch_target_rects_caps_widths_after_clamps_and_splits_span() {
        // Regresión: con max_right intermedio el reparto histórico agrandaba el
        // pad izquierdo por encima de 48 y dejaba al derecho casi a cero.
        // Centros 0/58 con el borde derecho acotado a 30.
        let (start, end) = touch_target_rects([0.0, 0.0], [58.0, 0.0], None, Some(30.0));
        assert!(!start.overlaps(end));
        for rect in [start, end] {
            assert!(rect.width > 0.0, "sin reparto degenerado");
            assert!(rect.width <= HANDLE_TOUCH_TARGET, "nunca > 48");
            assert_eq!(rect.height, HANDLE_TOUCH_TARGET);
            assert!(rect.right() <= 30.0 + 1.0e-3, "max_right manda");
        }
        assert!(start.x <= end.x, "la zona izquierda conserva el orden");
        assert!((start.width - 27.0).abs() <= 1.0e-3);
        assert!((end.width - 27.0).abs() <= 1.0e-3);
        assert!(
            (end.right() - 30.0).abs() <= 1.0e-3,
            "el borde derecho queda en max_right"
        );

        // Span >= 96 sin solape: ambos pads completos.
        let (start, end) = touch_target_rects([0.0, 0.0], [120.0, 0.0], None, None);
        assert!(!start.overlaps(end));
        assert_eq!(start.width, HANDLE_TOUCH_TARGET);
        assert_eq!(end.width, HANDLE_TOUCH_TARGET);

        // Span < 96 sin bounds: reparto simétrico determinista del hueco.
        let (start, end) = touch_target_rects([50.0, 0.0], [54.0, 0.0], None, None);
        let span = end.right() - start.x;
        assert!(!start.overlaps(end));
        assert!((span - 52.0).abs() <= 1.0e-3, "hueco = 48 + separación");
        assert!((start.width - 26.0).abs() <= 1.0e-3, "mitad izquierda");
        assert!((end.width - 26.0).abs() <= 1.0e-3, "mitad derecha");
        assert!(
            (start.width + end.width - span).abs() <= 1.0e-3,
            "las dos zonas cubren el hueco sin excesos"
        );
        assert!(start.width <= HANDLE_TOUCH_TARGET);
        assert!(end.width <= HANDLE_TOUCH_TARGET);
    }

    #[test]
    fn touch_target_rects_ignores_non_finite_and_inverted_bounds() {
        // Bounds no finitos se ignoran: misma geometría que sin bounds.
        let unbounded = touch_target_rects([10.0, 0.0], [200.0, 0.0], None, None);
        let nan_inf = touch_target_rects(
            [10.0, 0.0],
            [200.0, 0.0],
            Some(f32::NAN),
            Some(f32::INFINITY),
        );
        assert_eq!(nan_inf, unbounded, "NaN/∞ = límites ausentes");
        let neg_inf = touch_target_rects(
            [10.0, 0.0],
            [200.0, 0.0],
            Some(f32::NEG_INFINITY),
            Some(f32::NAN),
        );
        assert_eq!(neg_inf, unbounded, "−∞/NaN = límites ausentes");

        // min_left > max_right: no paniquea y el borde derecho manda.
        let (start, end) = touch_target_rects([10.0, 0.0], [20.0, 0.0], Some(500.0), Some(100.0));
        for rect in [start, end] {
            assert!(rect.right() <= 100.0 + 1.0e-3, "max_right manda");
            assert!(rect.width > 0.0);
            assert_eq!(rect.height, HANDLE_TOUCH_TARGET);
        }

        // Intervalo <48 con min_left < max_right: el clamp izquierdo empuja a
        // ambos pads y el derecho se aplica después y manda.
        let (start, end) = touch_target_rects([10.0, 0.0], [20.0, 0.0], Some(100.0), Some(130.0));
        for rect in [start, end] {
            assert!(rect.right() <= 130.0 + 1.0e-3);
            assert!(rect.width > 0.0);
            assert_eq!(rect.height, HANDLE_TOUCH_TARGET);
        }
    }

    #[test]
    fn place_handles_with_bounds_keeps_circles_and_pads_inside_bounds() {
        let (mut tree, root, _owner) = fixture();
        let mut state = TouchSelection::new();
        let handles = state
            .attach_handles_with_touch_target(&mut tree, root)
            .expect("parent vivo");
        let touch_start = handles.touch_start.expect("pad start");
        let touch_end = handles.touch_end.expect("pad end");

        state.place_handles_with_bounds(
            &mut tree,
            [0.0, 0.0],
            [120.0, 0.0],
            Some(0.0),
            Some(140.0),
        );
        state.set_handles_visible(&mut tree, true);
        assert!(tree.compute_layout(root, viewport()));

        // Los círculos visuales conservan 18×18 y su posición EXACTA.
        for (id, x) in [(handles.start, 0.0), (handles.end, 120.0)] {
            let layout = *tree.layout(id).expect("layout del círculo");
            assert_eq!(layout.location.x, x);
            assert_eq!(layout.location.y, 0.0);
            assert_eq!(layout.size.width, HANDLE_SIZE);
            assert_eq!(layout.size.height, HANDLE_SIZE);
        }

        // Los pads quedan dentro de [min_left, max_right], conservan 48×48,
        // no escapan del clip y siguen siendo Paint::None.
        for (id, x) in [(touch_start, 0.0), (touch_end, 92.0)] {
            let layout = *tree.layout(id).expect("layout del pad");
            let right = layout.location.x + layout.size.width;
            assert!((layout.location.x - x).abs() <= 1.0e-3);
            assert!(layout.location.x >= 0.0 - 1.0e-3, "pad >= min_left");
            assert!(right <= 140.0 + 1.0e-3, "pad <= max_right");
            assert_eq!(layout.size.width, HANDLE_TOUCH_TARGET);
            assert_eq!(layout.size.height, HANDLE_TOUCH_TARGET);
            assert!(matches!(tree.paint(id), Paint::None));
            assert!(!tree.widget_data(id).scroll_clip_escape());
        }
    }

    #[test]
    fn scroll_clip_escape_marks_only_visual_circles_not_touch_targets() {
        let (mut tree, _root, owner) = fixture();
        let mut state = TouchSelection::new();
        let handles = state
            .attach_handles_with_touch_target(&mut tree, owner)
            .expect("owner vivo");
        let touch_start = handles.touch_start.expect("pad start");
        let touch_end = handles.touch_end.expect("pad end");

        assert_eq!(handles.set_scroll_clip_escape(&mut tree, true), 2);
        assert!(tree.widget_data(handles.start).scroll_clip_escape());
        assert!(tree.widget_data(handles.end).scroll_clip_escape());
        assert!(
            !tree.widget_data(touch_start).scroll_clip_escape(),
            "el pad no escapa del clip (evita capturas invisibles)"
        );
        assert!(!tree.widget_data(touch_end).scroll_clip_escape());
    }

    #[test]
    fn marking_both_handles_escape_keeps_position_and_only_touches_paint() {
        let (mut tree, root, owner) = fixture();
        let mut state = TouchSelection::new();
        let handles = state.attach_handles(&mut tree, owner).expect("owner vivo");
        state.place_handles(
            &mut tree,
            handle_origin_below(10.0, 28.0),
            handle_origin_below(100.0, 28.0),
        );
        state.set_handles_visible(&mut tree, true);
        assert!(tree.compute_layout(root, viewport()));
        assert!(!tree.needs_layout(viewport()));

        let start_style = tree.style(handles.start).clone();
        let end_style = tree.style(handles.end).clone();
        let start_layout = *tree.layout(handles.start).expect("layout del start");
        let end_layout = *tree.layout(handles.end).expect("layout del end");
        assert_eq!(
            [start_layout.location.x, start_layout.location.y],
            [1.0, 32.0]
        );
        assert_eq!([end_layout.location.x, end_layout.location.y], [91.0, 32.0]);

        // Consumir la escena para aislar el bump del setter.
        let mut scene = Scene::new();
        tree.build_scene(&mut scene);
        assert!(!tree.needs_scene());

        assert_eq!(
            handles.set_scroll_clip_escape(&mut tree, true),
            2,
            "ambos handles vivos quedan marcados"
        );
        assert!(tree.widget_data(handles.start).scroll_clip_escape());
        assert!(tree.widget_data(handles.end).scroll_clip_escape());
        assert!(
            !tree.needs_layout(viewport()),
            "el escape de clip es SOLO paint"
        );
        assert!(tree.needs_scene(), "sí re-empaqueta la escena");

        // Ni el estilo (inset) ni la geometría del layout cambian.
        assert_eq!(tree.style(handles.start), &start_style);
        assert_eq!(tree.style(handles.end), &end_style);
        let start_after = tree
            .layout(handles.start)
            .expect("layout start tras marcar");
        let end_after = tree.layout(handles.end).expect("layout end tras marcar");
        assert_eq!(start_after.location.x, start_layout.location.x);
        assert_eq!(start_after.location.y, start_layout.location.y);
        assert_eq!(end_after.location.x, end_layout.location.x);
        assert_eq!(end_after.location.y, end_layout.location.y);
        assert_eq!(
            (start_after.size.width, start_after.size.height),
            (start_layout.size.width, start_layout.size.height)
        );
        assert_eq!(
            (end_after.size.width, end_after.size.height),
            (end_layout.size.width, end_layout.size.height)
        );
    }
}
