//! Avisos de Android de que cambiaron los insets de la ventana.
//!
//! ```text
//! EngineImeView.onApplyWindowInsets (hilo principal Java)
//!   └─ nativeInsetsChanged(receptor) ─► InsetsSignal ─► EngineEvent::AndroidInsetsChanged
//!                                                         └─ hilo UI: UNA lectura de insets
//! ```
//!
//! `View.getRootWindowInsets()` solo cambia cuando la plataforma despacha
//! insets, así que con este aviso el motor ve todos los cambios del teclado sin
//! consultas periódicas. El aviso no lleva valores: el hilo UI relee el estado
//! vigente, de modo que un aviso atrasado o repetido no puede aplicar uno viejo.
//!
//! El receptor es de una generación del motor: al soltarlo, un aviso tardío se
//! descarta (mismo registro que [`crate::android_platform_back`]).

use std::sync::atomic::{AtomicBool, Ordering};

/// Avisos fusionados: hay como mucho UN evento en la cola del loop, por muchos
/// despachos que haga Android antes de que el hilo UI lo atienda.
#[derive(Debug, Default)]
pub(crate) struct InsetsSignal {
    pending: AtomicBool,
}

impl InsetsSignal {
    /// Hay insets nuevos. `true` si hay que despertar al loop.
    pub(crate) fn raise(&self) -> bool {
        !self.pending.swap(true, Ordering::AcqRel)
    }

    /// El hilo UI va a leer. Se llama ANTES de la lectura: un aviso posterior
    /// vuelve a despertar y no se pierde.
    pub(crate) fn begin_read(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

#[cfg(target_os = "android")]
pub(crate) use jni_bridge::install;

#[cfg(target_os = "android")]
mod jni_bridge {
    use crate::android_platform_back::{BackReceiver, deliver};
    use jni::errors::Error;
    use jni::objects::{Global, JClass, JObject};
    use jni::sys::{jlong, jobject};
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{
        DEFAULT_LOCAL_FRAME_CAPACITY, Env, EnvUnowned, JValue, NativeMethod, jni_sig, jni_sig_jstr,
        jni_str,
    };
    use std::ffi::c_void;
    use winit::platform::android::activity::AndroidApp;

    /// Registra `sink` y pide a Java que le avise de los insets de la Activity
    /// de `app`. No bloquea. Sin `EngineInsetsBridge` (Activity ajena o Java
    /// anterior) no hay avisos y el motor conserva sus lecturas acotadas.
    pub(crate) fn install(
        app: &AndroidApp,
        sink: impl Fn() -> bool + Send + 'static,
    ) -> BackReceiver {
        let receiver = BackReceiver::register(Box::new(sink));
        let id = receiver.id();
        let target = app.clone();
        app.run_on_java_main_thread(Box::new(move || {
            match crate::android_panic::contain("insets", || enable(&target, id)) {
                Ok(Ok(())) => {}
                Ok(Err(Error::MethodNotFound { .. })) => eprintln!(
                    "[android-insets] la Activity no tiene EngineInsetsBridge: el teclado se \
                     observa con lecturas periódicas mientras está visible"
                ),
                Ok(Err(err)) => eprintln!("[android-insets] alta: {err}"),
                Err(panic) => eprintln!("[android-insets] {panic}"),
            }
        }));
        receiver
    }

    /// Registra el nativo sobre la clase que lo declara y activa `id`.
    fn enable(app: &AndroidApp, id: u64) -> Result<(), Error> {
        let (vm_ptr, activity_ptr) = (app.vm_as_ptr(), app.activity_as_ptr());
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return Err(Error::NullPtr("Activity"));
        }
        // SAFETY: `JavaVM*` del proceso, de `AndroidApp::vm_as_ptr()`.
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
        vm.attach_current_thread_with_config(
            || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
            Some(DEFAULT_LOCAL_FRAME_CAPACITY),
            |env: &mut Env<'_>| -> Result<(), Error> {
                let raw = activity_ptr as jobject;
                // SAFETY: global ref ajeno que `app` mantiene vivo; no se borra.
                let activity = unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw) }?;
                let result = register(env, &activity, id);
                if env.exception_check() {
                    env.exception_clear();
                }
                result
            },
        )
    }

    fn register(env: &mut Env<'_>, activity: &JObject<'_>, id: u64) -> Result<(), Error> {
        let class = env
            .call_method(
                activity,
                jni_str!("insetsBridgeClass"),
                jni_sig!("()Ljava/lang/Class;"),
                &[],
            )?
            .l()?;
        let class = env.cast_local::<JClass>(class)?;
        // SAFETY: `native_insets_changed` tiene la firma de `(J)V` para un
        // método `static`.
        let method = unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("nativeInsetsChanged"),
                jni_sig_jstr!("(J)V"),
                native_insets_changed as *mut c_void,
            )
        };
        // SAFETY: `class` es `EngineInsetsBridge`, que declara el método.
        unsafe { env.register_native_methods(&class, &[method]) }?;
        env.call_method(
            activity,
            jni_str!("enableInsetsBridge"),
            jni_sig!("(J)V"),
            &[JValue::Long(id as i64)],
        )?;
        Ok(())
    }

    /// `EngineInsetsBridge.nativeInsetsChanged(receiver)`. No usa JNI ni toca
    /// el árbol; un panic no cruza a Java.
    extern "system" fn native_insets_changed<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        receiver: jlong,
    ) {
        if let Ok(id) = u64::try_from(receiver) {
            let _ = crate::android_panic::contain("insets", || deliver(id));
        }
    }
}
