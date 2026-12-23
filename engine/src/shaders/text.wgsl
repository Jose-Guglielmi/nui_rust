// Pipeline de TEXTO (Fase 3) del motor de UI: quads instanciados (uno por
// glifo) con UVs sobre el atlas de glifos (`Texture2DArray` R8Unorm).
//
// Espacios y convenciones (idénticos al pipeline de rects):
// * Las instancias llegan en PÍXELES FÍSICOS del framebuffer, origen arriba-
//   izquierda; el uniform proyecta px → clip con `y` invertida.
// * El quad NO se infla (a diferencia del SDF de rects): el anti-aliasing del
//   glifo YA está horneado en la máscara del atlas (swash rasteriza a 8-bit
//   con cobertura), y el padding de 1 px del atlas evita el bleeding del
//   sampler `Linear`.
// * Blending PREMULTIPLICADO (One, OneMinusSrcAlpha), el mismo del pipeline
//   de rects: la máscara del atlas es la cobertura `coverage` y el fragment
//   devuelve `rgb · coverage, alpha · coverage` — exactamente el "over"
//   premultiplicado del color de instancia, sin franjas oscuras (el glifo se
//   rasteriza como máscara pura y el tinte se multiplica completo).

// Proyección orto 2D compartida con el pipeline de rects (16 bytes).
struct Uniforms {
    // xy = scale = (2/ancho_px, -2/alto_px); zw = offset = (-1, +1).
    scale_offset: vec4<f32>,
}

// Instancia de glifo: 56 bytes, espejo exacto de `GlyphInstance` en
// `crate::scene` (ver la tabla de offsets de ese struct).
struct TextInstance {
    // xy = esquina superior izquierda del quad (px físicos);
    // zw = tamaño del quad (px del bitmap del atlas, ya físicos).
    @location(0) pos_size: vec4<f32>,
    // xy = u0,v0 del CONTENIDO del glifo (normalizado);
    // zw = du,dv (normalizado).
    @location(1) uv_rect: vec4<f32>,
    // x = capa del Texture2DArray; y = FLAGS (bit0 = glifo de color). Ambos
    // enteros viajan planos con `@interpolate(flat)`: un entero grande
    // interpolado linealmente entre etapas podría redondearse mal (la capa y
    // los flags tienen que ser exactos), y flat los toma del vértice provoco.
    @location(2) layer_meta: vec2<u32>,
    // Tinte RGBA LINEAL PREMULTIPLICADO (misma conversión que los rects).
    @location(3) color: vec4<f32>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var atlas: texture_2d_array<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;
// Atlas de COLOR (Rgba8UnormSrgb) para glifos COLR/sbix; mismo sampler.
@group(0) @binding(3) var color_atlas: texture_2d_array<f32>;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    // UVs dentro de la capa del atlas (contenido del glifo).
    @location(0) uv: vec2<f32>,
    // Capa del atlas: ENTERO PLANO entre etapas (ver TextInstance).
    @location(1) @interpolate(flat) layer: u32,
    // Tinte lineal premultiplicado, constante en el quad.
    @location(2) color: vec4<f32>,
    // FLAGS planos (bit0 = glifo de color): elige atlas en el fragment.
    @location(3) @interpolate(flat) flags: u32,
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    instance: TextInstance,
) -> VsOut {
    // Dos triángulos que cubren el quad (mismo patrón que rects.wgsl).
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vertex_index];

    let pos = instance.pos_size.xy + corner * instance.pos_size.zw;
    var out: VsOut;
    out.clip_pos = vec4<f32>(
        pos.x * uniforms.scale_offset.x + uniforms.scale_offset.z,
        pos.y * uniforms.scale_offset.y + uniforms.scale_offset.w,
        0.0,
        1.0,
    );
    out.uv = instance.uv_rect.xy + corner * instance.uv_rect.zw;
    out.layer = instance.layer_meta.x;
    out.flags = instance.layer_meta.y;
    out.color = instance.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Glifo de COLOR: el atlas ya trae RGBA premultiplicado lineal (la GPU
    // deshace la codificación sRGB); basta premultiplicar por el alpha del
    // tinte del texto. Los emojis/COLR/sbix IGNORAN el RGB del tinte: solo se
    // aplica `color.a` (decisión de diseño aprobada); su RGB viene del atlas.
    // El camino máscara queda EXACTAMENTE igual debajo.
    if ((in.flags & 1u) != 0u) {
        let c = textureSample(color_atlas, atlas_sampler, in.uv, i32(in.layer));
        return c * in.color.a;
    }
    // Cobertura del glifo: canal rojo de la máscara R8. Para
    // `texture_2d_array` el índice de capa es un argumento i32 SEPARADO de
    // las UVs (no va dentro del vec3); llega plano (`@interpolate(flat)`) y
    // exacto, así que la conversión i32 es sin pérdida.
    let coverage = textureSample(atlas, atlas_sampler, in.uv, i32(in.layer)).r;
    // "Over" premultiplicado del tinte por la cobertura: rgb y alpha se
    // desvanecen por igual — sin franjas oscuras en los bordes del glifo.
    return vec4<f32>(in.color.rgb * coverage, in.color.a * coverage);
}
