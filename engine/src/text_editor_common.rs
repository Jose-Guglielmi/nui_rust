//! Helpers internos compartidos por [`crate::text_field`] y
//! [`crate::text_area`].
//!
//! Solo contiene lo que era IDÉNTICO en ambos editores: ranura/notificación
//! de `on_change`, clipboard por defecto y helpers de paint/geometría/IME. No
//! hay trait de editor: el despacho de teclas y la semántica de selección
//! siguen en cada componente.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use taffy::Style;
use taffy::prelude::{Position, Rect, Size, auto, length};

use crate::clipboard::Clipboard;
use crate::keyboard::{EngineKey, KeyInfo};
use crate::text_edit::{EditMark, TextEditState};
use crate::text_field::CARET_BLINK_HALF_PERIOD_MS;
use crate::tree::{Paint, WidgetId, WidgetTree};
use crate::wake::WakeToken;

/// Callback de cambio de texto, común a ambos editores.
pub(crate) type ChangeHandler = Box<dyn FnMut(&str)>;

/// Estado de interacción compartido por ambos editores (Fase 1D, U3).
///
/// `editable` distingue ReadOnly de edición; `enabled` distingue Disabled.
/// La política de foco guardada al deshabilitar vive en el ÁRBOL
/// (`WidgetTree::lock_focus_policy`), fuente única; este struct no la duplica.
pub(crate) struct EditorFlags {
    pub(crate) editable: Cell<bool>,
    pub(crate) enabled: Cell<bool>,
}

impl EditorFlags {
    pub(crate) fn new() -> Self {
        Self {
            editable: Cell::new(true),
            enabled: Cell::new(true),
        }
    }
}

/// Ranura compartida del callback `set_on_change` de los editores (Fase 1D).
///
/// El despacho y el take/restore viven en el árbol
/// ([`WidgetTree::notify_change`] + slot primario); esta ranura solo conserva
/// el callback instalado por la API histórica `set_on_change` y distingue una
/// sustitución/limpieza EXPLÍCITA hecha desde el propio callback de la
/// restauración normal del callback extraído al invocarlo.
pub(crate) struct ChangeSlot {
    handler: RefCell<Option<ChangeHandler>>,
    epoch: Cell<u64>,
}

impl ChangeSlot {
    pub(crate) fn new() -> Self {
        Self {
            handler: RefCell::new(None),
            epoch: Cell::new(0),
        }
    }

    /// Instala/limpia el callback e incrementa la epoch.
    pub(crate) fn set(&self, handler: Option<ChangeHandler>) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        *self.handler.borrow_mut() = handler;
    }

    pub(crate) fn take(&self) -> Option<ChangeHandler> {
        self.handler.borrow_mut().take()
    }

    pub(crate) fn restore_if_unchanged(&self, epoch: u64, handler: Option<ChangeHandler>) {
        if self.epoch.get() == epoch {
            *self.handler.borrow_mut() = handler;
        }
    }

    /// Invoca el callback sin retener el préstamo durante código de usuario y
    /// respetando sustituciones/limpiezas reentrantes.
    pub(crate) fn dispatch(&self, value: &str) {
        let epoch = self.epoch.get();
        let mut callback = self.take();
        if let Some(callback) = callback.as_mut() {
            callback(value);
        }
        self.restore_if_unchanged(epoch, callback);
    }
}

/// Notifica un cambio EXACTAMENTE una vez si el resultado NETO de la
/// operación delimitada por `mark` cambió el texto confirmado.
///
/// Cierra la operación con [`TextEditState::finish_edit`] (sin copiar el texto
/// completo) y solo entonces llama a [`WidgetTree::notify_change`] con el valor
/// ya materializado. No sincroniza visuales ni publica snapshot: eso sigue
/// siendo responsabilidad del editor concreto. Devuelve si hubo cambio neto.
pub(crate) fn notify_change_if_net(
    tree: &mut WidgetTree,
    id: WidgetId,
    state: &RefCell<TextEditState>,
    mark: &EditMark,
) -> bool {
    let changed = state.borrow_mut().finish_edit(mark);
    if !changed {
        return false;
    }
    let after = state.borrow().text().to_owned();
    tree.notify_change(id, after);
    true
}

/// Clipboard por defecto de la plataforma, SIN leerlo ni abrirlo al construir.
///
/// * Android: handle perezoso del puente JNI; cada operación resuelve la
///   instalación vigente y falla cerrada si no hay backend/primer plano.
/// * Desktop de producción: handle perezoso del sistema ([`Clipboard::lazy`]).
///   `arboard` se crea en el primer copy/cut/paste/menú y, si falla, la
///   operación falla cerrada.
/// * Desktop bajo `cfg(test)`: `None`, para que la suite no toque el
///   portapapeles del host salvo que lo pida explícitamente
///   (`host_clipboard_test_lock`).
#[cfg(target_os = "android")]
pub(crate) fn default_clipboard() -> Option<Rc<RefCell<Clipboard>>> {
    Clipboard::platform_default().map(|clipboard| Rc::new(RefCell::new(clipboard)))
}

/// Clipboard por defecto en desktop de producción: handle perezoso del sistema.
#[cfg(all(not(target_os = "android"), not(test)))]
pub(crate) fn default_clipboard() -> Option<Rc<RefCell<Clipboard>>> {
    Some(Rc::new(RefCell::new(Clipboard::lazy())))
}

/// Clipboard por defecto en tests de desktop: `None` (suite hermética).
#[cfg(all(not(target_os = "android"), test))]
pub(crate) fn default_clipboard() -> Option<Rc<RefCell<Clipboard>>> {
    None
}

/// Escribe `text` al portapapeles compartido, si existe.
pub(crate) fn write_clipboard(clipboard: Option<&Rc<RefCell<Clipboard>>>, text: &str) {
    let Some(clipboard) = clipboard else {
        return;
    };
    let Ok(mut clipboard) = clipboard.try_borrow_mut() else {
        return;
    };
    let _ = clipboard.set_text(text.into());
}

/// Lee texto del portapapeles compartido, si existe y la lectura funciona.
pub(crate) fn read_clipboard(clipboard: Option<&Rc<RefCell<Clipboard>>>) -> Option<String> {
    let clipboard = clipboard?;
    let mut clipboard = clipboard.try_borrow_mut().ok()?;
    clipboard.get_text().ok()
}

/// Regla única del placeholder de ambos editores: visible si el texto
/// CONFIRMADO está vacío y no hay preedit visible (con o sin foco).
pub(crate) fn placeholder_visible(state: &TextEditState) -> bool {
    state.text().is_empty() && state.preedit().is_none()
}

/// Separa el último salto de un commit IME, si lo tiene.
///
/// El prefijo sigue siendo texto confirmado; el salto final representa Enter.
/// CRLF se conserva como una sola terminación para que el snapshot del puente
/// pueda validarse contra el payload original.
pub(crate) fn split_terminal_line_break(text: &str) -> Option<(&str, &str)> {
    if let Some(prefix) = text.strip_suffix("\r\n") {
        Some((prefix, "\r\n"))
    } else if let Some(prefix) = text.strip_suffix('\n') {
        Some((prefix, "\n"))
    } else {
        text.strip_suffix('\r').map(|prefix| (prefix, "\r"))
    }
}

/// Texto que se confirma antes de tratar el salto terminal como Enter.
///
/// Si el commit solo trae el salto, materializa el preedit vigente. Si trae
/// un prefijo, ese texto confirmado reemplaza el rango de composición como en
/// cualquier otro `CommitText`.
pub(crate) fn ime_commit_prefix(state: &TextEditState, prefix: &str) -> Option<String> {
    if !prefix.is_empty() {
        Some(prefix.to_owned())
    } else {
        state.preedit().map(|preedit| preedit.text.clone())
    }
}

/// ¿La tecla es segura en un editor ReadOnly? Permite navegación/selección
/// (flechas horizontales, Home/End), copiar/seleccionar todo con Cmd/Ctrl.
///
/// `multiline` conserva las diferencias de cada editor: en single-line
/// ([`crate::text_field`]) `Enter` es submit (seguro) y ↑/↓ no navegan; en
/// multilínea ([`crate::text_area`]) `Enter` inserta un salto (edición) y ↑/↓
/// sí navegan.
pub(crate) fn read_only_allows_key(info: &KeyInfo, multiline: bool) -> bool {
    let command = info.modifiers.cmd || info.modifiers.ctrl;
    match info.key {
        EngineKey::ArrowLeft | EngineKey::ArrowRight => true,
        EngineKey::ArrowUp | EngineKey::ArrowDown => multiline,
        EngineKey::Home | EngineKey::End => true,
        EngineKey::Enter => !multiline,
        EngineKey::Character(c) if command => matches!(c.to_ascii_lowercase(), 'a' | 'c'),
        _ => false,
    }
}

/// Construye el paint de un span de texto del editor.
pub(crate) fn text_paint(content: String, font_size: f32, color: [f32; 4]) -> Paint {
    Paint::Text {
        content,
        font_size,
        color,
        family: None,
        weight: None,
    }
}

/// Estilo de un hijo ABSOLUTO con tamaño fijo y origen `(left, top)` relativo
/// al border box de su contenedor.
pub(crate) fn absolute_style(left: f32, top: f32, width: f32, height: f32) -> Style {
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

/// Restaura EXACTAMENTE la intención de IME previa (incluido `None`).
pub(crate) fn restore_ime_intent(tree: &mut WidgetTree, previous: Option<WidgetId>) {
    let previous = previous.filter(|id| tree.contains(*id));
    if tree.ime_active() == previous {
        return;
    }
    if let Some(current) = tree.ime_active() {
        tree.set_ime_active(current, false);
    }
    if let Some(id) = previous {
        tree.set_ime_active(id, true);
    }
}

/// Origen ABSOLUTO (px lógicos de ventana) del border box de un widget.
///
/// Delega en [`WidgetTree::absolute_origin`], la primitiva única que aplica el
/// desplazamiento de cada scroller ANCESTRO y el anclaje a la raíz de los
/// descendientes de un ancestro `Position::Fixed`: la misma geometría que usan
/// el pintado y el hit-test. `None` si `id` no vive o falta layout en algún
/// eslabón de la cadena.
pub(crate) fn absolute_origin(tree: &WidgetTree, id: WidgetId) -> Option<[f32; 2]> {
    if !tree.contains(id) {
        return None;
    }
    // Validar la cadena completa conserva el contrato histórico `Option`:
    // `WidgetTree::absolute_origin` suma solo los eslabones con layout.
    let mut current = Some(id);
    while let Some(widget) = current {
        tree.layout(widget)?;
        current = tree.parent(widget);
    }
    Some(tree.absolute_origin(id))
}

/// Instantánea de la presentación del caret usada para decidir si hay que
/// (re)arrancar el parpadeo.
///
/// El llamador decide cómo llenarla: debe capturar el caret y el anchor de
/// PRESENTACIÓN, junto con una revisión del texto de presentación. Si dos
/// sincronizaciones producen la misma instantánea, el parpadeo no se reinicia.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct CaretSnapshot {
    /// Revisión del texto de presentación.
    pub(crate) revision: u64,
    /// Posición del caret de presentación (índice de carácter).
    pub(crate) caret: usize,
    /// Extremo fijo de la selección de presentación (índice de carácter).
    pub(crate) anchor: usize,
}

/// ¿Está visible el caret en la fase que corresponde a `now`?
///
/// La primera mitad del período (`[0, 530)`) es visible y la segunda oculta;
/// la fase se recalcula desde `origin`, así que una entrega tardía del wake
/// pinta la fase correcta sin reproducir parpadeos perdidos.
pub(crate) fn caret_phase_visible(origin: Instant, now: Instant) -> bool {
    let elapsed_ms = now.saturating_duration_since(origin).as_millis();
    let half_periods = elapsed_ms / u128::from(CARET_BLINK_HALF_PERIOD_MS);
    half_periods.is_multiple_of(2)
}

/// Siguiente instante de conmutación del caret, estrictamente posterior a
/// `now`: `origin + (k + 1) * 530ms` con `k = floor((now - origin) / 530ms)`.
pub(crate) fn next_blink_deadline(origin: Instant, now: Instant) -> Instant {
    let elapsed_ms = now.saturating_duration_since(origin).as_millis();
    let half_periods = elapsed_ms / u128::from(CARET_BLINK_HALF_PERIOD_MS);
    let next_ms = (half_periods + 1) as u64 * CARET_BLINK_HALF_PERIOD_MS;
    origin + Duration::from_millis(next_ms)
}

/// Estado del parpadeo del caret: token de wake pendiente, origen de la fase,
/// visibilidad actual y última instantánea aplicada.
#[derive(Debug, Default)]
pub(crate) struct CaretBlink {
    token: Option<WakeToken>,
    origin: Option<Instant>,
    visible: bool,
    last: Option<CaretSnapshot>,
}

impl CaretBlink {
    /// Sincroniza el parpadeo con la regla del llamador y devuelve si el caret
    /// debe pintarse ahora.
    ///
    /// * Si `!active`: cancela el wake pendiente, olvida origen e instantánea,
    ///   deja el caret visible y devuelve `true` (la regla del llamador decide
    ///   si se pinta).
    /// * Si está activo y no hay origen o la instantánea cambió: reinicia la
    ///   fase en `tree.now()`, arma un one-shot con [`next_blink_deadline`] y
    ///   guarda la instantánea.
    /// * Si está activo con la misma instantánea: no toca nada (repaints y
    ///   relayouts ajenos no reinician la fase) y devuelve la visibilidad actual.
    pub(crate) fn sync(
        &mut self,
        tree: &mut WidgetTree,
        owner: WidgetId,
        active: bool,
        snapshot: CaretSnapshot,
    ) -> bool {
        if !active {
            if let Some(token) = self.token.take() {
                tree.cancel_wake(token);
            }
            self.origin = None;
            self.last = None;
            self.visible = true;
            return true;
        }

        if self.origin.is_none() || self.last != Some(snapshot) {
            let now = tree.now();
            self.origin = Some(now);
            self.visible = true;
            if let Some(token) = self.token.take() {
                tree.cancel_wake(token);
            }
            let deadline = next_blink_deadline(now, now);
            self.token = tree.schedule_wake_internal(owner, deadline).ok();
            self.last = Some(snapshot);
        }

        self.visible
    }

    /// Atiende un wake de parpadeo.
    ///
    /// Si `token` no es el pendiente o no hay origen, devuelve `None` (wake
    /// obsoleto, se ignora). Si la ventana está inactiva, cancela/limpia como
    /// [`Self::stop`] y devuelve `Some(true)` SIN reprogramar (caret estable).
    /// Si coincide y la ventana está activa, recalcula la visibilidad con la
    /// fase vigente, reprograma el siguiente one-shot y devuelve
    /// `Some(visible)`.
    pub(crate) fn on_due(
        &mut self,
        tree: &mut WidgetTree,
        owner: WidgetId,
        token: WakeToken,
        now: Instant,
    ) -> Option<bool> {
        if self.token != Some(token) {
            return None;
        }
        if !tree.window_active() {
            self.stop(tree);
            return Some(true);
        }
        let origin = self.origin?;
        self.visible = caret_phase_visible(origin, now);
        let deadline = next_blink_deadline(origin, now);
        self.token = tree.schedule_wake_internal(owner, deadline).ok();
        Some(self.visible)
    }

    /// Detiene el parpadeo: cancela el wake pendiente, olvida origen e
    /// instantánea y deja el caret visible.
    pub(crate) fn stop(&mut self, tree: &mut WidgetTree) {
        if let Some(token) = self.token.take() {
            tree.cancel_wake(token);
        }
        self.origin = None;
        self.last = None;
        self.visible = true;
    }

    /// ¿Hay un wake de parpadeo programado?
    pub(crate) fn has_pending(&self) -> bool {
        self.token.is_some()
    }
}

#[cfg(test)]
mod caret_blink_tests {
    use super::*;

    #[test]
    fn fase_visible_segun_mitad_de_periodo() {
        let origin = Instant::now();
        assert!(caret_phase_visible(origin, origin));
        assert!(caret_phase_visible(
            origin,
            origin + Duration::from_millis(529)
        ));
        assert!(!caret_phase_visible(
            origin,
            origin + Duration::from_millis(530)
        ));
        assert!(caret_phase_visible(
            origin,
            origin + Duration::from_millis(1060)
        ));
        assert!(!caret_phase_visible(
            origin,
            origin + Duration::from_millis(1700)
        ));
    }

    #[test]
    fn deadline_salta_a_la_siguiente_mitad() {
        let origin = Instant::now();
        assert_eq!(
            next_blink_deadline(origin, origin + Duration::from_millis(1700)),
            origin + Duration::from_millis(2120)
        );
        let exact = origin + Duration::from_millis(530);
        assert!(next_blink_deadline(origin, exact) > exact);
        assert_eq!(
            next_blink_deadline(origin, exact),
            origin + Duration::from_millis(1060)
        );
    }

    #[test]
    fn blink_por_defecto_sin_wake_pendiente() {
        let blink = CaretBlink::default();
        assert!(!blink.has_pending());
    }

    #[test]
    fn blink_no_rearma_con_ventana_inactiva_sin_senal() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let mut blink = CaretBlink::default();
        let snapshot = CaretSnapshot {
            revision: 0,
            caret: 0,
            anchor: 0,
        };
        assert!(blink.sync(&mut tree, root, true, snapshot));
        assert!(blink.has_pending());
        let token = blink.token.expect("one-shot armado");
        let now = tree.now();

        // Pérdida de actividad reportada por fuera de la señal del árbol.
        tree.set_window_active(false, now);
        assert!(!tree.window_active());

        let visible = blink.on_due(&mut tree, root, token, now);
        assert_eq!(visible, Some(true), "caret estable y visible");
        assert!(!blink.has_pending(), "no se reprograma");
        assert_eq!(tree.pending_wakes(), 0);
    }
}
