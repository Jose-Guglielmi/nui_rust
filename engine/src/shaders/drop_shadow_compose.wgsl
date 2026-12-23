// Composición de un paso `drop-shadow` intermedio (F7-U2 tanda D).
//
// Compone en una textura NUEVA el contenido del paso `over` su sombra: la
// sombra ya viene teñida y desenfocada por `drop_shadow.wgsl` + `blur.wgsl`.
// Aquí solo se DESPLAZA `offset_uv` y se mezclan ambos valores
// premultiplicados (la textura de contenido y la máscara de sombra guardan
// color lineal premultiplicado). El resultado alimenta el siguiente paso de la
// cadena o la composición final de la capa.
//
// El pase escribe el destino ENTERO (`BlendState::REPLACE`): las texturas
// temporales son de tamaño EXACTO (`used == alloc`), así que las UV del quad
// cubren la región usada. Las UV de la sombra fuera de `0..1` se tratan como
// transparentes para no repetir el borde con el sampler `ClampToEdge`.

struct Uniforms {
    // Desplazamiento de la sombra en UV del contenido (px físicos / tamaño).
    offset_uv: vec2<f32>,
    // Sub-región usada dentro de la textura asignada de cada fuente.
    content_uv_scale: vec2<f32>,
    shadow_uv_scale: vec2<f32>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var content: texture_2d<f32>;
@group(0) @binding(2) var content_sampler: sampler;
@group(0) @binding(3) var shadow: texture_2d<f32>;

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
    let src = textureSample(content, content_sampler, in.uv * uniforms.content_uv_scale);
    let shadow_uv = (in.uv - uniforms.offset_uv) * uniforms.shadow_uv_scale;
    let inside = all(shadow_uv >= vec2<f32>(0.0))
        && all(shadow_uv <= vec2<f32>(1.0));
    let shade = select(
        vec4<f32>(0.0),
        textureSample(shadow, content_sampler, shadow_uv),
        inside,
    );
    // `over` premultiplicado: contenido ENCIMA de la sombra.
    let alpha = src.a + shade.a * (1.0 - src.a);
    let rgb = src.rgb + shade.rgb * (1.0 - src.a);
    return vec4<f32>(rgb, alpha);
}
