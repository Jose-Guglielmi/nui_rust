// Pipeline analítico de box-shadow (F7): rect redondeado con desenfoque
// gaussiano separable (aproximación erf de Abramowitz–Stegun) y variante
// inset. Una instancia por sombra; ver `crate::scene::ShadowInstance`.
//
// Convenciones (idénticas a rects.wgsl):
// * Instancias en PÍXELES FÍSICOS, origen arriba-izquierda; el uniform proyecta
//   px → clip space.
// * Colores lineales premultiplicados; blending src One / dst OneMinusSrcAlpha.
// * `pos_size` es el quad a rasterizar (bounds + cola de 3σ en exteriores; la
//   caja interior en inset). `shape` es la forma redondeada real
//   `(centro_x, centro_y, mitad_ancho, mitad_alto)`.
// * `params = (radio_shape_bits, sigma_bits, flags, radio_clip_bits)`; bit0 de
//   flags = inset. En inset, el quad ES el clip redondeado y `shape` el hueco
//   (recortado por el padding box).

struct Uniforms {
    scale_offset: vec4<f32>,
}

struct ShadowInstance {
    @location(0) pos_size: vec4<f32>,
    @location(1) shape: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) params: vec4<u32>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    // Píxeles relativos al centro de la FORMA (SDF/hueco).
    @location(0) local: vec2<f32>,
    // Píxeles relativos al centro del QUAD (clip inset).
    @location(1) clip_local: vec2<f32>,
    @location(2) @interpolate(flat) half_size: vec2<f32>,
    @location(3) @interpolate(flat) clip_half: vec2<f32>,
    @location(4) @interpolate(flat) radius_sigma: vec2<f32>,
    @location(5) @interpolate(flat) flags: vec2<f32>,
    @location(6) @interpolate(flat) color: vec4<f32>,
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    instance: ShadowInstance,
) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vertex_index];
    let inset = (instance.params.z & 1u) != 0u;
    // Los exteriores se inflan 1 px para que el AA del SDF tenga fragments
    // fuera del contorno; el inset se recorta a su quad exacto.
    let inflate = select(1.0, 0.0, inset);
    let size = instance.pos_size.zw;
    let px = instance.pos_size.xy - vec2<f32>(inflate, inflate)
        + corner * (size + vec2<f32>(inflate * 2.0, inflate * 2.0));
    let quad_center = instance.pos_size.xy + size * 0.5;

    var out: VsOut;
    out.clip_pos = vec4<f32>(
        px.x * uniforms.scale_offset.x + uniforms.scale_offset.z,
        px.y * uniforms.scale_offset.y + uniforms.scale_offset.w,
        0.0,
        1.0,
    );
    out.local = px - instance.shape.xy;
    out.clip_local = px - quad_center;
    out.half_size = instance.shape.zw;
    out.clip_half = size * 0.5;
    out.radius_sigma = vec2<f32>(
        bitcast<f32>(instance.params.x),
        bitcast<f32>(instance.params.y),
    );
    out.flags = vec2<f32>(
        f32(instance.params.z & 1u),
        bitcast<f32>(instance.params.w),
    );
    out.color = instance.color;
    return out;
}

fn rounded_rect_sdf(p: vec2<f32>, half_size: vec2<f32>, radius_in: f32) -> f32 {
    let radius = clamp(radius_in, 0.0, min(half_size.x, half_size.y));
    let q = abs(p) - (half_size - vec2<f32>(radius, radius));
    let outside = length(max(q, vec2<f32>(0.0, 0.0)));
    let inside = min(max(q.x, q.y), 0.0);
    return outside + inside - radius;
}

// Aproximación de erf (Abramowitz & Stegun 7.1.26, error < 1.5e-7).
fn erf_approx(x: f32) -> f32 {
    let a = abs(x);
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let poly = (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t
        - 0.284496736) * t + 0.254829592) * t;
    return sign(x) * (1.0 - poly * exp(-a * a));
}

// Span [lo, hi] del rect redondeado a lo largo de un eje, dada la coordenada
// del OTRO eje. Fuera de la banda de esquinas el span es completo; dentro, las
// esquinas recortan el ancho con la cuerda del círculo.
fn rounded_span(
    other: f32,
    half_other: f32,
    half_axis: f32,
    radius_in: f32,
) -> vec2<f32> {
    let radius = clamp(radius_in, 0.0, min(half_other, half_axis));
    let core = half_other - radius;
    let d = abs(other);
    if d <= core {
        return vec2<f32>(-half_axis, half_axis);
    }
    let local = min(d - core, radius);
    let inset = radius - sqrt(max(radius * radius - local * local, 0.0));
    return vec2<f32>(-half_axis + inset, half_axis - inset);
}

// Integral 1D de la gaussiana (sigma) sobre [lo, hi], evaluada en x.
fn interval_coverage(lo: f32, hi: f32, x: f32, sigma: f32) -> f32 {
    if hi <= lo {
        return 0.0;
    }
    let inv = 1.0 / (max(sigma, 1.0e-4) * 1.41421356);
    return 0.5 * (erf_approx((hi - x) * inv) - erf_approx((lo - x) * inv));
}

// Cobertura de un rect redondeado desenfocado: producto de las integrales
// separables en X e Y. Es la técnica de Evan Wallace adaptada a esquinas
// redondeadas (el span de cada eje depende de la coordenada del otro).
fn gaussian_coverage(
    p: vec2<f32>,
    half_size: vec2<f32>,
    radius: f32,
    sigma: f32,
) -> f32 {
    let span_x = rounded_span(p.y, half_size.y, half_size.x, radius);
    let span_y = rounded_span(p.x, half_size.x, half_size.y, radius);
    let fx = interval_coverage(span_x.x, span_x.y, p.x, sigma);
    let fy = interval_coverage(span_y.x, span_y.y, p.y, sigma);
    return fx * fy;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let radius = in.radius_sigma.x;
    let sigma = in.radius_sigma.y;
    let inset = in.flags.x > 0.5;
    let clip_radius = in.flags.y;

    // Distancias y AA SIEMPRE calculados (derivadas en control uniforme).
    let dist_shape = rounded_rect_sdf(in.local, in.half_size, radius);
    let dist_clip = rounded_rect_sdf(in.clip_local, in.clip_half, clip_radius);
    let aa_shape = max(fwidth(dist_shape), 1.0e-6);
    let aa_clip = max(fwidth(dist_clip), 1.0e-6);

    let sharp_shape = saturate(0.5 - dist_shape / aa_shape);
    let sharp_clip = saturate(0.5 - dist_clip / aa_clip);
    let blurred_shape = gaussian_coverage(in.local, in.half_size, radius, sigma);

    // Sombra exterior: cobertura de la forma (nítida con blur 0, gaussiana si
    // hay blur). Inset: recorte duro al padding box menos el hueco; con blur 0
    // se usa la diferencia de coberturas para evitar una costura en el borde.
    let shape_cov = select(blurred_shape, sharp_shape, sigma <= 0.5);
    let soft_inset = sharp_clip * (1.0 - blurred_shape);
    let hard_inset = max(sharp_clip - sharp_shape, 0.0);
    let inset_cov = select(soft_inset, hard_inset, sigma <= 0.5);
    let coverage = select(shape_cov, inset_cov, inset);

    return in.color * coverage;
}
