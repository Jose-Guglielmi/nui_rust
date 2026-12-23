// Pipeline de rects redondeados con borde nativo (Fases 1 y 1C).
//
// UN draw call por frame/tramo: `draw(0..6, 0..n_instances)`. No hay vertex
// buffer de posiciones: `@builtin(vertex_index)` selecciona la esquina dentro
// de 6 vértices (2 triángulos) y el único vertex buffer lleva los datos por
// instancia con `step_mode: Instance` — 80 bytes por rect, ver
// `crate::scene::RectInstance`.
//
// Espacios y convenciones:
// * Las instancias llegan en PÍXELES FÍSICOS del framebuffer, con origen en
//   la esquina superior izquierda (x→derecha, y→abajo).
// * El uniform proyecta px → clip space con `clip = px * scale + offset`,
//   `scale = (2/w, -2/h)` — el signo negativo deja y=0 ARRIBA — y
//   `offset = (-1, +1)`. Se recalcula en resize desde el tamaño físico.
// * Los colores llegan en RGB LINEAL premultiplicado por alpha: la conversión
//   sRGB→lineal (curva exacta de `crate::color`) y la premultiplicación se
//   hacen en CPU al empaquetar. El blending del pipeline es el canónico para
//   premultiplicado (src One, dst OneMinusSrcAlpha).
// * `shape` es un `vec4<u32>`: bits del radio f32, dos pares de grosores de
//   borde empaquetados como f16 (el primer valor va en los 16 bits bajos) y
//   flags (bit0 = borde, bit1 = gradiente, bit2 = vertical).
//
// Este archivo NO es un módulo completo: le falta `border_widths_pair`, que
// aporta una de las dos variantes (P073, ver `crate::gpu_profile`):
// * `rects_border_f16.wgsl`: `unpack2x16float`, que exige la capacidad
//   `SHADER_FLOAT16_IN_FLOAT32` (`DownlevelFlags::SHADER_F16_IN_F32`).
// * `rects_border_compat.wgsl`: los mismos valores con operaciones `u32`/`f32`
//   básicas, para adaptadores sin esa capacidad.
// El renderer concatena este cuerpo con UNA de ellas y compila solo esa.

// Proyección orto 2D, 16 bytes, actualizada por el renderer en resize.
struct Uniforms {
    // xy = scale = (2/ancho_px, -2/alto_px); zw = offset = (-1, +1).
    scale_offset: vec4<f32>,
}

// Las `@location` van en los MIEMBROS: WGSL no admite una location sobre el
// struct como parámetro entero del vertex shader.
struct RectInstance {
    // xy = esquina superior izquierda (px físicos); zw = tamaño (px físicos).
    @location(0) pos_size: vec4<f32>,
    // Color de relleno RGBA LINEAL PREMULTIPLICADO (alpha intacto).
    @location(1) color: vec4<f32>,
    // Color de borde RGBA LINEAL PREMULTIPLICADO (alpha intacto).
    @location(2) border_color: vec4<f32>,
    // x = bits de f32 del radio (px físicos, ya clampeado en CPU);
    // y = pack2x16(left, top); z = pack2x16(right, bottom); w = flags.
    @location(3) shape: vec4<u32>,
    // Stop final del gradiente, RGBA lineal premultiplicado.
    @location(4) gradient_color: vec4<f32>,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    // Píxeles relativos al CENTRO del rect, para el SDF del fragment.
    @location(0) local: vec2<f32>,
    // Mitad del tamaño del rect (px físicos).
    @location(1) half_size: vec2<f32>,
    // Color de relleno lineal premultiplicado, constante en el quad.
    @location(2) fill_color: vec4<f32>,
    // Color de borde lineal premultiplicado, constante en el quad.
    @location(3) border_color: vec4<f32>,
    // Grosores de borde [left, top, right, bottom] en px físicos.
    @location(4) @interpolate(flat) border_widths: vec4<f32>,
    // x = radio; y = borde; z = gradiente; w = vertical.
    @location(5) @interpolate(flat) radius_border_gradient: vec4<f32>,
    // Stop final del gradiente, constante por rect.
    @location(6) gradient_color: vec4<f32>,
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    instance: RectInstance,
) -> VsOut {
    // Dos triángulos que cubren el quad (orden horario con y hacia abajo;
    // el pipeline no cull-a, así que el winding no importa).
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vertex_index];

    let size = instance.pos_size.zw;
    let center = instance.pos_size.xy + size * 0.5;
    // El quad se infla 1 px físico por lado: el anti-aliasing del SDF necesita
    // píxeles POR FUERA del contorno del rect, y sin inflar el rasterizador
    // no generaría fragments ahí (el borde quedaría medio píxel más delgado).
    let px = instance.pos_size.xy - vec2<f32>(1.0, 1.0)
        + corner * (size + vec2<f32>(2.0, 2.0));

    var out: VsOut;
    out.clip_pos = vec4<f32>(
        px.x * uniforms.scale_offset.x + uniforms.scale_offset.z,
        px.y * uniforms.scale_offset.y + uniforms.scale_offset.w,
        0.0,
        1.0,
    );
    out.local = px - center;
    out.half_size = size * 0.5;
    out.fill_color = instance.color;
    out.border_color = instance.border_color;
    out.gradient_color = instance.gradient_color;

    // Grosores f16: los 16 bits bajos son el primer componente.
    let left_top = border_widths_pair(instance.shape.y);
    let right_bottom = border_widths_pair(instance.shape.z);
    out.border_widths = vec4<f32>(left_top.x, left_top.y, right_bottom.x, right_bottom.y);
    out.radius_border_gradient = vec4<f32>(
        bitcast<f32>(instance.shape.x),
        f32(instance.shape.w & 1u),
        f32((instance.shape.w >> 1u) & 1u),
        f32((instance.shape.w >> 2u) & 1u),
    );
    return out;
}

// SDF exacto de rectángulo redondeado (Iñigo Quílez): distancia con signo al
// contorno, negativa dentro. `half_size` es la mitad del tamaño y el origen
// del espacio `p` el CENTRO de la caja.
fn rounded_rect_sdf(p: vec2<f32>, half_size: vec2<f32>, radius_in: f32) -> f32 {
    // Doble seguro: el CPU ya clampea el radio; repetirlo aquí garantiza que
    // el SDF nunca se invierta. Con half_size no negativo, el clamp es válido.
    let radius = clamp(radius_in, 0.0, min(half_size.x, half_size.y));
    let q = abs(p) - (half_size - vec2<f32>(radius, radius));
    let outside = length(max(q, vec2<f32>(0.0, 0.0)));
    let inside = min(max(q.x, q.y), 0.0);
    return outside + inside - radius;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let half_size = in.half_size;
    let radius = in.radius_border_gradient.x;
    let has_border = in.radius_border_gradient.y > 0.5;
    let has_gradient = in.radius_border_gradient.z > 0.5;

    let dist_outer = rounded_rect_sdf(in.local, half_size, radius);

    // Anti-aliasing con derivada de pantalla: dentro del quad fwidth(dist) es
    // ≈ 1 px. `max(..., eps)` protege quad parciales. Se usa la MISMA aa para
    // el borde interior (sin derivadas bajo control de flujo).
    let aa = max(fwidth(dist_outer), 1e-6);
    let cov_outer = saturate(0.5 - dist_outer / aa);

    // Caja interior = caja exterior reducida por los grosores de cada lado.
    // Su centro se desplaza en el caso asimétrico; el radio interior es
    // `max(r − max(l,t,r,b), 0)`.
    let w = in.border_widths;
    let inner_half = half_size - vec2<f32>(w.x + w.z, w.y + w.w) * 0.5;
    let inner_center_offset = vec2<f32>((w.x - w.z) * 0.5, (w.y - w.w) * 0.5);
    let max_width = max(max(w.x, w.y), max(w.z, w.w));
    let r_inner = max(radius - max_width, 0.0);
    // Caja interior vacía ⇒ cov_inner 0 (evita SDFs con half_size negativo).
    let inner_valid = select(
        0.0,
        1.0,
        inner_half.x > 0.0 && inner_half.y > 0.0,
    );
    let dist_inner = rounded_rect_sdf(
        in.local - inner_center_offset,
        max(inner_half, vec2<f32>(0.0, 0.0)),
        r_inner,
    );
    let cov_inner = saturate(0.5 - dist_inner / aa) * inner_valid;

    // `b` = fracción de BORDE dentro de la forma: 1 en el anillo
    // (cov_inner 0) y 0 en el interior pleno (cov_inner 1). Componer
    // border/fill con `b` y aplicar cov_outer UNA sola vez al final evita
    // la doble cobertura del borde (0.75 con cov_outer 0.5 y cov_inner 0).
    let b = 1.0 - cov_inner;

    // Los stops ya llegan en lineal premultiplicado. El clamping mantiene
    // ambos extremos dentro de la caja en los píxeles extra del antialias.
    let axis = select(
        in.local.x / max(half_size.x * 2.0, 1e-6) + 0.5,
        in.local.y / max(half_size.y * 2.0, 1e-6) + 0.5,
        in.radius_border_gradient.w > 0.5,
    );
    let gradient_fill = mix(
        in.fill_color,
        in.gradient_color,
        clamp(axis, 0.0, 1.0),
    );
    let fill_color = select(in.fill_color, gradient_fill, has_gradient);

    // Composición border-box premultiplicada (operator over) DENTRO de la
    // forma: inside = border·b + fill·(1 − border.a·b).
    let inside = in.border_color * b
        + fill_color * (1.0 - in.border_color.a * b);
    let bordered = inside * cov_outer;

    // Sin borde: fill·cov_outer EXACTO (idéntico al pipeline anterior).
    let base = fill_color * cov_outer;
    return select(base, bordered, has_border);
}
