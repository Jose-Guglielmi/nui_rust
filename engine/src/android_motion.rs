//! Detección de `prefers-reduced-motion` en Android.
//!
//! La fuente es `Settings.Global`:
//!
//! * `animator_duration_scale == 0.0` (Ajustes → Animaciones del sistema), o
//! * `transition_animation_scale == 0.0` (escala de transiciones de ventana).
//!
//! Cualquiera de las dos en cero se trata como movimiento reducido. La consulta
//! sigue el patrón JNI del motor: adjunta el hilo del event loop a la `JavaVM`,
//! presta la `Activity` global que conserva `AndroidApp` y **nunca** deja una
//! excepción pendiente. Cualquier fallo de JNI o de attach degrada a «no
//! reducido» (`false`) sin panic.
//!
//! En tests de host se compila solo la decisión pura
//! [`scales_indicate_reduced_motion`].

/// Decisión pura: ¿alguna escala de animación del sistema está desactivada?
///
/// En Android «animaciones desactivadas» se representa con `0.0`. Valores no
/// finitos o distintos de cero no activan movimiento reducido.
pub(crate) fn scales_indicate_reduced_motion(animator_scale: f32, transition_scale: f32) -> bool {
    animator_scale == 0.0 || transition_scale == 0.0
}

/// Implementación JNI, solo compilada en Android.
#[cfg(target_os = "android")]
mod android {
    use core::ffi::c_void;

    use jni::errors::Error;
    use jni::objects::{Global, JObject};
    use jni::sys::jobject;
    use jni::vm::{AttachConfig, AttachmentExceptionPolicy, JavaVM};
    use jni::{DEFAULT_LOCAL_FRAME_CAPACITY, Env, JValue, jni_sig, jni_str};

    use super::scales_indicate_reduced_motion;

    /// Nombre de `Settings.Global.ANIMATOR_DURATION_SCALE`.
    const ANIMATOR_DURATION_SCALE: &str = "animator_duration_scale";

    /// Nombre de `Settings.Global.TRANSITION_ANIMATION_SCALE`.
    const TRANSITION_ANIMATION_SCALE: &str = "transition_animation_scale";

    /// Consulta la preferencia del sistema. `false` ante cualquier fallo.
    pub(crate) fn is_reduced_motion(vm_ptr: *mut c_void, activity_ptr: *mut c_void) -> bool {
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return false;
        }
        let activity_raw = activity_ptr as usize;
        // SAFETY: `vm_ptr` viene de `AndroidApp::vm_as_ptr()` y apunta al
        // `JavaVM*` vivo del proceso; `from_raw` no adjunta el hilo ni toma
        // propiedad, solo guarda el puntero.
        let vm = unsafe { JavaVM::from_raw(vm_ptr as *mut jni::sys::JavaVM) };
        let result = vm.attach_current_thread_with_config(
            || AttachConfig::default().exceptions_policy(AttachmentExceptionPolicy::Ignore),
            Some(DEFAULT_LOCAL_FRAME_CAPACITY),
            |env| -> Result<bool, Error> {
                // `Ignore` puede dejar pendiente una excepción previa: se
                // limpia antes de encadenar JNI nuevo.
                if env.exception_check() {
                    env.exception_clear();
                }
                let result = read_scales(env, activity_raw);
                // Nunca se devuelve éxito (ni se propaga) con excepción viva.
                if env.exception_check() {
                    env.exception_clear();
                    return Ok(false);
                }
                result
            },
        );
        result.unwrap_or(false)
    }

    /// Lee ambas escalas y aplica la decisión pura.
    fn read_scales(env: &mut Env<'_>, activity_raw: usize) -> Result<bool, Error> {
        let raw_activity = activity_raw as jobject;
        // SAFETY: `activity_raw` es el `jobject` GLOBAL de la Activity que
        // conserva `AndroidApp`; `as_cast_raw` lo presta sin tomar propiedad ni
        // borrarlo al soltar. La referencia global sigue viva durante la
        // llamada.
        let activity_cast = unsafe { env.as_cast_raw::<Global<JObject<'static>>>(&raw_activity) }?;
        let activity: &JObject<'_> = &activity_cast;
        let resolver = env
            .call_method(
                activity,
                jni_str!("getContentResolver"),
                jni_sig!("()Landroid/content/ContentResolver;"),
                &[],
            )?
            .l()?;
        if resolver.as_raw().is_null() {
            return Ok(false);
        }
        let animator = read_scale(env, &resolver, ANIMATOR_DURATION_SCALE)?;
        let transition = read_scale(env, &resolver, TRANSITION_ANIMATION_SCALE)?;
        Ok(scales_indicate_reduced_motion(animator, transition))
    }

    /// `Settings.Global.getFloat(resolver, name, 1.0)`.
    fn read_scale(env: &mut Env<'_>, resolver: &JObject<'_>, name: &str) -> Result<f32, Error> {
        let key = env.new_string(name)?;
        let key_object: &JObject<'_> = key.as_ref();
        env.call_static_method(
            jni_str!("android/provider/Settings$Global"),
            jni_str!("getFloat"),
            jni_sig!("(Landroid/content/ContentResolver;Ljava/lang/String;F)F"),
            &[
                JValue::Object(resolver),
                JValue::Object(key_object),
                JValue::Float(1.0),
            ],
        )?
        .f()
    }
}

#[cfg(target_os = "android")]
pub(crate) use android::is_reduced_motion;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_scales_mean_reduced_motion() {
        assert!(scales_indicate_reduced_motion(0.0, 1.0));
        assert!(scales_indicate_reduced_motion(1.0, 0.0));
        assert!(scales_indicate_reduced_motion(0.0, 0.0));
        assert!(!scales_indicate_reduced_motion(0.5, 0.5));
        assert!(!scales_indicate_reduced_motion(1.0, 1.0));
        assert!(!scales_indicate_reduced_motion(f32::NAN, 1.0));
    }
}
