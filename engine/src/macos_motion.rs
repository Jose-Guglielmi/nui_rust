//! Detección de `prefers-reduced-motion` en macOS.
//!
//! Usa `NSWorkspace.accessibilityDisplayShouldReduceMotion`, la misma fuente que
//! AppKit para «Reducir movimiento» en Ajustes del Sistema. La consulta se hace
//! en el hilo principal: si `MainThreadMarker::new()` falla (hilo equivocado),
//! se devuelve `None` y el llamador conserva el valor actual o el override.
//!
//! El módulo es privado: la preferencia efectiva la resuelve `app.rs` y se
//! aplica con `WidgetTree::set_reduced_motion`.

use objc2::MainThreadMarker;
use objc2_app_kit::NSWorkspace;

/// Preferencia del sistema, o `None` fuera del hilo principal.
pub(crate) fn prefers_reduced_motion() -> Option<bool> {
    // Solo como guarda de hilo: AppKit exige el hilo principal.
    MainThreadMarker::new()?;
    Some(NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion())
}
