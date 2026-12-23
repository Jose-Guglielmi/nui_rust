use nui_app_icons::{AppIcon, IconAssets, IconError, IconImage, MAX_PNG_BYTES};
use std::{path::PathBuf, sync::OnceLock};

fn image() -> IconImage {
    IconImage::from_rgba(2, 2, [220, 40, 80, 128].repeat(4)).unwrap()
}
fn assets() -> &'static IconAssets {
    static ASSETS: OnceLock<IconAssets> = OnceLock::new();
    ASSETS.get_or_init(|| {
        AppIcon::new(image())
            .background([1, 2, 3])
            .monochrome(image())
            .generate()
            .unwrap()
    })
}
fn decode(bytes: &[u8]) -> image::RgbaImage {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .unwrap()
        .to_rgba8()
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("nui-app-icons-{}-{id}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn rejects_bad_dimensions_buffers_and_empty_artwork() {
    for (width, height, bytes) in [
        (0, 0, vec![]),
        (2, 1, vec![255; 8]),
        (2049, 2049, vec![]),
        (u32::MAX, u32::MAX, vec![]),
        (1, 1, vec![1, 2, 3]),
        (1, 1, vec![0; 4]),
    ] {
        assert!(matches!(
            IconImage::from_rgba(width, height, bytes),
            Err(IconError::InvalidImage(_))
        ));
    }
}

#[test]
fn png_decode_is_explicit_bounded_and_roundtrips_alpha() {
    let original = image();
    let encoded = original.png_bytes().unwrap();
    let decoded = IconImage::from_png(&encoded).unwrap();
    assert_eq!(decoded.rgba(), original.rgba());
    assert_eq!(decoded.side(), 2);
    assert!(IconImage::from_png(b"not a PNG").is_err());
    assert!(IconImage::from_png(&vec![0; MAX_PNG_BYTES + 1]).is_err());
    let fixture = Fixture::new();
    let source = fixture.0.join("source.png");
    std::fs::write(&source, &encoded).unwrap();
    assert_eq!(IconImage::read_png(source).unwrap().rgba(), original.rgba());
}

#[test]
fn png_header_dimensions_are_checked_before_rgba_allocation() {
    use image::ImageEncoder;
    for (width, height) in [(2, 3), (1, 2049)] {
        let mut encoded = Vec::new();
        image::codecs::png::PngEncoder::new(&mut encoded)
            .write_image(
                &vec![255; width as usize * height as usize * 4],
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        assert!(IconImage::from_png(&encoded).is_err());
    }
}

#[test]
fn validates_names_before_generating_xml_or_paths() {
    for name in [
        "",
        "../evil",
        "a/b",
        "Upper",
        "1icon",
        "a.xml",
        "a\" />",
        &"a".repeat(65),
    ] {
        assert!(AppIcon::new(image()).resource_name(name).is_err());
    }
    assert!(AppIcon::new(image()).resource_name("my_icon_2").is_ok());
}

#[test]
fn icns_has_correct_lengths_types_pngs_and_retina_sizes() {
    let icns = assets().get("macos/AppIcon.icns").unwrap();
    assert_eq!(&icns[..4], b"icns");
    assert_eq!(
        u32::from_be_bytes(icns[4..8].try_into().unwrap()) as usize,
        icns.len()
    );
    let expected: [(&[u8; 4], u32); 10] = [
        (b"icp4", 16),
        (b"ic11", 32),
        (b"icp5", 32),
        (b"ic12", 64),
        (b"ic07", 128),
        (b"ic13", 256),
        (b"ic08", 256),
        (b"ic14", 512),
        (b"ic09", 512),
        (b"ic10", 1024),
    ];
    let mut offset = 8;
    for (kind, side) in expected {
        assert_eq!(&icns[offset..offset + 4], kind);
        let len = u32::from_be_bytes(icns[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let decoded = decode(&icns[offset + 8..offset + len]);
        assert_eq!(decoded.dimensions(), (side, side));
        offset += len;
    }
    assert_eq!(offset, icns.len());
    assert_eq!(
        decode(
            assets()
                .get("macos/AppIcon.iconset/icon_512x512@2x.png")
                .unwrap()
        )
        .dimensions(),
        (1024, 1024)
    );
}

#[test]
fn android_density_dimensions_padding_monochrome_and_versions() {
    for (density, legacy, layer, safe) in [
        ("mdpi", 48, 108, 66),
        ("hdpi", 72, 162, 99),
        ("xhdpi", 96, 216, 132),
        ("xxhdpi", 144, 324, 198),
        ("xxxhdpi", 192, 432, 264),
    ] {
        let base = format!("android/res/mipmap-{density}");
        assert_eq!(
            decode(assets().get(format!("{base}/ic_launcher.png")).unwrap()).dimensions(),
            (legacy, legacy)
        );
        let fg = decode(
            assets()
                .get(format!("{base}/ic_launcher_foreground.png"))
                .unwrap(),
        );
        assert_eq!(fg.dimensions(), (layer, layer));
        let offset = (layer - safe) / 2;
        for (x, y, pixel) in fg.enumerate_pixels() {
            let inside =
                (offset..offset + safe).contains(&x) && (offset..offset + safe).contains(&y);
            assert_eq!(pixel[3] > 0, inside);
        }
        let mono = decode(
            assets()
                .get(format!("{base}/ic_launcher_monochrome.png"))
                .unwrap(),
        );
        assert_eq!(mono.get_pixel(layer / 2, layer / 2).0, [255, 255, 255, 128]);
        assert_eq!(mono.get_pixel(0, 0)[3], 0);
    }
    let v26 = std::str::from_utf8(
        assets()
            .get("android/res/mipmap-anydpi-v26/ic_launcher.xml")
            .unwrap(),
    )
    .unwrap();
    let v33 = std::str::from_utf8(
        assets()
            .get("android/res/mipmap-anydpi-v33/ic_launcher.xml")
            .unwrap(),
    )
    .unwrap();
    assert!(!v26.contains("<monochrome"));
    assert!(v33.contains("<monochrome"));
    let colors = std::str::from_utf8(
        assets()
            .get("android/res/values/ic_launcher_colors.xml")
            .unwrap(),
    )
    .unwrap();
    assert!(colors.contains("#010203"));
}

#[test]
fn optional_monochrome_is_not_synthesized_and_custom_names_match() {
    let result = AppIcon::new(image())
        .resource_name("test_app")
        .unwrap()
        .generate()
        .unwrap();
    assert!(result.get("android/res/mipmap-mdpi/test_app.png").is_some());
    assert!(
        result
            .get("android/res/mipmap-anydpi-v33/test_app.xml")
            .is_none()
    );
    assert!(
        !result
            .files()
            .iter()
            .any(|file| file.path().to_string_lossy().contains("monochrome"))
    );
    let xml =
        std::str::from_utf8(result.get("android/AndroidManifest.fragment.xml").unwrap()).unwrap();
    assert!(xml.contains("@mipmap/test_app"));
}

#[test]
fn generation_is_deterministic_and_all_paths_are_relative_unique() {
    let first = AppIcon::new(image()).generate().unwrap();
    let second = AppIcon::new(image()).generate().unwrap();
    let mut paths = std::collections::HashSet::new();
    for (a, b) in first.files().iter().zip(second.files()) {
        assert_eq!(a.path(), b.path());
        assert_eq!(a.bytes(), b.bytes());
        assert!(!a.path().is_absolute());
        assert!(
            !a.path()
                .components()
                .any(|p| p == std::path::Component::ParentDir)
        );
        assert!(paths.insert(a.path()));
    }
    assert_eq!(first.files().len(), second.files().len());
}

#[test]
fn write_new_never_merges_or_overwrites_existing_files_or_source() {
    let fixture = Fixture::new();
    let output = fixture.0.join("generated");
    let source = fixture.0.join("source.png");
    let original = image().png_bytes().unwrap();
    std::fs::write(&source, &original).unwrap();
    assets().write_new(&output).unwrap();
    assert!(assets().write_new(&output).is_err());
    assert!(assets().write_new(&source).is_err());
    assert!(assets().write_new(fixture.0.join("missing/child")).is_err());
    assert_eq!(std::fs::read(&source).unwrap(), original);
    for file in assets().files() {
        assert_eq!(
            std::fs::read(output.join(file.path())).unwrap(),
            file.bytes()
        );
    }
}

#[cfg(unix)]
#[test]
fn write_new_rejects_output_symlinks_and_dangling_symlinks() {
    let fixture = Fixture::new();
    for (link, target) in [
        ("existing", fixture.0.clone()),
        ("dangling", fixture.0.join("no-such")),
    ] {
        let output = fixture.0.join(link);
        std::os::unix::fs::symlink(target, &output).unwrap();
        assert!(assets().write_new(output).is_err());
    }
}

#[test]
fn invisible_rgb_does_not_leak_when_resampling() {
    let source = IconImage::from_rgba(
        2,
        2,
        vec![255, 0, 0, 255, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0],
    )
    .unwrap();
    let result = AppIcon::new(source).generate().unwrap();
    let png = decode(
        result
            .get("android/res/mipmap-mdpi/ic_launcher.png")
            .unwrap(),
    );
    assert!(png.pixels().any(|pixel| pixel[3] > 0 && pixel[3] < 255));
    assert!(png.pixels().all(|pixel| pixel[1] == 0));
}

#[test]
fn cli_rejects_missing_unknown_duplicate_paths_and_invalid_colors() {
    let cli = env!("CARGO_BIN_EXE_nui-app-icons");
    for arguments in [
        vec!["generate"],
        vec!["unknown"],
        vec!["demo", "--wat", "value"],
        vec!["demo", "--background", "💙💙"],
        vec!["demo", "--background", "GG0000"],
        vec!["demo", "--output", "a", "--output", "b"],
    ] {
        let output = std::process::Command::new(cli)
            .args(arguments)
            .output()
            .unwrap();
        assert!(!output.status.success());
    }
}

#[test]
fn cli_generates_from_unicode_paths_and_refuses_replacement() {
    let fixture = Fixture::new();
    let source = fixture.0.join("ícono de prueba.png");
    let output = fixture.0.join("salida nueva");
    std::fs::write(&source, image().png_bytes().unwrap()).unwrap();
    let invoke = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_nui-app-icons"))
            .args(["generate", "--input"])
            .arg(&source)
            .arg("--output")
            .arg(&output)
            .args(["--name", "test_app", "--background", "AABBCC"])
            .output()
            .unwrap()
    };
    assert!(invoke().status.success());
    let before = std::fs::read(output.join("macos/AppIcon.icns")).unwrap();
    assert!(
        std::fs::read_to_string(output.join("android/res/values/test_app_colors.xml"))
            .unwrap()
            .contains("#AABBCC")
    );
    assert!(!invoke().status.success());
    assert_eq!(
        before,
        std::fs::read(output.join("macos/AppIcon.icns")).unwrap()
    );
}
