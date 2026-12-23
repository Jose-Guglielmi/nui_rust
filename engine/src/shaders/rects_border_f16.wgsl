
// ---- Variante f16 de `rects.wgsl` (ruta optimizada) -----------------------
// Exige `SHADER_FLOAT16_IN_FLOAT32` (`DownlevelFlags::SHADER_F16_IN_F32`).

// Dos grosores f16 de un `u32`: x = 16 bits bajos, y = 16 bits altos.
fn border_widths_pair(bits: u32) -> vec2<f32> {
    return unpack2x16float(bits);
}
