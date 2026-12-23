//! Backend JNI Android del clipboard de texto plano.
//!
//! Este módulo es PRIVADO: la API pública sigue siendo
//! [`crate::clipboard::Clipboard`]. En Android la fachada delega aquí cuando
//! hay un backend instalado por `run_android_with_options`; en desktop sigue
//! usando `arboard` sin cambios.
//!
//! # Alcance
//!
//! Sólo texto plano y sólo operaciones EXPLÍCITAS:
//!
//! * lectura: `ClipboardManager.getPrimaryClip()` → primer
//!   `ClipData.Item.getText()` (un `CharSequence`). **Nunca** se llama a
//!   `ClipData.Item.coerceToText`: un clip que sólo contiene un `Uri`/`Intent`
//!   no se convierte ni se abre; se trata como “sin texto plano”.
//! * escritura: `ClipData.newPlainText(label, texto)` +
//!   `ClipboardManager.setPrimaryClip(clip)`.
//!
//! No hay *polling*, listeners, caché de contenido ni reintentos: cada
//! operación es una llamada síncrona nueva. Tampoco se lee el clipboard desde
//! `Clipboard::new`, `platform_default` ni `is_supported`.
//!
//! # Gate de primer plano (fail closed)
//!
//! Instalar el backend deja el estado **foreground = false**. La integración
//! lo enciende SOLO con `Focused(true)` (foco real de ventana) y lo apaga con
//! `Focused(false)`/`Suspended` (ver `set_foreground`). `Resumed` por sí solo
//! no abre el gate. El gate se evalúa **antes** de cualquier JNI del clipboard:
//!
//! * sin instalación → [`ClipboardError::Unsupported`];
//! * instalado pero no en primer plano → [`ClipboardError::Backend`] con un
//!   mensaje ESTÁTICO.
//!
//! Android 10+ deniega la lectura del clipboard a apps en background (y puede
//! lanzar `SecurityException` si la ventana pierde el foco entre el gate y la
//! llamada). La carrera de ciclo de vida se acota, no se elimina: el chequeo y
//! la operación corren en el hilo del event loop, pero si un `Suspended`/
//! `Focused(false)` se procesa en el mismo hilo después del gate, la lectura
//! puede encontrar `null` o una excepción. En ese caso se limpia la excepción,
//! se devuelve un error estático y **no se reintenta**; el siguiente Paste
//! explícito vuelve a pasar por el gate con el estado vigente.
//!
//! # Ownership y lifetime
//!
//! `install` corre ANTES del event loop y captura en ese momento los punteros
//! crudos de la `JavaVM` y de la `Activity` (`vm_as_ptr`/`activity_as_ptr`) y
//! los guarda como `usize` junto a un clon de `AndroidApp` (en un `Arc`). El
//! clon mantiene vivo el *global ref* de la `Activity` que posee
//! `android-activity`; los `usize` son solo una representación `Send`/copiable
//! y NO se vuelven a consultar los accesores de `AndroidApp` en las
//! operaciones. Eso evita reentrar el `RwLock` de `poll_events` cuando un
//! handler de eventos llama al clipboard.
//!
//! Dentro de cada frame JNI la Activity se presta con
//! `Env::as_cast_raw::<Global<JObject>>`: la API documentada para un global ref
//! AJENO, que no toma propiedad ni lo borra (el `Cast` no tiene `Drop` con
//! efectos). No se crea un `Global` propietario duplicado ni se usa
//! `JObject::from_raw` (documentado para referencias locales) sobre el global.
//! La validez la garantiza el `Arc<AndroidApp>` retenido hasta después de la
//! llamada JNI.
//!
//! El estado global guarda una `Installation` con una identidad monótona. El
//! guard devuelto por `install` sólo limpia si sigue siendo la instalación
//! vigente ([`should_clear`]): un teardown viejo nunca retira una instalación
//! nueva. La limpieza no llama a Java; sólo suelta el clon de `AndroidApp`
//! fuera del lock.
//!
//! # Hilo y locks
//!
//! Las operaciones y `set_foreground`/`install`/`clear` pertenecen al hilo UI
//! (el del event loop, el mismo que usa `AndroidApp` y el árbol). El `Mutex`
//! global sólo protege el snapshot de estado: se toma y se suelta para copiar
//! el `Arc<AndroidApp>`, los punteros crudos y el flag; **nunca se mantiene
//! durante una llamada JNI**. El hilo se adjunta a la JVM con
//! `attach_current_thread_with_config` (patrón de `crate::android_insets`),
//! sin `run_on_java_main_thread` y sin esperas/bloqueos entre hilos.
//!
//! # Límites y UTF-16
//!
//! * [`MAX_CLIPBOARD_UTF16_UNITS`] acota el tamaño. En lectura se comprueba
//!   `CharSequence.length()` ANTES de materializar el texto y se vuelve a
//!   comprobar la longitud del `String` antes de asignar el `char[]`.
//! * En escritura, una vez permitido el acceso (gate primero), se rechaza por
//!   una cota barata de bytes UTF-8 antes de crear objetos Java. Como
//!   `len_utf8 >= len_utf16`, la cota es conservadora (puede rechazar texto
//!   no-ASCII que cabría en unidades UTF-16).
//! * El texto se transfiere como `char[]` + `String::from_utf16` estricto:
//!   los pares sustitutos de emoji se conservan y un par roto devuelve error
//!   (nunca `from_utf16_lossy`, nunca truncado).
//!
//! Todos los errores expuestos son mensajes estáticos: no se formatea el
//! `Error` de JNI ni se incluye texto del usuario o mensajes de excepciones
//! Java. Cualquier excepción pendiente se limpia antes de devolver.
//!
//! # QA (honestidad)
//!
//! Aquí no hay verificación de runtime. Los tests de host sólo ejercitan la
//! política pura (gate, identidad, límite y UTF-16). La cadena real
//! `getSystemService` → `getPrimaryClip` → `getText`/`setPrimaryClip` necesita
//! emulador/dispositivo Android con la `Activity` viva. Pendiente de QA
//! manual: copiar/pegar texto con emoji, copiar desde una app en background
//! (debe fallar cerrado), suspender/reanudar entre el gate y el Paste, y
//! observar que un `Uri`/HTML sin texto plano no se abre ni se convierte.

use crate::clipboard::ClipboardError;

/// Límite de unidades UTF-16 del texto de clipboard.
///
/// En lectura acota `CharSequence.length()`/`String.length()` antes de asignar
/// buffers. En escritura se aplica con una cota previa de bytes UTF-8 (siempre
/// `>=` unidades UTF-16), así que el tope efectivo es conservador para texto
/// no-ASCII. No se trunca: por encima del límite se devuelve error estático.
pub(crate) const MAX_CLIPBOARD_UTF16_UNITS: usize = 1_048_576;

/// Detalle estático del rechazo por falta de primer plano.
pub(crate) const BACKGROUND_MESSAGE: &str =
    "clipboard Android disponible solo con la app en primer plano";

/// Detalle estático del rechazo de escritura por tamaño.
pub(crate) const WRITE_TOO_LARGE_MESSAGE: &str = "texto demasiado grande para el clipboard Android";

/// Decisión pura del gate de acceso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardAccess {
    /// Backend instalado y app en primer plano.
    Allowed,
    /// No hay backend instalado en este proceso.
    NotInstalled,
    /// Instalado, pero suspendido/sin foco.
    Background,
}

/// Decide si una operación de clipboard puede tocar la JVM.
///
/// `installed` domina: sin instalación no importa el flag de foreground (no
/// hay `AndroidApp` que usar). El foreground es obligatorio para leer y
/// escribir, incluso si una `Activity` vieja siguiera viva.
pub(crate) fn access_decision(installed: bool, foreground: bool) -> ClipboardAccess {
    if !installed {
        ClipboardAccess::NotInstalled
    } else if !foreground {
        ClipboardAccess::Background
    } else {
        ClipboardAccess::Allowed
    }
}

/// Traduce el gate a error de fachada. `Allowed` no es un error.
pub(crate) fn access_error(access: ClipboardAccess) -> Option<ClipboardError> {
    match access {
        ClipboardAccess::Allowed => None,
        ClipboardAccess::NotInstalled => Some(ClipboardError::Unsupported),
        ClipboardAccess::Background => Some(ClipboardError::Backend(BACKGROUND_MESSAGE.to_owned())),
    }
}

/// Cota barata de payload antes de crear objetos Java.
///
/// Compara bytes UTF-8 (siempre `>=` unidades UTF-16). No cuenta unidades ni
/// asigna nada, así que un texto gigante se rechaza sin conversiones caras.
pub(crate) fn payload_within_limit(text: &str) -> bool {
    text.len() <= MAX_CLIPBOARD_UTF16_UNITS
}

/// Convierte unidades UTF-16 estrictamente (sin pérdida).
///
/// Devuelve `None` si hay un par sustituto roto; los emoji válidos (dos
/// unidades) se reconstruyen correctamente.
pub(crate) fn utf16_to_text(units: &[u16]) -> Option<String> {
    String::from_utf16(units).ok()
}

/// ¿El guard corresponde todavía a la instalación vigente?
///
/// Protege el teardown: un guard viejo sólo limpia si su identidad coincide
/// con la instalada. `None` (sin instalación) nunca coincide.
pub(crate) fn should_clear(installed_identity: Option<u64>, guard_identity: u64) -> bool {
    installed_identity == Some(guard_identity)
}

/// Precheck puro de escritura: PRIMERO el gate, DESPUÉS el límite.
///
/// El orden es contrato: sin backend instalado o en background debe devolver
/// el error de acceso (Unsupported/Background), aunque el texto también sea
/// demasiado grande. Solo con acceso permitido se evalúa el tamaño, antes de
/// crear objetos Java.
pub(crate) fn write_precheck(access: ClipboardAccess, text: &str) -> Option<ClipboardError> {
    access_error(access).or_else(|| {
        (!payload_within_limit(text))
            .then(|| ClipboardError::Backend(WRITE_TOO_LARGE_MESSAGE.to_owned()))
    })
}

/// Punteros crudos capturados en `install`, ¿utilizables?
///
/// `0` representa un puntero nulo. Se comprueba antes de reconstruir la
/// `JavaVM`/prestar la Activity; sin ambos no hay backend operativo.
pub(crate) fn pointers_valid(vm_raw: usize, activity_raw: usize) -> bool {
    vm_raw != 0 && activity_raw != 0
}

/// Estado global y JNI Android. Sólo se compila en el target Android.
#[cfg(target_os = "android")]
mod android {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};

    use jni::errors::Error;
    use jni::objects::{Global, JObject};
    use jni::sys::{jchar, jobject};
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{DEFAULT_LOCAL_FRAME_CAPACITY, Env, JValue, jni_sig, jni_str};
    use winit::platform::android::activity::AndroidApp;

    use crate::clipboard::ClipboardError;

    use super::{
        ClipboardAccess, MAX_CLIPBOARD_UTF16_UNITS, access_decision, access_error, pointers_valid,
        should_clear, utf16_to_text, write_precheck,
    };

    /// Nombre del servicio de contexto (`Context.CLIPBOARD_SERVICE`).
    const SERVICE_CLIPBOARD: &str = "clipboard";
    /// Etiqueta visible del clip; nunca contiene texto del usuario.
    const CLIP_LABEL: &str = "engine";

    const MSG_JNI: &str = "fallo JNI en el clipboard Android";
    const MSG_UNAVAILABLE: &str = "clipboard Android no disponible";
    const MSG_NO_TEXT: &str = "el clipboard Android no contiene texto plano";
    const MSG_TOO_LARGE: &str = "texto del clipboard Android demasiado grande";
    const MSG_INVALID_UTF16: &str = "texto del clipboard Android no es UTF-16 válido";

    /// Instalación vigente: clon que mantiene vivo el global ref, punteros
    /// crudos capturados al instalar y gate de foreground.
    struct Installation {
        identity: u64,
        app: Arc<AndroidApp>,
        /// `AndroidApp::vm_as_ptr()` como `usize` (capturado en `install`).
        vm_raw: usize,
        /// `AndroidApp::activity_as_ptr()` como `usize` (global ref ajeno).
        activity_raw: usize,
        foreground: bool,
    }

    static SLOT: Mutex<Option<Installation>> = Mutex::new(None);
    static NEXT_IDENTITY: AtomicU64 = AtomicU64::new(1);

    fn lock_slot() -> MutexGuard<'static, Option<Installation>> {
        // Un pánico con el lock tomado no inutiliza el backend: se recupera
        // el estado, que sólo contiene un `Arc` y un bool.
        SLOT.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Guard opaco de una instalación.
    ///
    /// Al soltarse limpia SÓLO si su identidad sigue siendo la vigente. La
    /// integración puede llamar a [`clear`] explícitamente en `exiting`/`Drop`;
    /// el `Drop` del guard es la red de seguridad idempotente.
    pub(crate) struct AndroidClipboardGuard {
        identity: u64,
        armed: bool,
    }

    impl AndroidClipboardGuard {
        fn disarm(&mut self) {
            self.armed = false;
        }
    }

    impl Drop for AndroidClipboardGuard {
        fn drop(&mut self) {
            if self.armed {
                clear_identity(self.identity);
            }
        }
    }

    /// Instala el backend reteniendo un clon de `AndroidApp`.
    ///
    /// Captura AQUÍ los punteros crudos de la VM y la Activity, antes de que
    /// exista el event loop: los handlers corren bajo el `RwLock` de
    /// `poll_events` de android-activity y NO deben volver a llamar a
    /// `vm_as_ptr`/`activity_as_ptr`. El `Arc<AndroidApp>` mantiene vivo el
    /// global ref mientras dure la instalación.
    ///
    /// El foreground arranca en `false`: hasta que un `Focused(true)` real
    /// abra el gate (`set_foreground(true)`), toda operación falla cerrada.
    /// `Resumed` por sí solo no cuenta. Si ya había una instalación, se
    /// reemplaza; el guard anterior no podrá retirar la nueva por la identidad.
    pub(crate) fn install(app: AndroidApp) -> AndroidClipboardGuard {
        let identity = NEXT_IDENTITY.fetch_add(1, Ordering::Relaxed);
        // Se capturan ANTES de mover el clon al estado global y fuera de
        // cualquier handler: estos accesores pueden tomar el lock de
        // `poll_events` y no deben ejecutarse desde el callback del evento.
        let vm_raw = app.vm_as_ptr() as usize;
        let activity_raw = app.activity_as_ptr() as usize;
        let previous = {
            let mut slot = lock_slot();
            slot.replace(Installation {
                identity,
                app: Arc::new(app),
                vm_raw,
                activity_raw,
                foreground: false,
            })
        };
        // Fuera del lock: el Drop del `AndroidApp` viejo puede liberar un
        // global ref (llamada JNI).
        drop(previous);
        AndroidClipboardGuard {
            identity,
            armed: true,
        }
    }

    /// Marca si la app está en primer plano con foco.
    ///
    /// No-op sin instalación. No toca la JVM; sólo el flag que consulta el
    /// gate antes de cualquier llamada de clipboard.
    pub(crate) fn set_foreground(foreground: bool) {
        let mut slot = lock_slot();
        if let Some(installation) = slot.as_mut() {
            installation.foreground = foreground;
        }
    }

    /// Limpieza explícita de una instalación (idempotente).
    ///
    /// Consume el guard para que su `Drop` no repita la limpieza. Sólo retira
    /// la instalación si la identidad sigue vigente; nunca llama a Java y
    /// suelta el `AndroidApp` fuera del lock.
    pub(crate) fn clear(mut guard: AndroidClipboardGuard) {
        guard.disarm();
        clear_identity(guard.identity);
    }

    fn clear_identity(identity: u64) {
        let removed = {
            let mut slot = lock_slot();
            if should_clear(
                slot.as_ref().map(|installation| installation.identity),
                identity,
            ) {
                slot.take()
            } else {
                None
            }
        };
        // Fuera del lock: liberar el clon puede borrar el global ref.
        drop(removed);
    }

    /// ¿Hay backend instalado? No toca la JVM ni el clipboard.
    pub(crate) fn is_supported() -> bool {
        lock_slot().is_some()
    }

    /// Snapshot inmutable para una operación: gate, `Arc` keep-alive y
    /// punteros crudos ya capturados. No toca `AndroidApp` ni JNI.
    struct StateSnapshot {
        access: ClipboardAccess,
        app: Option<Arc<AndroidApp>>,
        vm_raw: usize,
        activity_raw: usize,
    }

    /// Copia el estado bajo el lock y lo suelta antes de cualquier JNI.
    ///
    /// No llama a `vm_as_ptr`/`activity_as_ptr`: esos punteros ya están
    /// guardados desde `install`. Así un handler bajo el `RwLock` de
    /// `poll_events` no recurre al mismo lock.
    fn state_snapshot() -> StateSnapshot {
        let slot = lock_slot();
        match slot.as_ref() {
            Some(installation) => StateSnapshot {
                access: access_decision(true, installation.foreground),
                app: Some(Arc::clone(&installation.app)),
                vm_raw: installation.vm_raw,
                activity_raw: installation.activity_raw,
            },
            None => StateSnapshot {
                access: ClipboardAccess::NotInstalled,
                app: None,
                vm_raw: 0,
                activity_raw: 0,
            },
        }
    }

    /// Error interno de lectura; se traduce SIEMPRE a mensajes estáticos.
    enum ReadFailure {
        Unavailable,
        NoText,
        TooLarge,
        InvalidUtf16,
        Jni,
    }

    impl From<Error> for ReadFailure {
        fn from(_error: Error) -> Self {
            Self::Jni
        }
    }

    impl ReadFailure {
        fn into_clipboard_error(self) -> ClipboardError {
            let message = match self {
                Self::Unavailable => MSG_UNAVAILABLE,
                Self::NoText => MSG_NO_TEXT,
                Self::TooLarge => MSG_TOO_LARGE,
                Self::InvalidUtf16 => MSG_INVALID_UTF16,
                Self::Jni => MSG_JNI,
            };
            ClipboardError::Backend(message.to_owned())
        }
    }

    /// Error interno de escritura; mensajes estáticos, sin texto del usuario.
    enum WriteFailure {
        Unavailable,
        Jni,
    }

    impl From<Error> for WriteFailure {
        fn from(_error: Error) -> Self {
            Self::Jni
        }
    }

    impl WriteFailure {
        fn into_clipboard_error(self) -> ClipboardError {
            let message = match self {
                Self::Unavailable => MSG_UNAVAILABLE,
                Self::Jni => MSG_JNI,
            };
            ClipboardError::Backend(message.to_owned())
        }
    }

    /// Lee texto plano del clipboard (llamada explícita de Paste).
    ///
    /// El gate (instalación + foreground) se evalúa antes de adjuntar el hilo
    /// y de tocar la JVM. Usa los punteros capturados en `install`, sin
    /// consultar `AndroidApp` (evita reentrar el `RwLock` de `poll_events`).
    /// Un fallo no se reintenta ni deja excepción pendiente.
    pub(crate) fn get_text() -> Result<String, ClipboardError> {
        let StateSnapshot {
            access,
            app,
            vm_raw,
            activity_raw,
        } = state_snapshot();
        if let Some(error) = access_error(access) {
            return Err(error);
        }
        if !pointers_valid(vm_raw, activity_raw) {
            return Err(ClipboardError::Unsupported);
        }
        // Keep-alive: el `Arc<AndroidApp>` mantiene vivo el global ref de la
        // Activity hasta DESPUÉS de la JNI. No se usan sus accesores.
        let _keepalive = app.ok_or(ClipboardError::Unsupported)?;
        // SAFETY: `vm_raw` se capturó de `AndroidApp::vm_as_ptr()` en `install`
        // (antes del event loop) y apunta al `JavaVM*` del proceso. `from_raw`
        // no adjunta ni posee el hilo; sólo guarda el puntero. El `_keepalive`
        // mantiene viva la Activity durante toda la llamada.
        let vm = unsafe { JavaVM::from_raw(vm_raw as *mut jni::sys::JavaVM) };
        let result = vm.attach_current_thread_with_config(
            || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
            Some(DEFAULT_LOCAL_FRAME_CAPACITY),
            |env| -> Result<String, ReadFailure> {
                // Ignore deja pendiente una excepción previa: se limpia antes
                // de encadenar JNI para que exception_check/clear funcione.
                if env.exception_check() {
                    env.exception_clear();
                }
                let result = read_plain_text(env, activity_raw);
                // Nunca se deja una excepción pendiente ni se devuelve éxito
                // con excepción: el detach de `Ignore` no la capturaría.
                if env.exception_check() {
                    env.exception_clear();
                    return Err(ReadFailure::Jni);
                }
                result
            },
        );
        result.map_err(ReadFailure::into_clipboard_error)
    }

    /// Escribe texto plano en el clipboard (llamada explícita de Copy).
    ///
    /// Contrato de orden: PRIMERO el gate (instalación + foreground), DESPUÉS
    /// el límite, y sólo entonces la JVM. Así un texto gigante sin backend
    /// sigue devolviendo Unsupported/Background, no un error de tamaño. El
    /// gate de foreground también aplica a escribir: background falla cerrado.
    pub(crate) fn set_text(text: &str) -> Result<(), ClipboardError> {
        let StateSnapshot {
            access,
            app,
            vm_raw,
            activity_raw,
        } = state_snapshot();
        if let Some(error) = write_precheck(access, text) {
            return Err(error);
        }
        if !pointers_valid(vm_raw, activity_raw) {
            return Err(ClipboardError::Unsupported);
        }
        // Keep-alive: mismo contrato que en `get_text`.
        let _keepalive = app.ok_or(ClipboardError::Unsupported)?;
        // SAFETY: mismo contrato que en `get_text`; el global ref de la
        // Activity sigue vivo mientras exista `_keepalive`.
        let vm = unsafe { JavaVM::from_raw(vm_raw as *mut jni::sys::JavaVM) };
        let result = vm.attach_current_thread_with_config(
            || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
            Some(DEFAULT_LOCAL_FRAME_CAPACITY),
            |env| -> Result<(), WriteFailure> {
                if env.exception_check() {
                    env.exception_clear();
                }
                let result = write_plain_text(env, activity_raw, text);
                if env.exception_check() {
                    env.exception_clear();
                    return Err(WriteFailure::Jni);
                }
                result
            },
        );
        result.map_err(WriteFailure::into_clipboard_error)
    }

    /// Cadena JNI de lectura, ya con el hilo adjunto.
    ///
    /// No usa `coerceToText`: un `Item` sin `getText()` se considera sin
    /// texto plano. Todos los `char[]` se leen dentro del frame local, así que
    /// no se acumulan referencias locales entre operaciones.
    fn read_plain_text(env: &mut Env<'_>, activity_raw: usize) -> Result<String, ReadFailure> {
        let raw_activity = activity_raw as jobject;
        // SAFETY:
        // - `activity_raw` es el `jobject` GLOBAL que capturó `install` desde
        //   `AndroidApp::activity_as_ptr()`; la Activity la posee
        //   `android-activity` y el `Arc<AndroidApp>` del snapshot la mantiene
        //   viva hasta después de esta función.
        // - `as_cast_raw` es la API documentada para un global ref AJENO: no
        //   toma propiedad, no crea un `Global` propietario y el `Cast` no
        //   borra la referencia al soltar (no hay doble delete).
        // - El `jobject` local `raw_activity` sólo se presta durante la
        //   llamada; la referencia global subyacente no se borra.
        let activity_cast = unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw_activity) }?;
        let activity: &JObject<'_> = &activity_cast;
        let service = env.new_string(SERVICE_CLIPBOARD)?;
        let service_object: &JObject<'_> = service.as_ref();
        let manager = env
            .call_method(
                activity,
                jni_str!("getSystemService"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                &[JValue::Object(service_object)],
            )?
            .l()?;
        if manager.as_raw().is_null() {
            return Err(ReadFailure::Unavailable);
        }

        let clip = env
            .call_method(
                &manager,
                jni_str!("getPrimaryClip"),
                jni_sig!("()Landroid/content/ClipData;"),
                &[],
            )?
            .l()?;
        if clip.as_raw().is_null() {
            return Err(ReadFailure::NoText);
        }

        let count = env
            .call_method(&clip, jni_str!("getItemCount"), jni_sig!("()I"), &[])?
            .i()?;
        if count <= 0 {
            return Err(ReadFailure::NoText);
        }
        let item = env
            .call_method(
                &clip,
                jni_str!("getItemAt"),
                jni_sig!("(I)Landroid/content/ClipData$Item;"),
                &[JValue::Int(0)],
            )?
            .l()?;
        if item.as_raw().is_null() {
            return Err(ReadFailure::NoText);
        }

        let text = env
            .call_method(
                &item,
                jni_str!("getText"),
                jni_sig!("()Ljava/lang/CharSequence;"),
                &[],
            )?
            .l()?;
        if text.as_raw().is_null() {
            // URI/Intent/HTML sin texto plano: NO se coacciona.
            return Err(ReadFailure::NoText);
        }

        let length = env
            .call_method(&text, jni_str!("length"), jni_sig!("()I"), &[])?
            .i()?;
        let length = usize::try_from(length).map_err(|_| ReadFailure::InvalidUtf16)?;
        if length > MAX_CLIPBOARD_UTF16_UNITS {
            return Err(ReadFailure::TooLarge);
        }

        // `toString()` aplana Spanned a texto; sigue siendo un CharSequence
        // de texto plano, no una coerción de URI/Intent.
        let string = env
            .call_method(
                &text,
                jni_str!("toString"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        if string.as_raw().is_null() {
            return Err(ReadFailure::NoText);
        }

        let string_length = env
            .call_method(&string, jni_str!("length"), jni_sig!("()I"), &[])?
            .i()?;
        let string_length =
            usize::try_from(string_length).map_err(|_| ReadFailure::InvalidUtf16)?;
        if string_length > MAX_CLIPBOARD_UTF16_UNITS {
            return Err(ReadFailure::TooLarge);
        }

        let array = env.new_char_array(string_length)?;
        let end = i32::try_from(string_length).map_err(|_| ReadFailure::TooLarge)?;
        let array_object: &JObject<'_> = array.as_ref();
        env.call_method(
            &string,
            jni_str!("getChars"),
            jni_sig!("(II[CI)V"),
            &[
                JValue::Int(0),
                JValue::Int(end),
                JValue::Object(array_object),
                JValue::Int(0),
            ],
        )?;

        let mut units: Vec<jchar> = vec![0; string_length];
        array.get_region(&*env, 0, &mut units)?;
        utf16_to_text(&units).ok_or(ReadFailure::InvalidUtf16)
    }

    /// Cadena JNI de escritura, ya con el hilo adjunto.
    ///
    /// El gate y el límite ya se comprobaron en `set_text`. `newPlainText`
    /// fija el MIME `text/plain`; no se escriben URIs ni HTML.
    fn write_plain_text(
        env: &mut Env<'_>,
        activity_raw: usize,
        text: &str,
    ) -> Result<(), WriteFailure> {
        let raw_activity = activity_raw as jobject;
        // SAFETY: mismo contrato que en `read_plain_text`: global ref ajeno
        // prestado con `as_cast_raw`, sin propiedad ni borrado; el
        // `Arc<AndroidApp>` del snapshot lo mantiene vivo.
        let activity_cast = unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw_activity) }?;
        let activity: &JObject<'_> = &activity_cast;
        let service = env.new_string(SERVICE_CLIPBOARD)?;
        let service_object: &JObject<'_> = service.as_ref();
        let manager = env
            .call_method(
                activity,
                jni_str!("getSystemService"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                &[JValue::Object(service_object)],
            )?
            .l()?;
        if manager.as_raw().is_null() {
            return Err(WriteFailure::Unavailable);
        }

        let label = env.new_string(CLIP_LABEL)?;
        let body = env.new_string(text)?;
        let label_object: &JObject<'_> = label.as_ref();
        let body_object: &JObject<'_> = body.as_ref();
        let clip = env
            .call_static_method(
                jni_str!("android/content/ClipData"),
                jni_str!("newPlainText"),
                jni_sig!(
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;"
                ),
                &[JValue::Object(label_object), JValue::Object(body_object)],
            )?
            .l()?;
        if clip.as_raw().is_null() {
            return Err(WriteFailure::Unavailable);
        }

        env.call_method(
            &manager,
            jni_str!("setPrimaryClip"),
            jni_sig!("(Landroid/content/ClipData;)V"),
            &[JValue::Object(&clip)],
        )?;
        Ok(())
    }
}

#[cfg(target_os = "android")]
pub(crate) use android::{
    AndroidClipboardGuard, clear, get_text, install, is_supported, set_foreground, set_text,
};

#[cfg(test)]
mod tests {
    use super::{
        BACKGROUND_MESSAGE, ClipboardAccess, MAX_CLIPBOARD_UTF16_UNITS, WRITE_TOO_LARGE_MESSAGE,
        access_decision, access_error, payload_within_limit, pointers_valid, should_clear,
        utf16_to_text, write_precheck,
    };
    use crate::clipboard::ClipboardError;

    #[test]
    fn gate_sin_instalacion_falla_cerrado_aunque_haya_foreground() {
        // Sin AndroidApp no se puede tocar JNI: el flag no cambia la decisión.
        assert_eq!(access_decision(false, false), ClipboardAccess::NotInstalled);
        assert_eq!(access_decision(false, true), ClipboardAccess::NotInstalled);
        assert_eq!(
            access_error(ClipboardAccess::NotInstalled),
            Some(ClipboardError::Unsupported)
        );
    }

    #[test]
    fn gate_exige_primer_plano_para_leer_y_escribir() {
        assert_eq!(access_decision(true, false), ClipboardAccess::Background);
        assert_eq!(access_decision(true, true), ClipboardAccess::Allowed);
        assert_eq!(
            access_error(ClipboardAccess::Background),
            Some(ClipboardError::Backend(BACKGROUND_MESSAGE.to_owned()))
        );
        assert_eq!(access_error(ClipboardAccess::Allowed), None);
    }

    #[test]
    fn error_de_background_no_incluye_contenido() {
        let Some(ClipboardError::Backend(message)) = access_error(ClipboardAccess::Background)
        else {
            panic!("background debe ser Backend");
        };
        assert_eq!(message, BACKGROUND_MESSAGE);
        // El detalle es una constante; un texto de usuario nunca se formatea.
        assert!(!message.contains("prueba"));
    }

    #[test]
    fn payload_rechaza_por_encima_del_limite_antes_de_jni() {
        assert!(payload_within_limit(""));
        assert!(payload_within_limit(&"a".repeat(MAX_CLIPBOARD_UTF16_UNITS)));
        assert!(!payload_within_limit(
            &"a".repeat(MAX_CLIPBOARD_UTF16_UNITS + 1)
        ));
    }

    #[test]
    fn payload_multi_byte_es_conservador() {
        // 4 bytes por emoji: por debajo del tope de bytes pero muy por debajo
        // del de unidades UTF-16.
        let under = "😀".repeat(MAX_CLIPBOARD_UTF16_UNITS / 8);
        assert!(payload_within_limit(&under));
        // Por encima del tope de bytes aunque sus unidades UTF-16 quepan:
        // la cota barata rechaza antes (documentado como conservador).
        let over = "😀".repeat(MAX_CLIPBOARD_UTF16_UNITS / 4 + 1);
        assert!(!payload_within_limit(&over));
    }

    #[test]
    fn utf16_conserva_emoji_y_rechaza_sustitutos_rotos() {
        let text = "clipboard ñ 😀";
        let units: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(utf16_to_text(&units).as_deref(), Some(text));
        assert_eq!(utf16_to_text(&[]).as_deref(), Some(""));
        // Surrogates sueltos: no se usa from_utf16_lossy.
        assert_eq!(utf16_to_text(&[0xD83D]), None);
        assert_eq!(utf16_to_text(&[0xDE00]), None);
    }

    #[test]
    fn teardown_solo_limpia_la_instalacion_vigente() {
        assert!(should_clear(Some(7), 7));
        assert!(!should_clear(Some(8), 7));
        assert!(!should_clear(None, 7));
    }

    #[test]
    fn gate_gana_al_limite_en_escritura() {
        let enorme = "a".repeat(MAX_CLIPBOARD_UTF16_UNITS + 1);
        assert_eq!(
            write_precheck(ClipboardAccess::NotInstalled, &enorme),
            Some(ClipboardError::Unsupported),
            "sin backend, un payload gigante sigue siendo Unsupported"
        );
        assert_eq!(
            write_precheck(ClipboardAccess::Background, &enorme),
            Some(ClipboardError::Backend(BACKGROUND_MESSAGE.to_owned())),
            "background gana al límite de tamaño"
        );
        assert_eq!(
            write_precheck(ClipboardAccess::Allowed, &enorme),
            Some(ClipboardError::Backend(WRITE_TOO_LARGE_MESSAGE.to_owned()))
        );
        assert_eq!(write_precheck(ClipboardAccess::Allowed, "ok"), None);
    }

    #[test]
    fn punteros_capturados_deben_ser_no_nulos() {
        assert!(pointers_valid(1, 2));
        assert!(!pointers_valid(0, 2));
        assert!(!pointers_valid(1, 0));
        assert!(!pointers_valid(0, 0));
    }
}
