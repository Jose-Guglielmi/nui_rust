//! Crate lib de demo18: COMPARTE la UI entre el binario desktop y el entry
//! point Android.
//!
//! **Qué valida esta app.** `demo18` monta una pantalla **Settings** estilo
//! fintech sobre el framework [`ui`](https://docs.rs/ui): un único
//! [`ui::demo_config`] que ejercita, en una sola pantalla viva, los patrones de
//! preferencias y navegación del motor:
//!
//! * **secciones** — grupos de opciones apilados (General / Security /
//!   Payments & Transfers) con cabecera y filas de tipo `settings row`;
//! * **toggle** — interruptor de **Face ID** con estado mutable y commit
//!   inmediato, sin recargar el árbol;
//! * **filas de acción** — entradas con valor a la derecha y navegación/chevron;
//! * **tab bar** — barra inferior fija con el tab **Pay** destacado respecto al
//!   resto (acento visual, no un tab más);
//! * **tema** — tokens de color aplicados desde el design system del framework.
//!
//! * **Desktop** — el binario `main.rs` llama `engine::run` con la config de
//!   [`ui::demo_config`]; este crate se enlaza como `rlib`.
//! * **Android** — el crate se compila como `cdylib` (`libdemo18.so`): el glue
//!   NativeActivity (enlazado DENTRO del .so vía el re-export de winit; la
//!   feature `android-native-activity` se activa solo para el target android,
//!   ver `Cargo.toml`) localiza el símbolo `android_main` exportado aquí y
//!   arranca el event loop con [`engine::run_android`]. El scaffold Gradle
//!   que empaqueta el `.so` vive en `android/`.
//!
//! # Por qué `#[unsafe(no_mangle)]` y no una macro
//!
//! Verificado contra el source de `android-activity` 0.6.1 (el que resuelve
//! winit 0.30.13 en el lock): NO existe macro `android_main!`. El glue
//! declara `extern "Rust" { fn android_main(app: AndroidApp) }` y llama el
//! símbolo SIN manglar que la aplicación exporta — con edition 2024 el
//! atributo exige la forma `unsafe`. El tipo `AndroidApp` se toma del
//! re-export de winit (`winit::platform::android::activity`), NUNCA de una
//! dependencia directa de `android-activity`: dos versiones del glue en un
//! binario rompen el link del entry point.

/// UI compartida de la demo18 (pantalla Settings fintech).
pub mod ui;

/// Entry point de NativeActivity (solo existe en el target android).
///
/// Inicializa el subscriber de tracing con salida a **stderr** (los builds
/// debuggeables redirigen stdout/stderr al logcat con los tags
/// `RustStdoutStderr`/`RustStderrStderr`) y corre el motor con la MISMA UI
/// que el desktop ([`ui::demo_config`]).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    tracing::info!("arrancando demo18 del motor de UI en Android (NativeActivity)");
    if let Err(err) = engine::run_android(app, ui::demo_config()) {
        eprintln!("error fatal del motor en Android: {err}");
    }
}
