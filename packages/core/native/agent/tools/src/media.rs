//! Recognizes files by their first bytes and makes images fit what providers accept. Behaves as
//! `packages/core/src/mime.ts` and `packages/core/src/image/photon-normalize.ts` do.
use image::{
    DynamicImage, ImageEncoder,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    imageops::FilterType,
};

pub const PNG: &str = "image/png";
pub const JPEG: &str = "image/jpeg";
pub const BMP: &str = "image/bmp";
pub const PDF: &str = "application/pdf";
pub const TEXT: &str = "text/plain";
pub const BINARY: &str = "application/octet-stream";

/// The longest side of an image, in pixels.
const SIDE: u32 = 2_000;
/// The size of an image once written as base64.
const ENCODED: usize = 5 * 1024 * 1024;
/// A larger PNG is worth trying as JPEG.
const SMALL_PNG: usize = 384 * 1024;
const SMALL_PIXELS: u64 = 256 * 256;
const QUALITIES: [u8; 4] = [80, 70, 55, 40];

/// The largest file taken in.
pub const LIMIT: usize = 20 * 1024 * 1024;

pub struct Image {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

/// A file models can be shown, as they accept it.
#[derive(Debug)]
pub struct Media {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub name: String,
}

/// Types models can be shown. Whether one can is known once the model is.
pub fn shown(mime: &str) -> bool {
    matches!(mime, PNG | JPEG | "image/gif" | "image/webp" | PDF)
        || mime.starts_with("audio/")
        || mime.starts_with("video/")
}

/// Types that can be shown once converted where needed.
pub fn viewable(mime: &str) -> bool {
    shown(mime) || mime == BMP
}

/// The file as models accept it, or `None` for a type they are not shown.
pub fn open(bytes: Vec<u8>, name: &str) -> Result<Option<Media>, String> {
    let Some(mime) = detect(&bytes).filter(|mime| viewable(mime)) else {
        return Ok(None);
    };
    let smaller = match mime.starts_with("image/") {
        true => fit(&bytes, mime, name)?,
        false => None,
    };
    let (bytes, mime) = smaller.map_or((bytes, mime), |own| (own.bytes, own.mime));
    let name = name.to_owned();
    Ok(shown(mime).then_some(Media { bytes, mime, name }))
}

/// An image, PDF or recording, from the bytes alone.
pub fn detect(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(PNG);
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some(JPEG);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    if bytes.starts_with(b"%PDF-") {
        return Some(PDF);
    }
    let word = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if bytes.starts_with(b"BM")
        && let (Some(pixels), Some(header)) = (word(10), word(14))
        && [12, 16, 40, 52, 56, 64, 108, 124].contains(&header)
        && pixels >= 14 + header
    {
        return Some(BMP);
    }
    let found = opencode_ai::detect_media_type(bytes)?;
    let kept = found.starts_with("audio/") || found.starts_with("video/");
    (kept || matches!(found, "image/avif" | "image/heic")).then_some(found)
}

pub fn is_text(bytes: &[u8]) -> bool {
    if bytes.contains(&0) || std::str::from_utf8(bytes).is_err() {
        return false;
    }
    let odd = |byte: &&u8| **byte < 9 || (**byte > 13 && **byte < 32);
    bytes.iter().filter(odd).count() * 10 <= bytes.len() * 3
}

fn encoded(bytes: usize) -> usize {
    bytes.div_ceil(3) * 4
}

/// Whether more than a twentieth of a grid of pixels lets something through.
fn transparent(image: &DynamicImage) -> bool {
    if !image.color().has_alpha() {
        return false;
    }
    let pixels = image.to_rgba8();
    let (width, height) = pixels.dimensions();
    let (columns, rows) = (width.min(64), height.min(64));
    let place = |index: u32, size: u32, count: u32| {
        ((2 * u64::from(index) + 1) * u64::from(size) / (2 * u64::from(count))) as u32
    };
    let mut clear = 0;
    for row in 0..rows {
        for column in 0..columns {
            let pixel = pixels.get_pixel(place(column, width, columns), place(row, height, rows));
            clear += u32::from(pixel[3] < 250);
        }
    }
    clear * 20 > columns * rows
}

fn png(image: &DynamicImage) -> Option<Image> {
    let mut bytes = Vec::new();
    image.write_with_encoder(PngEncoder::new(&mut bytes)).ok()?;
    Some(Image { bytes, mime: PNG })
}

fn jpeg(image: &DynamicImage, quality: u8) -> Option<Image> {
    let mut bytes = Vec::new();
    let pixels = image.to_rgb8();
    let (width, height) = pixels.dimensions();
    JpegEncoder::new_with_quality(&mut bytes, quality)
        .write_image(&pixels, width, height, image::ExtendedColorType::Rgb8)
        .ok()?;
    Some(Image { bytes, mime: JPEG })
}

/// The image as providers accept it. `None` when it already is. `label` names it in failures.
pub fn fit(bytes: &[u8], mime: &str, label: &str) -> Result<Option<Image>, String> {
    let image = image::load_from_memory(bytes)
        .map_err(|_| format!("Image could not be decoded: {label}"))?;
    let (width, height) = (image.width(), image.height());
    let size = encoded(bytes.len());
    let pixels = u64::from(width) * u64::from(height);
    let fits = width <= SIDE && height <= SIDE && size <= ENCODED;
    // No provider takes a BMP.
    let foreign = mime == BMP;
    if fits && !foreign && (mime != PNG || size <= SMALL_PNG || pixels <= SMALL_PIXELS) {
        return Ok(None);
    }
    let clear = mime != JPEG && transparent(&image);
    if fits && !foreign {
        let smaller = (!clear).then(|| jpeg(&image, QUALITIES[0])).flatten();
        return Ok(smaller.filter(|own| own.bytes.len() < bytes.len()));
    }
    let longest = width.max(height);
    let scale = |side: u32| {
        let side = u64::from(side) * u64::from(SIDE.min(longest));
        ((side + u64::from(longest) / 2) / u64::from(longest)).max(1) as u32
    };
    let mut place = (scale(width), scale(height));
    loop {
        let resized;
        let shown = if place == (width, height) {
            &image
        } else {
            resized = image.resize_exact(place.0, place.1, FilterType::Lanczos3);
            &resized
        };
        let first = clear || u64::from(place.0) * u64::from(place.1) <= SMALL_PIXELS;
        let lossless = |wanted: bool| wanted.then(|| png(shown)).flatten();
        let small = |own: &Image| encoded(own.bytes.len()) <= ENCODED;
        let found = lossless(first).filter(small).or_else(|| {
            let mut tries = QUALITIES.iter().filter_map(|quality| jpeg(shown, *quality));
            tries.find(small)
        });
        if let Some(found) = found.or_else(|| lossless(!first).filter(small)) {
            return Ok(Some(found));
        }
        let next = ((place.0 * 3 / 4).max(1), (place.1 * 3 / 4).max(1));
        if next == place {
            return Err(format!(
                "Image {label} is {width}x{height} with base64 size {size}, exceeding configured limits {SIDE}x{SIDE}/{ENCODED} bytes"
            ));
        }
        place = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    /// Every pixel differs from the next, so nothing compresses well.
    fn noise(width: u32, height: u32) -> DynamicImage {
        let mut seed = 1_u32;
        let pixels = RgbImage::from_fn(width, height, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, a, b, c] = seed.to_le_bytes();
            Rgb([a, b, c])
        });
        pixels.into()
    }

    #[test]
    fn files_are_known_by_their_bytes() {
        let small = png(&noise(2, 2)).unwrap();
        assert_eq!(detect(&small.bytes), Some(PNG));
        assert_eq!(detect(&jpeg(&noise(2, 2), 80).unwrap().bytes), Some(JPEG));
        assert_eq!(detect(b"%PDF-1.7"), Some(PDF));
        assert_eq!(detect(b"BM text about something else"), None);
        assert!(is_text("é\n".as_bytes()) && is_text(b""));
        assert!(!is_text(b"a\0b") && !is_text(b"\xff\xfe") && !is_text(b"\x01\x02a"));
    }

    #[test]
    fn images_are_made_to_fit() {
        let small = png(&noise(300, 200)).unwrap().bytes;
        assert!(fit(&small, PNG, "a").unwrap().is_none());

        let wide = jpeg(&noise(4_000, 100), 80).unwrap().bytes;
        let fitted = fit(&wide, JPEG, "a").unwrap().unwrap();
        let shown = image::load_from_memory(&fitted.bytes).unwrap();
        assert_eq!((shown.width(), shown.height()), (2_000, 50));

        // A photo saved as PNG is lighter as JPEG. One with holes stays as it is.
        let photo = png(&noise(600, 600)).unwrap().bytes;
        let fitted = fit(&photo, PNG, "a").unwrap().unwrap();
        assert!(fitted.mime == JPEG && fitted.bytes.len() < photo.len());
        let holes = noise(600, 600).to_rgb8();
        let holes = RgbaImage::from_fn(600, 600, |x, y| {
            let [a, b, c] = holes.get_pixel(x, y).0;
            Rgba([a, b, c, if x < 100 { 0 } else { 255 }])
        });
        let holes = png(&holes.into()).unwrap().bytes;
        assert!(fit(&holes, PNG, "a").unwrap().is_none());

        let error = fit(&small[..40], PNG, "cut.png").err().unwrap();
        assert_eq!(error, "Image could not be decoded: cut.png");
    }
}
