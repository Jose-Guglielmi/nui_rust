//! BACK de Android 13+ (`OnBackInvokedCallback`) hacia el motor.
//!
//! ```text
//! EngineBackBridge.onBack (hilo principal Java)
//!   └─ nativePlatformBack(receptor) ─► receptor vigente
//!         ├─ con EventLoop: EngineEvent::AndroidPlatformBack ─► hilo UI
//!         └─ sin él: despierta la espera de `android_close`, que pide finish()
//! ```
//!
//! Cada receptor tiene un identificador que no se repite en el proceso. Al
//! soltarlo, Rust deja de aceptarlo: un aviso tardío para una generación
//! anterior se rechaza y no llega a la siguiente. Java guarda el BACK rechazado
//! hasta el próximo receptor de la MISMA Activity (p. ej. si el arranque falla)
//! y lo descarta en `onDestroy`.

use std::sync::{Mutex, PoisonError};

/// Entrega un BACK al hilo del motor. `false` si ya no hay quien lo reciba.
type Sink = Box<dyn Fn() -> bool + Send>;

struct Receivers {
    last_id: u64,
    live: Vec<(u64, Sink)>,
}

static RECEIVERS: Mutex<Receivers> = Mutex::new(Receivers {
    last_id: 0,
    live: Vec::new(),
});

fn receivers() -> std::sync::MutexGuard<'static, Receivers> {
    RECEIVERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Receptor de avisos de Java: BACK y, con el mismo registro, los insets de
/// [`crate::android_insets_events`]. Al soltarse deja de recibir.
#[derive(Debug)]
pub(crate) struct BackReceiver {
    id: u64,
}

impl BackReceiver {
    /// `sink` corre en el hilo principal Java con el lock tomado: no puede
    /// bloquear, ni crear o soltar receptores.
    pub(crate) fn register(sink: Sink) -> Self {
        let mut receivers = receivers();
        receivers.last_id += 1;
        let id = receivers.last_id;
        receivers.live.push((id, sink));
        Self { id }
    }

    /// Identificador que Java devuelve en cada aviso. No se repite en el proceso.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for BackReceiver {
    fn drop(&mut self) {
        // El `sink` se suelta fuera del lock.
        let removed = {
            let mut receivers = receivers();
            let index = receivers.live.iter().position(|(id, _)| *id == self.id);
            index.map(|index| receivers.live.swap_remove(index))
        };
        drop(removed);
    }
}

/// Entrega un aviso al receptor `id`. `false` si ya no existe.
pub(crate) fn deliver(id: u64) -> bool {
    receivers()
        .live
        .iter()
        .find(|(live, _)| *live == id)
        .is_some_and(|(_, sink)| sink())
}

#[cfg(target_os = "android")]
pub(crate) use jni_bridge::install;

#[cfg(target_os = "android")]
mod jni_bridge {
    use super::{BackReceiver, deliver};
    use jni::errors::Error;
    use jni::objects::{Global, JClass, JObject};
    use jni::sys::{jboolean, jlong, jobject};
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{
        DEFAULT_LOCAL_FRAME_CAPACITY, Env, EnvUnowned, JValue, NativeMethod, jni_sig, jni_sig_jstr,
        jni_str,
    };
    use std::ffi::c_void;
    use winit::platform::android::activity::AndroidApp;

    /// Registra `sink` y pide a Java que le entregue los BACK de la Activity
    /// de `app`. No bloquea: el alta en Java corre en su hilo principal.
    pub(crate) fn install(
        app: &AndroidApp,
        sink: impl Fn() -> bool + Send + 'static,
    ) -> BackReceiver {
        let receiver = BackReceiver::register(Box::new(sink));
        let id = receiver.id;
        let target = app.clone();
        app.run_on_java_main_thread(Box::new(move || {
            match crate::android_panic::contain("back", || enable(&target, id)) {
                Ok(Ok(())) => {}
                Ok(Err(Error::MethodNotFound { .. })) => eprintln!(
                    "[android-back] la Activity no tiene EngineBackBridge: BACK solo llega como tecla"
                ),
                Ok(Err(err)) => eprintln!("[android-back] alta: {err}"),
                Err(panic) => eprintln!("[android-back] {panic}"),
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
                jni_str!("platformBackClass"),
                jni_sig!("()Ljava/lang/Class;"),
                &[],
            )?
            .l()?;
        let class = env.cast_local::<JClass>(class)?;
        // SAFETY: `native_platform_back` tiene la firma de `(J)Z` para un
        // método `static`.
        let method = unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("nativePlatformBack"),
                jni_sig_jstr!("(J)Z"),
                native_platform_back as *mut c_void,
            )
        };
        // SAFETY: `class` es `EngineBackBridge`, que declara el método.
        unsafe { env.register_native_methods(&class, &[method]) }?;
        env.call_method(
            activity,
            jni_str!("enablePlatformBack"),
            jni_sig!("(J)V"),
            &[JValue::Long(id as i64)],
        )?;
        Ok(())
    }

    /// `EngineBackBridge.nativePlatformBack(receiver)`. No usa JNI ni toca el
    /// árbol; un panic no cruza a Java.
    extern "system" fn native_platform_back<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        receiver: jlong,
    ) -> jboolean {
        let Ok(id) = u64::try_from(receiver) else {
            return false;
        };
        crate::android_panic::contain("back", || deliver(id)).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn counting(alive: bool) -> (BackReceiver, Arc<AtomicU32>) {
        let count = Arc::new(AtomicU32::new(0));
        let seen = Arc::clone(&count);
        let receiver = BackReceiver::register(Box::new(move || {
            if alive {
                seen.fetch_add(1, Ordering::Relaxed);
            }
            alive
        }));
        (receiver, count)
    }

    #[test]
    fn cada_back_se_entrega_una_vez() {
        let (receiver, count) = counting(true);
        for expected in 1..=3 {
            assert!(deliver(receiver.id));
            assert_eq!(count.load(Ordering::Relaxed), expected);
        }
    }

    #[test]
    fn un_receptor_soltado_rechaza_y_libera_su_destino() {
        let (receiver, count) = counting(true);
        let id = receiver.id;
        drop(receiver);
        assert!(!deliver(id));
        assert_eq!(count.load(Ordering::Relaxed), 0);
        assert_eq!(Arc::strong_count(&count), 1);
    }

    #[test]
    fn un_aviso_de_la_generacion_anterior_no_llega_a_la_nueva() {
        let (old, _) = counting(true);
        let old_id = old.id;
        drop(old);
        let (new, count) = counting(true);
        assert!(new.id > old_id);
        assert!(!deliver(old_id));
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }

    /// Una Activity que espera su turno convive con la que tiene el motor.
    #[test]
    fn dos_activities_a_la_vez_no_se_mezclan() {
        let (first, first_count) = counting(true);
        let (second, second_count) = counting(true);
        assert!(deliver(second.id));
        drop(first);
        assert!(deliver(second.id));
        assert_eq!(first_count.load(Ordering::Relaxed), 0);
        assert_eq!(second_count.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn un_event_loop_ya_cerrado_rechaza() {
        let (receiver, _) = counting(false);
        assert!(!deliver(receiver.id));
        assert!(!deliver(0));
    }

    #[test]
    fn java_y_rust_coinciden_en_los_nombres_jni() {
        let bridge =
            include_str!("../android/java/com/thinkly/engine/android/EngineBackBridge.java");
        assert!(
            bridge.contains("private static native boolean nativePlatformBack(long receiver);")
        );
        let activity =
            include_str!("../android/java/com/thinkly/engine/android/ImeNativeActivity.java");
        assert!(activity.contains("public Class<?> platformBackClass()"));
        assert!(activity.contains("public void enablePlatformBack(long receiver)"));
        let rules = include_str!("../android/consumer-rules.pro");
        assert!(rules.contains("-keep class com.thinkly.engine.android.EngineBackBridge { *; }"));
    }
}
