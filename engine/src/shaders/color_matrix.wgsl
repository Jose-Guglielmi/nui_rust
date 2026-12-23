// Paso de MATRIZ DE COLOR de una capa (F7-U2 tanda D).
//
// Quad a pantalla completa sobre una textura de capa (color lineal
// PREMULTIPLICADO) que aplica UNA matriz 4×5 de las funciones de color CSS.
// El orden de la lista `filter:` lo garantiza el renderer: este pase ejecuta
// SOLO el grupo de color que toca en ese punto de la cadena.
//
// El color se DES-premultiplica, se filtra en espacio lineal y se vuelve a
// premultiplicar, igual que `layer.wgsl`. Escribe el destino ENTERO (el
// pipeline usa `BlendState::REPLACE`), por eso `uv_scale` restringe el
// muestreo a la sub-región USADA de la fuente cuando la textura asignada es
// mayor por el redondeo del pool.

struct Uniforms {
    // Matriz 4×5 empaquetada por COLUMNAS: `c0..c3` son las columnas r/g/b/a
    // y `c4` la de offset. Así `fila = c0·r + c1·g + c2·b + c3·a + c4`.
    c0: vec4<f32>,
    c1: vec4<f32>,
    c2: vec4<f32>,
    c3: vec4<f32>,
    c4: vec4<f32>,
    // Sub-región usada dentro de la textura asignada de la fuente.
    uv_scale: vec2<f32>,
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
    let texel = textureSample(image, image_sampler, in.uv * uniforms.uv_scale);
    // Des-premultiplicar; alpha 0 no aporta color (el select evita depender
    // del inf de una división por cero).
    let straight_rgb = select(vec3<f32>(0.0), texel.rgb / texel.a, texel.a > 0.0);
    let straight = vec4<f32>(straight_rgb, texel.a);
    let filtered = uniforms.c0 * straight.x
        + uniforms.c1 * straight.y
        + uniforms.c2 * straight.z
        + uniforms.c3 * straight.w
        + uniforms.c4;
    return vec4<f32>(filtered.rgb * filtered.a, filtered.a);
}
