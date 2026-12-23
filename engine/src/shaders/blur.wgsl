// Desenfoque gaussiano SECABLE (F7-U2 tanda B): una pasada horizontal o
// vertical sobre la textura de una capa. El kernel llega precalculado en el
// uniform como pares de taps lineales: cada par se muestrea en `uv ± offset`
// con el mismo peso, de modo que dos texeles enteros se leen con un único
// `textureSample` (muestreo lineal del texel intermedio).
//
// La entrada es la textura de capa: color LINEAL premultiplicado. El blur se
// aplica canal a canal sobre ese valor premultiplicado (correcto para
// composición `over`).
//
// Simplificación documentada: el blur se aplica SIEMPRE antes de la matriz de
// color del compositor de capas, sin importar el orden relativo en `filter:`.

struct Uniforms {
    // Offset UV por texel FUENTE de la pasada, ya orientado: (1/ancho_alloc, 0)
    // en horizontal (textura de la capa) y (0, 1/alto_alloc) en vertical
    // (temporal de blur, que puede estar reducido a la mitad).
    texel_step: vec2<f32>,
    // Sigma efectivo de esta pasada (informativo: los pesos ya vienen
    // precalculados en `pairs`).
    sigma: f32,
    // Número de pares válidos en `pairs`.
    pair_count: u32,
    // Escala UV aplicada a la coordenada del quad. Horizontal: `used /
    // allocated` de la capa (muestrea solo su sub-región usada). Vertical:
    // `allocated / used`, para que el scissor a `used` muestree el temporal
    // completo (que es exactamente `used` o su mitad).
    uv_scale: vec2<f32>,
    _pad: vec2<f32>,
    // Cada par: x = distancia en texeles (puede ser fraccionaria), y = peso.
    // El centro usa distancia 0 y la mitad del peso (se suma dos veces).
    pairs: array<vec4<f32>, 17>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var image_sampler: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VsOut {
    // Quad a pantalla completa: (0,0) arriba-izquierda para que la UV case con
    // el origen de la textura en wgpu.
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vertex_index];
    var out: VsOut;
    out.clip_pos = vec4<f32>(
        corner.x * 2.0 - 1.0,
        1.0 - corner.y * 2.0,
        0.0,
        1.0,
    );
    out.uv = corner;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let base_uv = in.uv * uniforms.uv_scale;
    var color = vec4<f32>(0.0);
    for (var i = 0u; i < uniforms.pair_count; i = i + 1u) {
        let pair = uniforms.pairs[i];
        let offset = pair.x * uniforms.texel_step;
        let weight = pair.y;
        color = color
            + weight * textureSample(image, image_sampler, base_uv + offset)
            + weight * textureSample(image, image_sampler, base_uv - offset);
    }
    return color;
}
