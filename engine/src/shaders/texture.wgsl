// Pipeline de TEXTURAS (Fase 12) del motor de UI: quad instanciado con UVs
// 0..1 sobre una textura 2D `Rgba8UnormSrgb`.
//
// Un draw call por textura de la escena (`draw(0..6, i..i+1)`): cada
// `SceneTexture` trae su propio bind group (la vista de la textura viaja en el
// bind group), así que no se puede batchear. En UI real hay pocas por frame
// (preview de video, thumbnails), así que v1 acepta un draw call por textura.
//
// Espacios y convenciones (idénticos a rects.wgsl / text.wgsl):
// * Las instancias llegan en PÍXELES FÍSICOS del framebuffer, origen arriba-
//   izquierda; el uniform proyecta px → clip con `y` invertida.
// * El quad NO se infla (a diferencia del SDF de rects): no hay SDF ni AA; el
//   filtrado `Linear` del sampler suaviza el escalado de la imagen.
// * Color: la textura es `Rgba8UnormSrgb`, así que `textureSample` devuelve
//   RGBA LINEAL (el GPU decodifica sRGB→lineal al muestrear). Los bytes de la
//   app llevan alpha RECTO, así que el fragment premultiplica (`rgb·a, a`):
//   el blending del pipeline es el canónico premultiplicado (One,
//   OneMinusSrcAlpha) — el mismo de rects y texto — y el framebuffer de
//   superficie (`*Srgb`) re-codifica a sRGB al escribir. Resultado: los bytes
//   RGBA8 subidos salen por pantalla sin doble gamma, coherentes con los
//   colores de rects/texto.

// Proyección orto 2D compartida con los otros pipelines (16 bytes).
struct Uniforms {
    // xy = scale = (2/ancho_px, -2/alto_px); zw = offset = (-1, +1).
    scale_offset: vec4<f32>,
}

// Instancia de textura: 16 bytes, espejo exacto de `TextureInstance` en
// `crate::renderer` (una sola `vec4<f32>`). Las UVs NO viajan por instancia:
// el quad siempre cubre la textura completa y se derivan de la esquina.
struct TextureInstance {
    // xy = esquina superior izquierda del quad (px físicos);
    // zw = tamaño del quad (px físicos).
    @location(0) pos_size: vec4<f32>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
// Textura 2D de UN `TextureId` (formato `Rgba8UnormSrgb`: el GPU decodifica
// sRGB→lineal al muestrear).
@group(0) @binding(1) var image: texture_2d<f32>;
// Sampler `Linear` + ClampToEdge (mismo criterio que el atlas de glifos).
@group(0) @binding(2) var image_sampler: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    // UVs del quad completo: (0,0) arriba-izquierda → (1,1) abajo-derecha, que
    // es el orden de filas de los bytes RGBA8 subidos (fila 0 = arriba).
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    instance: TextureInstance,
) -> VsOut {
    // Dos triángulos que cubren el quad (mismo patrón que rects/text).
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vertex_index];

    // Sin inflado: el quad es exactamente el rect de la escena.
    let pos = instance.pos_size.xy + corner * instance.pos_size.zw;

    var out: VsOut;
    out.clip_pos = vec4<f32>(
        pos.x * uniforms.scale_offset.x + uniforms.scale_offset.z,
        pos.y * uniforms.scale_offset.y + uniforms.scale_offset.w,
        0.0,
        1.0,
    );
    out.uv = corner;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Sample lineal: la imagen ya viene decodificada a LINEAL por el formato
    // `*Srgb` de la textura.
    let texel = textureSample(image, image_sampler, in.uv);
    // Alpha recto → premultiplicado, como espera el blending del pipeline
    // (One, OneMinusSrcAlpha): rgb·alpha, alpha.
    return vec4<f32>(texel.rgb * texel.a, texel.a);
}
