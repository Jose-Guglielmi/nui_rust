//! Botón Back de Android (R03-B7).
//!
//! BACK llega como tecla o, en Android 13+, por `OnBackInvokedCallback`
//! ([`crate::android_platform_back`]); ambos caminos usan esta política.
//!
//! winit 0.30 mapea `KEYCODE_BACK` a `Key::Named(BrowserBack)` (algunos
//! backends usan `GoBack`): android-activity consume la tecla como `Handled` y
//! la `Activity` nunca recibe el evento. Este módulo
//! decide, con una función PURA, si el motor consume Back (IME/editor, menú de
//! selección o un handler de aplicación) o si debe terminar la Activity con
//! `Activity.finish()` por JNI.
//!
//! Los handlers públicos viven en `WidgetTree` y se despachan en orden LIFO
//! después de IME/editor y del menú de selección. El módulo se compila en el
//! host para probar la misma política; el camino JNI existe únicamente en
//! Android.
//!
//! Log obligatorio al terminar: `[R03-B7-LIFECYCLE] back -> finish`.

#[cfg(any(target_os = "android", test))]
use winit::keyboard::{Key, NamedKey};

/// Qué consume el botón Back antes de plantearse cerrar la Activity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackConsumer {
    /// Hay una sesión IME/editor con foco: se cierra el teclado/pierde foco.
    ImeOrEditor,
    /// Hay un action mode/menú de selección activo: se cierra.
    SelectionMenu,
    /// La app registró un handler y pidió consumir el Back.
    AppHandler,
}

/// Resultado de la política de Back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackAction {
    /// El evento queda consumido por el motor (no se cierra la Activity).
    Consumed(BackConsumer),
    /// Nadie lo consume: llamar `Activity.finish()`.
    Finish,
}

/// Estado observable que decide el Back (sin `WidgetTree` ni JNI).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BackState {
    /// Sesión de entrada de texto activa o un editor pidiendo/con foco IME.
    pub(crate) ime_or_editor: bool,
    /// Ruta de selección/action mode (o gesto pendiente) activa.
    pub(crate) selection_menu: bool,
    /// Un handler de aplicación consumió el Back.
    pub(crate) handler_consumes: bool,
}

/// Orden de consumo: IME/editor, menú de selección, handler; si nadie lo
/// atiende, terminar la Activity.
#[must_use]
pub(crate) fn back_action(state: BackState) -> BackAction {
    if state.ime_or_editor {
        BackAction::Consumed(BackConsumer::ImeOrEditor)
    } else if state.selection_menu {
        BackAction::Consumed(BackConsumer::SelectionMenu)
    } else if state.handler_consumes {
        BackAction::Consumed(BackConsumer::AppHandler)
    } else {
        BackAction::Finish
    }
}

/// Aplica la prioridad de Back y solo consulta handlers cuando las capas
/// nativas anteriores no lo consumen.
pub(crate) fn back_action_with_handler(
    mut state: BackState,
    handler: impl FnOnce() -> bool,
) -> BackAction {
    if state.ime_or_editor || state.selection_menu {
        return back_action(state);
    }
    state.handler_consumes = handler();
    back_action(state)
}

/// Qué hacer con un Back completo según el cierre en curso.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackRoute {
    /// Funcionamiento normal: lo atiende el primer consumidor.
    Consume,
    /// La app ya no funciona y `finish()` falló: reintentarlo.
    RetryFinish,
    /// Cierre aceptado: ya llega `Destroy`.
    Ignore,
}

#[cfg(any(target_os = "android", test))]
pub(crate) fn back_route(stopped: bool, needs_retry: bool) -> BackRoute {
    match (stopped, needs_retry) {
        (false, _) => BackRoute::Consume,
        (true, true) => BackRoute::RetryFinish,
        (true, false) => BackRoute::Ignore,
    }
}

/// Evento de la tecla Back, sin tipos de winit.
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackKey {
    /// `ACTION_DOWN`. `repeat`: la tecla seguía pulsada.
    Down { repeat: bool },
    /// `ACTION_UP`. `cancelled`: el sistema anuló la pulsación
    /// (`FLAG_CANCELED`); el usuario no soltó la tecla.
    Up { cancelled: bool },
}

/// Pulsaciones de Back en curso, una por dispositivo `D`.
///
/// Un `ACTION_UP` no siempre es un Back. Si la política de Android consume
/// otra tecla (`WAKEUP`, por ejemplo) con Back pulsado, `InputDispatcher`
/// anula Back con un `ACTION_UP` cancelado y, al soltarlo, entrega ADEMÁS el
/// `ACTION_UP` real, con el mismo `downTime`. Solo cuenta el que termina una
/// pulsación que empezó en esta ventana y nadie anuló, igual que
/// `KeyEvent.isTracking() && !isCanceled()` en una Activity Java.
///
/// Pertenece a la `App`, es decir, a una generación: la siguiente no hereda
/// pulsaciones. No usa tiempos: dos Back seguidos son dos acciones.
#[cfg(any(target_os = "android", test))]
#[derive(Debug)]
pub(crate) struct BackPresses<D> {
    held: Vec<D>,
}

#[cfg(any(target_os = "android", test))]
impl<D> Default for BackPresses<D> {
    fn default() -> Self {
        Self { held: Vec::new() }
    }
}

#[cfg(any(target_os = "android", test))]
impl<D: PartialEq> BackPresses<D> {
    /// Registra un evento. `true` si completa una pulsación: toca actuar.
    #[must_use]
    pub(crate) fn key(&mut self, device: D, key: BackKey) -> bool {
        let held = self.held.iter().position(|held| *held == device);
        match key {
            BackKey::Down { repeat } => {
                // Una repetición suelta es de una pulsación anulada o que
                // empezó en otra ventana.
                if held.is_none() && !repeat {
                    self.held.push(device);
                }
                false
            }
            BackKey::Up { cancelled } => {
                if let Some(index) = held {
                    self.held.swap_remove(index);
                }
                held.is_some() && !cancelled
            }
        }
    }

    /// La ventana perdió el foco o se suspendió: lo pulsado ya no cuenta.
    pub(crate) fn cancel_all(&mut self) {
        self.held.clear();
    }
}

/// ¿La tecla lógica es Back? Acepta `BrowserBack` y `GoBack`, los dos mapeos
/// documentados por winit/android-activity.
#[must_use]
#[cfg(any(target_os = "android", test))]
pub(crate) fn is_back_key(key: &Key) -> bool {
    matches!(key, Key::Named(NamedKey::BrowserBack | NamedKey::GoBack))
}

/// Operación de `Activity` que el motor invoca por JNI.
#[cfg(target_os = "android")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivityCall {
    /// `finish()`. Puede llamarse desde el hilo del event loop.
    Finish,
    /// `recreate()`. Solo en el hilo Java de la UI.
    Recreate,
    /// `isFinishing()`. Consulta sin efectos.
    IsFinishing,
    /// `onWindowFocusChanged(true)`, solo si la Activity vive y su ventana ya
    /// tiene el foco. Solo en el hilo Java de la UI. Ver
    /// [`resend_window_focus`].
    ResendWindowFocus,
}

/// Pide que Android repita a esta Activity el aviso de foco si su ventana ya
/// lo tiene.
///
/// `recreate()` conserva la ventana: la Activity nueva hereda una que ya está
/// enfocada y Android no vuelve a llamar a `onWindowFocusChanged(true)`. Sin el
/// aviso, winit conserva lo último que oyó en el proceso (un static) y, si fue
/// la pérdida de foco de la Activity anterior, la generación nueva se cree sin
/// foco: no abre el IME y deja cerrados el clipboard y el menú nativo.
///
/// Se llama una vez por generación, al crear la ventana. No sondea: si la
/// ventana aún no tiene foco, el job no hace nada y el aviso normal llegará
/// después. Un aviso repetido es inocuo.
#[cfg(target_os = "android")]
pub(crate) fn resend_window_focus(app: &winit::platform::android::activity::AndroidApp) {
    let target = app.clone();
    app.run_on_java_main_thread(Box::new(move || {
        call_activity(
            target.vm_as_ptr(),
            target.activity_as_ptr(),
            ActivityCall::ResendWindowFocus,
        );
    }));
}

/// Llama a `activity.resolveEngineBusy(owner, owner_unusable)` y devuelve su
/// código, o 0 si la Activity no tiene ese método o la llamada falla.
///
/// Debe llamarse en el hilo principal Java. Mismas reglas FFI que
/// [`call_activity`]; el llamador mantiene vivos los `AndroidApp` de ambas.
#[cfg(target_os = "android")]
pub(crate) fn resolve_engine_busy(
    vm_ptr: *mut std::ffi::c_void,
    activity_ptr: *mut std::ffi::c_void,
    owner_ptr: *mut std::ffi::c_void,
    owner_unusable: bool,
) -> i32 {
    use jni::errors::Error;
    use jni::objects::{Global, JObject};
    use jni::sys::jobject;
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{DEFAULT_LOCAL_FRAME_CAPACITY, Env, JValue, jni_sig, jni_str};

    if vm_ptr.is_null() || activity_ptr.is_null() || owner_ptr.is_null() {
        return 0;
    }
    // SAFETY: `JavaVM*` del proceso, de `AndroidApp::vm_as_ptr()`.
    let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
    let result: Result<i32, Error> = vm.attach_current_thread_with_config(
        || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
        Some(DEFAULT_LOCAL_FRAME_CAPACITY),
        |env: &mut Env<'_>| -> Result<i32, Error> {
            if env.exception_check() {
                env.exception_clear();
            }
            let raw_activity = activity_ptr as jobject;
            let raw_owner = owner_ptr as jobject;
            // SAFETY: global refs ajenos y vivos; `Cast` no los borra.
            let activity = unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw_activity) }?;
            // SAFETY: ídem.
            let owner = unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw_owner) }?;
            let owner: &JObject<'_> = &owner;
            let code = env
                .call_method(
                    &activity as &JObject<'_>,
                    jni_str!("resolveEngineBusy"),
                    jni_sig!("(Landroid/app/Activity;Z)I"),
                    &[JValue::Object(owner), JValue::Bool(owner_unusable)],
                )
                .and_then(|value| value.i());
            if env.exception_check() {
                env.exception_clear();
            }
            code
        },
    );
    result.unwrap_or_else(|err| {
        eprintln!("[android-close] resolveEngineBusy: {err}");
        0
    })
}

/// Invoca `call` sobre la Activity.
///
/// Obtiene la `JavaVM` del puntero crudo de `AndroidApp`, se adjunta a la JVM
/// (mismo patrón que `android_clipboard`/`android_insets`) y limpia cualquier
/// excepción pendiente. Nunca paniquea: sin punteros, fallo de adjunción o
/// excepción devuelve `false`. `Finish` solo devuelve `true` si después
/// `isFinishing()` lo confirma: una subclase puede redefinir `finish()`.
///
/// # Seguridad FFI
///
/// * `vm_ptr` es el `JavaVM*` del proceso que expone `AndroidApp::vm_as_ptr`;
///   `JavaVM::from_raw` solo guarda el puntero, no lo posee.
/// * `activity_ptr` es el global ref de la Activity que expone
///   `AndroidApp::activity_as_ptr`; la posee `android-activity` y el llamador
///   mantiene vivo su `AndroidApp` durante toda la llamada. `as_cast_raw` es
///   la API documentada para un global ref ajeno y no lo borra.
#[cfg(target_os = "android")]
pub(crate) fn call_activity(
    vm_ptr: *mut std::ffi::c_void,
    activity_ptr: *mut std::ffi::c_void,
    call: ActivityCall,
) -> bool {
    use jni::errors::Error;
    use jni::objects::{Global, JObject};
    use jni::sys::jobject;
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{DEFAULT_LOCAL_FRAME_CAPACITY, Env, JValue, jni_sig, jni_str};

    #[cfg(feature = "qa-fault-injection")]
    if call == ActivityCall::Finish && crate::qa_faults::take(crate::qa_faults::Fault::Finish) {
        return false;
    }
    #[cfg(feature = "qa-fault-injection")]
    if call == ActivityCall::Recreate && crate::qa_faults::take(crate::qa_faults::Fault::Recreate) {
        return false;
    }
    if vm_ptr.is_null() || activity_ptr.is_null() {
        return false;
    }
    // SAFETY: el puntero se capturó de `AndroidApp::vm_as_ptr()` y apunta al
    // `JavaVM*` del proceso; `from_raw` no adjunta ni posee el hilo.
    let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
    let result: Result<bool, Error> = vm.attach_current_thread_with_config(
        || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
        Some(DEFAULT_LOCAL_FRAME_CAPACITY),
        |env: &mut Env<'_>| -> Result<bool, Error> {
            // `Ignore` puede dejar pendiente una excepción previa: se limpia
            // antes de encadenar JNI para que `exception_check` sea fiable.
            if env.exception_check() {
                env.exception_clear();
            }
            let raw_activity = activity_ptr as jobject;
            // SAFETY: global ref ajeno; no se toma propiedad y el `Cast` no
            // borra la referencia al soltar.
            let activity_cast =
                unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw_activity) }?;
            let activity: &JObject<'_> = &activity_cast;
            let result = match call {
                ActivityCall::Finish => env
                    .call_method(activity, jni_str!("finish"), jni_sig!("()V"), &[])
                    .and_then(|_| {
                        env.call_method(activity, jni_str!("isFinishing"), jni_sig!("()Z"), &[])
                    })
                    .and_then(|finishing| finishing.z()),
                ActivityCall::Recreate => env
                    .call_method(activity, jni_str!("recreate"), jni_sig!("()V"), &[])
                    .map(|_| true),
                ActivityCall::IsFinishing => env
                    .call_method(activity, jni_str!("isFinishing"), jni_sig!("()Z"), &[])
                    .and_then(|finishing| finishing.z()),
                ActivityCall::ResendWindowFocus => {
                    // Sin `?`: una excepción debe llegar a la limpieza de abajo.
                    let mut ask = |name| {
                        env.call_method(activity, name, jni_sig!("()Z"), &[])
                            .and_then(|value| value.z())
                    };
                    // Una Activity destruida puede compartir el DecorView con
                    // la que la sustituyó.
                    let focused = ask(jni_str!("isDestroyed"))
                        .and_then(|destroyed| Ok(!destroyed && ask(jni_str!("hasWindowFocus"))?));
                    match focused {
                        Ok(true) => env
                            .call_method(
                                activity,
                                jni_str!("onWindowFocusChanged"),
                                jni_sig!("(Z)V"),
                                &[JValue::Bool(true)],
                            )
                            .map(|_| true),
                        other => other,
                    }
                }
            };
            if env.exception_check() {
                env.exception_clear();
                return Ok(false);
            }
            result
        },
    );
    matches!(result, Ok(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_finishes_when_nothing_consumes() {
        assert_eq!(back_action(BackState::default()), BackAction::Finish);
    }

    #[test]
    fn ime_editor_wins_over_menu_and_handler() {
        let state = BackState {
            ime_or_editor: true,
            selection_menu: true,
            handler_consumes: true,
        };
        assert_eq!(
            back_action(state),
            BackAction::Consumed(BackConsumer::ImeOrEditor)
        );
    }

    #[test]
    fn selection_menu_wins_over_handler() {
        let state = BackState {
            ime_or_editor: false,
            selection_menu: true,
            handler_consumes: true,
        };
        assert_eq!(
            back_action(state),
            BackAction::Consumed(BackConsumer::SelectionMenu)
        );
    }

    #[test]
    fn handler_consumes_without_ime_or_menu() {
        let state = BackState {
            ime_or_editor: false,
            selection_menu: false,
            handler_consumes: true,
        };
        assert_eq!(
            back_action(state),
            BackAction::Consumed(BackConsumer::AppHandler)
        );
    }

    #[test]
    fn detects_browser_back_and_go_back() {
        assert!(is_back_key(&Key::Named(NamedKey::BrowserBack)));
        assert!(is_back_key(&Key::Named(NamedKey::GoBack)));
        assert!(!is_back_key(&Key::Named(NamedKey::Escape)));
        assert!(!is_back_key(&Key::Character("x".into())));
    }

    // ---- P039: una pulsación, como máximo una acción ---------------------

    use crate::android_close::{CloseReason, CloseState};
    use BackKey::{Down, Up};

    const DOWN: BackKey = Down { repeat: false };
    const REPEAT: BackKey = Down { repeat: true };
    const UP: BackKey = Up { cancelled: false };
    const CANCELLED: BackKey = Up { cancelled: true };

    /// Una generación del motor: las pulsaciones, la política de consumo y el
    /// cierre reales; solo el árbol y el Navigator se simulan.
    struct Engine {
        presses: BackPresses<i32>,
        close: CloseState,
        quarantined: bool,
        finish_ok: bool,
        ime: bool,
        selection: bool,
        menu: bool,
        app_handler: bool,
        /// Rutas por encima de la raíz.
        routes: u32,
        log: Vec<&'static str>,
    }

    impl Engine {
        fn new(routes: u32) -> Self {
            Self {
                presses: BackPresses::default(),
                close: CloseState::default(),
                quarantined: false,
                finish_ok: true,
                ime: false,
                selection: false,
                menu: false,
                app_handler: false,
                routes,
                log: Vec::new(),
            }
        }

        fn send(&mut self, device: i32, key: BackKey) {
            if self.presses.key(device, key) && !self.close.halted() {
                self.back();
            }
        }

        /// BACK de `OnBackInvokedCallback`, como `App::user_event`.
        fn platform(&mut self) {
            let retry = self.close.wants_retry() || (self.quarantined && !self.close.halted());
            match back_route(self.quarantined || self.close.halted(), retry) {
                BackRoute::Consume => self.back(),
                BackRoute::RetryFinish => {
                    let ok = self.finish_ok;
                    let _ = self.close.request(CloseReason::Fatal, || ok);
                    self.log.push("retry");
                }
                BackRoute::Ignore => {}
            }
        }

        fn keys(mut self, keys: &[BackKey]) -> Self {
            for key in keys {
                self.send(1, *key);
            }
            self
        }

        fn back(&mut self) {
            let state = BackState {
                ime_or_editor: self.ime,
                selection_menu: self.selection || self.menu,
                handler_consumes: false,
            };
            let (app, routes) = (self.app_handler, self.routes);
            match back_action_with_handler(state, || app || routes > 0) {
                BackAction::Consumed(BackConsumer::ImeOrEditor) => {
                    self.ime = false;
                    self.log.push("ime");
                }
                BackAction::Consumed(BackConsumer::SelectionMenu) => {
                    (self.selection, self.menu) = (false, false);
                    self.log.push("selection");
                }
                BackAction::Consumed(BackConsumer::AppHandler) if app => self.log.push("app"),
                BackAction::Consumed(BackConsumer::AppHandler) => {
                    self.routes -= 1;
                    self.log.push("pop");
                }
                BackAction::Finish => {
                    let ok = self.finish_ok;
                    let _ = self.close.request(CloseReason::Back, || ok);
                    self.log.push("finish");
                }
            }
        }
    }

    /// Acciones que produce una secuencia con tres rutas apiladas.
    fn actions(keys: &[BackKey]) -> usize {
        Engine::new(3).keys(keys).log.len()
    }

    #[test]
    fn p039_una_pulsacion_normal_actua_una_vez() {
        assert_eq!(actions(&[DOWN]), 0, "se actúa al soltar");
        assert_eq!(actions(&[DOWN, UP]), 1);
    }

    /// Secuencia capturada en Android: DOWN, UP con FLAG_CANCELED y UP real,
    /// los tres con el mismo `downTime`.
    #[test]
    fn p039_wakeup_durante_back_no_lo_duplica() {
        assert!(actions(&[DOWN, CANCELLED, UP]) <= 1);
        // Como una Activity Java: lo anulado no navega, ni siquiera al soltar.
        assert_eq!(actions(&[DOWN, CANCELLED, UP]), 0);
        // En la raíz tampoco cierra la app.
        assert!(Engine::new(0).keys(&[DOWN, CANCELLED, UP]).log.is_empty());
    }

    /// WAKEUP no llega al motor: antes o después de Back no deja rastro.
    #[test]
    fn p039_wakeup_fuera_de_la_pulsacion_no_influye() {
        assert_eq!(actions(&[]), 0);
        assert_eq!(actions(&[DOWN, UP]), 1);
    }

    #[test]
    fn p039_back_cancelado_no_actua_y_el_siguiente_si() {
        assert_eq!(actions(&[DOWN, CANCELLED]), 0);
        assert_eq!(actions(&[DOWN, CANCELLED, DOWN, UP]), 1);
        assert_eq!(actions(&[DOWN, CANCELLED, UP, DOWN, UP]), 1);
    }

    #[test]
    fn p039_soltar_sin_pulsar_no_actua() {
        assert_eq!(actions(&[UP]), 0);
        assert_eq!(actions(&[CANCELLED]), 0);
    }

    #[test]
    fn p039_eventos_duplicados_cuentan_una_vez() {
        assert_eq!(actions(&[DOWN, DOWN, UP]), 1);
        assert_eq!(actions(&[DOWN, UP, UP]), 1);
    }

    #[test]
    fn p039_pulsacion_larga_actua_una_vez() {
        assert_eq!(actions(&[DOWN, REPEAT, REPEAT, REPEAT, UP]), 1);
        // Anulada a mitad: las repeticiones no la reviven.
        assert_eq!(actions(&[DOWN, CANCELLED, REPEAT, UP]), 0);
        // Empezó en otra ventana: aquí solo llegan repeticiones.
        assert_eq!(actions(&[REPEAT, REPEAT, UP]), 0);
    }

    #[test]
    fn p039_dos_y_tres_back_seguidos_son_dos_y_tres_acciones() {
        assert_eq!(actions(&[DOWN, UP, DOWN, UP]), 2);
        assert_eq!(actions(&[DOWN, UP, DOWN, UP, DOWN, UP]), 3);
    }

    /// Cambio de foco o suspensión entre pulsar y soltar.
    #[test]
    fn p039_perder_el_foco_anula_la_pulsacion() {
        let mut engine = Engine::new(3).keys(&[DOWN]);
        engine.presses.cancel_all();
        let engine = engine.keys(&[UP]);
        assert!(engine.log.is_empty());
        assert_eq!(engine.keys(&[DOWN, UP]).log, ["pop"]);
    }

    /// Destrucción y generación nueva entre pulsar y soltar.
    #[test]
    fn p039_una_generacion_no_hereda_pulsaciones() {
        let previous = Engine::new(3).keys(&[DOWN]);
        let next = Engine::new(3).keys(&[UP]);
        assert!(previous.log.is_empty() && next.log.is_empty());
        assert_eq!(next.keys(&[DOWN, UP]).log, ["pop"]);
    }

    #[test]
    fn p039_dos_dispositivos_son_independientes() {
        let mut engine = Engine::new(3);
        engine.send(1, DOWN);
        engine.send(2, UP);
        assert!(engine.log.is_empty(), "soltar en otro dispositivo");
        engine.send(2, DOWN);
        engine.send(2, CANCELLED);
        engine.send(1, UP);
        engine.send(2, UP);
        assert_eq!(engine.log, ["pop"]);
        engine.send(1, DOWN);
        engine.send(2, DOWN);
        engine.send(2, UP);
        engine.send(1, UP);
        assert_eq!(engine.log.len(), 3);
    }

    /// Un Back recorre un solo consumidor; el orden es el de siempre.
    #[test]
    fn p039_cada_back_llega_a_un_solo_consumidor() {
        let mut engine = Engine::new(1);
        (engine.ime, engine.selection) = (true, true);
        let engine = engine.keys(&[DOWN, UP]);
        assert_eq!(engine.log, ["ime"]);
        let engine = engine.keys(&[DOWN, UP, DOWN, UP, DOWN, UP]);
        assert_eq!(engine.log, ["ime", "selection", "pop", "finish"]);
    }

    #[test]
    fn p039_teclado_seleccion_y_menu_con_back_anulado() {
        for (ime, selection, menu, expected) in [
            (true, false, false, "ime"),
            (false, true, false, "selection"),
            (false, false, true, "selection"),
        ] {
            let mut engine = Engine::new(1);
            (engine.ime, engine.selection, engine.menu) = (ime, selection, menu);
            let engine = engine.keys(&[DOWN, CANCELLED, UP]);
            assert!(engine.log.is_empty(), "{expected}");
            assert_eq!(engine.keys(&[DOWN, UP]).log, [expected]);
        }
    }

    #[test]
    fn p039_consumido_por_la_app_no_cierra() {
        let mut engine = Engine::new(0);
        engine.app_handler = true;
        let engine = engine.keys(&[DOWN, UP, UP]);
        assert_eq!(engine.log, ["app"]);
        assert!(!engine.close.halted());
    }

    #[test]
    fn p039_sin_consumidor_pide_finish_una_vez() {
        let engine = Engine::new(0).keys(&[DOWN, UP, UP, DOWN, UP]);
        assert_eq!(engine.log, ["finish"]);
        assert!(engine.close.halted());
    }

    #[test]
    fn p039_finish_fallido_admite_otro_back() {
        let mut engine = Engine::new(0);
        engine.finish_ok = false;
        let mut engine = engine.keys(&[DOWN, UP, UP]);
        assert_eq!(engine.log, ["finish"], "el UP sobrante no reintenta");
        engine.finish_ok = true;
        let engine = engine.keys(&[DOWN, UP]);
        assert_eq!(engine.log, ["finish", "finish"]);
        assert!(engine.close.halted());
    }

    /// Las pulsaciones se vacían: nada crece con el uso.
    #[test]
    fn p039_no_acumula_estado() {
        let mut presses = BackPresses::default();
        for device in 0..1000 {
            let _ = presses.key(device % 3, DOWN);
            let _ = presses.key(device % 3, if device % 2 == 0 { UP } else { CANCELLED });
        }
        assert!(presses.held.is_empty());
    }

    // ---- P043: BACK de Android 13+ (`OnBackInvokedCallback`) --------------

    #[test]
    fn p043_cada_callback_es_una_accion() {
        for times in 1..=3 {
            let mut engine = Engine::new(3);
            (0..times).for_each(|_| engine.platform());
            assert_eq!(engine.log, vec!["pop"; times]);
        }
    }

    /// Android 16 llama al callback al soltar y entrega ADEMÁS la tecla a la
    /// cola nativa, con el `ACTION_UP` cancelado.
    #[test]
    fn p043_el_callback_y_su_tecla_son_una_accion() {
        let mut engine = Engine::new(3);
        for expected in 1..=2 {
            engine.send(1, DOWN);
            engine.platform();
            engine.send(1, CANCELLED);
            assert_eq!(engine.log.len(), expected);
        }
        // WAKEUP en medio: un UP cancelado de más.
        engine.send(1, DOWN);
        engine.send(1, CANCELLED);
        engine.platform();
        engine.send(1, CANCELLED);
        assert_eq!(engine.log.len(), 3);
    }

    #[test]
    fn p043_el_callback_respeta_el_orden_de_consumo() {
        let mut engine = Engine::new(1);
        (engine.ime, engine.selection) = (true, true);
        (0..5).for_each(|_| engine.platform());
        assert_eq!(engine.log, ["ime", "selection", "pop", "finish"]);
    }

    #[test]
    fn p043_un_handler_que_consume_no_cierra() {
        let mut engine = Engine::new(0);
        engine.app_handler = true;
        engine.platform();
        assert_eq!(engine.log, ["app"]);
        assert!(!engine.close.halted());
    }

    #[test]
    fn p043_finish_fallido_admite_otro_callback() {
        let mut engine = Engine::new(0);
        engine.finish_ok = false;
        engine.platform();
        assert!(!engine.close.halted());
        engine.finish_ok = true;
        engine.platform();
        engine.platform();
        assert_eq!(engine.log, ["finish", "finish"]);
    }

    /// En cuarentena no se llama a la app: solo se reintenta el cierre.
    #[test]
    fn p043_en_cuarentena_solo_reintenta_finish() {
        let mut engine = Engine::new(3);
        (engine.quarantined, engine.finish_ok) = (true, false);
        engine.platform();
        engine.platform();
        engine.finish_ok = true;
        engine.platform();
        engine.platform();
        assert_eq!(engine.log, ["retry", "retry", "retry"]);
        assert_eq!(engine.routes, 3);
    }

    #[test]
    fn p043_tras_destroy_se_ignora() {
        let mut engine = Engine::new(3);
        let _ = engine.close.destroy_received();
        engine.platform();
        assert!(engine.log.is_empty());
    }
}
