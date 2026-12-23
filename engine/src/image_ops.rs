//! Operaciones opcionales de imagen, sobre CPU y fuera del hilo UI.
#![allow(missing_docs)]
use crate::image::{ImageData, ImageError, MAX_IMAGE_DIMENSION};

fn convert(img: image::RgbaImage) -> Result<ImageData, ImageError> {
    let (width, height) = img.dimensions();
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(ImageError::DimensionLimit { width, height });
    }
    Ok(ImageData {
        width,
        height,
        rgba: img.into_raw().into(),
    })
}
fn rgba(src: &ImageData) -> Result<image::RgbaImage, ImageError> {
    image::RgbaImage::from_raw(src.width, src.height, src.rgba.to_vec())
        .ok_or_else(|| ImageError::Decode("invalid RGBA buffer".into()))
}
pub fn resize(
    src: &ImageData,
    width: u32,
    height: u32,
    lanczos3: bool,
) -> Result<ImageData, ImageError> {
    if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(ImageError::DimensionLimit { width, height });
    }
    let filter = if lanczos3 {
        image::imageops::FilterType::Lanczos3
    } else {
        image::imageops::FilterType::Triangle
    };
    convert(image::imageops::resize(&rgba(src)?, width, height, filter))
}
pub fn crop(
    src: &ImageData,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<ImageData, ImageError> {
    if width == 0
        || height == 0
        || x.checked_add(width).is_none_or(|v| v > src.width)
        || y.checked_add(height).is_none_or(|v| v > src.height)
    {
        return Err(ImageError::DimensionLimit { width, height });
    }
    Ok(ImageData {
        width,
        height,
        rgba: image::imageops::crop_imm(&rgba(src)?, x, y, width, height)
            .to_image()
            .into_raw()
            .into(),
    })
}
pub fn rotate90(src: &ImageData) -> Result<ImageData, ImageError> {
    convert(image::imageops::rotate90(&rgba(src)?))
}
pub fn rotate180(src: &ImageData) -> Result<ImageData, ImageError> {
    convert(image::imageops::rotate180(&rgba(src)?))
}
pub fn rotate270(src: &ImageData) -> Result<ImageData, ImageError> {
    convert(image::imageops::rotate270(&rgba(src)?))
}
pub fn thumbnail(src: &ImageData, width: u32, height: u32) -> Result<ImageData, ImageError> {
    if width == 0 || height == 0 {
        return Err(ImageError::DimensionLimit { width, height });
    }
    let img = image::imageops::thumbnail(&rgba(src)?, width, height);
    convert(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn dimensions_of_transformations() {
        let src = ImageData {
            width: 3,
            height: 2,
            rgba: Arc::from(vec![255; 24]),
        };
        assert_eq!(
            (
                resize(&src, 4, 5, true).unwrap().width,
                resize(&src, 4, 5, true).unwrap().height
            ),
            (4, 5)
        );
        assert_eq!(
            (
                crop(&src, 1, 0, 2, 2).unwrap().width,
                crop(&src, 1, 0, 2, 2).unwrap().height
            ),
            (2, 2)
        );
        assert_eq!(
            (
                rotate90(&src).unwrap().width,
                rotate90(&src).unwrap().height
            ),
            (2, 3)
        );
        assert_eq!(
            (
                rotate180(&src).unwrap().width,
                rotate180(&src).unwrap().height
            ),
            (3, 2)
        );
        assert_eq!(
            (
                rotate270(&src).unwrap().width,
                rotate270(&src).unwrap().height
            ),
            (2, 3)
        );
        assert_eq!(
            (
                thumbnail(&src, 2, 2).unwrap().width,
                thumbnail(&src, 2, 2).unwrap().height
            ),
            (2, 2)
        );
    }
}
