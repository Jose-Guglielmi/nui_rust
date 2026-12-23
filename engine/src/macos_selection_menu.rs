//! Presenter macOS del menú contextual de selección (W5a).
//!
//! Este módulo implementa [`SelectionMenuPresenter`] con un `NSMenu`/`NSMenuItem`
//! NATIVO de AppKit. No crea `NSTextView`, overlays ni controles de texto: el
//! motor sigue pintando su canvas y AppKit solo muestra el menú contextual.
//!
//! # Flujo diferido en dos fases (por qué no hay popup en `show` ni en el wake)
//!
//! W1 llama a [`SelectionMenuPresenter::show`] desde el handler que abrió la
//! selección. Ese handler corre con préstamos del `WidgetTree`/`App` y AppKit
//! ejecuta un bucle de tracking modal dentro de `popUpMenuPositioningItem:
//! atLocation:inView:`. Abrir el popup ahí sería reentrante sobre el árbol.
//!
//! Por eso `show` solo:
//!
//! 1. guarda la petición pendiente (token/rect/máscara) en estado compartido,
//! 2. pide al event loop un [`EngineEvent::SelectionMenuWake`] por
//!    `EventLoopProxy`, y
//! 3. devuelve `Shown(token)` para que W1 registre la sesión nativa.
//!
//! La primera vuelta de [`handle_selection_menu_wake`] en `App::user_event`
//! tampoco abre nada: crea el target Objective-C, lo deja retenido en el estado
//! compartido y agenda `openPending:` con
//! `performSelector:withObject:afterDelay:0`. Retorna de inmediato, sin popup y
//! sin conservar préstamos de `App`/`WidgetTree`.
//!
//! En la SIGUIENTE vuelta del main run loop, AppKit invoca `openPending:` en el
//! target. Ahí se toma la petición pendiente, se construye el `NSMenu` y se
//! ejecuta el popup síncrono en el hilo principal. Ese callback no tiene el
//! `&mut App` de `user_event`, así que la reentrancia modal queda fuera del
//! handler. Al volver el popup se encola `Action`/`Dismiss`/`ShowFailed` y se
//! manda un wake FINAL: la app marca `dirty` y el pump de W1 drena el evento.
//!
//! `scheduled` y `tracking` en [`MenuState`] evitan agendar dos veces y hacen
//! `Busy` mientras hay un callback pendiente o un popup en curso. `hide` antes
//! del callback limpia la petición: el callback diferido no abre nada.
//!
//! # Frontera de pánico y recuperación
//!
//! `openPending:` es un selector Objective-C: un unwind de Rust no puede cruzar
//! la frontera FFI. La llamada a `open_scheduled` se ejecuta bajo
//! `catch_unwind(AssertUnwindSafe(...))`; si entra en pánico, `fail_open` limpia
//! target/menú/sesión y encola `ShowFailed` + wake sin repaniquear. Si el estado
//! está prestado en ese instante (o `open_scheduled` no pudo prestarlo), el
//! token queda en `deferred_failure` y `handle_wake` lo drena en la siguiente
//! vuelta, evitando un `Busy` permanente y un doble borrow.
//!
//! # Contrato con W1
//!
//! * `show` acepta una sesión si no hay otra pendiente/agendada/en tracking; en
//!   caso contrario devuelve `Busy` (W1 no cae al menú engine).
//! * `update` modifica una petición pendiente, incluso si ya está agendada. Un
//!   popup en tracking no se reposiciona.
//! * `hide` cancela la petición pendiente/agendada y marca el tracking como
//!   cancelado; al volver el popup no se emite `Action`/`Dismiss`.
//! * `poll` drena como máximo un [`SelectionMenuEvent`] por llamada.
//! * Un fallo al construir/abrir el menú encola `ShowFailed` una sola vez para
//!   que W1 abra el menú engine de respaldo.
//!
//! # Seguridad y ciclo de vida
//!
//! El constructor exige [`MainThreadMarker`] y un `NSView` AppKit válido
//! (obtenido del `RawWindowHandle` de winit). El `NSView` se toma PRESTADO
//! durante el popup y nunca se retiene. El target del `NSMenuItem` es una
//! referencia DÉBIL de AppKit: el target queda retenido por
//! `scheduled_target` mientras el callback está pendiente y por el propio
//! `performSelector:withObject:afterDelay:` hasta que se ejecuta; al terminar
//! el popup se suelta después del menú. El target guarda un `Weak` al estado
//! compartido para no crear un ciclo `Rc`.
//!
//! [`handle_selection_menu_wake`]: MacSelectionMenuHandle::handle_selection_menu_wake

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSEventModifierFlags, NSMenu, NSMenuItem, NSView};
use objc2_foundation::{NSPoint, NSString};
use winit::event_loop::EventLoopProxy;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::app::EngineEvent;
use crate::text_selection::{
    MENU_ACTIONS, SelectionAction, SelectionMenuEvent, SelectionMenuMask, SelectionMenuPresenter,
    SelectionMenuRect, SelectionMenuRequest, SelectionMenuShow, SelectionMenuToken,
};

/// Resultado nativo que el target del menú guarda durante el tracking.
///
/// Es un `Cell` independiente del árbol y del estado del presenter: el selector
/// de acción solo escribe aquí. El wake final lo manda el callback diferido
/// `openPending:` al terminar el popup, no el callback de acción.
type MenuActionResult = Rc<Cell<Option<SelectionAction>>>;

/// Ivars del target del menú.
///
/// `shared` es `Weak` para romper el ciclo
/// `MacSelectionMenuShared -> scheduled_target -> SelectionMenuTarget` sin
/// impedir que el estado compartido se libere. `token` identifica el callback
/// diferido: un callback viejo nunca abre una sesión nueva. Ninguno de los
/// ivars toca `WidgetTree` ni `SelectionMenuPresenter`.
struct SelectionMenuTargetIvars {
    shared: Weak<MacSelectionMenuShared>,
    token: SelectionMenuToken,
    result: MenuActionResult,
}

define_class!(
    // SAFETY: la clase no implementa `Drop` ni libera ivars de forma manual;
    // `NSObject` es la superclase correcta y el nombre es único en el crate.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EngineSelectionMenuTarget"]
    #[ivars = SelectionMenuTargetIvars]
    struct SelectionMenuTarget;

    impl SelectionMenuTarget {
        /// Acción de un item: lee el tag (bit de [`SelectionAction`]) y lo
        /// guarda. No muta el árbol ni manda wake; el wake final lo emite el
        /// callback diferido cuando el popup retorna.
        #[unsafe(method(menuAction:))]
        fn menu_action(&self, sender: &NSMenuItem) {
            let action = u8::try_from(sender.tag())
                .ok()
                .and_then(SelectionAction::from_bit);
            if let Some(action) = action {
                self.ivars().result.set(Some(action));
            }
        }

        /// Callback agendado con `performSelector:withObject:afterDelay:`.
        ///
        /// Corre en una vuelta posterior del main run loop, sin el `&mut App`
        /// de `user_event`. Si `hide` canceló la petición (o el callback es de
        /// una sesión vieja), `start_tracking(token)` no abre nada.
        #[unsafe(method(openPending:))]
        fn open_pending(&self, _argument: Option<&AnyObject>) {
            let Some(shared) = self.ivars().shared.upgrade() else {
                return;
            };
            let token = self.ivars().token;
            // SAFETY (frontera FFI): un unwind de Rust no puede cruzar al
            // runtime Objective-C. `catch_open_unwind` lo captura y ejecuta la
            // recuperación (`fail_open`), que limpia pending/tracking/scheduled
            // y encola ShowFailed + wake sin repanic.
            let _ = catch_open_unwind(
                || shared.open_scheduled(self, token),
                || shared.fail_open(token),
            );
        }
    }
);

/// Crea el target retenido por el callback diferido y el popup.
fn create_target(
    mtm: MainThreadMarker,
    shared: Weak<MacSelectionMenuShared>,
    token: SelectionMenuToken,
    result: MenuActionResult,
) -> Retained<SelectionMenuTarget> {
    let this = SelectionMenuTarget::alloc(mtm).set_ivars(SelectionMenuTargetIvars {
        shared,
        token,
        result,
    });
    // SAFETY: `init` de `NSObject` solo inicializa el objeto ya alocado; los
    // ivars se instalaron justo antes y no hay otra referencia al `Allocated`.
    unsafe { msg_send![super(this), init] }
}

/// Ejecuta el trabajo Rust de `openPending:` dentro de una frontera de pánico.
///
/// Un unwind no puede cruzar la llamada FFI de Objective-C. Si `open` entra en
/// pánico, `recover` corre en el mismo hilo y la función devuelve `false`; el
/// error de pánico se descarta (no se repaniquea). Es un helper puro para poder
/// probar el camino de recuperación sin AppKit headless.
fn catch_open_unwind<F, R>(open: F, recover: R) -> bool
where
    F: FnOnce(),
    R: FnOnce(),
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(open)) {
        Ok(()) => true,
        Err(_) => {
            // La recuperación tampoco puede repaniquear hacia ObjC.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(recover));
            false
        }
    }
}

/// Posición del menú en coordenadas de la `NSView` (origen inferior izquierdo
/// salvo que la vista sea flipped).
#[derive(Clone, Copy, Debug, PartialEq)]
struct MenuAnchor {
    x: f32,
    y: f32,
}

/// Sanea una extensión lógica: `NaN`/`∞` o negativo → `0`.
fn sanitize_extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Clampa un eje a `[0, max]`; cualquier valor no finito cae a `0`.
fn clamp_axis(value: f32, max: f32) -> f32 {
    let max = sanitize_extent(max);
    let value = if value.is_finite() { value } else { 0.0 };
    value.clamp(0.0, max)
}

/// Convierte una coordenada Y "desde arriba" (puntos lógicos de ventana) a la
/// coordenada de una `NSView` no flipped (origen abajo-izquierda).
fn flip_y(top_y: f32, view_height: f32) -> f32 {
    let height = sanitize_extent(view_height);
    let top_y = if top_y.is_finite() { top_y } else { 0.0 };
    clamp_axis(height - top_y, height)
}

/// Calcula el punto (upper-left del menú) en coordenadas de la `NSView`.
///
/// Se ancla al borde inferior del rect de selección (en coordenadas "desde
/// arriba"), se voltea si la vista no es flipped y se clampa al viewport. No
/// conoce el tamaño del menú: AppKit decide el layout interno.
fn menu_anchor(
    rect: SelectionMenuRect,
    view_width: f32,
    view_height: f32,
    view_is_flipped: bool,
) -> MenuAnchor {
    let rect = rect.sanitized();
    let top_edge = rect.y + rect.height;
    let x = clamp_axis(rect.x, view_width);
    let y = if view_is_flipped {
        clamp_axis(top_edge, view_height)
    } else {
        flip_y(top_edge, view_height)
    };
    MenuAnchor { x, y }
}

/// Tag estable del item: el bit de [`SelectionAction`].
fn action_tag(action: SelectionAction) -> isize {
    action.bit() as isize
}

/// Cruza el orden canónico [`MENU_ACTIONS`] con la máscara de W1.
fn masked_actions(mask: SelectionMenuMask) -> Vec<SelectionAction> {
    MENU_ACTIONS
        .into_iter()
        .filter(|action| mask.contains(*action))
        .collect()
}

/// Construye el `NSMenu` nativo con los items visibles de la máscara.
///
/// Devuelve `None` si la máscara no habilita ninguna acción: W1 debe recibir
/// `ShowFailed` y abrir el menú engine de respaldo.
fn build_menu(
    mtm: MainThreadMarker,
    mask: SelectionMenuMask,
    target: &SelectionMenuTarget,
) -> Option<Retained<NSMenu>> {
    let actions = masked_actions(mask);
    if actions.is_empty() {
        return None;
    }

    let menu = NSMenu::new(mtm);
    // Los items se habilitan por construcción (solo los de la máscara); no
    // dejamos que AppKit aplique `autoenablesItems` según responders.
    menu.setAutoenablesItems(false);

    // SAFETY: `target` vive durante todo el callback diferido y el popup
    // (retenido en `scheduled_target`); `NSMenuItem` guarda una referencia
    // débil y no lo libera.
    let target_object: &AnyObject =
        unsafe { &*(target as *const SelectionMenuTarget as *const AnyObject) };

    for action in actions {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&NSString::from_str(action.label()));
        // SAFETY: `menuAction:` está implementado por
        // `EngineSelectionMenuTarget`; su firma recibe el sender ObjC como
        // `&NSMenuItem`, compatible con el ABI de acción de AppKit. El selector
        // es estático y el target se mantiene retenido hasta que el popup
        // retorna (AppKit lo guarda como referencia débil).
        unsafe {
            item.setAction(Some(sel!(menuAction:)));
        }
        // SAFETY: ver `target_object`; el target se mantiene vivo durante todo
        // el tracking del menú.
        unsafe {
            item.setTarget(Some(target_object));
        }
        item.setTag(action_tag(action));
        item.setKeyEquivalent(&NSString::from_str(&action.shortcut_char().to_string()));
        item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        menu.addItem(&item);
    }

    Some(menu)
}

/// Petición pendiente o activa del presenter.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PendingMenu<T> {
    token: T,
    rect: SelectionMenuRect,
    mask: SelectionMenuMask,
}

/// Sesión cuyo popup está en curso.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ActiveMenu<T> {
    request: PendingMenu<T>,
    cancelled: bool,
}

/// Evento puro de la máquina de estados, independiente del token real para
/// poder testear sin construir `SelectionMenuToken`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuOutcome<T> {
    Action { token: T, action: SelectionAction },
    Dismiss { token: T },
    ShowFailed { token: T },
}

/// Máquina de estados pura de la sesión nativa.
///
/// No conoce AppKit ni el árbol: `show`/`update`/`hide`/wake y `poll` se prueban
/// con un token de test (`u64`). El presenter real la instancia con
/// `SelectionMenuToken`.
///
/// Ciclo: `pending` (show) → `scheduled` (wake agendó `openPending:`) →
/// `tracking` (popup en curso). `scheduled` y `tracking` forman parte de
/// `is_busy`: un `show`/wake adicional no duplica el callback ni abre fallback.
struct MenuState<T> {
    pending: Option<PendingMenu<T>>,
    scheduled: bool,
    tracking: Option<ActiveMenu<T>>,
    events: VecDeque<MenuOutcome<T>>,
}

impl<T> Default for MenuState<T> {
    fn default() -> Self {
        Self {
            pending: None,
            scheduled: false,
            tracking: None,
            events: VecDeque::new(),
        }
    }
}

impl<T: Copy + Eq> MenuState<T> {
    /// Acepta una nueva sesión si no hay otra pendiente/agendada/en tracking.
    fn begin(&mut self, token: T, rect: SelectionMenuRect, mask: SelectionMenuMask) -> bool {
        if self.is_busy() {
            return false;
        }
        self.pending = Some(PendingMenu {
            token,
            rect: rect.sanitized(),
            mask,
        });
        self.scheduled = false;
        true
    }

    /// Token de la petición pendiente (aún no abierta).
    fn pending_token(&self) -> Option<T> {
        self.pending.as_ref().map(|pending| pending.token)
    }

    /// Marca la petición pendiente como agendada. Un segundo wake devuelve
    /// `false` (evita schedule doble).
    fn mark_scheduled(&mut self, token: T) -> bool {
        if self.scheduled || self.tracking.is_some() {
            return false;
        }
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        if pending.token != token {
            return false;
        }
        self.scheduled = true;
        true
    }

    /// Deshace `mark_scheduled` si no se pudo retener/agendar el callback.
    fn unmark_scheduled(&mut self, token: T) {
        if self.pending.as_ref().is_some_and(|p| p.token == token) {
            self.scheduled = false;
        }
    }

    /// Cancela la petición pendiente/agendada SOLO si el token coincide.
    fn cancel_pending(&mut self, token: T) {
        if self.pending.as_ref().is_some_and(|p| p.token == token) {
            self.pending = None;
            self.scheduled = false;
        }
    }

    /// Actualiza geometría/máscara mientras la petición siga pendiente
    /// (incluida la fase agendada). Un popup en tracking no se reposiciona.
    fn update(&mut self, token: T, rect: SelectionMenuRect, mask: SelectionMenuMask) -> bool {
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        if pending.token != token {
            return false;
        }
        pending.rect = rect.sanitized();
        pending.mask = mask;
        true
    }

    /// Cancela la petición pendiente/agendada y marca el tracking como
    /// cancelado. Devuelve el token en tracking (si lo hay) para intentar
    /// `cancelTracking`. El callback diferido posterior verá que no hay
    /// `pending` y no abrirá nada.
    fn hide(&mut self) -> Option<T> {
        self.pending = None;
        self.scheduled = false;
        match self.tracking.as_mut() {
            Some(active) => {
                active.cancelled = true;
                Some(active.request.token)
            }
            None => None,
        }
    }

    /// El callback `openPending:` corre: pasa de agendado a tracking. Si el
    /// token no coincide con la petición actual (callback viejo) o `hide`
    /// limpió el pending, devuelve `None` sin tocar una sesión nueva.
    fn start_tracking(&mut self, token: T) -> Option<PendingMenu<T>> {
        if !self.scheduled {
            return None;
        }
        let Some(pending) = self.pending else {
            self.scheduled = false;
            return None;
        };
        if pending.token != token {
            return None;
        }
        self.pending = None;
        self.scheduled = false;
        self.tracking = Some(ActiveMenu {
            request: pending,
            cancelled: false,
        });
        Some(pending)
    }

    /// Falla una sesión que puede estar pendiente/agendada o en tracking.
    ///
    /// Se usa en las rutas de recuperación N2/N3: un `openPending:` que no pudo
    /// prestar `state` o que hizo panic puede dejar la sesión a medias. Limpia
    /// SOLO la sesión de `token`, desmarca `scheduled`, libera el tracking y
    /// encola `ShowFailed` una vez. Un token viejo no toca una sesión nueva.
    fn fail_session(&mut self, token: T) -> bool {
        let mut matched = false;
        if self.pending.as_ref().is_some_and(|p| p.token == token) {
            self.pending = None;
            self.scheduled = false;
            matched = true;
        }
        if self
            .tracking
            .as_ref()
            .is_some_and(|active| active.request.token == token)
        {
            self.tracking = None;
            matched = true;
        }
        if matched {
            self.events.push_back(MenuOutcome::ShowFailed { token });
        }
        matched
    }

    /// El popup retornó. Si la sesión fue cancelada por `hide`, no emite nada.
    /// Devuelve `true` si encoló `Action`/`Dismiss`.
    fn complete(&mut self, token: T, action: Option<SelectionAction>) -> bool {
        let Some(active) = self.tracking else {
            return false;
        };
        if active.request.token != token {
            return false;
        }
        self.tracking = None;
        if active.cancelled {
            return false;
        }
        let outcome = match action {
            Some(action) => MenuOutcome::Action { token, action },
            None => MenuOutcome::Dismiss { token },
        };
        self.events.push_back(outcome);
        true
    }

    /// Drena como máximo un evento.
    fn poll(&mut self) -> Option<MenuOutcome<T>> {
        self.events.pop_front()
    }

    /// Hay una petición pendiente/agendada o un popup en curso.
    fn is_busy(&self) -> bool {
        self.pending.is_some() || self.scheduled || self.tracking.is_some()
    }
}

/// Falla la sesión de `token` sin doble borrow.
///
/// Si `state` no está prestado, limpia la sesión y devuelve `Some(emitted)`
/// (si encoló `ShowFailed`). Si está prestado, deja el token en `deferred` y
/// devuelve `None`; el llamador pedirá otra vuelta del loop y `handle_wake`
/// drenará la marca. Es genérico para probar el camino prestado con `u64`.
fn fail_session_or_defer<T: Copy + Eq>(
    state: &RefCell<MenuState<T>>,
    deferred: &Cell<Option<T>>,
    token: T,
) -> Option<bool> {
    match state.try_borrow_mut() {
        Ok(mut state) => Some(state.fail_session(token)),
        Err(_) => {
            deferred.set(Some(token));
            None
        }
    }
}

/// Target retenido mientras su `openPending:` está agendado.
///
/// El token permite que un callback viejo no toque/abra una sesión nueva.
struct ScheduledTarget {
    token: SelectionMenuToken,
    target: Retained<SelectionMenuTarget>,
}

/// Estado compartido entre el presenter instalado en W1 y el handle de App.
///
/// `Rc`/`RefCell` lo confinan al hilo UI (no `Send`). El `MainThreadMarker` es
/// la prueba de que se construyó en el hilo principal. `self_weak` permite al
/// target referenciar el estado sin crear un ciclo `Rc`.
struct MacSelectionMenuShared {
    mtm: MainThreadMarker,
    window: Arc<Window>,
    proxy: EventLoopProxy<EngineEvent>,
    self_weak: Weak<MacSelectionMenuShared>,
    state: RefCell<MenuState<SelectionMenuToken>>,
    /// Target cuyo `openPending:` está agendado. Se mantiene retenido hasta que
    /// el callback corre (o hasta que `hide`/una sesión nueva lo reemplaza).
    scheduled_target: RefCell<Option<ScheduledTarget>>,
    /// Fallo diferido cuando `open_scheduled` no pudo prestar `state` (N2).
    /// `handle_wake` lo drena antes de agendar; evita doble borrow y que la
    /// sesión quede `Busy` para siempre.
    deferred_failure: Cell<Option<SelectionMenuToken>>,
    /// `NSMenu` en tracking, para que `hide` pueda pedir `cancelTracking`.
    /// Nunca se presta durante el popup.
    active_menu: RefCell<Option<Retained<NSMenu>>>,
}

impl MacSelectionMenuShared {
    fn show(&self, request: &SelectionMenuRequest) -> SelectionMenuShow {
        let accepted = {
            let Ok(mut state) = self.state.try_borrow_mut() else {
                return SelectionMenuShow::Busy;
            };
            state.begin(request.token, request.rect, request.mask)
        };
        if !accepted {
            return SelectionMenuShow::Busy;
        }
        if self
            .proxy
            .send_event(EngineEvent::SelectionMenuWake)
            .is_err()
        {
            // Loop cerrado: no habrá wake. Se deshace la petición para que W1
            // abra el menú engine en el mismo gesto.
            if let Ok(mut state) = self.state.try_borrow_mut() {
                state.cancel_pending(request.token);
            }
            return SelectionMenuShow::Unavailable;
        }
        SelectionMenuShow::Shown(request.token)
    }

    fn update(&self, request: &SelectionMenuRequest) {
        if let Ok(mut state) = self.state.try_borrow_mut() {
            let _ = state.update(request.token, request.rect, request.mask);
        }
    }

    fn hide(&self) {
        let tracking = {
            let Ok(mut state) = self.state.try_borrow_mut() else {
                return;
            };
            state.hide()
        };
        if tracking.is_some() {
            let menu = self
                .active_menu
                .try_borrow()
                .ok()
                .and_then(|slot| slot.clone());
            if let Some(menu) = menu {
                menu.cancelTracking();
            }
        }
        // `scheduled_target` NO se limpia aquí: el callback diferido sigue
        // retenido hasta que corre y comprueba que ya no hay pending.
    }

    fn poll(&self) -> Option<SelectionMenuEvent> {
        let outcome = {
            let Ok(mut state) = self.state.try_borrow_mut() else {
                return None;
            };
            state.poll()
        }?;
        Some(match outcome {
            MenuOutcome::Action { token, action } => SelectionMenuEvent::Action { token, action },
            MenuOutcome::Dismiss { token } => SelectionMenuEvent::Dismiss { token },
            MenuOutcome::ShowFailed { token } => SelectionMenuEvent::ShowFailed { token },
        })
    }

    /// Agenda el popup pendiente para la PRÓXIMA vuelta del main run loop.
    ///
    /// No construye ni abre ningún `NSMenu`: solo crea el target, lo retiene y
    /// llama a `performSelector:withObject:afterDelay:0`. Devuelve `true` si
    /// agendó algo, `false` en un wake redundante/final o si ya había sesión.
    fn handle_wake(&self) -> bool {
        if let Some(token) = self.deferred_failure.get() {
            match fail_session_or_defer(&self.state, &self.deferred_failure, token) {
                Some(emitted) => {
                    self.deferred_failure.set(None);
                    if emitted {
                        self.send_wake();
                    }
                }
                None => {
                    // El estado sigue prestado: reintentar en otra vuelta del
                    // loop. No se agenda nada mientras haya un fallo pendiente.
                    self.send_wake();
                    return false;
                }
            }
            return true;
        }

        let token = {
            let Ok(mut state) = self.state.try_borrow_mut() else {
                return false;
            };
            let Some(token) = state.pending_token() else {
                return false;
            };
            if !state.mark_scheduled(token) {
                return false;
            }
            token
        };

        let result: MenuActionResult = Rc::new(Cell::new(None));
        let target = create_target(self.mtm, Weak::clone(&self.self_weak), token, result);
        {
            let Ok(mut slot) = self.scheduled_target.try_borrow_mut() else {
                // Reentrancia imprevista: deshacer el flag y no agendar.
                if let Ok(mut state) = self.state.try_borrow_mut() {
                    state.unmark_scheduled(token);
                }
                return false;
            };
            *slot = Some(ScheduledTarget {
                token,
                target: target.clone(),
            });
            // Si había un target de otra sesión, se reemplaza aquí; su delayed
            // perform sigue reteniéndolo hasta que su callback corre (y ese
            // callback ve el token viejo y no abre nada).
        }
        self.schedule_open(&target);
        true
    }

    /// Cuerpo del callback `openPending:`.
    ///
    /// Corre en una vuelta posterior del main run loop, sin el `&mut App` de
    /// `user_event`. Aquí sí se construye el menú y se ejecuta el popup
    /// síncrono; no se mantiene ningún préstamo del árbol.
    fn open_scheduled(&self, target: &SelectionMenuTarget, token: SelectionMenuToken) {
        let pending = match self.state.try_borrow_mut() {
            Ok(mut state) => state.start_tracking(token),
            Err(_) => {
                // N2: no se pudo prestar el estado. La ruta de recuperación
                // limpia target/flags y encola ShowFailed sin un segundo
                // borrow inmediato (ver `fail_open`).
                self.fail_open(token);
                return;
            }
        };
        let Some(pending) = pending else {
            // `hide` limpió la petición o el callback es de una sesión vieja.
            self.clear_scheduled_target(token);
            return;
        };

        target.ivars().result.set(None);

        let Some(view) = appkit_view(&self.window) else {
            self.fail_open(token);
            return;
        };
        let Some(menu) = build_menu(self.mtm, pending.mask, target) else {
            self.fail_open(token);
            return;
        };

        if let Ok(mut slot) = self.active_menu.try_borrow_mut() {
            *slot = Some(menu.clone());
        }

        let bounds = view.bounds();
        let anchor = menu_anchor(
            pending.rect,
            bounds.size.width as f32,
            bounds.size.height as f32,
            view.isFlipped(),
        );
        let point = NSPoint {
            x: anchor.x as f64,
            y: anchor.y as f64,
        };
        // El popup es sincrónico, corre en el hilo principal y retorna antes de
        // liberar `menu`/`view`: ambos siguen vivos durante la llamada y no
        // guardamos ningún préstamo nativo después.
        let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, point, Some(view));

        if let Ok(mut slot) = self.active_menu.try_borrow_mut() {
            *slot = None;
        }
        // Se suelta primero el menú; el target sigue vivo por `scheduled_target`
        // hasta que se lee su resultado.
        drop(menu);

        let action = target.ivars().result.get();
        let emitted = match self.state.try_borrow_mut() {
            Ok(mut state) => state.complete(token, action),
            Err(_) => {
                // Misma recuperación que el fallo temprano: no dejar tracking/
                // scheduled pendientes por un borrow reentrante.
                self.fail_open(token);
                return;
            }
        };
        self.clear_scheduled_target(token);
        if emitted {
            self.send_wake();
        }
    }

    /// Recuperación N2/N3 de una apertura que no pudo completarse.
    ///
    /// Suelta el target agendado y el menú activo SIN prestar `state`; después
    /// intenta encolar `ShowFailed` y limpiar la sesión. Si `state` sigue
    /// prestado, deja el token en `deferred_failure` y pide otra vuelta:
    /// `handle_wake` lo drena antes de agendar. Nunca hace un segundo borrow
    /// sobre el mismo `RefCell`.
    fn fail_open(&self, token: SelectionMenuToken) {
        self.clear_scheduled_target(token);
        if let Ok(mut slot) = self.active_menu.try_borrow_mut() {
            *slot = None;
        }
        match fail_session_or_defer(&self.state, &self.deferred_failure, token) {
            Some(emitted) => {
                if emitted {
                    self.send_wake();
                }
            }
            None => {
                self.send_wake();
            }
        }
    }

    /// `performSelector:withObject:afterDelay:` verificado en
    /// `objc2-foundation 0.3.2` (`NSObjectNSDelayedPerforming`). Se invoca por
    /// selector porque la categoría tipada exige las features `NSRunLoop` y
    /// `NSDate`, y este slice solo puede añadir `NSDate`.
    fn schedule_open(&self, target: &SelectionMenuTarget) {
        let no_argument: Option<&AnyObject> = None;
        // SAFETY: `openPending:` está implementado por el propio target con un
        // argumento nullable compatible con `withObject:nil`; el selector es
        // válido y el target queda retenido por `scheduled_target` y por el
        // delayed perform hasta que el callback corre en el main run loop.
        let _: () = unsafe {
            msg_send![
                target,
                performSelector: sel!(openPending:),
                withObject: no_argument,
                afterDelay: 0.0f64
            ]
        };
    }

    /// Suelta el target agendado SOLO si pertenece a `token`.
    fn clear_scheduled_target(&self, token: SelectionMenuToken) {
        if let Ok(mut slot) = self.scheduled_target.try_borrow_mut() {
            let matches = slot.as_ref().is_some_and(|scheduled| {
                // La lectura de `target` deja explícita la retención fuerte
                // hasta que se suelta el slot.
                let _ = &scheduled.target;
                scheduled.token == token
            });
            if matches {
                *slot = None;
            }
        }
    }

    /// Wake final: la app marca `dirty` y el pump drena el evento encolado.
    fn send_wake(&self) {
        let _ = self.proxy.send_event(EngineEvent::SelectionMenuWake);
    }
}

/// Toma prestada la `NSView` de la ventana de winit.
///
/// # Safety
///
/// * `window` es dueño de la `NSView` y vive al menos tanto como el préstamo.
/// * El `RawWindowHandle::AppKit` de winit solo aparece en macOS y el puntero
///   es una instancia válida de `NSView`.
/// * No se retiene la vista: el `&NSView` no sale de esta llamada ni se guarda.
fn appkit_view(window: &Window) -> Option<&NSView> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    let ptr = appkit.ns_view.as_ptr() as *const NSView;
    // SAFETY: ver el contrato de la función. `ptr` no es nulo (NonNull) y
    // apunta a la vista viva de winit; el préstamo queda ligado a `window`.
    Some(unsafe { &*ptr })
}

/// Presenter nativo instalable con
/// [`install_selection_menu_presenter`](crate::text_selection::install_selection_menu_presenter).
///
/// Se construye en el hilo principal con la `Arc<Window>` y el
/// `EventLoopProxy<EngineEvent>` de `run`. El handle devuelto por
/// [`Self::new`] debe guardarse en `App` para atender
/// `EngineEvent::SelectionMenuWake`.
pub(crate) struct MacSelectionMenuPresenter {
    shared: Rc<MacSelectionMenuShared>,
}

/// Handle clonable del estado compartido para que App W5c abra el popup
/// diferido sin acceder al presenter boxed ni al `WidgetTree`.
#[derive(Clone)]
pub(crate) struct MacSelectionMenuHandle {
    shared: Rc<MacSelectionMenuShared>,
}

impl MacSelectionMenuPresenter {
    /// Construye el presenter y su handle de wake.
    ///
    /// Devuelve `None` fuera del hilo principal, si el loop ya no puede recibir
    /// eventos o si la ventana no expone un `NSView` AppKit. En ese caso W5c no
    /// debe instalar presenter y W1 seguirá usando el menú engine.
    #[cfg_attr(not(test), allow(dead_code))] // W5c lo instala en la siguiente ola.
    pub(crate) fn new(
        window: Arc<Window>,
        proxy: EventLoopProxy<EngineEvent>,
    ) -> Option<(Self, MacSelectionMenuHandle)> {
        let mtm = MainThreadMarker::new()?;
        let is_appkit = window
            .window_handle()
            .ok()
            .is_some_and(|handle| matches!(handle.as_raw(), RawWindowHandle::AppKit(_)));
        if !is_appkit {
            return None;
        }
        let shared = Rc::new_cyclic(|weak| MacSelectionMenuShared {
            mtm,
            window,
            proxy,
            self_weak: Weak::clone(weak),
            state: RefCell::new(MenuState::default()),
            scheduled_target: RefCell::new(None),
            deferred_failure: Cell::new(None),
            active_menu: RefCell::new(None),
        });
        Some((
            Self {
                shared: Rc::clone(&shared),
            },
            MacSelectionMenuHandle { shared },
        ))
    }
}

impl MacSelectionMenuHandle {
    /// Agenda el popup pendiente para la próxima vuelta del main run loop.
    ///
    /// Debe llamarse desde `App::user_event` al recibir
    /// [`EngineEvent::SelectionMenuWake`], SIN mantener préstamos del
    /// `WidgetTree` ni del registro de presenters. NO abre el popup de forma
    /// síncrona: crea/retiene el target y agenda `openPending:` con
    /// `performSelector:withObject:afterDelay:0`. Devuelve `true` si agendó una
    /// apertura; `false` en un wake redundante o final (la app debe marcar
    /// `dirty` para que el pump drene el evento ya encolado). Antes de agendar
    /// drena un `deferred_failure` pendiente (N2/N3).
    #[cfg_attr(not(test), allow(dead_code))] // W5c lo invoca en la siguiente ola.
    pub(crate) fn handle_selection_menu_wake(&self) -> bool {
        self.shared.handle_wake()
    }
}

impl SelectionMenuPresenter for MacSelectionMenuPresenter {
    fn show(&mut self, request: &SelectionMenuRequest) -> SelectionMenuShow {
        self.shared.show(request)
    }

    fn update(&mut self, request: &SelectionMenuRequest) {
        self.shared.update(request);
    }

    fn hide(&mut self) {
        self.shared.hide();
    }

    fn poll(&mut self) -> Option<SelectionMenuEvent> {
        self.shared.poll()
    }
}

impl Drop for MacSelectionMenuPresenter {
    fn drop(&mut self) {
        // W1 ya llama `hide` al retirar el presenter; este Drop es idempotente
        // y garantiza que soltar el presenter no deje un `NSMenu` tracking.
        self.shared.hide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> SelectionMenuRect {
        SelectionMenuRect::new(x, y, width, height)
    }

    fn mask_copy() -> SelectionMenuMask {
        SelectionMenuMask::from_bits(SelectionMenuMask::COPY)
    }

    fn mask_all() -> SelectionMenuMask {
        SelectionMenuMask::ALL
    }

    #[test]
    fn menu_anchor_flips_non_flipped_view() {
        let anchor = menu_anchor(rect(10.0, 20.0, 30.0, 10.0), 100.0, 200.0, false);
        assert_eq!(anchor, MenuAnchor { x: 10.0, y: 170.0 });
    }

    #[test]
    fn menu_anchor_does_not_flip_flipped_view() {
        let anchor = menu_anchor(rect(10.0, 20.0, 30.0, 10.0), 100.0, 200.0, true);
        assert_eq!(anchor, MenuAnchor { x: 10.0, y: 30.0 });
    }

    #[test]
    fn menu_anchor_clamps_out_of_bounds() {
        let anchor = menu_anchor(rect(120.0, 300.0, 5.0, 5.0), 100.0, 200.0, false);
        assert_eq!(anchor, MenuAnchor { x: 100.0, y: 0.0 });
        let anchor = menu_anchor(rect(-20.0, -20.0, 5.0, 5.0), 100.0, 200.0, false);
        assert_eq!(anchor, MenuAnchor { x: 0.0, y: 200.0 });
    }

    #[test]
    fn flip_y_sanitizes_and_clamps() {
        assert_eq!(flip_y(0.0, 200.0), 200.0);
        assert_eq!(flip_y(50.0, 200.0), 150.0);
        assert_eq!(flip_y(250.0, 200.0), 0.0);
        assert_eq!(flip_y(-10.0, 200.0), 200.0);
        assert_eq!(flip_y(f32::NAN, 200.0), 200.0);
        assert_eq!(flip_y(10.0, f32::INFINITY), 0.0);
    }

    #[test]
    fn masked_actions_follow_canonical_order() {
        assert_eq!(masked_actions(mask_all()), MENU_ACTIONS.to_vec());
        assert_eq!(
            masked_actions(SelectionMenuMask::from_bits(
                SelectionMenuMask::SELECT_ALL | SelectionMenuMask::COPY
            )),
            vec![SelectionAction::Copy, SelectionAction::SelectAll]
        );
        assert!(masked_actions(SelectionMenuMask::default()).is_empty());
    }

    #[test]
    fn tags_and_shortcuts_match_contract() {
        assert_eq!(action_tag(SelectionAction::Copy), 1);
        assert_eq!(action_tag(SelectionAction::Cut), 2);
        assert_eq!(action_tag(SelectionAction::Paste), 4);
        assert_eq!(action_tag(SelectionAction::SelectAll), 8);
        assert_eq!(SelectionAction::Copy.shortcut_char(), 'c');
        assert_eq!(SelectionAction::Cut.shortcut_char(), 'x');
        assert_eq!(SelectionAction::Paste.shortcut_char(), 'v');
        assert_eq!(SelectionAction::SelectAll.shortcut_char(), 'a');
    }

    #[test]
    fn labels_match_current_engine_menu() {
        assert_eq!(SelectionAction::Copy.label(), "Copiar");
        assert_eq!(SelectionAction::Cut.label(), "Cortar");
        assert_eq!(SelectionAction::Paste.label(), "Pegar");
        assert_eq!(SelectionAction::SelectAll.label(), "Seleccionar todo");
    }

    #[test]
    fn pending_state_is_busy_and_updates_before_open() {
        let mut state: MenuState<u64> = MenuState::default();
        let first = rect(1.0, 2.0, 3.0, 4.0);
        let second = rect(5.0, 6.0, 7.0, 8.0);
        assert!(state.begin(1, first, mask_copy()));
        assert!(state.is_busy());
        assert!(!state.begin(2, first, mask_copy()));

        assert!(state.update(1, second, mask_all()));
        assert!(!state.update(2, second, mask_all()));
        assert!(state.start_tracking(1).is_none()); // todavía no está agendado.
        assert!(state.mark_scheduled(1));
        assert!(state.is_busy());
        assert!(!state.mark_scheduled(1)); // wake doble: no reagenda.
        assert!(state.update(1, first, mask_copy())); // sigue pendiente/agendada.

        let pending = state.start_tracking(1).expect("tracking");
        assert_eq!(pending.token, 1);
        assert_eq!(pending.rect, first);
        assert_eq!(pending.mask, mask_copy());
        assert!(state.is_busy());
        assert!(!state.begin(3, first, mask_copy()));
        assert!(!state.mark_scheduled(1));
    }

    #[test]
    fn update_ignores_stale_token_and_tracking_popup() {
        let mut state: MenuState<u64> = MenuState::default();
        let first = rect(1.0, 2.0, 3.0, 4.0);
        let second = rect(5.0, 6.0, 7.0, 8.0);
        assert!(state.begin(1, first, mask_copy()));
        assert!(!state.update(2, second, mask_all()));
        assert!(state.update(1, second, mask_all()));
        assert!(state.mark_scheduled(1));
        assert!(state.update(1, first, mask_copy()));
        let _ = state.start_tracking(1);
        assert!(!state.update(1, second, mask_all()));
    }

    #[test]
    fn hide_pending_cancels_without_event() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(1, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.hide().is_none());
        assert!(!state.is_busy());
        assert_eq!(state.poll(), None);
    }

    #[test]
    fn hide_scheduled_cancels_callback_without_event() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(1, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(1));
        assert!(state.hide().is_none());
        assert!(!state.is_busy());
        assert!(state.start_tracking(1).is_none());
        assert_eq!(state.poll(), None);
    }

    #[test]
    fn hide_tracking_suppresses_completion_event() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(1, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(1));
        let _ = state.start_tracking(1);
        assert_eq!(state.hide(), Some(1));
        assert!(!state.complete(1, Some(SelectionAction::Copy)));
        assert_eq!(state.poll(), None);
        assert!(!state.is_busy());
    }

    #[test]
    fn complete_emits_action_or_dismiss_once() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(7, rect(0.0, 0.0, 1.0, 1.0), mask_all()));
        assert!(state.mark_scheduled(7));
        let _ = state.start_tracking(7);
        assert!(state.complete(7, Some(SelectionAction::Cut)));
        assert_eq!(
            state.poll(),
            Some(MenuOutcome::Action {
                token: 7,
                action: SelectionAction::Cut
            })
        );
        assert_eq!(state.poll(), None);

        assert!(state.begin(8, rect(0.0, 0.0, 1.0, 1.0), mask_all()));
        assert!(state.mark_scheduled(8));
        let _ = state.start_tracking(8);
        assert!(state.complete(8, None));
        assert_eq!(state.poll(), Some(MenuOutcome::Dismiss { token: 8 }));
        assert_eq!(state.poll(), None);
    }

    #[test]
    fn complete_with_stale_token_keeps_tracking_session() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(1, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(1));
        let _ = state.start_tracking(1);
        assert!(!state.complete(2, Some(SelectionAction::Copy)));
        assert!(state.is_busy());
        assert_eq!(state.poll(), None);
        assert!(state.complete(1, None));
        assert_eq!(state.poll(), Some(MenuOutcome::Dismiss { token: 1 }));
    }

    #[test]
    fn fail_session_clears_scheduled_pending_and_emits_show_failed() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(5, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(5));
        assert!(state.fail_session(5));
        assert!(!state.is_busy());
        assert_eq!(state.poll(), Some(MenuOutcome::ShowFailed { token: 5 }));
        assert_eq!(state.poll(), None);
    }

    #[test]
    fn fail_session_clears_partial_tracking_and_emits_show_failed() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(6, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(6));
        let _ = state.start_tracking(6);
        assert!(state.fail_session(6));
        assert!(!state.is_busy());
        assert_eq!(state.poll(), Some(MenuOutcome::ShowFailed { token: 6 }));
        assert_eq!(state.poll(), None);
    }

    #[test]
    fn fail_session_or_defer_waits_for_state_borrow() {
        let state = RefCell::new(MenuState::<u64>::default());
        let deferred = Cell::new(None);
        {
            let mut state = state.borrow_mut();
            assert!(state.begin(10, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
            assert!(state.mark_scheduled(10));
        }

        let held = state.borrow_mut();
        assert_eq!(fail_session_or_defer(&state, &deferred, 10), None);
        assert_eq!(deferred.get(), Some(10));
        drop(held);

        assert_eq!(fail_session_or_defer(&state, &deferred, 10), Some(true));
        deferred.set(None);
        assert!(!state.borrow().is_busy());
        assert_eq!(
            state.borrow_mut().poll(),
            Some(MenuOutcome::ShowFailed { token: 10 })
        );
    }

    #[test]
    fn open_panic_guard_runs_recovery_and_emits_show_failed() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(9, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(9));
        let _ = state.start_tracking(9);

        let recovered = Cell::new(false);
        let completed = catch_open_unwind(
            || {
                panic!("simulado");
            },
            || {
                state.fail_session(9);
                recovered.set(true);
            },
        );
        assert!(!completed);
        assert!(recovered.get());
        assert!(!state.is_busy());
        assert_eq!(state.poll(), Some(MenuOutcome::ShowFailed { token: 9 }));
        assert_eq!(state.poll(), None);
    }

    #[test]
    fn cancel_pending_is_token_scoped_and_clears_scheduled() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(4, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(4));
        state.cancel_pending(5);
        assert!(state.is_busy());
        state.cancel_pending(4);
        assert!(!state.is_busy());
        assert!(state.start_tracking(4).is_none());
        assert_eq!(state.poll(), None);
    }

    #[test]
    fn old_callback_token_does_not_open_new_session() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(1, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(1));
        assert!(state.hide().is_none());

        assert!(state.begin(2, rect(2.0, 2.0, 1.0, 1.0), mask_all()));
        assert!(state.mark_scheduled(2));
        assert!(state.start_tracking(1).is_none()); // callback viejo: no toca.
        assert!(state.is_busy());
        let pending = state.start_tracking(2).expect("sesión nueva");
        assert_eq!(pending.token, 2);
    }

    #[test]
    fn session_can_restart_after_completion() {
        let mut state: MenuState<u64> = MenuState::default();
        assert!(state.begin(1, rect(0.0, 0.0, 1.0, 1.0), mask_copy()));
        assert!(state.mark_scheduled(1));
        let _ = state.start_tracking(1);
        assert!(state.complete(1, None));
        assert!(!state.is_busy());
        assert_eq!(state.poll(), Some(MenuOutcome::Dismiss { token: 1 }));

        assert!(state.begin(2, rect(2.0, 2.0, 1.0, 1.0), mask_all()));
        assert!(state.mark_scheduled(2));
        assert!(state.start_tracking(2).is_some());
    }
}
