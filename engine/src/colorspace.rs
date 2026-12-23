//! Etiquetado del colorspace de la superficie en macOS (`CAMetalLayer`).
//!
//! # La cadena completa (por qué existe este módulo)
//!
//! El motor renderiza a un framebuffer `Bgra8UnormSrgb`: el GPU convierte los
//! valores lineales del shader a **bytes codificados sRGB** al escribir. Para
//! que esos bytes salgan exactos en pantalla, el compositor de macOS debe
//! INTERPRETARLOS como sRGB — y esa interpretación la decide el colorspace
//! etiquetado en el layer (`CAMetalLayer.colorspace`), no el formato wgpu:
//!
//! ```text
//! shader (lineal) ──formato UnormSrgb──▶ bytes sRGB en el framebuffer
//!        │                                        │
//!        │                    layer.tagged(kCGColorSpaceExtendedSRGB)
//!        ▼                                        ▼
//! compositor: "estos bytes son sRGB" ──color-match──▶ display (sRGB o P3)
//! ```
//!
//! Con el layer etiquetado sRGB (extendido o no), en una pantalla Display P3
//! el compositor hace color-match sRGB → P3 y los colores salen exactos. Sin
//! etiqueta, el layer adopta el colorspace DEL DISPLAY: los mismos bytes se
//! leen como coordenadas P3 (gamut más ancho) y salen sobresaturados — el QA
//! midió exactamente eso (#4EA8DE capturado como #10ABE3).
//!
//! # Por qué NO `SurfaceColorSpace` (verificado en el source de wgpu 30.0.1)
//!
//! * **`SurfaceColorSpace::Srgb` es un NO-OP en Metal.** En `wgpu-hal
//!   30.0.1`, `src/metal/surface.rs:289-290`, la variante mapea
//!   `colorspace_name = None` y en las líneas 326-327 eso acaba en
//!   `render_layer.setColorspace(nil)`: el layer hereda el colorspace del
//!   display (= P3 en los Mac modernos). El comentario upstream ("the layer's
//!   default, which treats contents as sRGB") es falso en pantallas P3.
//! * **`SurfaceColorSpace::ExtendedSrgb` (el tag correcto) lo RECHAZA la
//!   validación de wgpu-core.** Las caps de Metal (`wgpu-hal 30.0.1`,
//!   `src/metal/adapter.rs:407-415`) solo reportan `EXTENDED_SRGB` para el
//!   formato `Rgba16Float`; para `Bgra8UnormSrgb` reportan `SRGB |
//!   DISPLAY_P3`. `validate_surface_configuration` (`wgpu-core 30.0.1`,
//!   `src/device/surface_config.rs:126-135`, invocada desde
//!   `src/device/resource.rs:5330`) devuelve `UnsupportedColorSpace`, y ese
//!   error sale por `handle_error_nolabel` (`wgpu 30.0.1`,
//!   `src/backend/wgpu_core.rs:3979-3981`) → **pánico en runtime** en el
//!   primer `configure`. La única combinación `ExtendedSrgb` aceptada es
//!   `Rgba16Float`, que cambiaría el framebuffer a fp16: el shader tendría
//!   que codificar sRGB a mano y el blending pasaría a espacio gamma — un
//!   cambio de pipeline completo que invalidaría el render verificado por QA
//!   (bytes 8-bit bit-exactos).
//!
//! # La alternativa elegida: retaggear el layer tras cada `configure`
//!
//! [`retag_layer_extended_srgb`] aplica directamente al `CAMetalLayer` el
//! MISMO estado que la variante `ExtendedSrgb` habría producido —
//! `kCGColorSpaceExtendedSRGB`, exactamente el mapeo de `wgpu-hal
//! `src/metal/surface.rs:295-297` aplicado en las líneas 326-327— sobre EL
//! layer que wgpu ya posee (accedido vía `Surface::as_hal`, no un lookup
//! propio que crearía un segundo layer). Hay que repetirlo tras cada
//! `configure` porque el configure de wgpu-hal lo resetea a `nil` cada vez.
//!
//! Notas de semántica: `kCGColorSpaceExtendedSRGB` (a diferencia de la
//! variante `ExtendedSrgb` de wgpu) NO activa
//! `wantsExtendedDynamicRangeContent` — el pipeline sigue siendo SDR — y para
//! valores en `[0, 1]` el rango extendido es idéntico al sRGB estándar, así
//! que con el framebuffer 8-bit los bytes no cambian: solo la etiqueta.
//!
//! # Otras plataformas (Android fase futura: Vulkan/GLES)
//!
//! * **Vulkan**: `SurfaceColorSpace::Srgb` mapea a
//!   `VK_COLOR_SPACE_SRGB_NONLINEAR_KHR` (`wgpu-hal 30.0.1`,
//!   `src/vulkan/conv.rs:196-202`), que es un tag REAL del swapchain — el
//!   compositor de Android hace color-management correcto y no existe el
//!   problema P3 de Metal. `ExtendedSrgb` mapearía a
//!   `EXTENDED_SRGB_NONLINEAR_EXT` (`conv.rs:202`), pero su soporte depende
//!   del driver (`VK_EXT_swapchain_colorspace`, que wgpu-hal siempre pide en
//!   `src/vulkan/instance.rs:280-282`), así que ahí habría que consultar caps
//!   antes de pedirlo.
//! * **GLES**: `surface_capabilities` solo reporta `SRGB` (`wgpu-hal 30.0.1`,
//!   `src/gles/adapter.rs:1347`); el concepto de colorspace del swapchain no
//!   existe — `ExtendedSrgb` sería rechazado y `Srgb` es lo correcto.
//!
//! Por todo ello el retag es SOLO macOS (`cfg(target_vendor = "apple")`): en
//! el resto de plataformas [`Renderer::configure`][crate::renderer::Renderer]
//! con `Srgb` ya hace lo correcto.
//!
//! # Por qué no hay test unitario
//!
//! El efecto del retag es el colorspace de un `CALayer` en runtime: solo es
//! observable composición mediante (captura de ventana) o inspeccionando el
//! layer con lldb. No existe superficie testable en `cargo test` — la
//! verificación es del QA visual (captura en pantalla P3: los acentos deben
//! capturarse ≈ #4EA8DE/#E94560, comportándose como el swatch sRGB de control,
//! no como identidad).

use wgpu::Surface;

/// Etiqueta el `CAMetalLayer` de `surface` con `kCGColorSpaceExtendedSRGB`.
///
/// Debe llamarse DESPUÉS de cada `Surface::configure` (el configure de
/// wgpu-hal resetea el colorspace a `nil`). Es no-op si la superficie no es
/// Metal (otro backend/adapter). Requiere hilo principal (metodo AppKit).
#[cfg(target_vendor = "apple")]
pub(crate) fn retag_layer_extended_srgb(surface: &Surface<'_>) {
    use wgpu::hal;

    // SAFETY: solo pedimos acceso de lectura al `Surface` de wgpu-hal; el
    // guard devuelto vive mientras `surface` (campo del `Renderer`, vivo en
    // el event loop) y no destruimos nada — cumplimos los requisitos de
    // `Surface::as_hal`. Devuelve `None` si el backend no es Metal.
    let Some(hal_surface) = (unsafe { surface.as_hal::<hal::metal::Api>() }) else {
        return;
    };

    // Mapeo exacto de `wgpu-hal 30.0.1 src/metal/surface.rs:295-297`:
    // `ExtendedSrgb => kCGColorSpaceExtendedSRGB`. La constante es un
    // `extern static` de CoreGraphics (acceso `unsafe` requerido).
    let colorspace = objc2_core_graphics::CGColorSpace::with_name(Some(unsafe {
        objc2_core_graphics::kCGColorSpaceExtendedSRGB
    }));

    let render_layer = hal_surface.render_layer().lock();
    if let Some(colorspace) = colorspace {
        render_layer.setColorspace(Some(&colorspace));
    } else {
        // `CGColorSpaceCreateWithName` solo falla con un nombre desconocido;
        // `kCGColorSpaceExtendedSRGB` existe desde macOS 10.13.4. Sin el tag,
        // la ventana volvería a heredar el colorspace del display (P3); en
        // debug lo marcamos como invariante roto, en release se sigue sin tag
        // (mismo comportamiento que hoy) en vez de entrar en pánico.
        debug_assert!(
            false,
            "CGColorSpace::with_name(kCGColorSpaceExtendedSRGB) devolvió None"
        );
    }
}

/// No-op fuera de Apple: en Vulkan/GLES el tag `Srgb` del swapchain es real
/// y suficiente (ver la documentación del módulo).
#[cfg(not(target_vendor = "apple"))]
pub(crate) fn retag_layer_extended_srgb(surface: &Surface<'_>) {
    let _ = surface;
}
