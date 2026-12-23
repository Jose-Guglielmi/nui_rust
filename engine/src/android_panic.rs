//! Contención de panics de una generación Android.
//!
//! Un panic que escapa de `android_main` lo captura `android-activity`, que
//! retorna antes de `Destroy` (SIGABRT/FORTIFY). Y uno que atraviesa
//! `AndroidApp::poll_events` mientras entrega `TerminateWindow` o `SaveState`
//! se salta la confirmación que el hilo Java espera bloqueado. Por eso la
//! frontera está en CADA callback de la `App`, antes de volver a winit, y hay
//! otra exterior para lo que ocurre sin event loop.
//!
//! Contener no repara: la `App` queda en cuarentena. No se vuelve a usar su
//! árbol ni a invocar código de usuario; solo se suelta lo imprescindible y se
//! pide el cierre de la Activity.
//!
//! No son recuperables, y terminan el proceso: un panic dentro de un `Drop`
//! que corre durante el unwinding de otro, el desbordamiento de pila, la falta
//! de memoria y los binarios con `panic = "abort"`.

use std::any::Any;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Panic capturado. La ubicación y la traza ya las imprimió el panic hook del
/// proceso, que no se toca.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ContainedPanic {
    /// Callback o etapa donde ocurrió.
    pub(crate) phase: &'static str,
    pub(crate) message: String,
}

impl fmt::Display for ContainedPanic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.phase, self.message)
    }
}

/// Ejecuta `f` y convierte su panic en un error.
///
/// `AssertUnwindSafe` es válido porque ningún llamador sigue usando como si
/// nada lo que `f` pudo dejar a medias: lo suelta o lo pone en cuarentena.
pub(crate) fn contain<R>(phase: &'static str, f: impl FnOnce() -> R) -> Result<R, ContainedPanic> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| ContainedPanic {
        phase,
        message: take_message(payload),
    })
}

/// Extrae el mensaje y destruye `payload`, cuyo `Drop` también es código de
/// usuario y puede entrar en pánico.
fn take_message(payload: Box<dyn Any + Send>) -> String {
    let message = payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "sin mensaje".to_owned());
    if let Err(second) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        // No se arriesga un tercero: se pierde su memoria.
        std::mem::forget(second);
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conserva_fase_y_mensaje_original() {
        let literal = contain("frame", || panic!("roto")).unwrap_err();
        assert_eq!(literal.to_string(), "frame: roto");
        let formateado = contain("frame", || panic!("roto {}", 7)).unwrap_err();
        assert_eq!(formateado.message, "roto 7");
        let opaco = contain("frame", || std::panic::panic_any(7_u8)).unwrap_err();
        assert_eq!(opaco.message, "sin mensaje");
        assert_eq!(contain("frame", || 5), Ok(5));
    }

    #[test]
    fn contiene_un_payload_cuyo_drop_tambien_falla() {
        struct Trampa;
        impl Drop for Trampa {
            fn drop(&mut self) {
                panic!("drop del payload");
            }
        }
        let panic = contain("frame", || std::panic::panic_any(Trampa)).unwrap_err();
        assert_eq!(panic.message, "sin mensaje");
    }

    /// Límite de la contención: un panic en un `Drop` durante el unwinding
    /// aborta. Corre en un proceso aparte.
    #[test]
    fn doble_panic_aborta_el_proceso_y_no_se_contiene() {
        struct Trampa;
        impl Drop for Trampa {
            fn drop(&mut self) {
                panic!("segundo");
            }
        }
        const MARCA: &str = "ENGINE_TEST_DOBLE_PANIC";
        if std::env::var_os(MARCA).is_some() {
            let _ = contain("frame", || {
                let _trampa = Trampa;
                panic!("primero");
            });
            return; // Contenido: el padre lo vería como éxito.
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "android_panic::tests::doble_panic_aborta_el_proceso_y_no_se_contiene",
            ])
            .env(MARCA, "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(!status.success());
    }
}
