
// ---- Variante compatible de `rects.wgsl` (P073) ---------------------------
// Sin `SHADER_FLOAT16_IN_FLOAT32`: decodifica los f16 con operaciones `u32` y
// `f32` básicas. Mismo layout de instancia y mismos valores que la variante
// f16 (bit a bit para los 65 536 patrones, ver `crate::gpu_profile`).

// Un f16 IEEE 754 (16 bits bajos de `h`) a f32, exacto.
fn half_bits_to_f32(h: u32) -> f32 {
    let sign = (h & 0x8000u) << 16u;
    let exponent = (h >> 10u) & 0x1Fu;
    let mantissa = h & 0x3FFu;
    // Normal: exponente con sesgo 15 → 127 y mantisa de 10 → 23 bits.
    let normal = bitcast<f32>(sign | ((exponent + 112u) << 23u) | (mantissa << 13u));
    // Cero y subnormales: mantisa × 2^-24, exacto en f32 (el resultado es
    // normal en f32 o cero, nunca subnormal).
    let small = bitcast<f32>(sign | bitcast<u32>(f32(mantissa) * 5.9604644775390625e-8));
    // ∞ y NaN conservan su clase (pack2x16 no los produce).
    let special = bitcast<f32>(sign | 0x7F800000u | (mantissa << 13u));
    return select(select(normal, special, exponent == 31u), small, exponent == 0u);
}

// Dos grosores f16 de un `u32`: x = 16 bits bajos, y = 16 bits altos.
fn border_widths_pair(bits: u32) -> vec2<f32> {
    return vec2<f32>(half_bits_to_f32(bits & 0xFFFFu), half_bits_to_f32(bits >> 16u));
}
