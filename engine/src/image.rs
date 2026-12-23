//! Decodificación segura de imágenes PNG/JPEG a RGBA8 fila-a-fila.
#![allow(missing_docs)]
use std::{
    fmt,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::state::{Admission, Resource, TaskOptions};

pub const MAX_IMAGE_DIMENSION: u32 = 8192;
/// Límite de memoria de decodificación para los formatos soportados por la
/// crate `image` (incluye el buffer RGBA de salida).
const MAX_IMAGE_DECODE_BYTES: u64 = 512 * 1024 * 1024;
/// Límite predeterminado de entrada comprimida (configurable por llamada).
pub const DEFAULT_MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageError {
    UnsupportedFormat,
    Decode(String),
    DimensionLimit { width: u32, height: u32 },
    InputTooLarge { limit: usize },
    Io(String),
}
impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ImageError {}

fn validate_dimensions(width: u32, height: u32) -> Result<(), ImageError> {
    if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(ImageError::DimensionLimit { width, height });
    }
    Ok(())
}

/// Decodifica por firma (no por extensión). PNG admite paleta, alpha, gris y
/// 16-bit; JPEG admite baseline/progressive. El resultado es RGBA8 no premultiplicado.
pub fn decode_image(bytes: &[u8]) -> Result<ImageData, ImageError> {
    decode_image_with_limit(bytes, DEFAULT_MAX_IMAGE_BYTES)
}

#[allow(clippy::chunks_exact_to_as_chunks)] // keep compatibility with the workspace MSRV
pub fn decode_image_with_limit(bytes: &[u8], max_bytes: usize) -> Result<ImageData, ImageError> {
    if bytes.len() > max_bytes {
        return Err(ImageError::InputTooLarge { limit: max_bytes });
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder
            .read_info()
            .map_err(|e| ImageError::Decode(e.to_string()))?;
        let info = reader.info();
        let (width, height) = (info.width, info.height);
        validate_dimensions(width, height)?;
        let output_size = reader
            .output_buffer_size()
            .ok_or_else(|| ImageError::Decode("PNG output size overflow".into()))?;
        let mut raw = vec![0; output_size];
        let frame = reader
            .next_frame(&mut raw)
            .map_err(|e| ImageError::Decode(e.to_string()))?;
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        match frame.color_type {
            png::ColorType::Rgba => rgba.extend_from_slice(&raw[..frame.buffer_size()]),
            png::ColorType::Rgb => {
                for p in raw[..frame.buffer_size()].chunks_exact(3) {
                    rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for p in raw[..frame.buffer_size()].chunks_exact(2) {
                    rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
                }
            }
            png::ColorType::Grayscale => {
                for &g in &raw[..frame.buffer_size()] {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
            png::ColorType::Indexed => {
                return Err(ImageError::Decode("palette expansion unavailable".into()));
            }
        }
        return Ok(ImageData {
            width,
            height,
            rgba: rgba.into(),
        });
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
        decoder
            .read_info()
            .map_err(|e| ImageError::Decode(e.to_string()))?;
        let info = decoder
            .info()
            .ok_or_else(|| ImageError::Decode("missing JPEG dimensions".into()))?;
        let (width, height) = (u32::from(info.width), u32::from(info.height));
        validate_dimensions(width, height)?;
        let pixels = decoder
            .decode()
            .map_err(|e| ImageError::Decode(e.to_string()))?;
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        match info.pixel_format {
            jpeg_decoder::PixelFormat::L8 => {
                for &g in &pixels {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
            jpeg_decoder::PixelFormat::RGB24 => {
                for p in pixels.chunks_exact(3) {
                    rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            jpeg_decoder::PixelFormat::CMYK32 => {
                for p in pixels.chunks_exact(4) {
                    rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            _ => return Err(ImageError::Decode("unsupported JPEG pixel format".into())),
        }
        return Ok(ImageData {
            width,
            height,
            rgba: rgba.into(),
        });
    }
    match ::image::guess_format(bytes) {
        Ok(::image::ImageFormat::WebP | ::image::ImageFormat::Gif | ::image::ImageFormat::Bmp) => {}
        _ => return Err(ImageError::UnsupportedFormat),
    }
    decode_additional_format(bytes)
}

/// WebP/GIF/BMP comparten el límite de dimensiones y memoria de la fachada.
/// PNG/JPEG continúan por los decodificadores existentes para conservar su
/// comportamiento y sus errores tipados históricos.
fn decode_additional_format(bytes: &[u8]) -> Result<ImageData, ImageError> {
    let mut reader = ::image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| ImageError::Decode(error.to_string()))?;
    let mut limits = ::image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_BYTES);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|error| ImageError::Decode(error.to_string()))?;
    let width = decoded.width();
    let height = decoded.height();
    validate_dimensions(width, height)?;
    Ok(ImageData {
        width,
        height,
        rgba: decoded.into_rgba8().into_raw().into(),
    })
}

/// Encola decodificación cancelable en el ejecutor asociado al Resource.
pub fn load_image_bytes(resource: &Resource<ImageData, ImageError>, bytes: Arc<[u8]>) -> Admission {
    resource.load_cancellable(TaskOptions::default(), move |_| decode_image(&bytes))
}

/// Lee un archivo en worker con límite antes y durante la lectura, y decodifica.
pub fn load_image_file(
    resource: &Resource<ImageData, ImageError>,
    path: impl AsRef<Path>,
) -> Admission {
    let path: PathBuf = path.as_ref().to_owned();
    resource.load_cancellable(TaskOptions::default(), move |_| {
        let file = File::open(path).map_err(|e| ImageError::Io(e.to_string()))?;
        if file
            .metadata()
            .map_err(|e| ImageError::Io(e.to_string()))?
            .len() as usize
            > DEFAULT_MAX_IMAGE_BYTES
        {
            return Err(ImageError::InputTooLarge {
                limit: DEFAULT_MAX_IMAGE_BYTES,
            });
        }
        let mut bytes = Vec::new();
        file.take(DEFAULT_MAX_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| ImageError::Io(e.to_string()))?;
        decode_image(&bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrupt_is_typed_error() {
        assert!(matches!(
            decode_image(b"\x89PNG\r\n\x1a\nbad"),
            Err(ImageError::Decode(_))
        ));
    }
    #[test]
    fn unknown_format_is_error() {
        assert_eq!(
            decode_image(b"nope").unwrap_err(),
            ImageError::UnsupportedFormat
        );
    }
    fn png_bytes(
        color: png::ColorType,
        depth: png::BitDepth,
        data: &[u8],
        palette: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_color(color);
            encoder.set_depth(depth);
            if let Some(palette) = palette {
                encoder.set_palette(palette.to_vec());
            }
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(data).unwrap();
        }
        bytes
    }
    #[test]
    fn decode_png_rgba_palette_and_grayscale() {
        let rgba = decode_image(&png_bytes(
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            &[1, 2, 3, 4],
            None,
        ))
        .unwrap();
        assert_eq!(
            (rgba.width, rgba.height, &*rgba.rgba),
            (1, 1, &[1, 2, 3, 4][..])
        );
        let indexed = png_bytes(
            png::ColorType::Indexed,
            png::BitDepth::Eight,
            &[0],
            Some(&[10, 20, 30]),
        );
        let indexed = decode_image(&indexed).unwrap();
        assert_eq!(&*indexed.rgba, &[10, 20, 30, 255]);
        let gray = decode_image(&png_bytes(
            png::ColorType::Grayscale,
            png::BitDepth::Eight,
            &[77],
            None,
        ))
        .unwrap();
        assert_eq!(&*gray.rgba, &[77, 77, 77, 255]);
    }
    #[test]
    fn decode_jpeg_fixture_dimensions() {
        let image = decode_image(include_bytes!("../tests/fixtures/sample.jpg")).unwrap();
        assert!(image.width > 0 && image.height > 0);
        assert_eq!(
            image.rgba.len(),
            image.width as usize * image.height as usize * 4
        );
    }
    #[test]
    fn declared_huge_png_rejected_before_payload() {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.extend_from_slice(&13u32.to_be_bytes());
        b.extend_from_slice(b"IHDR");
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&100_000u32.to_be_bytes());
        ihdr.extend_from_slice(&100_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        b.extend_from_slice(&ihdr);
        let mut crc = !0u32;
        for byte in b"IHDR".iter().chain(ihdr.iter()) {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
            }
        }
        b.extend_from_slice(&(!crc).to_be_bytes());
        fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(data);
            let mut crc = !0u32;
            for byte in name.iter().chain(data) {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
                }
            }
            out.extend_from_slice(&(!crc).to_be_bytes());
        }
        chunk(&mut b, b"IDAT", &[0x78, 0x9c, 0x03, 0, 0, 0, 0, 1]);
        chunk(&mut b, b"IEND", &[]);
        assert!(
            matches!(decode_image(&b), Err(ImageError::DimensionLimit { .. })),
            "{:?}",
            decode_image(&b)
        );
    }
}
