//! Acceso genérico a la autorización Android de “todos los archivos”.
//!
//! Android 11+ exige que la aplicación declare `MANAGE_EXTERNAL_STORAGE` y
//! que la persona conceda el acceso en Ajustes. Esta fachada usa el `AndroidApp`
//! ya recibido por `android_main`; no delega el escaneo ni la lectura de
//! archivos a otra aplicación.
//!
//! La comprobación síncrona es solo una consulta JNI liviana. La apertura de
//! Ajustes y la notificación a MediaStore se encolan en el hilo Java principal.
//! Al volver de Ajustes, el consumidor debe volver a consultar el permiso desde
//! su callback de foreground (`EngineConfig::with_resume`).

use std::path::Path;

use jni::errors::Error as JniError;
use jni::objects::{Global, JObject};
use jni::sys::jobject;
use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
use jni::{DEFAULT_LOCAL_FRAME_CAPACITY, Env, JValue, jni_sig, jni_str};
use winit::platform::android::activity::AndroidApp;

/// Fachada del permiso Android de acceso a todos los archivos externos.
///
/// Clonable y segura para guardar en el estado de una aplicación. El `AndroidApp`
/// retenido mantiene viva la referencia global de la Activity.
#[derive(Clone)]
pub struct ExternalStorageAccess {
    app: AndroidApp,
}

impl ExternalStorageAccess {
    /// Crea una fachada desde el `AndroidApp` de `android_main`.
    #[must_use]
    pub fn new(app: &AndroidApp) -> Self {
        Self { app: app.clone() }
    }

    /// Consulta `Environment.isExternalStorageManager()` (Android 11+).
    ///
    /// Devuelve `false` en API menor que 30, si el permiso falta o si JNI
    /// falla. Debe llamarse desde el hilo del event loop, nunca desde un worker.
    #[must_use]
    pub fn is_granted(&self) -> bool {
        if AndroidApp::sdk_version() < 30 {
            return false;
        }
        let vm_ptr = self.app.vm_as_ptr();
        if vm_ptr.is_null() {
            return false;
        }
        // SAFETY: el puntero pertenece a AndroidApp; `from_raw` no toma
        // propiedad del JavaVM.
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
        let result = vm.attach_current_thread_with_config(
            || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
            Some(DEFAULT_LOCAL_FRAME_CAPACITY),
            |env: &mut Env<'_>| -> Result<bool, JniError> {
                if env.exception_check() {
                    env.exception_clear();
                }
                let granted = env
                    .call_static_method(
                        jni_str!("android/os/Environment"),
                        jni_str!("isExternalStorageManager"),
                        jni_sig!("()Z"),
                        &[],
                    )?
                    .z()?;
                if env.exception_check() {
                    env.exception_clear();
                    return Ok(false);
                }
                Ok(granted)
            },
        );
        matches!(result, Ok(true))
    }

    /// Encola la apertura de la pantalla de Ajustes para este paquete.
    ///
    /// El `bool` solo indica que la operación es compatible y fue encolada;
    /// el resultado de la autorización se debe comprobar de nuevo al volver
    /// (`is_granted`). Android 10 e inferiores no ofrecen esta pantalla.
    pub fn open_settings(&self) -> bool {
        if AndroidApp::sdk_version() < 30 || self.app.vm_as_ptr().is_null() {
            return false;
        }
        let app = self.app.clone();
        self.app.run_on_java_main_thread(Box::new(move || {
            let result = with_env(&app, |env, activity| {
                let action =
                    env.new_string("android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION")?;
                let package_name = env
                    .call_method(
                        activity,
                        jni_str!("getPackageName"),
                        jni_sig!("()Ljava/lang/String;"),
                        &[],
                    )?
                    .l()?;
                let scheme = env.new_string("package")?;
                let null = JObject::null();
                let uri = env
                    .call_static_method(
                        jni_str!("android/net/Uri"),
                        jni_str!("fromParts"),
                        jni_sig!(
                            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)\
                             Landroid/net/Uri;"
                        ),
                        &[
                            JValue::Object(scheme.as_ref()),
                            JValue::Object(&package_name),
                            JValue::Object(&null),
                        ],
                    )?
                    .l()?;
                let intent = env.new_object(
                    jni_str!("android/content/Intent"),
                    jni_sig!("(Ljava/lang/String;)V"),
                    &[JValue::Object(action.as_ref())],
                )?;
                env.call_method(
                    &intent,
                    jni_str!("setData"),
                    jni_sig!("(Landroid/net/Uri;)Landroid/content/Intent;"),
                    &[JValue::Object(&uri)],
                )?;
                env.call_method(
                    activity,
                    jni_str!("startActivity"),
                    jni_sig!("(Landroid/content/Intent;)V"),
                    &[JValue::Object(&intent)],
                )?;
                Ok(())
            });
            if let Err(error) = result {
                eprintln!(
                    "[engine/android_external_storage] no se pudieron abrir Ajustes: {error}"
                );
            }
        }));
        true
    }

    /// Notifica a MediaStore que un archivo fue eliminado o cambió.
    ///
    /// Android ejecuta `MediaScannerConnection.scanFile` de forma asíncrona.
    /// La ruta se copia y la llamada JNI se agenda en el hilo Java principal.
    pub fn scan_file(&self, path: impl AsRef<Path>) {
        let path = path.as_ref().to_string_lossy().into_owned();
        let app = self.app.clone();
        self.app.run_on_java_main_thread(Box::new(move || {
            let result = with_env(&app, |env, activity| {
                let null = JObject::null();
                #[allow(deprecated)]
                let paths = env.new_object_array(1, jni_str!("java/lang/String"), &null)?;
                let path_string = env.new_string(path)?;
                let path_object: &JObject<'_> = path_string.as_ref();
                #[allow(deprecated)]
                env.set_object_array_element(&paths, 0, path_object)?;
                let paths_object: &JObject<'_> = paths.as_ref();
                let null = JObject::null();
                env.call_static_method(
                    jni_str!("android/media/MediaScannerConnection"),
                    jni_str!("scanFile"),
                    jni_sig!(
                        "(Landroid/content/Context;[Ljava/lang/String;[Ljava/lang/String;\
                         Landroid/media/MediaScannerConnection$OnScanCompletedListener;)V"
                    ),
                    &[
                        JValue::Object(activity),
                        JValue::Object(paths_object),
                        JValue::Object(&null),
                        JValue::Object(&null),
                    ],
                )?;
                Ok(())
            });
            if let Err(error) = result {
                eprintln!(
                    "[engine/android_external_storage] MediaStore no pudo actualizarse: {error}"
                );
            }
        }));
    }
}

fn with_env(
    app: &AndroidApp,
    callback: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> Result<(), JniError>,
) -> Result<(), JniError> {
    let vm_ptr = app.vm_as_ptr();
    let activity_ptr = app.activity_as_ptr();
    if vm_ptr.is_null() || activity_ptr.is_null() {
        return Err(JniError::NullPtr("AndroidApp VM/Activity"));
    }
    // SAFETY: `vm_ptr` es el JavaVM prestado por AndroidApp.
    let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
    vm.attach_current_thread_with_config(
        || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
        Some(DEFAULT_LOCAL_FRAME_CAPACITY),
        |env: &mut Env<'_>| {
            if env.exception_check() {
                env.exception_clear();
            }
            let raw_activity = activity_ptr as jobject;
            // SAFETY: es una referencia global ajena, propiedad de AndroidApp;
            // no se libera y `app` permanece vivo durante el callback.
            let activity = unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw_activity) }?;
            let result = callback(env, &activity);
            if result.is_err() && env.exception_check() {
                env.exception_clear();
            }
            result
        },
    )
}
