//! A static image for a profile update. Keep the whole photograph and its
//! orientation, without retaining metadata or accepting animated formats.

use std::io::Cursor;

use image::codecs::{jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder};
use image::{ImageDecoder, ImageFormat, imageops};

use super::{Mime, Refused, decoded, file, unread};

const SIDE: u32 = 1024;
const PIXELS: u64 = 24_000_000;
const BYTES: usize = 5 * 1024 * 1024;

/// The only bytes returned by the profile post image endpoint.
#[derive(Debug)]
pub struct PostImage {
    /// A freshly encoded still, without metadata.
    pub data: Vec<u8>,
    /// Type of the new encoding.
    pub mime: Mime,
    /// Rendered width in pixels.
    pub width: u32,
    /// Rendered height in pixels.
    pub height: u32,
}

/// Decode a bounded JPEG, still PNG or still WebP and return a still of at
/// most 1024 pixels on its longest side. Never enlarge or crop the source.
pub fn post_image(bytes: &[u8]) -> Result<PostImage, Refused> {
    if bytes.len() > BYTES {
        return Err(Refused::TooLarge);
    }
    let input = Cursor::new(bytes);
    let (width, height) = match image::guess_format(bytes).map_err(unread)? {
        ImageFormat::Jpeg => JpegDecoder::new(input).map_err(unread)?.dimensions(),
        ImageFormat::Png => {
            let decoder = PngDecoder::new(input).map_err(unread)?;
            if decoder.is_apng().map_err(unread)? {
                return Err(Refused::NotImage);
            }
            decoder.dimensions()
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(input).map_err(unread)?;
            if decoder.has_animation() {
                return Err(Refused::NotImage);
            }
            decoder.dimensions()
        }
        _ => return Err(Refused::NotImage),
    };
    if width.max(height) > 8192 || u64::from(width) * u64::from(height) > PIXELS {
        return Err(Refused::TooLarge);
    }
    let image = decoded(bytes)?;
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    let image = if longest > SIDE {
        let scaled = |n: u32| ((n * SIDE + longest / 2) / longest).max(1);
        imageops::resize(
            &image,
            scaled(width),
            scaled(height),
            imageops::FilterType::Triangle,
        )
    } else {
        image
    };
    let mime = if image.pixels().any(|pixel| pixel.0[3] != u8::MAX) {
        Mime::Png
    } else {
        Mime::Jpeg
    };
    let data = file(&image, mime).ok_or(Refused::NotImage)?;
    if data.len() > BYTES {
        return Err(Refused::TooLarge);
    }
    Ok(PostImage {
        data,
        mime,
        width: image.width(),
        height: image.height(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::{gif, halves, png, read};

    #[test]
    fn stills_preserve_shape_and_leave_source_bytes_behind() {
        let mut input = png(&halves(1280, 160));
        input.extend_from_slice(b"private camera footer");
        let image = post_image(&input).unwrap();
        assert_eq!((image.width, image.height), (1024, 128));
        assert_eq!(image.mime, Mime::Jpeg);
        let (decoded, format) = read(&image.data).unwrap();
        assert_eq!(format, ImageFormat::Jpeg);
        assert_eq!(decoded.dimensions(), (1024, 128));
        assert!(!image.data.windows(7).any(|w| w == b"private"));
        let mut picture = halves(12, 27);
        picture.get_pixel_mut(0, 0).0[3] = 0;
        let small = post_image(&png(&picture)).unwrap();
        assert_eq!((small.width, small.height), (12, 27));
        assert_eq!(small.mime, Mime::Png);
    }

    #[test]
    fn invalid_animated_or_oversized_images_are_refused() {
        for bytes in [
            b"<svg/>".to_vec(),
            gif(16, 2, 500),
            png(&halves(8193, 1)),
            vec![0; BYTES + 1],
        ] {
            assert!(post_image(&bytes).is_err());
        }
        let png = png(&halves(16, 16));
        assert!(post_image(&png[..32]).is_err());
    }
}
