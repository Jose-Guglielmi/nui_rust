//! Pruebas de P073: variantes del shader de rects, selección por capacidades
//! del adaptador y decodificación de los grosores f16 sin
//! `SHADER_FLOAT16_IN_FLOAT32`.
//!
//! naga valida cada variante con las capacidades que wgpu le daría en un
//! adaptador real: el motor pide `Features::empty()`, así que las capacidades
//! salen solo de los `DownlevelFlags` (`wgpu-naga-bridge` 30.0.2,
//! `features_to_naga_capabilities`).

use super::{RectShader, f16_bits_to_f32_compat};
use crate::renderer::{
    BLUR_WGSL, COLOR_MATRIX_WGSL, DROP_SHADOW_COMPOSE_WGSL, DROP_SHADOW_WGSL, LAYER_WGSL,
    LINE_WGSL, RECT_VERTEX_ATTRIBUTES, SHADOW_WGSL, TEXT_WGSL, TEXTURE_WGSL,
};
use crate::scene::{INSTANCE_SIZE_BYTES, RectInstance, pack2x16, unpack2x16};
use naga::valid::Capabilities as Caps;
use wgpu::DownlevelFlags;

/// Capacidades de naga que wgpu deriva de `downlevel` con `Features::empty()`
/// (las que pide el motor en `request_device`). Copia de las tres líneas de
/// `wgpu-naga-bridge` 30.0.2 que dependen de `DownlevelFlags`.
fn caps_from_downlevel(downlevel: DownlevelFlags) -> Caps {
    let mut caps = Caps::empty();
    caps.set(
        Caps::SHADER_FLOAT16_IN_FLOAT32,
        downlevel.contains(DownlevelFlags::SHADER_F16_IN_F32),
    );
    caps.set(
        Caps::MULTISAMPLED_SHADING,
        downlevel.contains(DownlevelFlags::MULTISAMPLED_SHADING),
    );
    caps.set(
        Caps::CUBE_ARRAY_TEXTURES,
        downlevel.contains(DownlevelFlags::CUBE_ARRAY_TEXTURES),
    );
    caps
}

/// Parsea y valida `source` como lo hace `Device::create_shader_module` de
/// wgpu-core: frontend y validador con las mismas capacidades.
fn validate(source: &str, caps: Caps) -> Result<naga::Module, String> {
    let mut options = naga::front::wgsl::Options::new();
    options.capabilities = caps;
    let module = naga::front::wgsl::Frontend::new_with_options(options)
        .parse(source)
        .map_err(|error| error.emit_to_string(source))?;
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps)
        .validate(&module)
        .map_err(|error| error.emit_to_string(source))?;
    Ok(module)
}

/// Adaptador sin la capacidad: todo lo demás que puede ofrecer wgpu.
fn downlevel_without_f16_in_f32() -> DownlevelFlags {
    DownlevelFlags::all() - DownlevelFlags::SHADER_F16_IN_F32
}

// ---- 01-02: validación de las dos variantes -------------------------------

#[test]
fn t01_f16_variant_validates_with_all_capabilities() {
    validate(RectShader::F16.source(), Caps::all()).expect("variante f16 con todas");
    validate(
        RectShader::F16.source(),
        caps_from_downlevel(DownlevelFlags::all()),
    )
    .expect("variante f16 con un adaptador que tiene SHADER_F16_IN_F32");
}

#[test]
fn t01b_f16_variant_requires_shader_float16_in_float32() {
    // Reproducción de P073: misma variante, sin la capacidad.
    let error = validate(
        RectShader::F16.source(),
        Caps::all() - Caps::SHADER_FLOAT16_IN_FLOAT32,
    )
    .expect_err("unpack2x16float exige SHADER_FLOAT16_IN_FLOAT32");
    assert!(error.contains("SHADER_FLOAT16_IN_FLOAT32"), "{error}");
}

#[test]
fn t02_compatible_variant_validates_without_f16_in_f32() {
    validate(
        RectShader::Compatible.source(),
        Caps::all() - Caps::SHADER_FLOAT16_IN_FLOAT32,
    )
    .expect("variante compatible sin la capacidad");
    validate(
        RectShader::Compatible.source(),
        caps_from_downlevel(downlevel_without_f16_in_f32()),
    )
    .expect("variante compatible en un adaptador sin SHADER_F16_IN_F32");
}

#[test]
fn t02b_compatible_variant_uses_no_f16_builtin() {
    // Guarda de mantenimiento: ninguna operación f16 en la variante
    // compatible, ni siquiera en código muerto o en ramas que no se ejecutan.
    let source = RectShader::Compatible.source();
    for forbidden in [
        "unpack2x16float",
        "pack2x16float",
        "quantizeToF16",
        "f16",
        "enable ",
    ] {
        let found = source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .any(|line| line.contains(forbidden));
        assert!(!found, "la variante compatible no debe usar `{forbidden}`");
    }
}

// ---- 03-05 y 14: selección ---------------------------------------------------

#[test]
fn t03_selects_f16_when_adapter_has_capability() {
    assert_eq!(RectShader::select(DownlevelFlags::all()), RectShader::F16);
    assert_eq!(
        RectShader::select(DownlevelFlags::SHADER_F16_IN_F32),
        RectShader::F16
    );
}

#[test]
fn t04_selects_compatible_without_capability() {
    assert_eq!(
        RectShader::select(downlevel_without_f16_in_f32()),
        RectShader::Compatible
    );
    assert_eq!(
        RectShader::select(DownlevelFlags::empty()),
        RectShader::Compatible
    );
}

#[test]
fn t05_shader_f16_is_not_f16_in_f32() {
    // `Features::SHADER_F16` es el TIPO f16 nativo (naga `SHADER_FLOAT16`);
    // `DownlevelFlags::SHADER_F16_IN_F32` son las funciones f16-en-f32
    // (`SHADER_FLOAT16_IN_FLOAT32`). La variante f16 necesita solo la segunda.
    validate(RectShader::F16.source(), Caps::SHADER_FLOAT16_IN_FLOAT32)
        .expect("f16 sin el tipo f16 nativo");
    let error = validate(RectShader::F16.source(), Caps::SHADER_FLOAT16)
        .expect_err("el tipo f16 nativo no habilita unpack2x16float");
    assert!(error.contains("SHADER_FLOAT16_IN_FLOAT32"), "{error}");
    validate(RectShader::Compatible.source(), Caps::SHADER_FLOAT16)
        .expect("la compatible no depende de ninguna");
    // La selección mira solo el downlevel flag: no hay Features en la firma.
    assert_eq!(
        RectShader::select(DownlevelFlags::empty()),
        RectShader::Compatible
    );
}

#[test]
fn t14_selection_has_no_memory_between_renderers() {
    // Cada `Renderer::new` (arranque, recuperación de device perdido, otro
    // adaptador) vuelve a decidir con las capacidades del adaptador nuevo.
    let sequence = [
        DownlevelFlags::all(),
        downlevel_without_f16_in_f32(),
        DownlevelFlags::all(),
        DownlevelFlags::empty(),
    ];
    let chosen: Vec<_> = sequence
        .iter()
        .map(|flags| RectShader::select(*flags))
        .collect();
    assert_eq!(
        chosen,
        [
            RectShader::F16,
            RectShader::Compatible,
            RectShader::F16,
            RectShader::Compatible
        ]
    );
}

// ---- 06-11: decodificación de los grosores ---------------------------------

/// Referencia CPU: `half` (la misma biblioteca que usa `pack2x16`).
fn reference(bits: u16) -> f32 {
    half::f16::from_bits(bits).to_f32()
}

/// Decodifica un `u32` empaquetado con la ruta compatible.
fn compat_pair(packed: u32) -> [f32; 2] {
    [
        f16_bits_to_f32_compat(packed & 0xFFFF),
        f16_bits_to_f32_compat(packed >> 16),
    ]
}

#[test]
fn t06_decodes_zero() {
    assert_eq!(f16_bits_to_f32_compat(0).to_bits(), 0.0f32.to_bits());
    assert_eq!(
        f16_bits_to_f32_compat(0x8000).to_bits(),
        (-0.0f32).to_bits()
    );
    assert_eq!(compat_pair(pack2x16(0.0, 0.0)), [0.0, 0.0]);
}

#[test]
fn t07_decodes_fractional_values() {
    for value in [0.001f32, 0.01, 0.1, 0.25, 0.5, 0.75, 1.0, 1.25, 1.5] {
        let packed = pack2x16(value, value);
        let expected = unpack2x16(packed);
        assert_eq!(compat_pair(packed), expected, "{value}");
    }
}

#[test]
fn t08_decodes_large_values() {
    for value in [
        2.0f32, 3.0, 4.0, 8.0, 16.0, 32.0, 100.0, 1000.0, 2048.0, 65504.0,
    ] {
        let packed = pack2x16(value, value);
        assert_eq!(compat_pair(packed), unpack2x16(packed), "{value}");
        assert_eq!(compat_pair(packed)[0], value, "{value} es exacto en f16");
    }
}

#[test]
fn t08b_exhaustive_against_half() {
    // Los 65 536 patrones, incluidos subnormales, ∞ y NaN: bit a bit.
    assert_eq!(
        5.960_464_5e-8f32,
        2f32.powi(-24),
        "la constante del WGSL es 2^-24"
    );
    for bits in 0..=u16::MAX {
        let expected = reference(bits);
        let got = f16_bits_to_f32_compat(u32::from(bits));
        if expected.is_nan() {
            assert!(got.is_nan(), "{bits:#06x}");
            assert_eq!(
                got.to_bits() & 0x8000_0000,
                expected.to_bits() & 0x8000_0000,
                "signo del NaN {bits:#06x}"
            );
        } else {
            assert_eq!(got.to_bits(), expected.to_bits(), "{bits:#06x}");
        }
    }
}

#[test]
fn t09_component_order_low_bits_first() {
    let packed = pack2x16(1.0, 2.0);
    assert_eq!(
        packed & 0xFFFF,
        u32::from(half::f16::from_f32(1.0).to_bits())
    );
    assert_eq!(packed >> 16, u32::from(half::f16::from_f32(2.0).to_bits()));
    assert_eq!(compat_pair(packed), [1.0, 2.0]);
}

#[test]
fn t10_asymmetric_borders_keep_their_side() {
    let instance = crate::scene::Rect::new([0.0, 0.0], [40.0, 30.0], 6.0, [1.0; 4])
        .with_border([1.0, 2.0, 3.0, 4.0], [0.0, 0.0, 0.0, 1.0])
        .pack(1.0);
    let left_top = compat_pair(instance.shape[1]);
    let right_bottom = compat_pair(instance.shape[2]);
    assert_eq!(
        [left_top[0], left_top[1], right_bottom[0], right_bottom[1]],
        [1.0, 2.0, 3.0, 4.0],
        "left, top, right, bottom"
    );
    assert_eq!(instance.border_widths_px(), [1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn t11_sanitized_values_from_pack2x16() {
    let cases = [
        (-1.0f32, 0.0f32),
        (f32::NAN, 0.0),
        (f32::INFINITY, 0.0),
        (f32::NEG_INFINITY, 0.0),
        (1.0e9, 65504.0),
        (65520.0, 65504.0),
        (1.0e-8, 0.0),
        (6.0e-8, 5.960_464_5e-8),
    ];
    for (input, expected) in cases {
        let packed = pack2x16(input, input);
        assert_eq!(compat_pair(packed), unpack2x16(packed), "{input}");
        assert_eq!(compat_pair(packed)[0], expected, "{input}");
        assert!(compat_pair(packed)[0].is_finite(), "{input}");
    }
    // El dominio real de pack2x16 son los finitos no negativos (más -0):
    // nunca produce exponente 31.
    for value in [0.0f32, 1.0e-5, 0.3, 7.7, 333.3, 65504.0, 1.0e30] {
        let bits = pack2x16(value, 0.0) & 0xFFFF;
        assert_ne!((bits >> 10) & 0x1F, 0x1F, "{value}");
    }
}

// ---- 12: layout CPU/GPU idéntico en las dos variantes ---------------------

/// `(location, tipo)` de los argumentos de `vs_main`.
fn vertex_inputs(module: &naga::Module) -> Vec<(u32, String)> {
    let entry = module
        .entry_points
        .iter()
        .find(|entry| entry.name == "vs_main")
        .expect("vs_main");
    let mut inputs = Vec::new();
    for argument in &entry.function.arguments {
        let ty = &module.types[argument.ty];
        match &ty.inner {
            naga::TypeInner::Struct { members, .. } => {
                for member in members {
                    if let Some(naga::Binding::Location { location, .. }) = member.binding {
                        let inner = &module.types[member.ty].inner;
                        inputs.push((location, format!("{inner:?}")));
                    }
                }
            }
            _ => {
                if let Some(naga::Binding::Location { location, .. }) = argument.binding {
                    inputs.push((location, format!("{:?}", ty.inner)));
                }
            }
        }
    }
    inputs.sort();
    inputs
}

#[test]
fn t12_layout_is_shared_by_both_variants() {
    let f16 = validate(RectShader::F16.source(), Caps::all()).unwrap();
    let compat = validate(RectShader::Compatible.source(), Caps::empty()).unwrap();
    let inputs = vertex_inputs(&f16);
    assert_eq!(inputs, vertex_inputs(&compat), "mismos atributos y tipos");
    assert_eq!(inputs.len(), RECT_VERTEX_ATTRIBUTES.len());
    // Los atributos del pipeline (uno solo para las dos variantes) casan con
    // los offsets de `RectInstance::to_bytes`.
    let offsets: Vec<_> = RECT_VERTEX_ATTRIBUTES
        .iter()
        .map(|attribute| {
            (
                attribute.shader_location,
                attribute.offset,
                attribute.format,
            )
        })
        .collect();
    assert_eq!(
        offsets,
        [
            (0, 0, wgpu::VertexFormat::Float32x4),
            (1, 16, wgpu::VertexFormat::Float32x4),
            (2, 32, wgpu::VertexFormat::Float32x4),
            (3, 48, wgpu::VertexFormat::Uint32x4),
            (4, 64, wgpu::VertexFormat::Float32x4),
        ]
    );
    assert_eq!(INSTANCE_SIZE_BYTES, 80, "el tamaño de instancia no cambia");
    let instance = RectInstance {
        pos_size: [0.0; 4],
        color: [0.0; 4],
        border_color: [0.0; 4],
        gradient_color: [0.0; 4],
        shape: [7, pack2x16(1.0, 2.0), pack2x16(3.0, 4.0), 1],
    };
    let bytes = instance.to_bytes();
    let word = |offset: usize| u32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
    assert_eq!(compat_pair(word(52)), [1.0, 2.0]);
    assert_eq!(compat_pair(word(56)), [3.0, 4.0]);
}

// ---- 13: todos los shaders con el perfil mínimo ----------------------------

#[test]
fn t13_every_shader_validates_with_minimum_profile() {
    // Perfil mínimo: adaptador sin NINGÚN downlevel flag y sin Features.
    let minimum = caps_from_downlevel(DownlevelFlags::empty());
    assert_eq!(minimum, Caps::empty());
    let shaders = [
        ("rects (compatible)", RectShader::Compatible.source()),
        ("shadow", SHADOW_WGSL),
        ("text", TEXT_WGSL),
        ("texture", TEXTURE_WGSL),
        ("line", LINE_WGSL),
        ("layer", LAYER_WGSL),
        ("blur", BLUR_WGSL),
        ("drop_shadow", DROP_SHADOW_WGSL),
        ("color_matrix", COLOR_MATRIX_WGSL),
        ("drop_shadow_compose", DROP_SHADOW_COMPOSE_WGSL),
    ];
    for (name, source) in shaders {
        if let Err(error) = validate(source, minimum) {
            panic!("{name} no valida con el perfil mínimo:\n{error}");
        }
    }
}

#[test]
fn t13b_selected_variant_validates_for_its_adapter() {
    // Para cada combinación de las capacidades derivadas del downlevel, la
    // variante ELEGIDA valida con lo que ese adaptador ofrece.
    for f16 in [false, true] {
        for msaa in [false, true] {
            for cube in [false, true] {
                let mut flags = DownlevelFlags::empty();
                flags.set(DownlevelFlags::SHADER_F16_IN_F32, f16);
                flags.set(DownlevelFlags::MULTISAMPLED_SHADING, msaa);
                flags.set(DownlevelFlags::CUBE_ARRAY_TEXTURES, cube);
                let variant = RectShader::select(flags);
                validate(variant.source(), caps_from_downlevel(flags))
                    .unwrap_or_else(|error| panic!("{flags:?} → {variant:?}:\n{error}"));
            }
        }
    }
}

// ---- 15: error controlado ----------------------------------------------------

#[test]
fn t15_incompatible_shader_is_a_controlled_error() {
    let error = super::pipeline_result(
        RectShader::F16,
        Some("Shader requires capability SHADER_FLOAT16_IN_FLOAT32".to_owned()),
    )
    .expect_err("un error de validación al crear pipelines no se ignora");
    let message = error.to_string();
    assert!(message.contains("f16"), "{message}");
    assert!(message.contains("SHADER_FLOAT16_IN_FLOAT32"), "{message}");
    assert!(matches!(
        error,
        crate::error::EngineError::GpuPipeline { .. }
    ));
    assert!(super::pipeline_result(RectShader::Compatible, None).is_ok());
}
