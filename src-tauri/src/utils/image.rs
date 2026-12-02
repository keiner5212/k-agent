use image::{DynamicImage, ImageFormat, Rgba};

/// Providers reject an image whose aspect ratio is above this.
const MAX_ASPECT_RATIO: u32 = 200;
/// The padded canvas must stay inside this many pixels.
const MAX_EDGE: u32 = 4096;
const MAX_PIXELS: u64 = 16_000_000;

/// Pad the short side so the image fits the ratio a provider accepts.
/// The content keeps its size, so a long strip stays readable.
pub fn fit_aspect_ratio(image: DynamicImage) -> DynamicImage {
    let width = image.width();
    let height = image.height();
    if width == 0 || height == 0 {
        return image;
    }
    let long = width.max(height);
    let short = width.min(height);
    if long <= short.saturating_mul(MAX_ASPECT_RATIO) {
        return image;
    }
    let padded_short = long.div_ceil(MAX_ASPECT_RATIO).max(short);
    let (new_width, new_height) = if width >= height {
        (width, padded_short)
    } else {
        (padded_short, height)
    };
    let mut canvas =
        image::RgbaImage::from_pixel(new_width, new_height, Rgba([255, 255, 255, 255]));
    let offset_x = (new_width - width) / 2;
    let offset_y = (new_height - height) / 2;
    image::imageops::overlay(
        &mut canvas,
        &image.to_rgba8(),
        i64::from(offset_x),
        i64::from(offset_y),
    );
    DynamicImage::ImageRgba8(canvas)
}

/// Encode an image as PNG after the aspect ratio fit.
pub fn encode_png(image: DynamicImage) -> Option<Vec<u8>> {
    let mut encoded = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut encoded), ImageFormat::Png)
        .ok()?;
    Some(encoded)
}

/// Fit the aspect ratio of PNG bytes and return PNG bytes.
pub fn normalize_png(bytes: Vec<u8>) -> Vec<u8> {
    let Ok(image) = image::load_from_memory(&bytes) else {
        return bytes;
    };
    let image = if image.width() > MAX_EDGE
        || image.height() > MAX_EDGE
        || u64::from(image.width()) * u64::from(image.height()) > MAX_PIXELS
    {
        image.thumbnail(MAX_EDGE, MAX_EDGE)
    } else {
        image
    };
    let fitted = fit_aspect_ratio(image);
    encode_png(fitted).unwrap_or(bytes)
}
