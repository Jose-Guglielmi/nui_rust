//! Demo binaria del motor de UI (desktop, macOS) — variante `demo18`.
//!
//! Pantalla **Settings** estilo fintech sobre el framework `ui`: secciones
//! General/Security/Payments & Transfers, toggle de Face ID y tab bar con Pay
//! destacado. La UI vive en `demo18/src/ui.rs` (módulo compartido, exportado
//! por el crate `demo18`) y este binario solo inicializa tracing y llama
//! [`engine::run`]; el flujo desktop queda intacto: misma ventana, misma UI,
//! mismos handlers que en Android.
//!
//! ```bash
//! cargo run -p demo18         # desktop
//! # Android: ver android/BUILD.md (cargo ndk + gradle)
//! ```

use demo18::ui::demo_config;
use engine::EngineError;
use tracing_subscriber::EnvFilter;

fn main() -> Result<(), EngineError> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    tracing::info!("arrancando la demo18 del motor de UI (pantalla Settings)");

    let config = demo_config();
    tracing::info!("UI de demo18 definida (ver `demo18/src/ui.rs`)");

    engine::run(config)
}
