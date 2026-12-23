// Máscara de alpha TEÑIDA para `drop-shadow` (F7-U2 tanda C).
//
// Lee la textura de una capa (color lineal premultiplicado) y escribe una
// textura del mismo tamaño con `rgb = color.rgb · alpha` y
// `alpha = color.a · src_alpha · coverage`, premultiplicada. `coverage` es la
// cobertura de `clip-path` evaluada ANTES del blur, así la sombra sigue la
// forma recortada. El blur posterior trabaja sobre ese alpha; el resultado se
// compone desplazado DEBAJO del contenido.
//
// `uv_scale` restringe el muestreo a la sub-región USADA de la capa (la
// textura puede ser mayor por el redondeo del pool). `local_size` (px físicos
// usados de la fuente) convierte la UV del quad a coordenadas locales para
// evaluar la forma, igual que `layer.wgsl`.

struct Uniforms {
    // rgb lineal; a = opacidad del color (0..1).
    color: vec4<f32>,
    uv_scale: vec2<f32>,
    // Tamaño USADO de la capa fuente en px físicos.
    local_size: vec2<f32>,
}

// Forma de recorte, espejo de `clip_data_bytes` (304 B) y de `layer.wgsl`.
struct ClipData {
    kind: u32,
    count: u32,
    pad0: u32,
    pad1: u32,
    rect: vec4<f32>,
    params: vec4<f32>,
    points: array<vec2<f32>, 32>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var image_sampler: sampler;
@group(0) @binding(3) var<storage, read> clip_data: ClipData;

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

// Distancia de un punto al segmento `a`-`b` (px físicos).
fn distance_to_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1.0e-12), 0.0, 1.0);
    return length(p - (a + ab * t));
}

// Cobertura de un polígono con regla par-impar + AA de 1 px.
fn polygon_coverage(p: vec2<f32>) -> f32 {
    let count = min(clip_data.count, 32u);
    if count < 3u {
        return 0.0;
    }
    var inside = false;
    var edge_distance = 1.0e20;
    var previous = clip_data.points[count - 1u];
    for (var i = 0u; i < count; i = i + 1u) {
        let current = clip_data.points[i];
        if (current.y > p.y) != (previous.y > p.y) {
            let x = previous.x
                + (p.y - previous.y) * (current.x - previous.x)
                    / (current.y - previous.y);
            if p.x < x {
                inside = !inside;
            }
        }
        edge_distance = min(edge_distance, distance_to_segment(p, previous, current));
        previous = current;
    }
    let signed_distance = select(edge_distance, -edge_distance, inside);
    return clamp(0.5 - signed_distance, 0.0, 1.0);
}

// SDF de rectángulo redondeado en px locales.
fn inset_distance(p: vec2<f32>, rect: vec4<f32>, radius: f32) -> f32 {
    let center = (rect.xy + rect.zw) * 0.5;
    let half = max((rect.zw - rect.xy) * 0.5, vec2<f32>(0.0));
    let r = clamp(radius, 0.0, min(half.x, half.y));
    let q = abs(p - center) - half + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

// Cobertura de la forma (1 = dentro, 0 = fuera, transición de 1 px).
fn shape_coverage(p: vec2<f32>) -> f32 {
    if clip_data.kind == 1u {
        return clamp(0.5 - inset_distance(p, clip_data.rect, clip_data.params.x), 0.0, 1.0);
    }
    if clip_data.kind == 2u {
        let d = length(p - clip_data.params.xy) - max(clip_data.params.z, 0.0);
        return clamp(0.5 - d, 0.0, 1.0);
    }
    if clip_data.kind == 3u {
        let radii = max(clip_data.params.zw, vec2<f32>(1.0e-4));
        let q = (p - clip_data.params.xy) / radii;
        let d = (length(q) - 1.0) * min(radii.x, radii.y);
        return clamp(0.5 - d, 0.0, 1.0);
    }
    if clip_data.kind == 4u {
        return polygon_coverage(p);
    }
    return 1.0;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let src = textureSample(image, image_sampler, in.uv * uniforms.uv_scale);
    // Cobertura 1 exacta cuando `kind == 0`.
    let coverage = shape_coverage(in.uv * uniforms.local_size);
    let alpha = clamp(src.a * uniforms.color.a * coverage, 0.0, 1.0);
    return vec4<f32>(uniforms.color.rgb * alpha, alpha);
}
