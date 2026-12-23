//! Lector de insets de *safe area* en Android vía JNI (F14b).
//!
//! En Android no existe ningún evento que notifique un cambio de los insets
//! del sistema (barra de estado, barra de navegación, *display cutout*…): el
//! sistema los entrega por consulta. Este módulo implementa ese *poll* y
//! devuelve los insets **físicos** (px del dispositivo) de los cuatro lados,
//! en el orden `[left, top, right, bottom]`.
//!
//! # De dónde salen los datos
//!
//! La cadena de llamadas Java es siempre la misma (AOSP
//! `frameworks/base/core/java/android/view/WindowInsets.java`; referencia en
//! <https://developer.android.com/reference/android/view/WindowInsets>):
//!
//! 1. `Activity.getWindow()` → `android.view.Window`
//! 2. `Window.getDecorView()` → `android.view.View`
//! 3. `View.getRootWindowInsets()` → `android.view.WindowInsets` (API 23+)
//!
//! A partir de ahí la lectura **cambia según el nivel de API**, y por eso el
//! módulo está partido en tres escalones ([`ApiTier`]):
//!
//! * [`ApiTier::Modern30`] (API 30+): `WindowInsets.getInsets(typeMask)`
//!   devuelve un `android.graphics.Insets` del que se leen los **campos
//!   públicos** `left/top/right/bottom` (API 30+ no expone métodos getter).
//!   La máscara de tipos (`WindowInsets.Type`) la decide
//!   [`system_bars_mask`] e INCLUYE `displayCutout()` además de las barras
//!   del sistema: el recorte de cámara también forma parte de la safe area
//!   en este escalón.
//! * [`ApiTier::Cutout28`] (API 28–29): se leen los cuatro
//!   `WindowInsets.getSystemWindowInset*()` (API 20) como base y, si
//!   `getDisplayCutout()` (API 28) no es `null`, se combina con el
//!   `android.graphics.DisplayCutout.getSafeInset*()` tomando **el máximo por
//!   lado** ([`merge_cutout`]): el *cutout* puede ser mayor que la barra del
//!   sistema en el lado en el que invade la ventana.
//! * [`ApiTier::Legacy26`] (API 26–27): sólo los cuatro
//!   `getSystemWindowInset*()`; los *cutouts* no existen por debajo de la
//!   API 28.
//!
//! # Unidades
//!
//! Los insets que devuelve Android (`WindowInsets`, `Insets`, `DisplayCutout`)
//! ya están expresados en **píxeles físicos** de la ventana, así que este
//! módulo **no re-escala** nada: devuelve px físicos y quien lo consume los
//! divide por el *scale factor* (ver `crate::safe_area::SafeAreaStore`).
//!
//! # Teclado virtual (IME): canal SEPARADO de la safe area
//!
//! El teclado virtual es un inset del sistema más (`WindowInsets.Type.ime()`),
//! pero **NO** se suma a la *safe area*: si el `bottom` de la safe area
//! incluyera el teclado, abrir un `TextField` EMPUJARÍA toda la UI —incluida
//! la barra superior— hacia arriba en cada aparición del teclado. En su lugar
//! [`InsetsReading`] entrega DOS canales independientes:
//!
//! * `safe_area` — barras del sistema, *caption bar* y *display cutout*
//!   (máscara de [`system_bars_mask`], que **excluye** a propósito el bit del
//!   IME). Es la zona en la que la UI no debe dibujar contenido permanente.
//! * `ime_bottom` — `Some(altura)` en px físicos si el canal IME se pudo
//!   leer: `Some(0)` con el teclado cerrado (Android devuelve un `Insets` a
//!   cero) y también en API &lt; 30, donde no existe `getInsets(int)` para
//!   pedir el tipo IME por separado ([`ime_mask`] devuelve `None`): se
//!   publica el cero de diseño. `None` = fallo de JNI o `Insets` nulo: el
//!   canal no es válido y el llamador conserva el valor previo (ver la nota
//!   de QA al final).
//!
//! El llamador decide qué hacer con cada canal: un `TextField` puede
//! desplazarse por el valor válido de `ime_bottom` sin mover el resto de la
//! UI; la safe area permanece estable mientras el teclado aparece y
//! desaparece.
//!
//! # Degradación
//!
//! Un error de JNI de la cadena de safe area (clase o método inexistente en
//! esa API, excepción Java, vista no adjunta, …) devuelve `None`: el llamador
//! degrada a ceros y sigue con el frame. Un fallo SÓLO del canal IME devuelve
//! `Some(reading)` con `ime_bottom = None`: la safe area se entrega igual y el
//! llamador conserva el teclado previo. El primer fallo se registra **una sola
//! vez** para no hacer *spam* en cada *poll*; un fallo de IDs no se cachea y
//! el siguiente poll acotado del llamador vuelve a intentarlo.
//!
//! # Hilo
//!
//! El hilo de `android_main` **no** está adjunto a la JVM. El primer `read()`
//! lo adjunta de forma permanente (`JavaVM::attach_current_thread`); los
//! llamantes siguientes son un chequeo de TLS barato. Por eso el lector se usa
//! **sólo desde el hilo del event loop** (no se exige `Send`/`Sync`).
//!
//! # Documentación de referencia
//!
//! * `android.view.WindowInsets` — <https://developer.android.com/reference/android/view/WindowInsets>
//! * `android.view.WindowInsets.Type` — <https://developer.android.com/reference/android/view/WindowInsets.Type>
//! * `android.graphics.Insets` — <https://developer.android.com/reference/android/graphics/Insets>
//! * `android.graphics.DisplayCutout` — <https://developer.android.com/reference/android/graphics/DisplayCutout>
//!
//! # Advertencia sobre `View.getRootWindowInsets()`
//!
//! Llamar a métodos de `View`/`Window` desde un hilo que no es el de la UI no
//! está garantizado por el framework. `getRootWindowInsets()` es una lectura
//! pasiva del estado ya calculado por el *layout* del hilo de la UI (y el
//! sistema lo serializa al leerlo), así que se acepta para la v1; si en el
//! futuro el sistema lo marcara como inválido desde otro hilo, el fallo
//! aparecería como `None` y la degradación a ceros lo cubre.
//!
//! # QA (honestidad: esto NO es testeable headless)
//!
//! La parte pura (escalones, máscaras, orden de lados) tiene tests unitarios,
//! pero la cadena JNI real —`Activity.getWindow()` → `getDecorView()` →
//! `getRootWindowInsets()` → `getInsets(mask)` y la lectura del `bottom` del
//! `Insets` del IME— **no se puede ejercitar sin dispositivo/emulador**: el
//! crate `jni` necesita una JVM con una `Activity` viva. Por tanto:
//!
//! * Tests de host: sólo la lógica pura (máscaras, `ime_mask`,
//!   `InsetsReading::default`). Un verde aquí NO demuestra que el teclado
//!   llegue al motor.
//! * QA manual en **emulador/dispositivo Android API 30+**: abrir un campo de
//!   texto debe mostrar el teclado, `keyboard_inset` debe crecer con la altura
//!   del IME y `safe_area` NO debe cambiar; cerrar el teclado debe devolver
//!   `keyboard_inset` a `0`. Probar también rotación con el teclado abierto y
//!   la vuelta de background (`Focused(true)` re-lee los insets).
//! * En API 26–29 el canal del teclado no existe (`ime_mask` = `None`),
//!   `keyboard_inset` se queda en `0` y la UI debe seguir funcionando sin
//!   composición especial: es la degradación documentada, no un bug.

// La parte pura (y sus tests) se compila en todos los sistemas; en builds
// no-Android sin `cfg(test)` no hay consumidor de las funciones puras, así que
// se silencia únicamente el aviso de código muerto en ese caso.
#![cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]

/// Escalón de la escalera de lectura de insets según el nivel de API.
///
/// Determina qué métodos de `android.view.WindowInsets` existen en el
/// dispositivo y, por tanto, cómo se leen los insets. Ver la
/// [documentación del módulo] para el detalle de cada escalón.
///
/// [documentación del módulo]: crate::android_insets
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiTier {
    /// API 26–27: sólo `WindowInsets.getSystemWindowInset*()`.
    ///
    /// Por debajo de la API 28 no existe el *display cutout* (el recorte de
    /// la cámara), así que no hay nada más que leer.
    Legacy26,
    /// API 28–29: `getSystemWindowInset*()` combinado con el
    /// `DisplayCutout.getSafeInset*()`.
    Cutout28,
    /// API 30+: `WindowInsets.getInsets(int)` → `android.graphics.Insets`.
    Modern30,
}

/// Devuelve el [`ApiTier`] que corresponde al nivel de API dado.
///
/// * `sdk_version < 28` → [`ApiTier::Legacy26`]
/// * `28 <= sdk_version < 30` → [`ApiTier::Cutout28`]
/// * `sdk_version >= 30` → [`ApiTier::Modern30`]
pub(crate) fn api_tier(sdk_version: i32) -> ApiTier {
    if sdk_version >= 30 {
        ApiTier::Modern30
    } else if sdk_version >= 28 {
        ApiTier::Cutout28
    } else {
        ApiTier::Legacy26
    }
}

/// Máscara de `android.view.WindowInsets.Type` para `getInsets(int)`.
///
/// Pide las barras del sistema, el *caption bar* y el *display cutout*:
///
/// * `sdk_version >= 34` → `647` (`systemOverlays | captionBar |
///   navigationBars | statusBars | displayCutout`).
/// * `30 <= sdk_version < 34` → `135` (`captionBar | navigationBars |
///   statusBars | displayCutout`).
///
/// Los valores de bit son los de `WindowInsets.Type` en AOSP:
/// `statusBars()` = 1, `navigationBars()` = 2, `captionBar()` = 4,
/// `displayCutout()` = 128 y `systemOverlays()` = 512 (API 34+). La máscara
/// de barras del sistema ampliada (519 = 512 | 7) no incluía el *cutout*: se
/// añade explícitamente para que el inset de cámara/recorte llegue a la safe
/// area en el escalón moderno.
///
/// **NO incluye `ime()` (8)**: el teclado virtual se lee con su propia máscara
/// ([`IME_TYPE_BIT`] / [`ime_mask`]) y viaja en un canal separado
/// ([`InsetsReading::ime_bottom`]); así abrir el teclado no altera la safe area
/// ni empuja la UI completa.
///
/// En los escalones anteriores a la API 30 esta máscara no se usa (no existe
/// `getInsets(int)`), pero se calcula igual para mantener una única fuente de
/// verdad.
pub(crate) fn system_bars_mask(sdk_version: i32) -> i32 {
    let bars = if sdk_version >= 34 { 519 } else { 7 };
    bars | DISPLAY_CUTOUT_TYPE_BIT
}

/// Bit de `WindowInsets.Type.displayCutout()` en AOSP.
///
/// Se OR-ea SIEMPRE con [`system_bars_mask`] en el escalón moderno (API 30+):
/// el recorte de cámara es parte de la safe area. Nunca se mezcla con el bit
/// del IME (8), que tiene su propio canal.
pub(crate) const DISPLAY_CUTOUT_TYPE_BIT: i32 = 128;

/// Bit de `WindowInsets.Type.ime()` en AOSP.
///
/// `statusBars()` = 1, `navigationBars()` = 2, `captionBar()` = 4,
/// `ime()` = **8**, `displayCutout()` = 128.
///
/// Se pide en una máscara PROPIA (nunca junto con [`system_bars_mask`]): el
/// teclado es un canal separado de la safe area (ver la documentación del
/// módulo) para que abrirlo no empuje toda la UI.
pub(crate) const IME_TYPE_BIT: i32 = 8;

/// Máscara para leer SÓLO el teclado virtual con `WindowInsets.getInsets(int)`.
///
/// * `sdk_version >= 30` → `Some(8)` (`WindowInsets.Type.ime()`).
/// * resto → `None`: por debajo de la API 30 no existe `getInsets(int)` y el
///   IME no se puede pedir por tipo; [`InsetsReader::read`] devuelve entonces
///   `ime_bottom = Some(0)` (cero de diseño: el canal del teclado no está
///   disponible en esa franja de APIs, pero la lectura de safe area sí).
///
/// La separación es deliberada: [`system_bars_mask`] NO incluye este bit.
pub(crate) fn ime_mask(sdk_version: i32) -> Option<i32> {
    if sdk_version >= 30 {
        Some(IME_TYPE_BIT)
    } else {
        None
    }
}

/// Resultado de una lectura de insets: safe area y teclado en canales
/// SEPARADOS, ambos en **píxeles físicos**.
///
/// * `safe_area` — `[left, top, right, bottom]` de las barras del sistema y el
///   *display cutout* ([`system_bars_mask`]). NO contiene el teclado virtual:
///   abrirlo no cambia este array. Siempre es válido si la lectura existe.
/// * `ime_bottom` — `Some(px)` si el canal IME se pudo leer: altura en px
///   físicos, `Some(0)` = teclado cerrado (y cero de diseño en API &lt; 30,
///   ver [`ime_mask`]). `None` = la llamada JNI falló o devolvió `null`; NO es
///   un cero válido y el llamador debe conservar el teclado previo.
///
/// El llamador escala cada canal por su cuenta (`físico / scale`) y decide
/// cómo combinarlos; el motor los publica por vías independientes
/// (`FrameInfo::safe_area` y `FrameInfo::keyboard_inset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InsetsReading {
    /// Inset de safe area por lado, en orden `[left, top, right, bottom]`.
    pub(crate) safe_area: [u32; 4],
    /// Altura del teclado virtual (`Some(px)` = lectura válida; `None` = canal
    /// IME no disponible en este poll).
    pub(crate) ime_bottom: Option<u32>,
}

impl Default for InsetsReading {
    /// Lectura de ceros: teclado cerrado (`Some(0)`), no "sin lectura".
    fn default() -> Self {
        Self {
            safe_area: [0; 4],
            ime_bottom: Some(0),
        }
    }
}

/// Combina la base (`getSystemWindowInset*`) con los inset seguros del
/// *display cutout* (`DisplayCutout.getSafeInset*`) tomando **el máximo por
/// lado**.
///
/// El *cutout* invade la ventana en el lado en el que está la cámara, que
/// puede ser un lado distinto del de la barra del sistema; el inset útil es
/// por tanto el mayor de los dos en cada lado.
///
/// El orden de los lados es `[left, top, right, bottom]`.
pub(crate) fn merge_cutout(base: [u32; 4], cutout: [u32; 4]) -> [u32; 4] {
    [
        base[0].max(cutout[0]),
        base[1].max(cutout[1]),
        base[2].max(cutout[2]),
        base[3].max(cutout[3]),
    ]
}

/// Devuelve los IDs cacheados o resuelve y cachea **sólo el éxito**.
///
/// Un fallo de `resolve` no escribe en el `OnceLock`: el siguiente *poll*
/// acotado del llamador vuelve a intentar la resolución. El `OnceLock` no se
/// "envenena" con un fallo transitorio (excepción Java, símbolo aún no
/// disponible). Es una función pura para poder probar el contrato en host sin
/// una JVM.
#[cfg(any(target_os = "android", test))]
fn cache_only_success<T: Copy, E>(
    cache: &std::sync::OnceLock<T>,
    resolve: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if let Some(cached) = cache.get() {
        return Ok(*cached);
    }
    let resolved = resolve()?;
    Ok(*cache.get_or_init(|| resolved))
}

/// Bits de `View.SYSTEM_UI_FLAG_*` usados para pedir layout *edge-to-edge* en
/// Android API 26–29 **sin ocultar las barras**.
///
/// `SYSTEM_UI_FLAG_LAYOUT_STABLE` (`0x100`) |
/// `SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION` (`0x200`) |
/// `SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN` (`0x400`) = `0x700`.
///
/// NO se incluyen `SYSTEM_UI_FLAG_HIDE_NAVIGATION` (`0x2`) ni
/// `SYSTEM_UI_FLAG_FULLSCREEN` (`0x4`): esos ocultarían las barras (modo
/// inmersivo), mientras que aquí deben seguir visibles y solo cambia el área
/// de layout (el contenido puede dibujarse detrás). API 30+ usa en su lugar
/// `Window.setDecorFitsSystemWindows(false)`.
#[cfg(any(target_os = "android", test))]
pub(crate) const LEGACY_LAYOUT_FLAGS: i32 = 0x100 | 0x200 | 0x400;

/// `WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS` (API 30+).
#[cfg(any(target_os = "android", test))]
pub(crate) const APPEARANCE_LIGHT_STATUS_BARS: i32 = 8;
/// `WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS` (API 30+).
#[cfg(any(target_os = "android", test))]
pub(crate) const APPEARANCE_LIGHT_NAVIGATION_BARS: i32 = 16;
/// `View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR` (API 23+).
#[cfg(any(target_os = "android", test))]
pub(crate) const SYSTEM_UI_FLAG_LIGHT_STATUS_BAR: i32 = 0x2000;
/// `View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR` (API 26+).
#[cfg(any(target_os = "android", test))]
pub(crate) const SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR: i32 = 0x10;

/// Implementación JNI del lector de insets (sólo Android).
#[cfg(target_os = "android")]
mod jni_backend {
    use core::ffi::c_void;
    use std::cell::Cell;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    use jni::errors::Error;
    use jni::ids::{JFieldID, JMethodID};
    use jni::objects::JObject;
    use jni::signature::{JavaType, Primitive};
    use jni::sys::jvalue;
    use jni::vm::JavaVM;
    use jni::{Env, JValue, jni_sig, jni_str};

    use super::{
        APPEARANCE_LIGHT_NAVIGATION_BARS, APPEARANCE_LIGHT_STATUS_BARS, ApiTier, InsetsReading,
        LEGACY_LAYOUT_FLAGS, SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR, SYSTEM_UI_FLAG_LIGHT_STATUS_BAR,
        api_tier, cache_only_success, ime_mask, merge_cutout, system_bars_mask,
    };
    use crate::system_bar::SystemBarStyle;

    /// IDs de método JNI comunes a todas las APIs.
    #[derive(Clone, Copy)]
    struct CommonIds {
        /// `android.app.Activity#getWindow()Landroid/view/Window;`
        get_window: JMethodID,
        /// `android.view.Window#getDecorView()Landroid/view/View;`
        get_decor_view: JMethodID,
        /// `android.view.View#getRootWindowInsets()Landroid/view/WindowInsets;`
        get_root_window_insets: JMethodID,
    }

    /// IDs de método JNI que dependen del nivel de API.
    #[derive(Clone, Copy)]
    enum TierIds {
        /// API 26–27: `WindowInsets.getSystemWindowInset{Left,Top,Right,Bottom}()`.
        Legacy {
            /// Inset de sistema por lado, en orden `[left, top, right, bottom]`.
            system: [JMethodID; 4],
        },
        /// API 28–29: la base anterior más el `DisplayCutout`.
        Cutout {
            /// Inset de sistema por lado, en orden `[left, top, right, bottom]`.
            system: [JMethodID; 4],
            /// `WindowInsets#getDisplayCutout()Landroid/graphics/DisplayCutout;`
            get_display_cutout: JMethodID,
            /// `DisplayCutout#getSafeInset{Left,Top,Right,Bottom}()`, por lado.
            safe: [JMethodID; 4],
        },
        /// API 30+: `WindowInsets.getInsets(int)` y `android.graphics.Insets`.
        ///
        /// `android.graphics.Insets` expone los lados como **campos públicos**
        /// (`public int left, top, right, bottom`, API 30+), no como métodos:
        /// se cachean `JFieldID` y se leen con `GetIntField`.
        Modern {
            /// `WindowInsets#getInsets(I)Landroid/graphics/Insets;`
            get_insets: JMethodID,
            /// `WindowInsets#isVisible(I)Z`
            is_visible: JMethodID,
            /// Campos `Insets.left/top/right/bottom` (`I`), por lado.
            sides: [JFieldID; 4],
        },
    }

    /// Todos los IDs de método que el lector necesita, resueltos de una vez.
    #[derive(Clone, Copy)]
    struct MethodIds {
        /// IDs comunes a todas las APIs.
        common: CommonIds,
        /// IDs del escalón de API en el que corre la app.
        tier: TierIds,
    }

    /// TEMP-DIAG (IME 0 con safe area no nula en Samsung API 33): motivo de la
    /// última lectura, sólo para `stderr`/logcat. Retirar este enum, `DiagLast`,
    /// el campo `diag_last`, `emit_diag` y sus llamadas cuando la causa esté
    /// confirmada.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DiagReason {
        /// Lectura completa (safe area + canal IME).
        Ok,
        /// El lector se construyó sin `JavaVM`.
        NoVm,
        /// Este poll no pudo resolver los IDs JNI (se reintenta; NO se cachea).
        NoIds,
        /// `Activity.getWindow()` devolvió `null` o falló.
        NoWindow,
        /// `Window.getDecorView()` devolvió `null` o falló.
        NoDecor,
        /// `View.getRootWindowInsets()` devolvió `null` o falló.
        NoRootInsets,
        /// `WindowInsets.getInsets(systemBarsMask)` devolvió `null`.
        SafeNull,
        /// Falló la lectura de un lado de la safe area.
        SafeJni,
        /// `WindowInsets.getInsets(imeMask)` devolvió `null`.
        ImeNull,
        /// Falló la llamada/lectura del canal IME.
        ImeJni,
        /// API < 30: no existe canal IME separado (`ime_mask` = `None`).
        ImeMask,
    }

    impl DiagReason {
        /// `ok` si la safe area se leyó; `err` si no hubo lectura. El canal
        /// IME es opcional y no invalida la safe area.
        fn state(self) -> &'static str {
            match self {
                Self::Ok | Self::ImeNull | Self::ImeJni | Self::ImeMask => "ok",
                Self::NoVm
                | Self::NoIds
                | Self::NoWindow
                | Self::NoDecor
                | Self::NoRootInsets
                | Self::SafeNull
                | Self::SafeJni => "err",
            }
        }

        /// Token estable del motivo (sin texto libre).
        fn as_str(self) -> &'static str {
            match self {
                Self::Ok => "ok",
                Self::NoVm => "no_vm",
                Self::NoIds => "no_ids",
                Self::NoWindow => "no_window",
                Self::NoDecor => "no_decor",
                Self::NoRootInsets => "no_root_insets",
                Self::SafeNull => "safe_null",
                Self::SafeJni => "safe_jni",
                Self::ImeNull => "ime_null",
                Self::ImeJni => "ime_jni",
                Self::ImeMask => "ime_mask",
            }
        }
    }

    /// Última tupla `(reason, ime_px, safe_px)` emitida.
    ///
    /// TEMP-DIAG: evita un `eprintln!` por frame cuando el valor no cambia.
    /// Se retira junto con [`DiagReason`].
    type DiagLast = (DiagReason, Option<u32>, [u32; 4]);

    /// Lector de insets de *safe area* en Android.
    ///
    /// Se construye con los punteros que da la `AndroidApp` (`vm_as_ptr()`,
    /// `activity_as_ptr()` y el nivel de API) y **no** adjunta el hilo a la JVM
    /// todavía: el adjunto ocurre en el primer [`InsetsReader::read()`], para no
    /// pagar un coste que no hace falta si la app nunca pide insets.
    ///
    /// Se usa desde un único hilo (el del event loop).
    pub(crate) struct InsetsReader {
        /// `JavaVM` cacheada. `None` si el puntero recibido era nulo.
        vm: Option<JavaVM>,
        /// Referencia global JNI a la `Activity`.
        ///
        /// **No es nuestra**: la referencia global la posee `android-activity`
        /// y sigue viva mientras viva la `AndroidApp`. Se guarda como `usize`
        /// (y no como puntero crudo) para no arrastrar la pérdida de `Send`
        /// del tipo; el lector se usa en un único hilo (ver la nota de hilo
        /// del módulo). **Nunca** se envuelve en `Global` (la
        /// borraría al soltar) ni en `Auto` (la borraría como referencia local):
        /// se usa `JObject::from_raw`, que no borra nada al soltar.
        activity_raw: usize,
        /// Nivel de API de Android (`Build.VERSION.SDK_INT`).
        sdk: i32,
        /// Escalón de lectura derivado de `sdk`.
        tier: ApiTier,
        /// IDs de método, resueltos de forma perezosa en el primer `read()`
        /// que tenga éxito. Un fallo NO se cachea.
        ids: OnceLock<MethodIds>,
        /// TEMP-DIAG: última lectura emitida (ver `emit_diag`). `Cell` basta:
        /// el lector vive en el hilo del event loop.
        diag_last: Cell<Option<DiagLast>>,
        /// Visibilidad del teclado de la última lectura ([`Self::ime_visible`]).
        ime_visible: Cell<Option<bool>>,
        /// Ya se ha registrado un aviso de error (para no repetirlo).
        warned: AtomicBool,
    }

    impl InsetsReader {
        /// Crea el lector con los punteros de la `AndroidApp`.
        ///
        /// * `vm_ptr` — puntero a la `JavaVM` (`AndroidApp::vm_as_ptr()`).
        /// * `activity_ptr` — puntero a la referencia global JNI de la
        ///   `Activity` (`AndroidApp::activity_as_ptr()`).
        /// * `sdk_version` — nivel de API de Android.
        ///
        /// No adjunta el hilo a la JVM: eso ocurre en el primer
        /// [`InsetsReader::read()`].
        pub(crate) fn new(
            vm_ptr: *mut c_void,
            activity_ptr: *mut c_void,
            sdk_version: i32,
        ) -> Self {
            // `JavaVM::from_raw` hace `assert!(!ptr.is_null())`, así que un
            // puntero nulo se degrada a `None` en vez de provocar un pánico.
            let vm = if vm_ptr.is_null() {
                None
            } else {
                // SAFETY: `vm_ptr` es el `JavaVM*` real del proceso que da
                // `AndroidApp::vm_as_ptr()`; `from_raw` no adjunta el hilo,
                // sólo guarda el puntero (y reutiliza el singleton global de
                // la crate `jni`, ya inicializado por `android-activity`).
                Some(unsafe { JavaVM::from_raw(vm_ptr.cast()) })
            };
            Self {
                vm,
                activity_raw: activity_ptr as usize,
                sdk: sdk_version,
                tier: api_tier(sdk_version),
                ids: OnceLock::new(),
                diag_last: Cell::new(None),
                ime_visible: Cell::new(None),
                warned: AtomicBool::new(false),
            }
        }

        /// Lee los insets del sistema en DOS canales separados.
        ///
        /// Devuelve `Some(reading)` —con la *safe area* (`[left, top, right,
        /// bottom]`) y el canal IME (`Option<u32>`)— todo en **píxeles
        /// físicos**; o `None` si la lectura completa no se pudo hacer (error
        /// de JNI, vista no adjunta, etc.). El llamador degrada a ceros.
        ///
        /// El teclado viaja APARTE de la safe area a propósito: si el `bottom`
        /// de la safe area incluyera el IME, abrir un campo de texto empujaría
        /// toda la UI (ver la documentación del módulo). Un fallo al leer SÓLO
        /// el canal del teclado no invalida la safe area: `ime_bottom` es
        /// `None` y el resto se entrega con normalidad (el llamador conserva
        /// el teclado previo).
        ///
        /// El primer `read()` adjunta el hilo a la JVM de forma permanente;
        /// los siguientes son un chequeo de TLS barato.
        pub(crate) fn read(&self) -> Option<InsetsReading> {
            self.ime_visible.set(None);
            let Some(vm) = self.vm.as_ref() else {
                self.emit_diag(DiagReason::NoVm, None, [0; 4]);
                return None;
            };
            // `attach_current_thread` envuelve la llamada en un *local frame*
            // JNI: las referencias locales creadas aquí (ventana, decor view,
            // insets…) se liberan al salir, así que el *poll* repetido no
            // agota la tabla de referencias locales.
            let outcome = vm.attach_current_thread(|env| -> Result<Option<InsetsReading>, Error> {
                let result = self.read_with_env(env);
                // Cualquier error de resolución/llamada puede dejar una
                // excepción Java pendiente. Se limpia SIEMPRE antes de
                // devolver el fallo, igual que en `apply_edge_to_edge`, para
                // no intoxicar el looper Java ni el siguiente poll.
                if result.is_err() && env.exception_check() {
                    env.exception_clear();
                }
                result
            });
            match outcome {
                Ok(insets) => insets,
                Err(err) => {
                    self.warn_once(|| {
                        format!("no se pudieron leer los insets de safe area por JNI: {err}")
                    });
                    None
                }
            }
        }

        /// Registra el primer error de JNI; los siguientes se descartan.
        ///
        /// Se evita el *spam*: el *poll* se repite en cada evento de ventana y
        /// el aviso se emite una sola vez aunque el fallo sea transitorio y el
        /// siguiente poll vuelva a intentarlo. El mensaje se construye SÓLO si
        /// toca emitirlo (los reintentos no formatean).
        fn warn_once(&self, message: impl FnOnce() -> String) {
            if self.warned.swap(true, Ordering::Relaxed) {
                // Ya avisado: no repetir.
                return;
            }
            // El crate `engine` no declara `tracing` (sólo las demos lo
            // usan), así que el aviso va por `stderr`, que en Android aparece
            // en `logcat`.
            eprintln!("[engine/android_insets] {}", message());
        }

        /// TEMP-DIAG: emite `state/reason/api/ime_px/safe_px` sólo cuando
        /// cambia la tupla; nunca una línea por frame/redraw.
        ///
        /// `ime_px=none` marca el canal IME inválido (`None`): el ingest de la
        /// app conserva el teclado previo; `ime_px=0` es un cero REAL (teclado
        /// cerrado o diseño API &lt; 30) y sí limpia el canal.
        ///
        /// Se retira junto con [`DiagReason`] cuando la causa del IME a cero
        /// esté confirmada.
        fn emit_diag(&self, reason: DiagReason, ime_px: Option<u32>, safe_px: [u32; 4]) {
            let snapshot = (reason, ime_px, safe_px);
            if self.diag_last.get() == Some(snapshot) {
                return;
            }
            self.diag_last.set(Some(snapshot));
            let ime = ime_px.map_or_else(|| "none".to_owned(), |px| px.to_string());
            eprintln!(
                "[ime-insets-diag] state={} reason={} api={} ime_px={ime} \
                 safe_px={},{},{},{}",
                reason.state(),
                reason.as_str(),
                self.sdk,
                safe_px[0],
                safe_px[1],
                safe_px[2],
                safe_px[3],
            );
        }

        /// Lectura completa, ya con el hilo adjunto a la JVM.
        fn read_with_env(&self, env: &mut Env<'_>) -> Result<Option<InsetsReading>, Error> {
            // Una excepción Java pendiente invalidaría las llamadas JNI
            // siguientes: se limpia antes de empezar.
            if env.exception_check() {
                env.exception_clear();
            }

            // Los IDs de método/campo se resuelven una sola vez y se cachean
            // SÓLO si la resolución tuvo éxito: resolverlos en cada lectura
            // sería un `FindClass` + `GetMethodID`/`GetFieldID` por símbolo y
            // por poll. Un fallo (excepción Java/símbolo transitoriamente
            // ausente) NO se memoriza; el siguiente poll acotado del llamador
            // vuelve a intentarlo. `cache_only_success` no escribe el Err en
            // el `OnceLock`.
            let tier = self.tier;
            let ids = match cache_only_success(&self.ids, || resolve_ids(env, tier)) {
                Ok(ids) => ids,
                Err(err) => {
                    self.emit_diag(DiagReason::NoIds, None, [0; 4]);
                    return Err(err);
                }
            };

            // Sin actividad no hay cadena `getWindow() → getDecorView() →
            // getRootWindowInsets()` que recorrer, y llamar a JNI con una
            // referencia nula sería inválido: se degrada sin tocar la JVM.
            if self.activity_raw == 0 {
                self.emit_diag(DiagReason::NoWindow, None, [0; 4]);
                return Ok(None);
            }

            // SAFETY: `activity_raw` es la referencia global JNI de la
            // `Activity` que da `AndroidApp::activity_as_ptr()`. `JObject` no
            // borra la referencia al soltar (no tiene `Drop` con efectos), así
            // que no hay doble liberación; y sólo se usa dentro del frame
            // local, mientras la `AndroidApp` sigue viva.
            let activity = unsafe {
                JObject::from_raw(env, self.activity_raw as *mut c_void as jni::sys::jobject)
            };

            let window = match call_object(env, &activity, ids.common.get_window, &[]) {
                Ok(window) if !window.as_raw().is_null() => window,
                Ok(_) => {
                    self.emit_diag(DiagReason::NoWindow, None, [0; 4]);
                    return Ok(None);
                }
                Err(err) => {
                    self.emit_diag(DiagReason::NoWindow, None, [0; 4]);
                    return Err(err);
                }
            };
            let decor = match call_object(env, &window, ids.common.get_decor_view, &[]) {
                Ok(decor) if !decor.as_raw().is_null() => decor,
                Ok(_) => {
                    self.emit_diag(DiagReason::NoDecor, None, [0; 4]);
                    return Ok(None);
                }
                Err(err) => {
                    self.emit_diag(DiagReason::NoDecor, None, [0; 4]);
                    return Err(err);
                }
            };
            // `getRootWindowInsets()` devuelve `null` si la vista no está
            // adjunta a ninguna ventana: no hay insets que leer.
            let insets = match call_object(env, &decor, ids.common.get_root_window_insets, &[]) {
                Ok(insets) if !insets.as_raw().is_null() => insets,
                Ok(_) => {
                    self.emit_diag(DiagReason::NoRootInsets, None, [0; 4]);
                    return Ok(None);
                }
                Err(err) => {
                    self.emit_diag(DiagReason::NoRootInsets, None, [0; 4]);
                    return Err(err);
                }
            };

            match ids.tier {
                TierIds::Modern {
                    get_insets,
                    is_visible,
                    sides,
                } => {
                    let mask = system_bars_mask(self.sdk);
                    let arg = JValue::<'static>::Int(mask).as_jni();
                    let graphics = match call_object(env, &insets, get_insets, &[arg]) {
                        Ok(graphics) if !graphics.as_raw().is_null() => graphics,
                        Ok(_) => {
                            self.emit_diag(DiagReason::SafeNull, None, [0; 4]);
                            return Ok(None);
                        }
                        Err(err) => {
                            self.emit_diag(DiagReason::SafeJni, None, [0; 4]);
                            return Err(err);
                        }
                    };
                    let mut out = [0u32; 4];
                    for (index, fid) in sides.iter().enumerate() {
                        match read_int_field(env, &graphics, *fid) {
                            Ok(value) => out[index] = to_px(value),
                            Err(err) => {
                                self.emit_diag(DiagReason::SafeJni, None, out);
                                return Err(err);
                            }
                        }
                    }
                    // Canal del TECLADO en su propia consulta (máscara IME
                    // aislada): un fallo aquí NO invalida la safe area ya
                    // leída — `ime_bottom = None` y el ingest conserva el
                    // teclado previo (ver `read_ime_bottom`).
                    let (ime_bottom, ime_reason) =
                        self.read_ime_bottom(env, &insets, get_insets, sides[3]);
                    self.ime_visible
                        .set(self.read_ime_visible(env, &insets, is_visible));
                    self.emit_diag(ime_reason, ime_bottom, out);
                    Ok(Some(InsetsReading {
                        safe_area: out,
                        ime_bottom,
                    }))
                }
                TierIds::Cutout {
                    system,
                    get_display_cutout,
                    safe,
                } => {
                    let mut base = [0u32; 4];
                    for (index, mid) in system.iter().enumerate() {
                        match call_int(env, &insets, *mid) {
                            Ok(value) => base[index] = to_px(value),
                            Err(err) => {
                                self.emit_diag(DiagReason::SafeJni, None, base);
                                return Err(err);
                            }
                        }
                    }
                    let cutout = match call_object(env, &insets, get_display_cutout, &[]) {
                        Ok(cutout) => cutout,
                        Err(err) => {
                            self.emit_diag(DiagReason::SafeJni, None, base);
                            return Err(err);
                        }
                    };
                    // API < 30: no existe `getInsets(int)` y el IME no se
                    // puede pedir por tipo; se publica `Some(0)` de diseño
                    // (lectura válida de un canal que no existe en esta
                    // franja; ver `ime_mask`).
                    if cutout.as_raw().is_null() {
                        // Sin *cutout* (dispositivo sin recorte de cámara).
                        self.emit_diag(DiagReason::ImeMask, Some(0), base);
                        return Ok(Some(InsetsReading {
                            safe_area: base,
                            ime_bottom: Some(0),
                        }));
                    }
                    let mut cut = [0u32; 4];
                    for (index, mid) in safe.iter().enumerate() {
                        match call_int(env, &cutout, *mid) {
                            Ok(value) => cut[index] = to_px(value),
                            Err(err) => {
                                self.emit_diag(DiagReason::SafeJni, None, base);
                                return Err(err);
                            }
                        }
                    }
                    let safe_area = merge_cutout(base, cut);
                    self.emit_diag(DiagReason::ImeMask, Some(0), safe_area);
                    Ok(Some(InsetsReading {
                        safe_area,
                        ime_bottom: Some(0),
                    }))
                }
                TierIds::Legacy { system } => {
                    let mut base = [0u32; 4];
                    for (index, mid) in system.iter().enumerate() {
                        match call_int(env, &insets, *mid) {
                            Ok(value) => base[index] = to_px(value),
                            Err(err) => {
                                self.emit_diag(DiagReason::SafeJni, None, base);
                                return Err(err);
                            }
                        }
                    }
                    self.emit_diag(DiagReason::ImeMask, Some(0), base);
                    Ok(Some(InsetsReading {
                        safe_area: base,
                        ime_bottom: Some(0),
                    }))
                }
            }
        }

        /// Lee la altura del teclado virtual (px físicos) con la máscara IME.
        ///
        /// Devuelve `Some(px)` si la lectura es válida (`Some(0)` = teclado
        /// cerrado o cero de diseño API &lt; 30) y `None` si la llamada JNI
        /// falló o devolvió `null`; en ese caso el llamador conserva el teclado
        /// previo. Un `None` NO borra el valor que ya tenía el store.
        ///
        /// # Fallback (canal OPCIONAL)
        ///
        /// Es un canal independiente de la safe area: si la consulta falla
        /// (excepción Java, método ausente en ese *runtime*…), se **limpia la
        /// excepción pendiente** — imprescindible para que las siguientes
        /// llamadas JNI del *poll* no fallen en cadena — y se devuelve `None`.
        /// La safe area ya leída se entrega intacta.
        ///
        /// El fallo NO se cachea: un error transitorio (canal IME no listo en
        /// el mismo frame en que aparece el teclado) se reintenta en el
        /// siguiente *poll* acotado del llamador (`Resized`/`Resumed`/
        /// `Focused(true)` y el presupuesto de convergencia de la app), no en
        /// un bucle propio ni en cada redraw.
        fn read_ime_bottom(
            &self,
            env: &mut Env<'_>,
            insets: &JObject<'_>,
            get_insets: JMethodID,
            bottom_field: JFieldID,
        ) -> (Option<u32>, DiagReason) {
            // API < 30: sin canal IME separado; cero de diseño válido.
            let Some(mask) = ime_mask(self.sdk) else {
                return (Some(0), DiagReason::ImeMask);
            };
            let arg = JValue::<'static>::Int(mask).as_jni();
            let graphics = match call_object(env, insets, get_insets, &[arg]) {
                Ok(graphics) => graphics,
                Err(err) => {
                    self.ime_fallback(env, &err);
                    return (None, DiagReason::ImeJni);
                }
            };
            if graphics.as_raw().is_null() {
                return (None, DiagReason::ImeNull);
            }
            match read_int_field(env, &graphics, bottom_field) {
                Ok(value) => (Some(to_px(value)), DiagReason::Ok),
                Err(err) => {
                    self.ime_fallback(env, &err);
                    (None, DiagReason::ImeJni)
                }
            }
        }

        /// ¿El teclado estaba visible en la última lectura?
        ///
        /// Es `WindowInsets.isVisible(ime())`, no la altura: un teclado
        /// flotante es visible con inset inferior 0. `None` = desconocido
        /// (lectura fallida o API &lt; 30); nunca equivale a oculto.
        pub(crate) fn ime_visible(&self) -> Option<bool> {
            self.ime_visible.get()
        }

        fn read_ime_visible(
            &self,
            env: &mut Env<'_>,
            insets: &JObject<'_>,
            is_visible: JMethodID,
        ) -> Option<bool> {
            let mask = ime_mask(self.sdk)?;
            let arg = JValue::<'static>::Int(mask).as_jni();
            // SAFETY: `is_visible` es `WindowInsets#isVisible(I)Z`, resuelto
            // sobre la clase de `insets`.
            let value = unsafe {
                env.call_method_unchecked(
                    insets,
                    is_visible,
                    JavaType::Primitive(Primitive::Boolean),
                    &[arg],
                )
            }
            .and_then(|value| value.z());
            match value {
                Ok(visible) => Some(visible),
                Err(err) => {
                    self.ime_fallback(env, &err);
                    None
                }
            }
        }

        /// Degradación del canal del teclado: limpia la excepción Java
        /// pendiente y avisa UNA vez. El ingest conserva el teclado previo
        /// porque el canal se representa como `None` (no como `Some(0)`).
        ///
        /// La safe area ya leída por el llamador se entrega intacta: el canal
        /// del IME es OPCIONAL. Limpiar la excepción es imprescindible para
        /// que el resto de llamadas JNI del *poll* (y los siguientes) no
        /// fallen en cadena. El fallo no se memoriza: los reintentos los
        /// acota el llamador en sus *polls*.
        fn ime_fallback(&self, env: &mut Env<'_>, err: &Error) {
            if env.exception_check() {
                env.exception_clear();
            }
            self.warn_once(|| {
                format!(
                    "no se pudo leer el inset del teclado (IME) por JNI: \
                     se conserva el keyboard_inset previo (safe area intacta): {err}"
                )
            });
        }
    }

    /// Pide a la ventana Android un layout *edge-to-edge* determinista
    /// (barras visibles, contenido sin reserva del sistema).
    ///
    /// * API 30+: `Window.setDecorFitsSystemWindows(false)`.
    /// * API 26–29: `View.setSystemUiVisibility([`LEGACY_LAYOUT_FLAGS`])`
    ///   (layout stable/fullscreen/hide-navigation, **sin** ocultar barras).
    ///
    /// Debe ejecutarse en el hilo Java de la UI
    /// (`AndroidApp::run_on_java_main_thread`): `run_android_with_options` lo
    /// programa allí. El hilo del event loop NO está adjunto a la JVM; esta
    /// función adjunta el hilo actual (si no lo estaba) y trabaja dentro de un
    /// frame local, así que no acumula referencias locales.
    ///
    /// Devuelve `false` ante cualquier fallo (punteros nulos, método ausente,
    /// excepción Java) SIN propagar una excepción pendiente. Nunca paniquea:
    /// el llamador degrada a "sin márgenes de raíz" y sigue.
    pub(crate) fn apply_edge_to_edge(
        vm_ptr: *mut c_void,
        activity_ptr: *mut c_void,
        sdk_version: i32,
    ) -> bool {
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return false;
        }
        // SAFETY: `vm_ptr` es el `JavaVM*` del proceso (`vm_as_ptr`), el
        // mismo puntero que usa el lector de insets. `from_raw` no adjunta el
        // hilo; solo guarda el puntero.
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
        let outcome = vm.attach_current_thread(|env| -> Result<bool, Error> {
            // Una excepción pendiente de otra llamada invalidaría las
            // siguientes: se limpia antes de empezar.
            if env.exception_check() {
                env.exception_clear();
            }
            let result = configure_edge_to_edge(env, activity_ptr, sdk_version);
            // Cualquier error de resolución/llamada puede dejar una excepción
            // Java pendiente: se limpia SIEMPRE antes de devolver el fallo,
            // para no intoxicar el looper Java de la app.
            if result.is_err() && env.exception_check() {
                env.exception_clear();
            }
            result
        });
        match outcome {
            Ok(ok) => ok,
            Err(err) => {
                eprintln!(
                    "[engine/android_insets] no se pudo configurar la ventana \
                     edge-to-edge: {err}"
                );
                false
            }
        }
    }

    /// Aplica el contraste de los íconos de las barras del sistema.
    ///
    /// * API 30+: `Window.getInsetsController()` →
    ///   `WindowInsetsController.setSystemBarsAppearance(appearance, mask)` con
    ///   `APPEARANCE_LIGHT_STATUS_BARS | APPEARANCE_LIGHT_NAVIGATION_BARS`
    ///   activados para [`SystemBarStyle::DarkContent`] y a cero para
    ///   [`SystemBarStyle::LightContent`].
    /// * API 26–29: lee `View.getSystemUiVisibility()`, pone o quita
    ///   `SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR`
    ///   conservando el resto de flags (incluidos los de layout
    ///   [`LEGACY_LAYOUT_FLAGS`] ya aplicados) y llama a
    ///   `View.setSystemUiVisibility(int)`.
    ///
    /// Debe ejecutarse en el hilo Java de la UI
    /// ([`AndroidApp::run_on_java_main_thread`](winit::platform::android::activity::AndroidApp::run_on_java_main_thread));
    /// el hilo del event loop programa el job. Adjunta el hilo si hace falta y
    /// limpia cualquier excepción pendiente. Devuelve `false` ante fallos
    /// (punteros nulos, método ausente, excepción Java) sin paniquear ni
    /// propagar la excepción.
    pub(crate) fn apply_system_bar_style(
        vm_ptr: *mut c_void,
        activity_ptr: *mut c_void,
        sdk_version: i32,
        style: SystemBarStyle,
    ) -> bool {
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return false;
        }
        // SAFETY: `vm_ptr` es el `JavaVM*` del proceso (`vm_as_ptr`). `from_raw`
        // no adjunta el hilo; solo guarda el puntero.
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) };
        let outcome = vm.attach_current_thread(|env| -> Result<bool, Error> {
            // Una excepción pendiente invalidaría las llamadas siguientes.
            if env.exception_check() {
                env.exception_clear();
            }
            let result = configure_system_bar_style(env, activity_ptr, sdk_version, style);
            // No intoxicar el looper Java con una excepción pendiente.
            if result.is_err() && env.exception_check() {
                env.exception_clear();
            }
            result
        });
        match outcome {
            Ok(ok) => ok,
            Err(err) => {
                eprintln!(
                    "[engine/android_insets] no se pudo aplicar el contraste de las \
                     barras del sistema: {err}"
                );
                false
            }
        }
    }

    /// Cuerpo de [`apply_system_bar_style`] con el hilo ya adjunto a la JVM.
    ///
    /// [`SystemBarStyle::Auto`] no se resuelve aquí (hace falta el clear color):
    /// el llamador siempre entrega `LightContent`/`DarkContent`. Como red de
    /// seguridad, `Auto` se trata como íconos claros.
    ///
    /// # Seguridad FFI
    ///
    /// * `activity_ptr` es la referencia global JNI de la Activity, propiedad
    ///   de `android-activity`; `JObject::from_raw` no borra la referencia al
    ///   soltar y solo vive dentro del frame local.
    /// * Los `JMethodID` se resuelven con la clase y firma declaradas en cada
    ///   llamada; `call_method_unchecked` usa el tipo de retorno correcto
    ///   (`Void` para los setters, `Int` para `getSystemUiVisibility`).
    /// * Una excepción Java pendiente al final se limpia y se reporta `false`
    ///   sin propagarla.
    fn configure_system_bar_style(
        env: &mut Env<'_>,
        activity_ptr: *mut c_void,
        sdk_version: i32,
        style: SystemBarStyle,
    ) -> Result<bool, Error> {
        // Los flags de íconos claros existen desde API 26.
        if sdk_version < 26 {
            return Ok(false);
        }
        // SAFETY: `activity_ptr` es la referencia global de la Activity de
        // `activity_as_ptr`; no la poseemos y solo se usa dentro del frame
        // local mientras la AndroidApp sigue viva.
        let activity = unsafe { JObject::from_raw(env, activity_ptr as jni::sys::jobject) };
        let get_window = env.get_method_id(
            jni_str!("android/app/Activity"),
            jni_str!("getWindow"),
            jni_sig!("()Landroid/view/Window;"),
        )?;
        let window = call_object(env, &activity, get_window, &[])?;
        if window.as_raw().is_null() {
            return Ok(false);
        }
        let dark_content = matches!(style, SystemBarStyle::DarkContent);
        if sdk_version >= 30 {
            // API 30+: el controlador de insets expone la apariencia de las
            // barras en una sola llamada.
            let get_controller = env.get_method_id(
                jni_str!("android/view/Window"),
                jni_str!("getInsetsController"),
                jni_sig!("()Landroid/view/WindowInsetsController;"),
            )?;
            let controller = call_object(env, &window, get_controller, &[])?;
            if controller.as_raw().is_null() {
                return Ok(false);
            }
            let mask = APPEARANCE_LIGHT_STATUS_BARS | APPEARANCE_LIGHT_NAVIGATION_BARS;
            let appearance = if dark_content { mask } else { 0 };
            let set_appearance = env.get_method_id(
                jni_str!("android/view/WindowInsetsController"),
                jni_str!("setSystemBarsAppearance"),
                jni_sig!("(II)V"),
            )?;
            let args = [
                JValue::<'static>::Int(appearance).as_jni(),
                JValue::<'static>::Int(mask).as_jni(),
            ];
            // SAFETY: el ID pertenece a `WindowInsetsController` con firma
            // `(II)V`; retorno void.
            unsafe {
                env.call_method_unchecked(
                    &controller,
                    set_appearance,
                    JavaType::Primitive(Primitive::Void),
                    &args,
                )?;
            }
        } else {
            // API 26–29: los flags legacy viven en el decor view. Se leen para
            // conservar el resto (layout edge-to-edge incluido) y solo se
            // tocan los dos bits de íconos.
            let get_decor = env.get_method_id(
                jni_str!("android/view/Window"),
                jni_str!("getDecorView"),
                jni_sig!("()Landroid/view/View;"),
            )?;
            let decor = call_object(env, &window, get_decor, &[])?;
            if decor.as_raw().is_null() {
                return Ok(false);
            }
            let get_visibility = env.get_method_id(
                jni_str!("android/view/View"),
                jni_str!("getSystemUiVisibility"),
                jni_sig!("()I"),
            )?;
            let current = call_int(env, &decor, get_visibility)?;
            let light_flags = SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            let flags = if dark_content {
                current | light_flags
            } else {
                current & !light_flags
            };
            let set_visibility = env.get_method_id(
                jni_str!("android/view/View"),
                jni_str!("setSystemUiVisibility"),
                jni_sig!("(I)V"),
            )?;
            let arg = JValue::<'static>::Int(flags).as_jni();
            // SAFETY: el ID pertenece a `android/view/View` con firma `(I)V`;
            // retorno void.
            unsafe {
                env.call_method_unchecked(
                    &decor,
                    set_visibility,
                    JavaType::Primitive(Primitive::Void),
                    &[arg],
                )?;
            }
        }
        if env.exception_check() {
            env.exception_clear();
            return Ok(false);
        }
        Ok(true)
    }

    /// Cuerpo de [`apply_edge_to_edge`] ya con el hilo adjunto a la JVM.
    ///
    /// # Seguridad FFI
    ///
    /// * `activity_ptr` es la referencia global JNI de la Activity, propiedad
    ///   de `android-activity`; se envuelve con `JObject::from_raw` (no borra
    ///   la referencia al soltar) y solo vive dentro del frame local.
    /// * Los `JMethodID` se resuelven con la clase y firma que se declaran en
    ///   cada llamada; las llamadas `call_method_unchecked` usan el tipo de
    ///   retorno correcto (`Void` para setters).
    /// * Una excepción Java pendiente al final se limpia y se reporta `false`
    ///   sin propagarla.
    fn configure_edge_to_edge(
        env: &mut Env<'_>,
        activity_ptr: *mut c_void,
        sdk_version: i32,
    ) -> Result<bool, Error> {
        // SAFETY: `activity_ptr` es la referencia global de la Activity de
        // `activity_as_ptr`; `JObject::from_raw` no borra la referencia al
        // soltar (no la poseemos). Solo se usa dentro del frame local y
        // mientras la AndroidApp sigue viva.
        let activity = unsafe { JObject::from_raw(env, activity_ptr as jni::sys::jobject) };
        let get_window = env.get_method_id(
            jni_str!("android/app/Activity"),
            jni_str!("getWindow"),
            jni_sig!("()Landroid/view/Window;"),
        )?;
        let window = call_object(env, &activity, get_window, &[])?;
        if window.as_raw().is_null() {
            // Sin ventana no hay decor view sobre la que configurar nada.
            return Ok(false);
        }
        if sdk_version >= 30 {
            // API 30+: el framework decide si el decor "cabe" en las barras.
            // `false` = edge-to-edge (contenido detrás).
            let set_decor = env.get_method_id(
                jni_str!("android/view/Window"),
                jni_str!("setDecorFitsSystemWindows"),
                jni_sig!("(Z)V"),
            )?;
            // `false` como `JValue::Bool` (jni 0.22 usa bool Rust).
            let arg = JValue::<'static>::Bool(false).as_jni();
            // SAFETY: el ID se resolvió sobre `android/view/Window` con firma
            // `(Z)V`; el tipo de retorno es void.
            unsafe {
                env.call_method_unchecked(
                    &window,
                    set_decor,
                    JavaType::Primitive(Primitive::Void),
                    &[arg],
                )?;
            }
        } else {
            // API 26–29: flags de LAYOUT (no de ocultación) para que las
            // barras sigan visibles y el contenido pueda ir detrás.
            let get_decor = env.get_method_id(
                jni_str!("android/view/Window"),
                jni_str!("getDecorView"),
                jni_sig!("()Landroid/view/View;"),
            )?;
            let decor = call_object(env, &window, get_decor, &[])?;
            if decor.as_raw().is_null() {
                // Sin decor view no hay `setSystemUiVisibility` que aplicar.
                return Ok(false);
            }
            let set_visibility = env.get_method_id(
                jni_str!("android/view/View"),
                jni_str!("setSystemUiVisibility"),
                jni_sig!("(I)V"),
            )?;
            let arg = JValue::<'static>::Int(LEGACY_LAYOUT_FLAGS).as_jni();
            // SAFETY: el ID pertenece a `android/view/View` con firma `(I)V`;
            // retorno void.
            unsafe {
                env.call_method_unchecked(
                    &decor,
                    set_visibility,
                    JavaType::Primitive(Primitive::Void),
                    &[arg],
                )?;
            }
        }
        // Si alguna llamada dejó una excepción Java pendiente, se limpia y se
        // reporta fallo sin propagarla al caller.
        if env.exception_check() {
            env.exception_clear();
            return Ok(false);
        }
        Ok(true)
    }

    /// Resuelve los IDs de método JNI que hacen falta.
    ///
    /// El cacheo (sólo si la resolución tiene éxito) lo hace
    /// `cache_only_success` en `read_with_env`.
    ///
    /// Sólo se resuelven los métodos que existen en el nivel de API de la app:
    /// pedir, por ejemplo, `WindowInsets.getInsets(int)` en una API 28 daría
    /// `NoSuchMethodError`.
    fn resolve_ids(env: &mut Env<'_>, tier: ApiTier) -> Result<MethodIds, Error> {
        let common = CommonIds {
            get_window: env.get_method_id(
                jni_str!("android/app/Activity"),
                jni_str!("getWindow"),
                jni_sig!("()Landroid/view/Window;"),
            )?,
            get_decor_view: env.get_method_id(
                jni_str!("android/view/Window"),
                jni_str!("getDecorView"),
                jni_sig!("()Landroid/view/View;"),
            )?,
            get_root_window_insets: env.get_method_id(
                jni_str!("android/view/View"),
                jni_str!("getRootWindowInsets"),
                jni_sig!("()Landroid/view/WindowInsets;"),
            )?,
        };

        let tier = match tier {
            ApiTier::Legacy26 => TierIds::Legacy {
                system: system_inset_ids(env)?,
            },
            ApiTier::Cutout28 => TierIds::Cutout {
                system: system_inset_ids(env)?,
                get_display_cutout: env.get_method_id(
                    jni_str!("android/view/WindowInsets"),
                    jni_str!("getDisplayCutout"),
                    jni_sig!("()Landroid/graphics/DisplayCutout;"),
                )?,
                safe: [
                    env.get_method_id(
                        jni_str!("android/graphics/DisplayCutout"),
                        jni_str!("getSafeInsetLeft"),
                        jni_sig!("()I"),
                    )?,
                    env.get_method_id(
                        jni_str!("android/graphics/DisplayCutout"),
                        jni_str!("getSafeInsetTop"),
                        jni_sig!("()I"),
                    )?,
                    env.get_method_id(
                        jni_str!("android/graphics/DisplayCutout"),
                        jni_str!("getSafeInsetRight"),
                        jni_sig!("()I"),
                    )?,
                    env.get_method_id(
                        jni_str!("android/graphics/DisplayCutout"),
                        jni_str!("getSafeInsetBottom"),
                        jni_sig!("()I"),
                    )?,
                ],
            },
            ApiTier::Modern30 => TierIds::Modern {
                get_insets: env.get_method_id(
                    jni_str!("android/view/WindowInsets"),
                    jni_str!("getInsets"),
                    jni_sig!("(I)Landroid/graphics/Insets;"),
                )?,
                is_visible: env.get_method_id(
                    jni_str!("android/view/WindowInsets"),
                    jni_str!("isVisible"),
                    jni_sig!("(I)Z"),
                )?,
                // `android.graphics.Insets` (API 30+) expone los lados como
                // **campos públicos** `int left/top/right/bottom`, no como
                // métodos: llamar a `getLeft()` falla en runtime con
                // `NoSuchMethodError` ("Method not found: getLeft ()I").
                // Se resuelven con `GetFieldID` y se leen con `GetIntField`.
                sides: [
                    env.get_field_id(
                        jni_str!("android/graphics/Insets"),
                        jni_str!("left"),
                        jni_sig!("I"),
                    )?,
                    env.get_field_id(
                        jni_str!("android/graphics/Insets"),
                        jni_str!("top"),
                        jni_sig!("I"),
                    )?,
                    env.get_field_id(
                        jni_str!("android/graphics/Insets"),
                        jni_str!("right"),
                        jni_sig!("I"),
                    )?,
                    env.get_field_id(
                        jni_str!("android/graphics/Insets"),
                        jni_str!("bottom"),
                        jni_sig!("I"),
                    )?,
                ],
            },
        };

        Ok(MethodIds { common, tier })
    }

    /// IDs de `WindowInsets.getSystemWindowInset{Left,Top,Right,Bottom}()`
    /// (API 20), en orden `[left, top, right, bottom]`.
    fn system_inset_ids(env: &mut Env<'_>) -> Result<[JMethodID; 4], Error> {
        Ok([
            env.get_method_id(
                jni_str!("android/view/WindowInsets"),
                jni_str!("getSystemWindowInsetLeft"),
                jni_sig!("()I"),
            )?,
            env.get_method_id(
                jni_str!("android/view/WindowInsets"),
                jni_str!("getSystemWindowInsetTop"),
                jni_sig!("()I"),
            )?,
            env.get_method_id(
                jni_str!("android/view/WindowInsets"),
                jni_str!("getSystemWindowInsetRight"),
                jni_sig!("()I"),
            )?,
            env.get_method_id(
                jni_str!("android/view/WindowInsets"),
                jni_str!("getSystemWindowInsetBottom"),
                jni_sig!("()I"),
            )?,
        ])
    }

    /// Llama a un método que devuelve un objeto.
    ///
    /// # Seguridad
    ///
    /// El llamador garantiza que `mid` es el ID del método que se quiere
    /// invocar sobre `obj` y que el tipo de retorno es un objeto (aquí se
    /// cumple por construcción: cada ID se resuelve desde la clase Java del
    /// método, y el tipo de retorno se fija aquí).
    fn call_object<'local>(
        env: &mut Env<'local>,
        obj: &JObject<'_>,
        mid: JMethodID,
        args: &[jvalue],
    ) -> Result<JObject<'local>, Error> {
        // SAFETY: ver la nota de seguridad de la función.
        let value = unsafe { env.call_method_unchecked(obj, mid, JavaType::Object, args)? };
        value.l()
    }

    /// Llama a un método que devuelve un `int`.
    ///
    /// # Seguridad
    ///
    /// El llamador garantiza que `mid` es el ID de un método que devuelve un
    /// `int` (aquí se cumple por construcción: `getSystemWindowInset*` y
    /// `DisplayCutout.getSafeInset*` devuelven todos `int`).
    fn call_int<'local>(
        env: &mut Env<'local>,
        obj: &JObject<'_>,
        mid: JMethodID,
    ) -> Result<i32, Error> {
        // SAFETY: ver la nota de seguridad de la función.
        let value = unsafe {
            env.call_method_unchecked(obj, mid, JavaType::Primitive(Primitive::Int), &[])?
        };
        value.i()
    }

    /// Lee un campo de instancia de tipo `int`.
    ///
    /// # Seguridad
    ///
    /// El llamador garantiza que `fid` es el ID de un campo declarado en la
    /// clase de `obj` y que su tipo es `int` (aquí se cumple por construcción:
    /// los campos `left/top/right/bottom` de `android.graphics.Insets` son
    /// `public int`).
    fn read_int_field(env: &mut Env<'_>, obj: &JObject<'_>, fid: JFieldID) -> Result<i32, Error> {
        // SAFETY: ver la nota de seguridad de la función.
        let value =
            unsafe { env.get_field_unchecked(obj, fid, JavaType::Primitive(Primitive::Int))? };
        value.i()
    }

    /// Convierte un inset de Java a píxeles físicos.
    ///
    /// Un valor negativo (que Android no debería dar) se satura a 0 en vez
    /// de desbordar el `u32`.
    fn to_px(value: i32) -> u32 {
        u32::try_from(value).unwrap_or(0)
    }
}

/// Lector de insets de *safe area* por JNI (Android).
///
/// Reexportado desde el módulo interno para que `crate::android_insets`
/// exponga el tipo directamente.
#[cfg(target_os = "android")]
pub(crate) use jni_backend::{InsetsReader, apply_edge_to_edge, apply_system_bar_style};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_tier_por_nivel_de_api() {
        assert_eq!(api_tier(25), ApiTier::Legacy26);
        assert_eq!(api_tier(26), ApiTier::Legacy26);
        assert_eq!(api_tier(27), ApiTier::Legacy26);
        assert_eq!(api_tier(28), ApiTier::Cutout28);
        assert_eq!(api_tier(29), ApiTier::Cutout28);
        assert_eq!(api_tier(30), ApiTier::Modern30);
        assert_eq!(api_tier(31), ApiTier::Modern30);
        assert_eq!(api_tier(35), ApiTier::Modern30);
    }

    #[test]
    fn api_tier_corta_en_los_limites() {
        // 27 -> 28 cambia de escalón y 29 -> 30 también.
        assert_ne!(api_tier(27), api_tier(28));
        assert_ne!(api_tier(29), api_tier(30));
        assert_eq!(api_tier(27), ApiTier::Legacy26);
        assert_eq!(api_tier(28), ApiTier::Cutout28);
        assert_eq!(api_tier(29), ApiTier::Cutout28);
        assert_eq!(api_tier(30), ApiTier::Modern30);
    }

    #[test]
    fn mascara_de_barras_por_nivel_de_api() {
        // 30–33: barras (7) | displayCutout (128) = 135.
        assert_eq!(system_bars_mask(30), 135);
        assert_eq!(system_bars_mask(33), 135);
        // 34+: systemOverlays (512) | barras (7) | displayCutout (128) = 647.
        assert_eq!(system_bars_mask(34), 647);
        assert_eq!(system_bars_mask(35), 647);
    }

    #[test]
    fn la_mascara_moderna_incluye_cutout_y_excluye_ime() {
        for sdk in [30, 33, 34, 35, 36] {
            let mask = system_bars_mask(sdk);
            assert_eq!(
                mask & DISPLAY_CUTOUT_TYPE_BIT,
                DISPLAY_CUTOUT_TYPE_BIT,
                "sdk {sdk}: el recorte de cámara forma parte de la safe area"
            );
            assert_eq!(
                mask & IME_TYPE_BIT,
                0,
                "sdk {sdk}: el IME va en su propio canal (nunca en la safe area)"
            );
        }
        assert_eq!(
            DISPLAY_CUTOUT_TYPE_BIT, 128,
            "WindowInsets.Type.displayCutout()"
        );
    }

    #[test]
    fn legacy_layout_flags_son_solo_de_layout_sin_ocultar_barras() {
        // 0x100 | 0x200 | 0x400 = layoutStable | layoutHideNavigation |
        // layoutFullscreen. NO incluye HIDE_NAVIGATION (0x2) ni FULLSCREEN
        // (0x4): las barras deben seguir VISIBLES.
        assert_eq!(LEGACY_LAYOUT_FLAGS, 0x700);
        assert_eq!(LEGACY_LAYOUT_FLAGS & 0x2, 0, "sin HIDE_NAVIGATION");
        assert_eq!(LEGACY_LAYOUT_FLAGS & 0x4, 0, "sin FULLSCREEN inmersivo");
        assert_eq!(LEGACY_LAYOUT_FLAGS & 0x100, 0x100, "layout stable");
        assert_eq!(LEGACY_LAYOUT_FLAGS & 0x200, 0x200, "layout hide-navigation");
        assert_eq!(LEGACY_LAYOUT_FLAGS & 0x400, 0x400, "layout fullscreen");
    }

    #[test]
    fn constantes_de_apariencia_coinciden_con_aosp() {
        // WindowInsetsController.APPEARANCE_LIGHT_* y
        // View.SYSTEM_UI_FLAG_LIGHT_* (ver AOSP).
        assert_eq!(APPEARANCE_LIGHT_STATUS_BARS, 8);
        assert_eq!(APPEARANCE_LIGHT_NAVIGATION_BARS, 16);
        assert_eq!(SYSTEM_UI_FLAG_LIGHT_STATUS_BAR, 0x2000);
        assert_eq!(SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR, 0x10);
        // Los bits de íconos no se solapan con los flags de layout legacy.
        assert_eq!(LEGACY_LAYOUT_FLAGS & SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR, 0);
    }

    #[test]
    fn la_mascara_de_barras_no_incluye_el_ime() {
        // El teclado va en un canal aparte: si este bit se colara en la
        // máscara de safe area, abrir un TextField empujaría toda la UI.
        for sdk in [30, 33, 34, 35, 36] {
            assert_eq!(
                system_bars_mask(sdk) & IME_TYPE_BIT,
                0,
                "sdk {sdk}: la safe area no debe incluir el bit del IME"
            );
        }
        assert_eq!(IME_TYPE_BIT, 8, "WindowInsets.Type.ime() es 8 en AOSP");
    }

    #[test]
    fn mascara_del_ime_solo_desde_api_30() {
        // `getInsets(int)` existe desde API 30: por debajo no hay canal.
        assert_eq!(ime_mask(26), None);
        assert_eq!(ime_mask(29), None);
        assert_eq!(ime_mask(30), Some(IME_TYPE_BIT));
        assert_eq!(ime_mask(35), Some(IME_TYPE_BIT));
    }

    #[test]
    fn lectura_por_defecto_es_cero() {
        let reading = InsetsReading::default();
        assert_eq!(reading.safe_area, [0; 4]);
        assert_eq!(
            reading.ime_bottom,
            Some(0),
            "lectura por defecto = teclado cerrado VÁLIDO, no canal inválido"
        );
    }

    #[test]
    fn ime_none_es_canal_invalido_y_distinto_de_some_cero() {
        let invalid = InsetsReading {
            safe_area: [1, 2, 3, 4],
            ime_bottom: None,
        };
        let closed = InsetsReading {
            safe_area: [1, 2, 3, 4],
            ime_bottom: Some(0),
        };
        assert_ne!(invalid, closed);
        assert_eq!(invalid.safe_area, closed.safe_area);
    }

    #[test]
    fn un_fallo_de_resolucion_no_contamina_el_once_lock() {
        let cache: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        let failed = cache_only_success(&cache, || Err::<u32, &str>("sin símbolo"));
        assert_eq!(failed, Err("sin símbolo"));
        assert!(
            cache.get().is_none(),
            "un fallo no debe dejar IDs cacheados"
        );

        let resolved = cache_only_success(&cache, || Ok::<u32, &str>(7));
        assert_eq!(resolved, Ok(7u32));
        assert_eq!(cache.get(), Some(&7u32), "el éxito sí se cachea");

        // Con IDs cacheados no se vuelve a resolver (el fallo de la closure
        // no se ejecuta): prueba de que el siguiente poll no queda envenenado.
        let cached = cache_only_success(&cache, || Err::<u32, &str>("no se llama"));
        assert_eq!(cached, Ok(7u32));
    }

    #[test]
    fn merge_cutout_toma_el_maximo_por_lado() {
        // La base gana en left/right, el cutout en top/bottom.
        assert_eq!(
            merge_cutout([10, 20, 30, 40], [5, 25, 15, 35]),
            [10, 25, 30, 40]
        );
        // Un valor disparado en un sólo lado no debe contaminar los demás.
        assert_eq!(merge_cutout([1, 2, 3, 4], [999, 0, 0, 0]), [999, 2, 3, 4]);
        // Sin cutout (todo a cero) la base se mantiene intacta.
        assert_eq!(merge_cutout([7, 8, 9, 10], [0; 4]), [7, 8, 9, 10]);
        // Sin base, gana el cutout.
        assert_eq!(merge_cutout([0; 4], [1, 2, 3, 4]), [1, 2, 3, 4]);
        // Ambos a cero.
        assert_eq!(merge_cutout([0; 4], [0; 4]), [0; 4]);
    }
}
