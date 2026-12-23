//! Application packaging icons, independent of any UI engine.
//!
//! This is a **build-time** API, not a runtime launcher-icon switch. It generates
//! macOS ICNS/iconsets and Android density/adaptive resources from the same Rust
//! call. It never installs, signs, modifies a manifest or overwrites an app.
//!
//! ```
//! use nui_app_icons::{AppIcon, IconImage};
//! let image = IconImage::from_rgba(1, 1, vec![40, 100, 200, 255])?;
//! let assets = AppIcon::new(image).generate()?;
//! assert!(assets.get("macos/AppIcon.icns").is_some());
//! assert!(assets.get("android/res/mipmap-anydpi-v26/ic_launcher.xml").is_some());
//! # Ok::<(), nui_app_icons::IconError>(())
//! ```
use image::{ImageEncoder, ImageFormat, ImageReader, Rgba, RgbaImage, imageops::FilterType};
use std::{
    fmt,
    fs::{self, OpenOptions},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub const MAX_ICON_DIMENSION: u32 = 2048;
pub const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;
pub type IconResult<T> = Result<T, IconError>;

#[derive(Debug)]
pub enum IconError {
    InvalidImage(&'static str),
    InvalidResourceName,
    Image(image::ImageError),
    Io(std::io::Error),
}
impl fmt::Display for IconError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidImage(message) => f.write_str(message),
            Self::InvalidResourceName => {
                f.write_str("resource name must match [a-z][a-z0-9_]{0,63}")
            }
            Self::Image(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for IconError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Image(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}
impl From<image::ImageError> for IconError {
    fn from(value: image::ImageError) -> Self {
        Self::Image(value)
    }
}
impl From<std::io::Error> for IconError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Square, immutable, straight-alpha RGBA8 sRGB, rows top-to-bottom.
/// Use a 1024px or larger source for quality. Small inputs are upscaled, not
/// magically made sharper. No SVG/JPEG, ICC conversion, EXIF or animated icons.
#[derive(Clone)]
pub struct IconImage {
    side: u32,
    rgba: Arc<[u8]>,
}
impl fmt::Debug for IconImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IconImage")
            .field("side", &self.side)
            .field("rgba_bytes", &self.rgba.len())
            .finish()
    }
}
impl IconImage {
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> IconResult<Self> {
        if width == 0 || width != height || width > MAX_ICON_DIMENSION {
            return Err(IconError::InvalidImage("expected square image, 1..=2048px"));
        }
        let expected = width as usize * height as usize * 4;
        if rgba.len() != expected {
            return Err(IconError::InvalidImage("RGBA buffer length mismatch"));
        }
        if rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0) {
            return Err(IconError::InvalidImage("icon is fully transparent"));
        }
        Ok(Self {
            side: width,
            rgba: rgba.into(),
        })
    }

    /// Only PNG signatures are accepted; compressed bytes and decoded dimensions
    /// are bounded before allocating the RGBA buffer.
    pub fn from_png(bytes: &[u8]) -> IconResult<Self> {
        if bytes.len() > MAX_PNG_BYTES {
            return Err(IconError::InvalidImage("PNG exceeds 8 MiB"));
        }
        let reader = || {
            let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(MAX_ICON_DIMENSION);
            limits.max_image_height = Some(MAX_ICON_DIMENSION);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            reader
        };
        let (width, height) = reader().into_dimensions()?;
        if width == 0 || width != height || width > MAX_ICON_DIMENSION {
            return Err(IconError::InvalidImage("expected square PNG, 1..=2048px"));
        }
        Self::from_rgba(width, height, reader().decode()?.to_rgba8().into_raw())
    }

    /// Explicit, bounded source read. Run during packaging, never in a UI frame.
    pub fn read_png(path: impl AsRef<Path>) -> IconResult<Self> {
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(MAX_PNG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::from_png(&bytes)
    }

    pub fn side(&self) -> u32 {
        self.side
    }
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
    pub fn png_bytes(&self) -> IconResult<Vec<u8>> {
        png(&self.resized(self.side))
    }

    fn resized(&self, side: u32) -> RgbaImage {
        if side == self.side {
            return RgbaImage::from_raw(side, side, self.rgba.to_vec()).unwrap();
        }
        // Premultiply before filtering to avoid leaking invisible RGB into edges.
        // Filtering is in sRGB channel space, not a color-managed linear-light
        // transform. Preserve straight alpha at the public boundary.
        let premultiplied = image::Rgba32FImage::from_fn(self.side, self.side, |x, y| {
            let index = ((y * self.side + x) * 4) as usize;
            let alpha = self.rgba[index + 3] as f32 / 255.0;
            Rgba([
                self.rgba[index] as f32 / 255.0 * alpha,
                self.rgba[index + 1] as f32 / 255.0 * alpha,
                self.rgba[index + 2] as f32 / 255.0 * alpha,
                alpha,
            ])
        });
        let resized = image::imageops::resize(&premultiplied, side, side, FilterType::Lanczos3);
        RgbaImage::from_fn(side, side, |x, y| {
            let pixel = resized.get_pixel(x, y);
            let alpha = pixel[3].clamp(0.0, 1.0);
            let channel = |i: usize| {
                if alpha > 0.00001 {
                    (pixel[i] / alpha).clamp(0.0, 1.0).mul_add(255.0, 0.5) as u8
                } else {
                    0
                }
            };
            Rgba([
                channel(0),
                channel(1),
                channel(2),
                (alpha * 255.0).round() as u8,
            ])
        })
    }
}

/// Both platforms in one call. macOS/legacy use `image` as the complete artwork;
/// Android adaptive uses a separate foreground or fits the artwork within its
/// centered 66dp safe zone on a solid opaque background (108dp layer).
pub struct AppIcon {
    image: IconImage,
    foreground: Option<IconImage>,
    monochrome: Option<IconImage>,
    background: [u8; 3],
    resource_name: String,
}
impl AppIcon {
    pub fn new(image: IconImage) -> Self {
        Self {
            image,
            foreground: None,
            monochrome: None,
            background: [255, 255, 255],
            resource_name: "ic_launcher".into(),
        }
    }
    pub fn background(mut self, rgb: [u8; 3]) -> Self {
        self.background = rgb;
        self
    }
    /// Input is the centered logo, not an already padded 108dp layer.
    pub fn adaptive_foreground(mut self, image: IconImage) -> Self {
        self.foreground = Some(image);
        self
    }
    /// Alpha is the semantic mask. RGB is ignored; no logo segmentation is
    /// inferred from an opaque photograph. The layer is opt-in, Android API33+.
    pub fn monochrome(mut self, mask: IconImage) -> Self {
        self.monochrome = Some(mask);
        self
    }
    pub fn resource_name(mut self, name: impl Into<String>) -> IconResult<Self> {
        let name = name.into();
        if name.is_empty()
            || name.len() > 64
            || !name.as_bytes()[0].is_ascii_lowercase()
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(IconError::InvalidResourceName);
        }
        self.resource_name = name;
        Ok(self)
    }

    /// CPU/memory work only; no filesystem, GUI, engine, process or OS SDK call.
    pub fn generate(&self) -> IconResult<IconAssets> {
        let mut assets = IconAssets { files: Vec::new() };
        let mut icns_payload = Vec::new();
        // Apple's complete iconset: size in logical points, scale and ICNS type.
        for (size, scale, kind) in [
            (16, 1, *b"icp4"),
            (16, 2, *b"ic11"),
            (32, 1, *b"icp5"),
            (32, 2, *b"ic12"),
            (128, 1, *b"ic07"),
            (128, 2, *b"ic13"),
            (256, 1, *b"ic08"),
            (256, 2, *b"ic14"),
            (512, 1, *b"ic09"),
            (512, 2, *b"ic10"),
        ] {
            let bytes = png(&self.image.resized(size * scale))?;
            let suffix = if scale == 2 { "@2x" } else { "" };
            assets.add(
                format!("macos/AppIcon.iconset/icon_{size}x{size}{suffix}.png"),
                bytes.clone(),
            );
            icns_payload.extend_from_slice(&kind);
            icns_payload.extend_from_slice(&((bytes.len() + 8) as u32).to_be_bytes());
            icns_payload.extend_from_slice(&bytes);
        }
        let mut icns = b"icns".to_vec();
        icns.extend_from_slice(&((icns_payload.len() + 8) as u32).to_be_bytes());
        icns.extend_from_slice(&icns_payload);
        assets.add("macos/AppIcon.icns", icns);
        assets.add("macos/Info.plist.fragment", br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleIconFile</key><string>AppIcon.icns</string></dict></plist>
"#.to_vec());

        let name = &self.resource_name;
        for (density, legacy, layer, safe) in [
            ("mdpi", 48, 108, 66),
            ("hdpi", 72, 162, 99),
            ("xhdpi", 96, 216, 132),
            ("xxhdpi", 144, 324, 198),
            ("xxxhdpi", 192, 432, 264),
        ] {
            assets.add(
                format!("android/res/mipmap-{density}/{name}.png"),
                png(&self.image.resized(legacy))?,
            );
            let foreground = padded(
                self.foreground.as_ref().unwrap_or(&self.image),
                layer,
                safe,
                false,
            );
            assets.add(
                format!("android/res/mipmap-{density}/{name}_foreground.png"),
                png(&foreground)?,
            );
            if let Some(mask) = &self.monochrome {
                assets.add(
                    format!("android/res/mipmap-{density}/{name}_monochrome.png"),
                    png(&padded(mask, layer, safe, true))?,
                );
            }
        }
        let [r, g, b] = self.background;
        assets.add(format!("android/res/values/{name}_colors.xml"),
                   format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources><color name=\"{name}_background\">#{r:02X}{g:02X}{b:02X}</color></resources>\n").into_bytes());
        assets.add(
            format!("android/res/mipmap-anydpi-v26/{name}.xml"),
            adaptive_xml(name, false),
        );
        if self.monochrome.is_some() {
            assets.add(
                format!("android/res/mipmap-anydpi-v33/{name}.xml"),
                adaptive_xml(name, true),
            );
        }
        assets.add("android/AndroidManifest.fragment.xml", format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\"><application android:icon=\"@mipmap/{name}\" android:roundIcon=\"@mipmap/{name}\" /></manifest>\n"
        ).into_bytes());
        Ok(assets)
    }
}

fn padded(image: &IconImage, layer: u32, safe: u32, monochrome: bool) -> RgbaImage {
    let mut logo = image.resized(safe);
    if monochrome {
        for pixel in logo.pixels_mut() {
            pixel[0] = 255;
            pixel[1] = 255;
            pixel[2] = 255;
        }
    }
    let mut canvas = RgbaImage::new(layer, layer);
    let offset = (layer - safe) / 2;
    image::imageops::replace(&mut canvas, &logo, offset as i64, offset as i64);
    canvas
}
fn png(image: &RgbaImage) -> IconResult<Vec<u8>> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes).write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(bytes)
}
fn adaptive_xml(name: &str, monochrome: bool) -> Vec<u8> {
    let mono = if monochrome {
        format!("  <monochrome android:drawable=\"@mipmap/{name}_monochrome\" />\n")
    } else {
        String::new()
    };
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<adaptive-icon xmlns:android=\"http://schemas.android.com/apk/res/android\">\n  <background android:drawable=\"@color/{name}_background\" />\n  <foreground android:drawable=\"@mipmap/{name}_foreground\" />\n{mono}</adaptive-icon>\n").into_bytes()
}

/// Private file list: callers cannot inject paths or mutate encoded payloads.
pub struct IconAssets {
    files: Vec<IconAsset>,
}
pub struct IconAsset {
    path: PathBuf,
    bytes: Vec<u8>,
}
impl IconAsset {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}
impl IconAssets {
    fn add(&mut self, path: impl Into<PathBuf>, bytes: Vec<u8>) {
        self.files.push(IconAsset {
            path: path.into(),
            bytes,
        });
    }
    pub fn files(&self) -> &[IconAsset] {
        &self.files
    }
    pub fn get(&self, path: impl AsRef<Path>) -> Option<&[u8]> {
        self.files
            .iter()
            .find(|file| file.path == path.as_ref())
            .map(|file| file.bytes())
    }
    /// Write a NEW output directory. Its parent must exist. Never merge/replace
    /// an existing directory, file, app, source or symlink. On I/O failure a new
    /// partial directory may remain; callers decide recovery (no implicit delete).
    /// Not a sandbox against another process concurrently modifying the output.
    pub fn write_new(&self, directory: impl AsRef<Path>) -> IconResult<()> {
        let directory = directory.as_ref();
        fs::create_dir(directory)?;
        for file in &self.files {
            let path = directory.join(&file.path);
            fs::create_dir_all(path.parent().unwrap())?;
            let mut output = OpenOptions::new().write(true).create_new(true).open(path)?;
            output.write_all(&file.bytes)?;
        }
        Ok(())
    }
}
