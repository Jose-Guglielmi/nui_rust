// Composición de una CAPA de grupo (fase 3a-U2): un quad instanciado sobre
// la textura offscreen donde se dibujó el subárbol.
//
// La textura de la capa se renderizó con el MISMO formato y blending
// premultiplicado que la superficie: sus texeles guardan color LINEAL
// premultiplicado (el GPU decodifica sRGB al muestrear). Sin filtros, el
// fragment NO vuelve a premultiplicar: solo escala rgb y alpha por `opacity`,
// que es exactamente la composición `over` de una capa con alpha constante.
//
// Filtros de color (F7-U2): si la instancia trae `has_color_matrix`, el color
// se DES-premultiplica, se le aplica la matriz 4×5 de los filtros CSS (en
// espacio lineal) y se vuelve a premultiplicar antes de escalar por `opacity`.
// Sin matriz el camino es bit a bit el histórico.
//
// clip-path (F7-U3): la composición multiplica rgb y alpha por la cobertura
// de la forma (binding 3, storage buffer POR CAPA). La cobertura usa la
// distancia con signo en px físicos LOCALES de la textura y 1 px de antialias.
// `kind = 0` deja cobertura 1 exacta (camino histórico bit a bit).
//
// Espacios (idénticos a texture.wgsl / rects.wgsl):
// * Las instancias llegan en PÍXELES FÍSICOS del TARGET (superficie o capa
//   padre), origen arriba-izquierda; el uniform proyecta px → clip.
// * Capa 2D: el quad cubre los bounds de la capa en coordenadas del padre y la
//   matriz afín 2x3 lo transforma. Camino histórico bit a bit.
// * Capa 3D (is_3d = 1): las esquinas del quad están en px físicos de la
//   TEXTURA de la capa y la homografía 3x3 las proyecta a px de escena. El
//   vertex emite w = p.z para que las UV se interpolen con corrección de
//   perspectiva. El árbol omite la capa completa si alguna esquina proyectada
//   tiene w <= epsilon (detrás de la cámara); el `max` del shader es defensivo.

struct Uniforms {
    // xy = scale = (2/ancho_px, -2/alto_px); zw = offset = (-1, +1).
    scale_offset: vec4<f32>,
}

// Instancia de capa: 192 bytes, espejo de `LayerInstance` en
// `crate::renderer` (pos_size + opacity + uv_scale + matriz 2x3 + padding +
// matriz de color 4x5 por columnas + homografía 3x3 por filas + flags). WGSL
// alinea vec4 a 16 B.
struct LayerInstance {
    // xy = esquina superior izquierda del quad LOCAL (px físicos del espacio
    // de emisión de la capa); zw = tamaño del quad.
    @location(0) pos_size: vec4<f32>,
    @location(1) opacity: f32,
    // Escala UV de la sub-región usada dentro de la textura asignada
    // (la textura puede ser mayor que el contenido por el redondeo del pool).
    // WGSL alinea vec2 a 8 B: va en el offset 24, con hueco en 20..24.
    @location(2) uv_scale: vec2<f32>,
    // Columnas de la matriz afín CSS: x' = col0.x·x + col1.x·y + translation.x,
    // y' = col0.y·x + col1.y·y + translation.y. La identidad deja el quad en
    // px físicos del target padre (capas de opacidad puras).
    @location(3) transform_col0: vec2<f32>,
    @location(4) transform_col1: vec2<f32>,
    @location(5) translation: vec2<f32>,
    // Matriz de color 4×5 empaquetada por COLUMNAS: `color_c0..color_c3` son
    // las columnas r/g/b/a y `color_c4` la de offset. Así
    // `fila = c0·r + c1·g + c2·b + c3·a + c4`.
    @location(6) color_c0: vec4<f32>,
    @location(7) color_c1: vec4<f32>,
    @location(8) color_c2: vec4<f32>,
    @location(9) color_c3: vec4<f32>,
    @location(10) color_c4: vec4<f32>,
    // 1.0 = aplicar la matriz de color; 0.0 = camino histórico sin filtros.
    @location(11) has_color_matrix: f32,
    // Homografía 3×3 por FILAS (row-major) en px físicos de la TEXTURA de la
    // capa → escena física. Solo se evalúa si `is_3d > 0.5`; con el flag a 0
    // el shader toma el camino afín histórico bit a bit.
    @location(12) homography_row0: vec3<f32>,
    @location(13) homography_row1: vec3<f32>,
    @location(14) homography_row2: vec3<f32>,
    // 1.0 = capa 3D (usar homografía); 0.0 = capa 2D (matriz afín).
    @location(15) is_3d: f32,
}

// Forma de recorte de la capa, espejo del layout de
// `crate::renderer::clip_data_bytes` (304 B):
//   kind 0..4, count 4..8, padding 8..16,
//   rect 16..32 = [left, top, right, bottom] locales,
//   params 32..48 según forma,
//   points 48.. = hasta 32 `vec2` (stride 8).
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
    @location(1) @interpolate(flat) opacity: f32,
    @location(2) @interpolate(flat) color_c0: vec4<f32>,
    @location(3) @interpolate(flat) color_c1: vec4<f32>,
    @location(4) @interpolate(flat) color_c2: vec4<f32>,
    @location(5) @interpolate(flat) color_c3: vec4<f32>,
    @location(6) @interpolate(flat) color_c4: vec4<f32>,
    @location(7) @interpolate(flat) has_color_matrix: f32,
    // Posición en px físicos LOCALES de la textura de la capa (0..tamaño
    // usado). Es el espacio en el que se evalúa `clip-path`.
    @location(8) local_px: vec2<f32>,
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    instance: LayerInstance,
) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vertex_index];
    let local = instance.pos_size.xy + corner * instance.pos_size.zw;
    var out: VsOut;
    if instance.is_3d > 0.5 {
        // Perspectiva correcta: la esquina del quad en px de CAPA es
        // `corner * pos_size.zw`; `p = H·[x, y, 1]` con las filas de la
        // homografía (px físicos de la textura → px físicos de escena, con el
        // origen físico ya incorporado en la traslación). Emitir
        // clip_pos = (NDC(p.xy)·w, w) deja que el rasterizador interpole las UV
        // con división por w. Tanda A omite la capa si alguna esquina tiene
        // w <= epsilon, así que aquí `p.z` es positivo; el max es defensivo.
        let texel = corner * instance.pos_size.zw;
        let p = vec3<f32>(
            dot(instance.homography_row0, vec3<f32>(texel.x, texel.y, 1.0)),
            dot(instance.homography_row1, vec3<f32>(texel.x, texel.y, 1.0)),
            dot(instance.homography_row2, vec3<f32>(texel.x, texel.y, 1.0)),
        );
        let w = max(p.z, 1.0e-6);
        // `p.xy` es homogéneo: la posición de escena es `p.xy / w`.
        let scene = p.xy / w;
        let ndc = vec2<f32>(
            scene.x * uniforms.scale_offset.x + uniforms.scale_offset.z,
            scene.y * uniforms.scale_offset.y + uniforms.scale_offset.w,
        );
        out.clip_pos = vec4<f32>(ndc * w, 0.0, w);
    } else {
        let pos = instance.transform_col0 * local.x
            + instance.transform_col1 * local.y
            + instance.translation;
        out.clip_pos = vec4<f32>(
            pos.x * uniforms.scale_offset.x + uniforms.scale_offset.z,
            pos.y * uniforms.scale_offset.y + uniforms.scale_offset.w,
            0.0,
            1.0,
        );
    }
    // Solo la sub-región superior izquierda contiene el contenido de la capa.
    out.uv = corner * instance.uv_scale;
    out.opacity = instance.opacity;
    out.color_c0 = instance.color_c0;
    out.color_c1 = instance.color_c1;
    out.color_c2 = instance.color_c2;
    out.color_c3 = instance.color_c3;
    out.color_c4 = instance.color_c4;
    out.has_color_matrix = instance.has_color_matrix;
    // px físicos locales del quad: origen 0 en la esquina usada de la textura.
    out.local_px = corner * instance.pos_size.zw;
    return out;
}

// Distancia de un punto al segmento `a`-`b` (px físicos).
fn distance_to_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1.0e-12), 0.0, 1.0);
    return length(p - (a + ab * t));
}

// Cobertura de un polígono con regla par-impar + AA de 1 px. La distancia al
// borde más cercano da el gradiente; `inside` decide el signo.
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

// SDF de rectángulo redondeado en px locales (`rect.xy` = sup-izq,
// `rect.zw` = inf-der).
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
        // SDF aproximado de elipse: escala la distancia normalizada por el
        // radio menor (suficiente para AA de 1 px; no es exacto en diagonales).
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
    let texel = textureSample(image, image_sampler, in.uv);
    var rgb = texel.rgb;
    var alpha = texel.a;
    if in.has_color_matrix > 0.5 {
        // Des-premultiplicar; alpha 0 no aporta color (queda 0 y el select
        // evita depender del inf de una división por cero).
        let straight_rgb = select(vec3<f32>(0.0), texel.rgb / alpha, alpha > 0.0);
        let straight = vec4<f32>(straight_rgb, alpha);
        let filtered = in.color_c0 * straight.x
            + in.color_c1 * straight.y
            + in.color_c2 * straight.z
            + in.color_c3 * straight.w
            + in.color_c4;
        rgb = filtered.rgb * filtered.a;
        alpha = filtered.a;
    }
    // clip-path: cobertura 1 exacta cuando `kind == 0`.
    let coverage = shape_coverage(in.local_px);
    // Premultiplicado × alpha constante × cobertura de la forma.
    return vec4<f32>(rgb * in.opacity * coverage, alpha * in.opacity * coverage);
}
