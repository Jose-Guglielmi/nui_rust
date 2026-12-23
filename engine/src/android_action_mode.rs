//! Presenter JNI Android del menú nativo de selección sobre el protocolo
//! neutral [`crate::text_selection`] (W1).
//!
//! Este módulo es SOLO el transporte entre la clase Java congelada
//! `com.thinkly.engine.android.ActionModeNativeActivity` y el presenter
//! privado que W1 instala en el hilo UI. No crea widgets, no aplica acciones
//! de edición y no sustituye el fallback engine-owned: si la Activity no
//! expone la clase, `install` devuelve `None` y el menú custom sigue siendo el
//! camino.
//!
//! # Contrato Java (fuente de verdad, congelado)
//!
//! Métodos de instancia:
//!
//! * `enableSelectionActionMode(I)V`
//! * `showSelectionActionMode(JFFFFI)V`
//! * `updateSelectionActionMode(JFFFFI)V`
//! * `hideSelectionActionMode(J)V`
//!
//! Callback nativo (uno solo):
//!
//! * `nativeSelectionActionMode(JII)V` — `token:jlong`, `event:jint`,
//!   `bits:jint`.
//!
//! Los argumentos `F` son el rect LÓGICO de ventana `(x, y, width, height)`.
//! Java obtiene la densidad de su `Resources`/`DisplayMetrics`; Rust nunca
//! multiplica por `scale_factor` ni transporta píxeles físicos. `I` es la
//! máscara de acciones.
//!
//! `event`: `1 = Action`, `2 = Dismiss`, `3 = ShowFailed`.
//! `bits` (solo `Action`): `Copy = 1`, `Cut = 2`, `Paste = 4`,
//! `SelectAll = 8`; un valor combinado o desconocido se descarta.
//!
//! # Direcciones y threads
//!
//! * Rust → Java: SIEMPRE programado en el hilo Java principal con
//!   `AndroidApp::run_on_java_main_thread`. Este módulo no bloquea esperando a
//!   la UI ni guarda un `Env`/`AttachGuard`.
//! * Java → Rust: el callback nativo NO toca el árbol, no llama a Java y no
//!   hace trabajo pesado. Valida token/evento/bit, copia un evento pequeño a
//!   una mailbox ACOTADA y despierta el loop con el wake coalescido de la
//!   integración (`EngineEvent::SelectionMenuWake`).
//! * La detección de la Activity usa `get_object_class` + `get_superclass`
//!   (nunca `FindClass` de la clase de la app). `RegisterNatives` y
//!   `enableSelectionActionMode(1)` se programan en el hilo Java.
//!   No hay `System.loadLibrary` ni `JNI_OnLoad`.
//!
//! # Ownership y generaciones
//!
//! Hay como máximo UN presenter activo por proceso. Un router global
//! (`Mutex<Option<RouterEntry>>`) guarda la generación monótona y una `Weak`
//! al estado compartido. Un `destroy`/`Drop` viejo solo retira su entrada si
//! la generación coincide. El callback resuelve la `Weak` bajo el lock y la
//! suelta ANTES de encolar o despertar.
//!
//! La `Activity` no se posee: se guarda un clon de `AndroidApp` y, dentro de
//! cada job JNI, se crea un `JObject::from_raw` PRESTADO desde
//! `activity_as_ptr()`. Nunca se envuelve en `Global`/`Auto` (doble free).
//!
//! # Pérdida de foco transitoria (Java)
//!
//! El framework Android puede destruir el `ActionMode` flotante cuando la
//! ventana pierde foco de forma transitoria (p. ej. al abrir el IME). Java
//! conserva token/rect/mask y decide en su hilo UI si el cierre fue
//! transitorio, recreando el modo directamente al recuperar el foco. Este
//! presenter no interviene: no hay `refresh` nativo ni se añaden métodos JNI.
//!
//! # Fallos
//!
//! Cualquier error JNI en show/update se marca fail-closed: se limpia la
//! excepción pendiente, se encola un `ShowFailed` para que W1 abra el fallback
//! custom una vez y el presenter deja de aceptar sesiones nuevas. Un fallo de
//! `hide`/disable se registra y se traga (la sesión queda oculta/descartada),
//! porque ese cleanup no puede resucitar ni romper un presenter posterior.
//!
//! # QA (honestidad)
//!
//! Los tests de host cubren la parte pura: descriptores, validación
//! token/evento/bit, mailbox acotada, coalescencia del wake y scoping de
//! generaciones. NO demuestran que el menú funcione en dispositivo: la cadena
//! real necesita la Activity Java con `ActionModeNativeActivity` viva.

#![cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
// En builds de host SIN tests este módulo no se compila (declaración
// `cfg(any(android, test))`); en tests de host la parte android no existe y
// varios helpers solo se usan desde los tests.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::text_selection::SelectionAction;

/// Nombre exacto del único callback nativo.
const NATIVE_METHOD_NAME: &str = "nativeSelectionActionMode";

/// Descriptor JNI exacto del callback nativo (`token:jlong`, `event:jint`,
/// `bits:jint`).
const NATIVE_METHOD_SIG: &str = "(JII)V";

/// Descriptores de los métodos de instancia Java (verificados).
#[allow(dead_code)] // Verificado por tests; la ejecución usa literales `jni_sig!`.
const ENABLE_METHOD_SIG: &str = "(I)V";
#[allow(dead_code)]
const SHOW_METHOD_SIG: &str = "(JFFFFI)V";
#[allow(dead_code)]
const UPDATE_METHOD_SIG: &str = "(JFFFFI)V";
#[allow(dead_code)]
const HIDE_METHOD_SIG: &str = "(J)V";

/// Eventos del protocolo Java.
const EVENT_ACTION: i32 = 1;
const EVENT_DISMISS: i32 = 2;
const EVENT_SHOW_FAILED: i32 = 3;

/// Capacidad de la mailbox Java → Rust. El callback descarta el evento MÁS
/// VIEJO al desbordar: el menú nativo produce pocos eventos por sesión y la
/// prioridad es conservar el más reciente (p. ej. un `Dismiss`/`ShowFailed`).
const MAILBOX_CAPACITY: usize = 16;

/// Evento pequeño y `Copy` que viaja del callback a la mailbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawEvent {
    Action(SelectionAction),
    Dismiss,
    ShowFailed,
}

/// Callback ya validado (token crudo + evento). No contiene referencias JNI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawCallback {
    token: u64,
    event: RawEvent,
}

/// Motivo por el que un callback se descarta sin tocar la mailbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallbackRejection {
    /// Token no positivo, nulo o distinto de la sesión vigente.
    Token,
    /// Código de evento desconocido.
    Event,
    /// `Action` con un bit que no representa una sola acción.
    Bits,
}

/// Resultado de encolar un evento.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MailboxPush {
    Enqueued,
    /// La cola estaba llena: se descartó el elemento más viejo.
    DroppedOldest,
}

/// Cola acotada de callbacks Java. Host-pura (sin JNI) para poder testearla.
#[derive(Debug)]
struct RawMailbox {
    queue: VecDeque<RawCallback>,
    capacity: usize,
}

impl RawMailbox {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            queue: VecDeque::with_capacity(capacity.max(1)),
            capacity: capacity.max(1),
        }
    }

    fn push(&mut self, callback: RawCallback) -> MailboxPush {
        let mut outcome = MailboxPush::Enqueued;
        if self.queue.len() >= self.capacity {
            self.queue.pop_front();
            outcome = MailboxPush::DroppedOldest;
        }
        self.queue.push_back(callback);
        outcome
    }

    fn pop(&mut self) -> Option<RawCallback> {
        self.queue.pop_front()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn len(&self) -> usize {
        self.queue.len()
    }
}

/// Convierte un `jlong` a token sin envolver. Java reserva el 0.
fn token_from_jlong(raw: i64) -> Option<u64> {
    let token = u64::try_from(raw).ok()?;
    (token != 0).then_some(token)
}

/// Convierte un token interno a `jlong` sin envolver.
fn token_to_jlong(token: u64) -> Option<i64> {
    i64::try_from(token).ok()
}

/// Valida un callback Java contra la sesión vigente.
///
/// * Token positivo y EXACTAMENTE el vigente (`0` = sin sesión → descartar).
/// * `Action` exige un bit único 1/2/4/8. `Dismiss`/`ShowFailed` no llevan
///   acción y su campo `bits` se ignora.
/// * La pertenencia de esa acción a la MÁSCARA visible de la sesión NO se
///   decide aquí: W1 la contrasta en `poll_platform_selection_menu` y una
///   acción fuera de máscara se trata fail-closed (como `Dismiss`, sin
///   despachar). Así el transporte no duplica estado de la sesión.
fn decode_callback(
    raw_token: i64,
    raw_event: i32,
    raw_bits: i32,
    current_token: u64,
) -> Result<RawCallback, CallbackRejection> {
    let token = token_from_jlong(raw_token).ok_or(CallbackRejection::Token)?;
    if current_token == 0 || token != current_token {
        return Err(CallbackRejection::Token);
    }
    let event = match raw_event {
        EVENT_ACTION => {
            let bits = u8::try_from(raw_bits).map_err(|_| CallbackRejection::Bits)?;
            let action = SelectionAction::from_bit(bits).ok_or(CallbackRejection::Bits)?;
            RawEvent::Action(action)
        }
        EVENT_DISMISS => RawEvent::Dismiss,
        EVENT_SHOW_FAILED => RawEvent::ShowFailed,
        _ => return Err(CallbackRejection::Event),
    };
    Ok(RawCallback { token, event })
}

/// ¿Un wake debe llamar al closure de integración?
///
/// Devuelve `true` solo para el primer wake armado; el consumidor lo rearma
/// al drenar (`clear_wake`). Evita tormentas de eventos de usuario.
fn should_wake(armed: &AtomicBool) -> bool {
    !armed.swap(true, Ordering::AcqRel)
}

/// Rearma el coalescedor tras drenar.
fn clear_wake(armed: &AtomicBool) {
    armed.store(false, Ordering::Release);
}

/// Política de `Disable`: un cleanup viejo solo puede tocar Java si el router
/// está vacío (su propia entrada ya se retiró) o sigue conteniendo SU
/// generación. Una generación distinta es un presenter B y no se deshabilita.
fn disable_generation_allowed(current_generation: Option<u64>, generation: u64) -> bool {
    match current_generation {
        Some(current) => current == generation,
        None => true,
    }
}

/// Resultado abstracto de UN `RegisterNatives` sobre una clase de la cadena.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegisterAttempt {
    /// La clase declaró el nativo y quedó registrado.
    Registered,
    /// La clase concreta no lo declara (lo hereda o no existe): hay que subir.
    NotDeclared,
}

/// Próximo paso tras un intento de registro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegisterStep {
    /// Ya está registrado: NO se tocan superclases innecesariamente.
    Stop,
    /// La subclase no lo declara: limpiar la excepción pendiente y ascender.
    Ascend,
}

/// Política pura de la caminata de superclases para `RegisterNatives`.
fn register_step(attempt: RegisterAttempt) -> RegisterStep {
    match attempt {
        RegisterAttempt::Registered => RegisterStep::Stop,
        RegisterAttempt::NotDeclared => RegisterStep::Ascend,
    }
}

/// Una petición sin acciones visibles (`bits == 0`) no debe abrir ni publicar
/// una sesión nativa: se responde `Unavailable` sin tocar token/job/`Busy`.
fn show_has_visible_actions(mask_bits: u8) -> bool {
    mask_bits != 0
}

#[cfg(target_os = "android")]
mod backend {
    use super::*;
    use crate::text_selection::{
        SelectionMenuEvent, SelectionMenuPresenter, SelectionMenuRect, SelectionMenuRequest,
        SelectionMenuShow, SelectionMenuToken,
    };
    use jni::errors::Error;
    use jni::objects::JObject;
    use jni::sys::{jint, jlong, jobject};
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{Env, EnvUnowned, JValue, NativeMethod, jni_sig, jni_sig_jstr, jni_str};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, Weak};
    use winit::platform::android::activity::AndroidApp;

    /// Entrada del router global.
    struct RouterEntry {
        generation: u64,
        shared: Weak<Shared>,
    }

    /// Router único por proceso (sin `static mut`).
    static ROUTER: Mutex<Option<RouterEntry>> = Mutex::new(None);

    /// Generación monótona (nunca 0).
    static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

    static WARNED_ROUTER_POISON: AtomicBool = AtomicBool::new(false);
    static WARNED_BAD_CALLBACK: AtomicBool = AtomicBool::new(false);
    static WARNED_OVERFLOW: AtomicBool = AtomicBool::new(false);
    static WARNED_WAKE_PANIC: AtomicBool = AtomicBool::new(false);
    static WARNED_CALLBACK_PANIC: AtomicBool = AtomicBool::new(false);
    static WARNED_CLEANUP_JAVA: AtomicBool = AtomicBool::new(false);

    /// Estado compartido entre el hilo UI y el callback nativo.
    struct Shared {
        mailbox: Mutex<RawMailbox>,
        wake: Arc<dyn Fn() + Send + Sync + 'static>,
        active: AtomicBool,
        ready: AtomicBool,
        failed: AtomicBool,
        foreground: AtomicBool,
        current_token: AtomicU64,
        wake_armed: AtomicBool,
        warned_java_call: AtomicBool,
    }

    impl Shared {
        fn new(wake: Arc<dyn Fn() + Send + Sync + 'static>) -> Self {
            Self {
                mailbox: Mutex::new(RawMailbox::with_capacity(MAILBOX_CAPACITY)),
                wake,
                active: AtomicBool::new(true),
                ready: AtomicBool::new(false),
                failed: AtomicBool::new(false),
                foreground: AtomicBool::new(false),
                current_token: AtomicU64::new(0),
                wake_armed: AtomicBool::new(false),
                warned_java_call: AtomicBool::new(false),
            }
        }
    }

    fn warn_static_once(flag: &'static AtomicBool, message: &str) {
        if flag.swap(true, Ordering::Relaxed) {
            return;
        }
        eprintln!("[engine/android_action_mode] {message}");
    }

    fn warn_once(flag: &AtomicBool, message: impl FnOnce() -> String) {
        if flag.swap(true, Ordering::Relaxed) {
            return;
        }
        eprintln!("[engine/android_action_mode] {}", message());
    }

    /// Envía el wake de integración UNA vez; nunca se llama con locks tomados.
    fn wake_coalesced(shared: &Shared) {
        if !should_wake(&shared.wake_armed) {
            return;
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (shared.wake)()));
        if outcome.is_err() {
            clear_wake(&shared.wake_armed);
            warn_static_once(
                &WARNED_WAKE_PANIC,
                "el wake de integración entró en pánico; se ignora",
            );
        }
    }

    fn current_shared() -> Option<Arc<Shared>> {
        match ROUTER.lock() {
            Ok(guard) => guard.as_ref().and_then(|entry| entry.shared.upgrade()),
            Err(_) => {
                warn_static_once(
                    &WARNED_ROUTER_POISON,
                    "router de ActionMode envenenado; callback descartado",
                );
                None
            }
        }
    }

    fn router_allows_disable(generation: u64) -> bool {
        match ROUTER.lock() {
            Ok(guard) => {
                let current = guard.as_ref().map(|entry| entry.generation);
                disable_generation_allowed(current, generation)
            }
            Err(_) => {
                warn_static_once(
                    &WARNED_ROUTER_POISON,
                    "router envenenado; se omite el disable del ActionMode",
                );
                false
            }
        }
    }

    /// Encola un evento ya validado y despierta fuera del lock.
    fn enqueue(shared: &Shared, callback: RawCallback) {
        let overflowed = {
            let Ok(mut mailbox) = shared.mailbox.lock() else {
                warn_static_once(&WARNED_BAD_CALLBACK, "mailbox de ActionMode envenenada");
                return;
            };
            matches!(mailbox.push(callback), MailboxPush::DroppedOldest)
        };
        if overflowed {
            warn_static_once(
                &WARNED_OVERFLOW,
                "mailbox de ActionMode llena; se descartó el evento más viejo",
            );
        }
        wake_coalesced(shared);
    }

    /// Cuerpo del callback, fuera de JNI: valida, encola y despierta.
    fn dispatch_callback(shared: &Shared, raw_token: jlong, raw_event: jint, raw_bits: jint) {
        let current = shared.current_token.load(Ordering::Acquire);
        match decode_callback(raw_token, raw_event, raw_bits, current) {
            Ok(callback) => enqueue(shared, callback),
            Err(CallbackRejection::Token) => {}
            Err(reason) => {
                warn_once(&WARNED_BAD_CALLBACK, || {
                    format!("callback de ActionMode inválido ({reason:?}); descartado")
                });
            }
        }
    }

    /// Encola un `ShowFailed` para `token` si la mailbox está sana.
    fn enqueue_show_failed(shared: &Shared, token: u64) {
        if token == 0 {
            return;
        }
        if let Ok(mut mailbox) = shared.mailbox.lock() {
            mailbox.push(RawCallback {
                token,
                event: RawEvent::ShowFailed,
            });
        }
    }

    /// Marca fallo fail-closed y encola un `ShowFailed` de la sesión vigente
    /// (si existe) para que W1 abra el fallback custom una sola vez.
    fn mark_bridge_failure(shared: &Shared, reason: &str) {
        let token = shared.current_token.load(Ordering::Acquire);
        enqueue_show_failed(shared, token);
        shared.failed.store(true, Ordering::Release);
        shared.active.store(false, Ordering::Release);
        shared.ready.store(false, Ordering::Release);
        shared.current_token.store(0, Ordering::Release);
        warn_once(&shared.warned_java_call, || {
            format!("puente ActionMode falló: {reason}")
        });
        wake_coalesced(shared);
    }

    /// Error de una llamada Java del hilo principal.
    enum JavaJobError {
        Jni(Error),
        Invalid(&'static str),
    }

    impl From<Error> for JavaJobError {
        fn from(err: Error) -> Self {
            Self::Jni(err)
        }
    }

    impl std::fmt::Display for JavaJobError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Jni(err) => write!(formatter, "{err}"),
                Self::Invalid(reason) => formatter.write_str(reason),
            }
        }
    }

    /// Job Java `Send + 'static`: solo viaja datos copiados, nunca `Env`.
    #[derive(Clone, Copy)]
    enum JavaJob {
        Show {
            token: u64,
            rect: [f32; 4],
            mask: u8,
        },
        Update {
            token: u64,
            rect: [f32; 4],
            mask: u8,
        },
        Hide {
            token: u64,
        },
        /// Cleanup de una generación: oculta su sesión (si la hay) y llama a
        /// `enableSelectionActionMode(0)` solo si el router lo permite.
        Disable {
            generation: u64,
            token: Option<u64>,
        },
    }

    impl JavaJob {
        /// Un fallo de show/update invalida la sesión y pide fallback; hide y
        /// disable son cleanup best-effort y solo se registran.
        fn failure_is_fatal(&self) -> bool {
            matches!(self, Self::Show { .. } | Self::Update { .. })
        }
    }

    fn show_or_update(
        env: &mut Env<'_>,
        activity: &JObject<'_>,
        token: u64,
        rect: [f32; 4],
        mask: u8,
        show: bool,
    ) -> Result<(), JavaJobError> {
        let raw = token_to_jlong(token).ok_or(JavaJobError::Invalid("token fuera de jlong"))?;
        let args = [
            JValue::Long(raw),
            JValue::Float(rect[0]),
            JValue::Float(rect[1]),
            JValue::Float(rect[2]),
            JValue::Float(rect[3]),
            JValue::Int(i32::from(mask)),
        ];
        if show {
            let _ = env.call_method(
                activity,
                jni_str!("showSelectionActionMode"),
                jni_sig!("(JFFFFI)V"),
                &args,
            )?;
        } else {
            let _ = env.call_method(
                activity,
                jni_str!("updateSelectionActionMode"),
                jni_sig!("(JFFFFI)V"),
                &args,
            )?;
        }
        Ok(())
    }

    fn execute_job(
        env: &mut Env<'_>,
        activity: &JObject<'_>,
        job: JavaJob,
    ) -> Result<(), JavaJobError> {
        match job {
            JavaJob::Show { token, rect, mask } => {
                show_or_update(env, activity, token, rect, mask, true)
            }
            JavaJob::Update { token, rect, mask } => {
                show_or_update(env, activity, token, rect, mask, false)
            }
            JavaJob::Hide { token } => {
                let raw =
                    token_to_jlong(token).ok_or(JavaJobError::Invalid("token fuera de jlong"))?;
                let _ = env.call_method(
                    activity,
                    jni_str!("hideSelectionActionMode"),
                    jni_sig!("(J)V"),
                    &[JValue::Long(raw)],
                )?;
                Ok(())
            }
            JavaJob::Disable { generation, token } => {
                if !router_allows_disable(generation) {
                    return Ok(());
                }
                if let Some(raw) = token.and_then(token_to_jlong) {
                    let result = env.call_method(
                        activity,
                        jni_str!("hideSelectionActionMode"),
                        jni_sig!("(J)V"),
                        &[JValue::Long(raw)],
                    );
                    if let Err(err) = result {
                        if env.exception_check() {
                            env.exception_clear();
                        }
                        warn_static_once(
                            &WARNED_CLEANUP_JAVA,
                            &format!("hide del disable de ActionMode falló: {err}"),
                        );
                    }
                }
                // Ninguna excepción pendiente debe impedir el disable.
                if env.exception_check() {
                    env.exception_clear();
                }
                let _ = env.call_method(
                    activity,
                    jni_str!("enableSelectionActionMode"),
                    jni_sig!("(I)V"),
                    &[JValue::Int(0)],
                )?;
                Ok(())
            }
        }
    }

    /// Programa un job en el hilo Java de la UI sin bloquear.
    fn run_java_job(app: AndroidApp, shared: Arc<Shared>, job: JavaJob) {
        let fatal = job.failure_is_fatal();
        let callback_app = app.clone();
        app.run_on_java_main_thread(Box::new(move || {
            let vm_ptr = callback_app.vm_as_ptr();
            let activity_ptr = callback_app.activity_as_ptr();
            if vm_ptr.is_null() || activity_ptr.is_null() {
                if fatal {
                    mark_bridge_failure(&shared, "punteros JNI nulos en el hilo Java");
                } else {
                    warn_static_once(&WARNED_CLEANUP_JAVA, "punteros JNI nulos en cleanup");
                }
                return;
            }
            // SAFETY: `vm_ptr` es el `JavaVM*` del proceso; el hilo Java de la
            // UI ya está adjunto. `from_raw` no adjunta ni posee el hilo.
            let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                vm.attach_current_thread(|env| -> Result<(), JavaJobError> {
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    // SAFETY: `activity_ptr` es un global ref PRESTADO por
                    // `AndroidApp`; el clon capturado lo mantiene vivo.
                    let activity = unsafe { JObject::from_raw(env, activity_ptr as jobject) };
                    execute_job(env, &activity, job)
                })
            }));
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    clear_pending_java_exception(&vm);
                    if fatal {
                        mark_bridge_failure(&shared, &format!("{err}"));
                    } else {
                        warn_static_once(
                            &WARNED_CLEANUP_JAVA,
                            &format!("cleanup Java de ActionMode falló: {err}"),
                        );
                    }
                }
                Err(_) => {
                    clear_pending_java_exception(&vm);
                    if fatal {
                        warn_static_once(
                            &WARNED_CALLBACK_PANIC,
                            "pánico contenido en un job Java de ActionMode",
                        );
                        mark_bridge_failure(&shared, "pánico en job Java de ActionMode");
                    } else {
                        warn_static_once(
                            &WARNED_CLEANUP_JAVA,
                            "pánico contenido en un cleanup Java de ActionMode",
                        );
                    }
                }
            }
        }));
    }

    /// Limpia una excepción Java pendiente en el hilo principal, best-effort.
    fn clear_pending_java_exception(vm: &JavaVM) {
        let _ = vm.attach_current_thread_with_config(
            || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
            None,
            |env| -> Result<(), Error> {
                if env.exception_check() {
                    env.exception_clear();
                }
                Ok(())
            },
        );
    }

    /// Programa un job y devuelve `false` solo si el scheduling entra en
    /// pánico o no hay app. Los fallos del job ya en el hilo Java se reportan
    /// por callback o marcan el puente.
    fn queue_job(app: &AndroidApp, shared: &Arc<Shared>, job: JavaJob) -> bool {
        let app = app.clone();
        let shared = Arc::clone(shared);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            run_java_job(app, shared, job);
        }))
        .is_ok()
    }

    /// Limpia una excepción JNI pendiente antes de otro lookup o de salir.
    ///
    /// `GetMethodID`/`GetStaticMethodID` dejan pendiente `NoSuchMethodError`
    /// cuando el método no existe. Sin limpiarla, el siguiente lookup de la
    /// alternativa/superclase fallaría por la excepción previa.
    fn clear_shape_exception(env: &mut Env<'_>) {
        if env.exception_check() {
            env.exception_clear();
        }
    }

    /// ¿La clase REAL de la Activity declara el contrato completo?
    fn check_shape(env: &mut Env<'_>, activity: &JObject<'_>) -> Result<bool, Error> {
        let class = match env.get_object_class(activity) {
            Ok(class) => class,
            Err(err) => {
                clear_shape_exception(env);
                return Err(err);
            }
        };
        if let Err(err) = env.get_method_id(
            &class,
            jni_str!("enableSelectionActionMode"),
            jni_sig!("(I)V"),
        ) {
            clear_shape_exception(env);
            return Err(err);
        }
        if let Err(err) = env.get_method_id(
            &class,
            jni_str!("showSelectionActionMode"),
            jni_sig!("(JFFFFI)V"),
        ) {
            clear_shape_exception(env);
            return Err(err);
        }
        if let Err(err) = env.get_method_id(
            &class,
            jni_str!("updateSelectionActionMode"),
            jni_sig!("(JFFFFI)V"),
        ) {
            clear_shape_exception(env);
            return Err(err);
        }
        if let Err(err) = env.get_method_id(
            &class,
            jni_str!("hideSelectionActionMode"),
            jni_sig!("(J)V"),
        ) {
            clear_shape_exception(env);
            return Err(err);
        }

        // El nativo puede estar declarado `static` (patrón del puente IME) o
        // ser de instancia (la Activity lo invoca en `this`). Se aceptan
        // ambas formas; `RegisterNatives` se encarga de la declaración real.
        let mut cursor = match env.get_object_class(activity) {
            Ok(class) => class,
            Err(err) => {
                clear_shape_exception(env);
                return Err(err);
            }
        };
        loop {
            let is_static = match env.get_static_method_id(
                &cursor,
                jni_str!("nativeSelectionActionMode"),
                jni_sig!("(JII)V"),
            ) {
                Ok(_) => true,
                Err(Error::MethodNotFound { .. }) => {
                    // Limpiar ANTES de probar la variante de instancia: el
                    // `NoSuchMethodError` pendiente invalidaría ese lookup.
                    clear_shape_exception(env);
                    false
                }
                Err(err) => {
                    clear_shape_exception(env);
                    return Err(err);
                }
            };
            if is_static {
                return Ok(true);
            }
            match env.get_method_id(
                &cursor,
                jni_str!("nativeSelectionActionMode"),
                jni_sig!("(JII)V"),
            ) {
                Ok(_) => return Ok(true),
                Err(Error::MethodNotFound { .. }) => {
                    // Limpiar ANTES de GetSuperclass y del siguiente intento.
                    clear_shape_exception(env);
                    let superclass = match env.get_superclass(&cursor) {
                        Ok(superclass) => superclass,
                        Err(err) => {
                            clear_shape_exception(env);
                            return Err(err);
                        }
                    };
                    match superclass {
                        Some(superclass) => cursor = superclass,
                        None => {
                            clear_shape_exception(env);
                            return Ok(false);
                        }
                    }
                }
                Err(err) => {
                    clear_shape_exception(env);
                    return Err(err);
                }
            }
        }
    }

    /// Detección síncrona en el hilo nativo: solo introspección JNI.
    fn detect_support(app: &AndroidApp) -> Result<bool, Error> {
        let vm_ptr = app.vm_as_ptr();
        let activity_ptr = app.activity_as_ptr();
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return Ok(false);
        }
        // SAFETY: `vm_ptr` es el `JavaVM*` del proceso que da `AndroidApp`;
        // `from_raw` no adjunta ni posee el hilo.
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
        let result = vm.attach_current_thread(|env| -> Result<bool, Error> {
            if env.exception_check() {
                env.exception_clear();
            }
            // SAFETY: `activity_ptr` es la referencia global que posee
            // `android-activity`; `JObject::from_raw` NO la borra.
            let activity = unsafe { JObject::from_raw(env, activity_ptr as jobject) };
            let result = check_shape(env, &activity);
            if result.is_err() && env.exception_check() {
                env.exception_clear();
            }
            result
        });
        if result.is_err() {
            clear_pending_java_exception(&vm);
        }
        result
    }

    /// Registra el nativo en la cadena hasta la primera clase que lo declara.
    ///
    /// Una subclase concreta puede HEREDAR `nativeSelectionActionMode` de
    /// `ActionModeNativeActivity`: `RegisterNatives` sobre la subclase devuelve
    /// `NoSuchMethod`, así que se limpia la excepción pendiente que JNI deja y
    /// se asciende. En el primer `Ok` se detiene: no se registra en superclases
    /// innecesarias. Cualquier error distinto de `NoSuchMethod` (o un fallo de
    /// `GetSuperclass`) falla cerrado y limpia la excepción.
    fn register_native_methods(env: &mut Env<'_>, activity: &JObject<'_>) -> Result<(), Error> {
        // SAFETY: el pointer corresponde a `native_selection_action_mode`, cuya
        // firma declarada coincide con `NATIVE_METHOD_SIG`; el segundo
        // parámetro JNI (receptor/clase) se ignora.
        let native = unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("nativeSelectionActionMode"),
                jni_sig_jstr!("(JII)V"),
                native_selection_action_mode as *mut c_void,
            )
        };
        let methods = [native];
        let mut class = env.get_object_class(activity)?;
        loop {
            // SAFETY: `class` es una clase real de la Activity y `methods`
            // contiene el descriptor/pointer verificado.
            let attempt = match unsafe { env.register_native_methods(&class, &methods) } {
                Ok(()) => RegisterAttempt::Registered,
                Err(Error::NoSuchMethod(_)) => {
                    // JNI deja pendiente `NoSuchMethodError`; sin limpiarla,
                    // GetSuperclass/RegisterNatives siguientes fallarían.
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    RegisterAttempt::NotDeclared
                }
                Err(err) => {
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    return Err(err);
                }
            };
            if register_step(attempt) == RegisterStep::Stop {
                return Ok(());
            }
            let superclass = match env.get_superclass(&class) {
                Ok(superclass) => superclass,
                Err(err) => {
                    if env.exception_check() {
                        env.exception_clear();
                    }
                    return Err(err);
                }
            };
            let Some(superclass) = superclass else {
                if env.exception_check() {
                    env.exception_clear();
                }
                return Err(Error::NoSuchMethod(format!(
                    "no se encontró {NATIVE_METHOD_NAME} {NATIVE_METHOD_SIG}"
                )));
            };
            class = superclass;
        }
    }

    fn enable_selection_action_mode(
        env: &mut Env<'_>,
        activity: &JObject<'_>,
        enabled: i32,
    ) -> Result<(), Error> {
        let _ = env.call_method(
            activity,
            jni_str!("enableSelectionActionMode"),
            jni_sig!("(I)V"),
            &[JValue::Int(enabled)],
        )?;
        Ok(())
    }

    /// ÚNICO callback nativo.
    ///
    /// # Seguridad FFI
    ///
    /// * `EnvUnowned` representa el attachment válido de este frame; se
    ///   descarta al salir, nunca se guarda.
    /// * El segundo argumento es el receptor (`jobject`) o la clase (`jclass`)
    ///   si Java declaró el nativo `static`; ambas son referencias opacas del
    ///   mismo tamaño. Se ignora.
    /// * Aridad/orden exactos: `token:jlong`, `event:jint`, `bits:jint`.
    /// * No toca el árbol ni hace llamadas JNI: valida, encola y despierta.
    extern "system" fn native_selection_action_mode<'local>(
        _unowned_env: EnvUnowned<'local>,
        _receiver: JObject<'local>,
        token: jlong,
        event: jint,
        bits: jint,
    ) {
        let Some(shared) = current_shared() else {
            return;
        };
        if !shared.active.load(Ordering::Acquire) {
            return;
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            dispatch_callback(shared.as_ref(), token, event, bits);
        }));
        if outcome.is_err() {
            warn_static_once(
                &WARNED_CALLBACK_PANIC,
                "pánico contenido en el callback nativo de ActionMode",
            );
        }
    }

    /// Guard/raíz de la instalación. Mantiene viva la `Activity`, el estado
    /// compartido y la generación del router.
    pub(crate) struct AndroidActionModeGuard {
        app: Option<AndroidApp>,
        shared: Arc<Shared>,
        generation: u64,
        destroyed: bool,
    }

    impl AndroidActionModeGuard {
        /// Instala el transporte si la Activity expone
        /// `ActionModeNativeActivity` compatible.
        ///
        /// La detección es SÍNCRONA y solo hace introspección. El
        /// `RegisterNatives` + `enableSelectionActionMode(1)` se programan en
        /// el hilo Java. Devuelve `None` si la clase no es compatible o ya hay
        /// un presenter activo.
        pub(crate) fn install(
            app: AndroidApp,
            wake: Arc<dyn Fn() + Send + Sync + 'static>,
        ) -> Option<Self> {
            match detect_support(&app) {
                Ok(true) => {}
                Ok(false) => {
                    eprintln!(
                        "[engine/android_action_mode] la Activity no expone \
                         ActionModeNativeActivity; se usa el menú custom"
                    );
                    return None;
                }
                Err(err) => {
                    eprintln!(
                        "[engine/android_action_mode] la Activity no expone el \
                         contrato de ActionMode ({err}); se usa el menú custom"
                    );
                    return None;
                }
            }

            let shared = Arc::new(Shared::new(wake));
            let generation = next_generation();
            {
                let mut guard = match ROUTER.lock() {
                    Ok(guard) => guard,
                    Err(_) => {
                        eprintln!(
                            "[engine/android_action_mode] router envenenado; no se \
                             instala el presenter"
                        );
                        return None;
                    }
                };
                if let Some(entry) = guard.as_ref()
                    && let Some(existing) = entry.shared.upgrade()
                    && existing.active.load(Ordering::Acquire)
                {
                    eprintln!(
                        "[engine/android_action_mode] ya hay un presenter de \
                         ActionMode activo; se rechaza el segundo"
                    );
                    return None;
                }
                *guard = Some(RouterEntry {
                    generation,
                    shared: Arc::downgrade(&shared),
                });
            }

            let app_for_register = app.clone();
            let shared_for_register = Arc::clone(&shared);
            app.run_on_java_main_thread(Box::new(move || {
                if !shared_for_register.active.load(Ordering::Acquire) {
                    return;
                }
                let vm_ptr = app_for_register.vm_as_ptr();
                let activity_ptr = app_for_register.activity_as_ptr();
                if vm_ptr.is_null() || activity_ptr.is_null() {
                    shared_for_register.failed.store(true, Ordering::Release);
                    shared_for_register.active.store(false, Ordering::Release);
                    eprintln!("[engine/android_action_mode] registro: punteros JNI nulos");
                    wake_coalesced(&shared_for_register);
                    return;
                }
                // SAFETY: `vm_ptr` es el VM del proceso; el hilo Java
                // principal ya está adjunto.
                let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    vm.attach_current_thread(|env| -> Result<(), Error> {
                        if env.exception_check() {
                            env.exception_clear();
                        }
                        // SAFETY: global ref prestado por `AndroidApp`; el
                        // clon capturado lo mantiene vivo.
                        let activity = unsafe { JObject::from_raw(env, activity_ptr as jobject) };
                        register_native_methods(env, &activity)?;
                        enable_selection_action_mode(env, &activity, 1)?;
                        Ok(())
                    })
                }));
                match outcome {
                    Ok(Ok(())) => {
                        shared_for_register.ready.store(true, Ordering::Release);
                    }
                    Ok(Err(err)) => {
                        clear_pending_java_exception(&vm);
                        shared_for_register.failed.store(true, Ordering::Release);
                        shared_for_register.active.store(false, Ordering::Release);
                        eprintln!("[engine/android_action_mode] registro/enable falló: {err}");
                    }
                    Err(_) => {
                        clear_pending_java_exception(&vm);
                        shared_for_register.failed.store(true, Ordering::Release);
                        shared_for_register.active.store(false, Ordering::Release);
                        warn_static_once(
                            &WARNED_CALLBACK_PANIC,
                            "pánico contenido en el registro de ActionMode",
                        );
                    }
                }
                wake_coalesced(&shared_for_register);
            }));

            Some(Self {
                app: Some(app),
                shared,
                generation,
                destroyed: false,
            })
        }

        /// Construye el presenter que W1 instala en el hilo UI. Solo puede
        /// existir uno; la integración lo instala inmediatamente tras
        /// `install`.
        pub(crate) fn presenter(&self) -> Option<Box<dyn SelectionMenuPresenter>> {
            if self.destroyed {
                return None;
            }
            let app = self.app.clone()?;
            Some(Box::new(AndroidActionModePresenter {
                app,
                shared: Arc::clone(&self.shared),
                current: None,
            }))
        }

        /// Actualiza el gate de primer plano (activity/window viva).
        pub(crate) fn set_foreground(&self, foreground: bool) {
            self.shared.foreground.store(foreground, Ordering::Release);
        }

        /// Desactiva el transporte y programa `hide` + `enable(0)` best-effort.
        ///
        /// Idempotente. No toca el árbol: W1 retira antes su presenter/sesión.
        pub(crate) fn destroy(&mut self) {
            if self.destroyed {
                return;
            }
            self.destroyed = true;
            let token = self.shared.current_token.load(Ordering::Acquire);
            let token = (token != 0).then_some(token);
            let generation = self.generation;
            if let Some(app) = self.app.clone()
                && !queue_job(&app, &self.shared, JavaJob::Disable { generation, token })
            {
                warn_static_once(
                    &WARNED_CLEANUP_JAVA,
                    "no se pudo programar el disable de ActionMode",
                );
            }
            self.shared.active.store(false, Ordering::Release);
            self.shared.ready.store(false, Ordering::Release);
            self.shared.foreground.store(false, Ordering::Release);
            self.shared.current_token.store(0, Ordering::Release);
            match ROUTER.lock() {
                Ok(mut guard) => {
                    if guard
                        .as_ref()
                        .is_some_and(|entry| entry.generation == self.generation)
                    {
                        *guard = None;
                    }
                }
                Err(_) => warn_static_once(
                    &WARNED_ROUTER_POISON,
                    "no se pudo retirar ActionMode del router",
                ),
            }
            self.app = None;
        }
    }

    impl Drop for AndroidActionModeGuard {
        /// Red de seguridad: desactiva y retira el router, sin Java (la
        /// Activity puede estar ya destruida). La limpieza Java explícita es
        /// `destroy`.
        fn drop(&mut self) {
            if self.destroyed {
                return;
            }
            self.shared.active.store(false, Ordering::Release);
            self.shared.ready.store(false, Ordering::Release);
            self.shared.foreground.store(false, Ordering::Release);
            self.shared.current_token.store(0, Ordering::Release);
            if let Ok(mut guard) = ROUTER.lock()
                && guard
                    .as_ref()
                    .is_some_and(|entry| entry.generation == self.generation)
            {
                *guard = None;
            }
            self.app = None;
        }
    }

    /// Presenter instalado en el thread-local de W1.
    struct AndroidActionModePresenter {
        app: AndroidApp,
        shared: Arc<Shared>,
        current: Option<SelectionMenuToken>,
    }

    impl AndroidActionModePresenter {
        fn ready(&self) -> bool {
            self.shared.active.load(Ordering::Acquire)
                && self.shared.ready.load(Ordering::Acquire)
                && !self.shared.failed.load(Ordering::Acquire)
        }

        fn show_rect(request: &SelectionMenuRequest) -> [f32; 4] {
            let rect: SelectionMenuRect = request.rect.sanitized();
            [rect.x, rect.y, rect.width, rect.height]
        }
    }

    impl SelectionMenuPresenter for AndroidActionModePresenter {
        fn show(&mut self, request: &SelectionMenuRequest) -> SelectionMenuShow {
            // Una sesión sin acciones visibles no se publica ni se considera
            // `Busy`: no se toca el token vigente ni se encola ningún job.
            if !show_has_visible_actions(request.mask.bits()) {
                return SelectionMenuShow::Unavailable;
            }
            if !self.ready() || !self.shared.foreground.load(Ordering::Acquire) {
                return SelectionMenuShow::Unavailable;
            }
            if let Some(current) = self.current {
                return if current == request.token {
                    SelectionMenuShow::Shown(request.token)
                } else {
                    // Otra sesión sigue viva: W1 NO debe abrir fallback.
                    SelectionMenuShow::Busy
                };
            }
            let token = request.token.get();
            if token == 0 {
                return SelectionMenuShow::Unavailable;
            }
            let rect = Self::show_rect(request);
            let mask = request.mask.bits();
            // Una sesión nueva parte de un wake limpio: un evento que llegue
            // después del show vuelve a armar el coalescedor.
            clear_wake(&self.shared.wake_armed);
            // Publicar el token ANTES del job: un `ShowFailed` inmediato de
            // Java debe poder validar la sesión.
            self.shared.current_token.store(token, Ordering::Release);
            let accepted = queue_job(&self.app, &self.shared, JavaJob::Show { token, rect, mask });
            if !accepted {
                self.shared.current_token.store(0, Ordering::Release);
                mark_bridge_failure(&self.shared, "no se pudo programar show");
                return SelectionMenuShow::Unavailable;
            }
            self.current = Some(request.token);
            SelectionMenuShow::Shown(request.token)
        }

        fn update(&mut self, request: &SelectionMenuRequest) {
            let Some(current) = self.current else {
                return;
            };
            if current != request.token {
                return;
            }
            if !self.ready() {
                enqueue_show_failed(&self.shared, current.get());
                self.shared.current_token.store(0, Ordering::Release);
                wake_coalesced(&self.shared);
                return;
            }
            let rect = Self::show_rect(request);
            let mask = request.mask.bits();
            let accepted = queue_job(
                &self.app,
                &self.shared,
                JavaJob::Update {
                    token: current.get(),
                    rect,
                    mask,
                },
            );
            if !accepted {
                mark_bridge_failure(&self.shared, "no se pudo programar update");
            }
        }

        fn hide(&mut self) {
            let token = self.current.take();
            self.shared.current_token.store(0, Ordering::Release);
            clear_wake(&self.shared.wake_armed);
            let Some(token) = token else {
                return;
            };
            if queue_job(
                &self.app,
                &self.shared,
                JavaJob::Hide { token: token.get() },
            ) {
                return;
            }
            warn_static_once(
                &WARNED_CLEANUP_JAVA,
                "no se pudo programar hide de ActionMode; sesión descartada",
            );
        }

        fn poll(&mut self) -> Option<SelectionMenuEvent> {
            clear_wake(&self.shared.wake_armed);
            let current = self.current?;
            let callback = {
                let Ok(mut mailbox) = self.shared.mailbox.lock() else {
                    warn_static_once(&WARNED_BAD_CALLBACK, "mailbox de ActionMode envenenada");
                    return None;
                };
                mailbox.pop()?
            };
            if callback.token != current.get() {
                return None;
            }
            Some(match callback.event {
                RawEvent::Action(action) => SelectionMenuEvent::Action {
                    token: current,
                    action,
                },
                RawEvent::Dismiss => SelectionMenuEvent::Dismiss { token: current },
                RawEvent::ShowFailed => SelectionMenuEvent::ShowFailed { token: current },
            })
        }
    }

    fn next_generation() -> u64 {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        if generation == 0 {
            NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
        } else {
            generation
        }
    }
}

#[cfg(target_os = "android")]
pub(crate) use backend::AndroidActionModeGuard;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_selection::SelectionAction;
    use std::sync::atomic::AtomicBool;

    fn callback(token: u64, event: RawEvent) -> RawCallback {
        RawCallback { token, event }
    }

    #[test]
    fn descriptores_jni_coinciden_con_el_contrato_congelado() {
        assert_eq!(NATIVE_METHOD_NAME, "nativeSelectionActionMode");
        assert_eq!(NATIVE_METHOD_SIG, "(JII)V");
        assert_eq!(ENABLE_METHOD_SIG, "(I)V");
        assert_eq!(SHOW_METHOD_SIG, "(JFFFFI)V");
        assert_eq!(UPDATE_METHOD_SIG, "(JFFFFI)V");
        assert_eq!(HIDE_METHOD_SIG, "(J)V");
    }

    #[test]
    fn eventos_del_protocolo_son_1_2_3() {
        assert_eq!(EVENT_ACTION, 1);
        assert_eq!(EVENT_DISMISS, 2);
        assert_eq!(EVENT_SHOW_FAILED, 3);
    }

    #[test]
    fn bits_de_accion_son_1_2_4_8_y_la_mascara_los_conserva() {
        assert_eq!(
            crate::text_selection::SelectionMenuMask::ALL.bits(),
            1 | 2 | 4 | 8
        );
        for (bit, action) in [
            (1, SelectionAction::Copy),
            (2, SelectionAction::Cut),
            (4, SelectionAction::Paste),
            (8, SelectionAction::SelectAll),
        ] {
            assert_eq!(SelectionAction::from_bit(bit), Some(action));
            assert_eq!(action.bit(), bit);
        }
        for invalid in [0, 3, 5, 9, 15, 16, 255] {
            assert_eq!(
                SelectionAction::from_bit(invalid),
                None,
                "bit {invalid} no es una acción"
            );
        }
    }

    #[test]
    fn callback_valida_token_actual_y_descarta_viejos() {
        let current = 7;
        assert_eq!(
            decode_callback(7, EVENT_ACTION, 1, current),
            Ok(callback(7, RawEvent::Action(SelectionAction::Copy)))
        );
        assert_eq!(
            decode_callback(8, EVENT_ACTION, 1, current),
            Err(CallbackRejection::Token),
            "token de otra sesión"
        );
        assert_eq!(
            decode_callback(7, EVENT_ACTION, 1, 0),
            Err(CallbackRejection::Token),
            "sin sesión vigente"
        );
        assert_eq!(
            decode_callback(0, EVENT_ACTION, 1, current),
            Err(CallbackRejection::Token),
            "Java reserva el token 0"
        );
        assert_eq!(
            decode_callback(-1, EVENT_ACTION, 1, current),
            Err(CallbackRejection::Token)
        );
    }

    #[test]
    fn callback_valida_bit_exacto_de_action() {
        let current = 7;
        for (raw, action) in [
            (1, SelectionAction::Copy),
            (2, SelectionAction::Cut),
            (4, SelectionAction::Paste),
            (8, SelectionAction::SelectAll),
        ] {
            assert_eq!(
                decode_callback(7, EVENT_ACTION, raw, current),
                Ok(callback(7, RawEvent::Action(action)))
            );
        }
        for invalid in [0, 3, 5, 9, 15, 16, 256, -1, i32::MAX] {
            assert_eq!(
                decode_callback(7, EVENT_ACTION, invalid, current),
                Err(CallbackRejection::Bits),
                "bits {invalid} deben descartarse"
            );
        }
    }

    #[test]
    fn dismiss_y_show_failed_no_interpretan_bits() {
        let current = 9;
        assert_eq!(
            decode_callback(9, EVENT_DISMISS, 0, current),
            Ok(callback(9, RawEvent::Dismiss))
        );
        assert_eq!(
            decode_callback(9, EVENT_SHOW_FAILED, 0, current),
            Ok(callback(9, RawEvent::ShowFailed))
        );
        // El campo `bits` no aplica a estos eventos; se ignora.
        assert_eq!(
            decode_callback(9, EVENT_DISMISS, 123, current),
            Ok(callback(9, RawEvent::Dismiss))
        );
    }

    #[test]
    fn callback_rechaza_eventos_desconocidos() {
        for event in [0, 4, 5, -1, i32::MAX] {
            assert_eq!(
                decode_callback(7, event, 1, 7),
                Err(CallbackRejection::Event),
                "evento {event}"
            );
        }
    }

    #[test]
    fn token_jlong_no_envuelve() {
        assert_eq!(token_from_jlong(1), Some(1));
        assert_eq!(token_from_jlong(i64::MAX), Some(i64::MAX as u64));
        assert_eq!(token_from_jlong(0), None);
        assert_eq!(token_from_jlong(-1), None);
        assert_eq!(token_to_jlong(1), Some(1));
        assert_eq!(token_to_jlong(u64::MAX), None);
    }

    #[test]
    fn mailbox_acotada_descarta_el_mas_viejo_al_desbordar() {
        let mut mailbox = RawMailbox::with_capacity(3);
        assert!(mailbox.is_empty());
        assert_eq!(
            mailbox.push(callback(1, RawEvent::Dismiss)),
            MailboxPush::Enqueued
        );
        assert_eq!(
            mailbox.push(callback(2, RawEvent::ShowFailed)),
            MailboxPush::Enqueued
        );
        assert_eq!(
            mailbox.push(callback(3, RawEvent::Action(SelectionAction::Paste))),
            MailboxPush::Enqueued
        );
        assert_eq!(mailbox.len(), 3);
        assert_eq!(
            mailbox.push(callback(4, RawEvent::Action(SelectionAction::Copy))),
            MailboxPush::DroppedOldest,
            "la cola nunca crece por encima de la capacidad"
        );
        assert_eq!(mailbox.len(), 3);
        assert_eq!(mailbox.pop(), Some(callback(2, RawEvent::ShowFailed)));
        assert_eq!(
            mailbox.pop(),
            Some(callback(3, RawEvent::Action(SelectionAction::Paste)))
        );
        assert_eq!(
            mailbox.pop(),
            Some(callback(4, RawEvent::Action(SelectionAction::Copy)))
        );
        assert_eq!(mailbox.pop(), None);
    }

    #[test]
    fn capacidad_cero_se_normaliza_a_uno() {
        let mut mailbox = RawMailbox::with_capacity(0);
        assert_eq!(
            mailbox.push(callback(1, RawEvent::Dismiss)),
            MailboxPush::Enqueued
        );
        assert_eq!(
            mailbox.push(callback(2, RawEvent::Dismiss)),
            MailboxPush::DroppedOldest
        );
        assert_eq!(mailbox.len(), 1);
        assert_eq!(mailbox.pop(), Some(callback(2, RawEvent::Dismiss)));
    }

    #[test]
    fn wake_se_coalesce_y_se_rearma_al_drenar() {
        let armed = AtomicBool::new(false);
        assert!(should_wake(&armed), "primer evento despierta");
        assert!(!should_wake(&armed), "los siguientes se coalescen");
        clear_wake(&armed);
        assert!(
            should_wake(&armed),
            "tras drenar, un evento nuevo despierta"
        );
    }

    #[test]
    fn disable_solo_toca_su_generacion_o_un_router_vacio() {
        assert!(
            disable_generation_allowed(None, 4),
            "router vacío: cleanup propio permitido"
        );
        assert!(
            disable_generation_allowed(Some(4), 4),
            "misma generación: cleanup propio permitido"
        );
        assert!(
            !disable_generation_allowed(Some(5), 4),
            "otra generación: no se deshabilita el presenter B"
        );
    }

    #[test]
    fn registro_para_solo_en_ok_y_asciende_si_la_clase_no_declara() {
        assert_eq!(
            register_step(RegisterAttempt::Registered),
            RegisterStep::Stop,
            "el primer Ok registra y NO toca superclases innecesarias"
        );
        assert_eq!(
            register_step(RegisterAttempt::NotDeclared),
            RegisterStep::Ascend,
            "una subclase que hereda el nativo sube hasta la declarante"
        );
    }

    #[test]
    fn show_con_mascara_cero_no_publica_ni_cae_en_busy() {
        assert!(
            !show_has_visible_actions(0),
            "bits=0 debe responder Unavailable sin token/job"
        );
        for bits in [
            crate::text_selection::SelectionMenuMask::COPY,
            crate::text_selection::SelectionMenuMask::CUT,
            crate::text_selection::SelectionMenuMask::PASTE,
            crate::text_selection::SelectionMenuMask::SELECT_ALL,
            crate::text_selection::SelectionMenuMask::ALL.bits(),
        ] {
            assert!(
                show_has_visible_actions(bits),
                "la máscara {bits} tiene al menos una acción"
            );
        }
    }

    #[test]
    fn accion_fuera_de_mascara_la_descarta_w1() {
        let mask = crate::text_selection::SelectionMenuMask::from_bits(
            crate::text_selection::SelectionMenuMask::COPY,
        );
        assert!(mask.contains(SelectionAction::Copy));
        assert!(!mask.contains(SelectionAction::Cut));
        // El transporte acepta el bit único (no duplica la máscara); W1
        // contrasta `route.mask` y trata una acción fuera de máscara como
        // fail-closed sin despacharla.
        assert_eq!(
            decode_callback(7, EVENT_ACTION, 2, 7),
            Ok(callback(7, RawEvent::Action(SelectionAction::Cut)))
        );
    }
}
