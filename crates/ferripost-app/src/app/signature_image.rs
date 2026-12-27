//! Makes the picture for a signature small enough for every mail.

use std::io::{Cursor, Read};
use std::path::Path;

use ferripost_core::{MAX_IMAGE_DATA_URI_CHARS, encode_data_uri};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, imageops::FilterType};

/// Longest side in pixels.
const MAX_SIDE: u32 = 512;
/// No matter how large the file is, the picture is not made smaller than this.
const MIN_SIDE: u32 = 64;
/// A file beyond this is no picture for a signature.
const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// A picture that fits, as PNG.
#[derive(Debug)]
pub(super) struct SignaturePicture {
    pub data_uri: String,
    pub width: u32,
    pub height: u32,
    /// Before it was made smaller.
    pub original_width: u32,
}

pub(super) fn read_picture(path: &Path) -> Option<SignaturePicture> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    fit_picture(&bytes, MAX_IMAGE_DATA_URI_CHARS)
}

/// Scales the whole picture down. Nothing is cut off, and logos stay sharp.
/// `None` when it can't be read or has no room in `max_chars`.
pub(super) fn fit_picture(bytes: &[u8], max_chars: usize) -> Option<SignaturePicture> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);

    let longest = picture.width().max(picture.height());
    let mut scale = (f64::from(MAX_SIDE) / f64::from(longest)).min(1.);
    loop {
        let side = |pixels: u32| ((f64::from(pixels) * scale).round() as u32).max(1);
        let (width, height) = (side(picture.width()), side(picture.height()));
        let scaled = picture.resize_exact(width, height, FilterType::Lanczos3);
        let mut png = Vec::new();
        // Many programs can't show 16 bits per color.
        DynamicImage::ImageRgba8(scaled.into_rgba8())
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .ok()?;
        let data_uri = encode_data_uri("image/png", &png);
        if data_uri.len() <= max_chars {
            return Some(SignaturePicture {
                data_uri,
                width,
                height,
                original_width: picture.width(),
            });
        }
        if width.max(height) <= MIN_SIDE {
            return None;
        }
        let ratio = (max_chars as f64 / data_uri.len() as f64).sqrt();
        scale *= (ratio * 0.92).max(0.5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX_CHARS: usize = MAX_IMAGE_DATA_URI_CHARS;

    fn fit_picture(bytes: &[u8]) -> Option<SignaturePicture> {
        super::fit_picture(bytes, MAX_CHARS)
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        // Noise does not compress, like a photo.
        let mut seed = 1_u32;
        let picture = image::RgbImage::from_fn(width, height, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = seed.to_be_bytes();
            image::Rgb([a, b, c])
        });
        let mut bytes = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("png");
        bytes
    }

    #[test]
    fn a_photo_gets_smaller_and_keeps_its_shape() {
        let bytes = png(1200, 600);
        assert!(bytes.len() > 1_000_000);
        let picture = fit_picture(&bytes).expect("picture");
        assert!(picture.data_uri.len() <= MAX_CHARS);
        assert!(picture.width >= MIN_SIDE);
        assert!(picture.width.abs_diff(picture.height * 2) <= 2);
    }

    #[test]
    fn a_small_picture_keeps_its_size() {
        let picture = fit_picture(&png(80, 40)).expect("picture");
        assert_eq!((picture.width, picture.height), (80, 40));
        assert!(picture.data_uri.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn what_is_no_picture_is_refused() {
        assert!(fit_picture(b"").is_none());
        assert!(fit_picture(b"%PDF-1.4").is_none());
        assert!(fit_picture(&png(80, 40)[..100]).is_none());
        assert!(read_picture(Path::new("/nowhere/logo.png")).is_none());
    }
}
