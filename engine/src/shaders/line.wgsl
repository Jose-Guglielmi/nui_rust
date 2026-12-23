// Pipeline de LÍNEAS (Fase 13: canvas) del motor de UI: segmentos
// INSTANCIADOS con expansión del quad EN EL VERTEX SHADER.
//
// Cada instancia describe UN segmento (`CanvasLine`): sus dos extremos y su
// ancho. El vertex shader construye el quad del segmento a partir de
// `@builtin(vertex_index)` (6 vértices = 2 triángulos): `dir` normalizada de
// p1→p2, `perp = (-dir.y, dir.x)` y medio ancho `half = width / 2`; las
// esquinas son `p1 ± perp·half` y `p2 ± perp·half` (caps planos, sin joins).
// El empaquetado de instancias en CPU (expansión buffer→rect del canvas) vive
// en `crate::renderer`.
//
// Espacios y convenciones (idénticos a rects.wgsl / text.wgsl / texture.wgsl):
// * Las instancias llegan en PÍXELES FÍSICOS del framebuffer, origen arriba-
//   izquierda; el uniform proyecta px → clip con `y` invertida.
// * El quad NO se infla: no hay SDF ni AA en v1 (los bordes de un segmento
//   son rectos y el rasterizador los cubre sin desvanecer). Mismo criterio que
//   el pipeline de texturas, que delega el suavizado al filtrado del sampler.
// * El pipeline no hace cull (`PrimitiveState::default()`): el winding del
//   quad depende de la dirección del segmento y sería CW o CCW indistinto.
// * Color: la instancia lleva el color en sRGB RECTO (`CanvasLine::color`).
//   El fragment aplica la curva sRGB→lineal EXACTA de `crate::color`
//   (IEC 61966-2-1, con tramo lineal) y después premultiplica alpha
//   (`rgb·a, a`): el blending del pipeline es el canónico premultiplicado
//   (One, OneMinusSrcAlpha) — el mismo de rects/texto/texturas — y el
//   framebuffer de superficie (`*Srgb`) re-codifica a sRGB al escribir. La
//   cadena de gamma resultante es idéntica a la de `texture.wgsl` (allí el
//   `Rgba8UnormSrgb` decodifica al muestrear; aquí la decodificación se hace
//   en el fragment porque el color viaja como float sRGB en la instancia).

// Proyección orto 2D compartida con los otros pipelines (16 bytes).
struct Uniforms {
    // xy = scale = (2/ancho_px, -2/alto_px); zw = offset = (-1, +1).
    scale_offset: vec4<f32>,
}

// Instancia de línea: 36 bytes, espejo exacto de `LineInstance` en
// `crate::renderer` (ver la tabla de offsets de ese struct).
//
// Reparto del color (decisión documentada en el renderer): el contrato pide
// "ancho + RGBA", que no cabe en un solo `vec4`. Se reparte en
// `width_color = (ancho, r, g, b)` + `alpha` suelto, que es lo que mantiene
// los 4 canales del color sRGB intactos.
struct LineInstance {
    // Extremo inicial del segmento (px físicos).
    @location(0) p1: vec2<f32>,
    // Extremo final del segmento (px físicos).
    @location(1) p2: vec2<f32>,
    // x = ancho del trazo en px físicos (>= 0); yzw = RGB sRGB recto 0..1.
    @location(2) width_color: vec4<f32>,
    // Alpha sRGB recto 0..1 (sin premultiplicar: el fragment premultiplica).
    @location(3) alpha: f32,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    // RGBA sRGB recto, constante en el quad.
    @location(0) color: vec4<f32>,
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    instance: LineInstance,
) -> VsOut {
    // Dirección del segmento, con fallback (1,0) para segmentos degenerados
    // (p1 == p2): el quad resultante tiene área 0 y no rasteriza nada, pero
    // evitamos un normalize(0) que produciría NaN.
    let delta = instance.p2 - instance.p1;
    let len = length(delta);
    let dir = select(
        vec2<f32>(1.0, 0.0),
        delta / max(len, 1e-6),
        len > 1e-6,
    );
    // Perpendicular en 2D (rotación de 90°): el eje del grosor del trazo.
    let perp = vec2<f32>(-dir.y, dir.x);
    let half_width = max(instance.width_color.x, 0.0) * 0.5;

    // Cuatro esquinas del quad del segmento (caps planos).
    let a = instance.p1 + perp * half_width;
    let b = instance.p1 - perp * half_width;
    let c = instance.p2 - perp * half_width;
    let d = instance.p2 + perp * half_width;

    // Dos triángulos (a,b,c) y (a,c,d) — mismo patrón de 6 vértices que los
    // otros pipelines.
    var corners = array<vec2<f32>, 6>(a, b, c, a, c, d);
    let px = corners[vertex_index];

    var out: VsOut;
    out.clip_pos = vec4<f32>(
        px.x * uniforms.scale_offset.x + uniforms.scale_offset.z,
        px.y * uniforms.scale_offset.y + uniforms.scale_offset.w,
        0.0,
        1.0,
    );
    out.color = vec4<f32>(instance.width_color.yzw, instance.alpha);
    return out;
}

// Curva sRGB→lineal EXACTA de `crate::color::srgb_channel_to_linear`
// (IEC 61966-2-1: tramo lineal debajo de 0.04045, potencia 2.4 por encima).
// La misma curva usa el CPU para rects/texto: así un `#4EA8DE` pedido en la
// escena sale idéntico por pantalla venga del pipeline que venga.
fn srgb_channel_to_linear(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Alpha clampeado como en `premultiplied_linear_from_srgb`: un valor
    // fuera de rango no debe invertir el blending.
    let alpha = clamp(in.color.a, 0.0, 1.0);
    let linear = vec3<f32>(
        srgb_channel_to_linear(in.color.r),
        srgb_channel_to_linear(in.color.g),
        srgb_channel_to_linear(in.color.b),
    );
    // Alpha recto → premultiplicado, como espera el blending del pipeline
    // (One, OneMinusSrcAlpha).
    return vec4<f32>(linear * alpha, alpha);
}
