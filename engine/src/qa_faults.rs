//! Inyección de fallos para QA en dispositivo.
//!
//! Solo existe con la feature `qa-fault-injection`, desactivada por defecto.
//! Cada fallo se arma un número finito de veces y se consume en su punto de
//! inyección.

use std::sync::atomic::{AtomicU32, Ordering};

/// Punto donde se inyecta el fallo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Error irrecuperable en el próximo frame.
    Render,
    /// Error al recrear el renderer en la próxima reanudación.
    Resume,
    /// Error en el próximo arranque, antes de crear el event loop.
    Init,
    /// `Activity.finish()` falla sin llegar a llamarse.
    Finish,
    /// `Activity.recreate()` falla sin llegar a llamarse.
    Recreate,
    /// Error al crear la ventana.
    Window,
    /// Panic en el próximo arranque, antes de crear el event loop.
    PanicInit,
    /// Panic al suspender.
    PanicSuspended,
    /// Panic después de recibir `Destroy`.
    PanicExiting,
}

static ARMED: [AtomicU32; 9] = [const { AtomicU32::new(0) }; 9];

/// Arma `fault` para que ocurra las próximas `times` veces.
pub fn arm(fault: Fault, times: u32) {
    ARMED[fault as usize].store(times, Ordering::SeqCst);
}

/// Consume una ocurrencia de `fault`, si está armado.
pub(crate) fn take(fault: Fault) -> bool {
    ARMED[fault as usize]
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
            left.checked_sub(1)
        })
        .is_ok()
}

/// Entra en pánico si `fault` está armado.
pub(crate) fn panic_if(fault: Fault) {
    if take(fault) {
        panic!("qa: panic inyectado {fault:?}");
    }
}

/// Variante del shader de rects que QA impone sobre la que elegiría el
/// adaptador (P073). Se lee en cada `Renderer::new`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RectShaderOverride {
    /// La decide el adaptador (lo normal).
    Auto,
    /// Ruta compatible aunque el adaptador admita la f16.
    Compatible,
    /// Ruta f16 aunque el adaptador no la admita: reproduce P073 y prueba el
    /// error controlado.
    F16,
}

static RECT_SHADER: AtomicU32 = AtomicU32::new(0);

/// Fuerza la variante del shader de rects para los próximos renderers.
pub fn force_rect_shader(choice: RectShaderOverride) {
    RECT_SHADER.store(choice as u32, Ordering::SeqCst);
}

/// Variante forzada vigente.
pub(crate) fn rect_shader_override() -> RectShaderOverride {
    match RECT_SHADER.load(Ordering::SeqCst) {
        1 => RectShaderOverride::Compatible,
        2 => RectShaderOverride::F16,
        _ => RectShaderOverride::Auto,
    }
}
