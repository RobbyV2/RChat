//! Profile pictures as an instance and a P2P device keep them: the chosen square of an image,
//! decoded within fixed bounds and encoded again at each size in `SIZES`, with nothing else of
//! the file. The server runs it natively and the client through WebAssembly, so both make the
//! same files.

pub mod anim;
mod post_image;

pub use anim::{ANIMATED_SIZES, Animated, Bounds, animate};
pub use post_image::{PostImage, post_image};

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::{self, FilterType};
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits, RgbaImage,
};

/// The sides, in pixels, a picture is kept at.
pub const SIZES: [u32; 3] = [64, 128, 512];
/// Most pixels (width times height) of an image that is decoded.
pub const MAX_PIXELS: u64 = 40_000_000;
/// The smallest side of a crop.
pub const MIN_CROP: u32 = 16;
const JPEG_QUALITY: u8 = 88;

/// The square of the image to keep, in pixels of the image as it shows (after its EXIF
/// orientation), from its top left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub size: u32,
}

/// Why an upload gives no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not a PNG, JPEG, GIF or WebP image that decodes.
    NotImage,
    /// More than `MAX_PIXELS`.
    TooLarge,
    /// The crop is under `MIN_CROP` or reaches outside the image.
    Crop,
    /// An animation with more frames than its bounds allow.
    Frames,
    /// An animation longer than its bounds allow.
    Duration,
    /// An animation with more decoded pixels over all its frames than its bounds allow.
    AnimationPixels,
    /// An animation whose 128 pixel file is past the bytes its bounds allow.
    AnimationBytes,
}

/// The content type of an encoded picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mime {
    Png,
    Jpeg,
}

impl Mime {
    pub fn as_str(self) -> &'static str {
        match self {
            Mime::Png => "image/png",
            Mime::Jpeg => "image/jpeg",
        }
    }

    pub fn parse(raw: &str) -> Option<Mime> {
        match raw {
            "image/png" => Some(Mime::Png),
            "image/jpeg" => Some(Mime::Jpeg),
            _ => None,
        }
    }
}

/// A picture ready to store: one file per size in `SIZES`, in that order. Only `encode` makes
/// one, so what is stored and served was always decoded and encoded here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Encoded {
    mime: Mime,
    files: [Vec<u8>; 3],
}

impl Encoded {
    pub fn mime(&self) -> Mime {
        self.mime
    }

    pub fn files(&self) -> &[Vec<u8>; 3] {
        &self.files
    }
}

/// Why an image could not be read: past the bounds the decoder was given, or not an image.
pub(crate) fn unread(error: image::ImageError) -> Refused {
    match error {
        image::ImageError::Limits(_) => Refused::TooLarge,
        image::ImageError::Decoding(_)
        | image::ImageError::Encoding(_)
        | image::ImageError::Parameter(_)
        | image::ImageError::Unsupported(_)
        | image::ImageError::IoError(_) => Refused::NotImage,
    }
}

fn decoded(bytes: &[u8]) -> Result<RgbaImage, Refused> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Refused::NotImage)?;
    match reader.format() {
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP) => {}
        Some(_) | None => return Err(Refused::NotImage),
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_PIXELS * 4 + 64 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(unread)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(Refused::TooLarge);
    }
    let orientation = decoder.orientation().map_err(unread)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(unread)?;
    image.apply_orientation(orientation);
    Ok(image.into_rgba8())
}

/// The square to keep of an image of `width` by `height`: `crop`, or the centered largest
/// square without one. Refused under `MIN_CROP` or outside the image.
pub(crate) fn placed(width: u32, height: u32, crop: Option<Crop>) -> Result<Crop, Refused> {
    let Crop { x, y, size } = crop.unwrap_or_else(|| {
        let size = width.min(height);
        Crop {
            x: (width - size) / 2,
            y: (height - size) / 2,
            size,
        }
    });
    let fits = |at: u32, most: u32| at.checked_add(size).is_some_and(|end| end <= most);
    match size >= MIN_CROP && fits(x, width) && fits(y, height) {
        true => Ok(Crop { x, y, size }),
        false => Err(Refused::Crop),
    }
}

fn square(image: &RgbaImage, crop: Option<Crop>) -> Result<RgbaImage, Refused> {
    let (width, height) = image.dimensions();
    let Crop { x, y, size } = placed(width, height, crop)?;
    Ok(imageops::crop_imm(image, x, y, size, size).to_image())
}

fn file(image: &RgbaImage, mime: Mime) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (width, height) = image.dimensions();
    match mime {
        Mime::Png => PngEncoder::new(&mut out)
            .write_image(image, width, height, image::ExtendedColorType::Rgba8)
            .ok()?,
        Mime::Jpeg => {
            let rgb = DynamicImage::ImageRgba8(image.clone()).into_rgb8();
            JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
                .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
                .ok()?
        }
    }
    Some(out)
}

/// The longest side a placeholder is made from.
const PLACEHOLDER_SIDE: u32 = 100;
/// The longest a placeholder's text is (base64url of a ThumbHash).
pub const PLACEHOLDER_MAX: usize = 64;

/// What shows while an image loads: its size in pixels and its ThumbHash (base64url without
/// padding), a blurred picture of its colors in about 30 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placeholder {
    pub width: u32,
    pub height: u32,
    pub hash: String,
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(char::from(B64URL[(n >> (18 - 6 * i)) as usize & 63]));
        }
    }
    out
}

/// Whether `text` has the form of a placeholder: base64url, at most `PLACEHOLDER_MAX`.
pub fn placeholder_ok(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= PLACEHOLDER_MAX
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The placeholder of the image in `bytes` (PNG, JPEG, GIF's first frame or WebP), decoded
/// within the bounds of a picture.
pub fn placeholder(bytes: &[u8]) -> Result<Placeholder, Refused> {
    let image = decoded(bytes)?;
    let (width, height) = image.dimensions();
    let scale = f64::from(PLACEHOLDER_SIDE) / f64::from(width.max(height).max(1));
    let small = match scale < 1.0 {
        true => imageops::resize(
            &image,
            ((f64::from(width) * scale).round() as u32).max(1),
            ((f64::from(height) * scale).round() as u32).max(1),
            imageops::FilterType::Triangle,
        ),
        false => image,
    };
    let (w, h) = small.dimensions();
    let hash = thumbhash::rgba_to_thumb_hash(w as usize, h as usize, small.as_raw());
    Ok(Placeholder {
        width,
        height,
        hash: b64url(&hash),
    })
}

/// The picture `crop` of the image in `bytes` shows (the centered largest square without one):
/// PNG when it has transparency, JPEG otherwise. An animation gives its first frame.
pub fn encode(bytes: &[u8], crop: Option<Crop>) -> Result<Encoded, Refused> {
    let chosen = square(&decoded(bytes)?, crop)?;
    let [small, medium, large] = SIZES;
    let largest = imageops::resize(&chosen, large, large, FilterType::Lanczos3);
    let mime = match largest.pixels().any(|p| p.0[3] < u8::MAX) {
        true => Mime::Png,
        false => Mime::Jpeg,
    };
    let sized = |side| imageops::resize(&largest, side, side, FilterType::Lanczos3);
    let files = [
        file(&sized(small), mime),
        file(&sized(medium), mime),
        file(&largest, mime),
    ];
    match files {
        [Some(small), Some(medium), Some(large)] => Ok(Encoded {
            mime,
            files: [small, medium, large],
        }),
        _ => Err(Refused::NotImage),
    }
}

/// Render the static profile image advertised to an OpenID client. An upload
/// supplies the existing 128px still, including for animated pictures. With no
/// upload, use the same mirrored 5 by 5 identicon and hue as the web client.
pub fn profile_png(
    still: Option<&[u8]>,
    username: &str,
    solid: bool,
    color: Option<&str>,
) -> Result<Vec<u8>, Refused> {
    let side = SIZES[1];
    if let Some(bytes) = still {
        let picture = decoded(bytes)?;
        if picture.dimensions() != (side, side) {
            return Err(Refused::NotImage);
        }
        return file(&picture, Mime::Png).ok_or(Refused::NotImage);
    }
    let bg = color
        .and_then(|c| c.strip_prefix('#'))
        .filter(|s| s.len() == 6)
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        .map(|n| {
            let [_, r, g, b] = n.to_be_bytes();
            [r, g, b, 255]
        })
        .unwrap_or(if solid {
            [103, 80, 164, 255]
        } else {
            [0, 0, 0, 0]
        });
    let hash = username.encode_utf16().fold(5u32, |acc, unit| {
        (acc ^ u32::from(unit)).wrapping_mul((-5i32) as u32)
    }) >> 2;
    let hue = f64::from((hash % 9) * 40);
    let channel = |n: f64| {
        let k = (n + hue / 30.) % 12.;
        ((0.45 - 0.95 * 0.45 * (k - 3.).min(9. - k).clamp(-1., 1.)) * 255.).round() as u8
    };
    let mut ink = [channel(0.), channel(8.), channel(4.), 255];
    if bg[3] > 0 {
        let luma = |[r, g, b, _]: [u8; 4]| {
            0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b)
        };
        if (luma(bg) - luma(ink)).abs() < 80. {
            ink = if luma(bg) < 128. {
                [255; 4]
            } else {
                [0, 0, 0, 255]
            };
        }
    }
    let picture = RgbaImage::from_fn(side, side, |x, y| {
        let cell = |px: u32| px.checked_sub(24).map(|off| off / 16).filter(|n| *n < 5);
        let on = match (cell(x), cell(y)) {
            (Some(x), Some(y)) if !solid => hash & (1 << (x.min(4 - x) * 5 + y)) != 0,
            _ => false,
        };
        image::Rgba(if on { ink } else { bg })
    });
    file(&picture, Mime::Png).ok_or(Refused::NotImage)
}

/// Images for tests of the code that takes pictures.
pub mod samples {
    use image::{Rgba, RgbaImage};

    /// `image` as a PNG file.
    pub fn png(image: &RgbaImage) -> Vec<u8> {
        super::file(image, super::Mime::Png).unwrap_or_default()
    }

    /// An opaque image whose left half is red and right half blue.
    pub fn halves(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, _| match x < width / 2 {
            true => Rgba([255, 0, 0, 255]),
            false => Rgba([0, 0, 255, 255]),
        })
    }

    /// An animated GIF of `count` frames of `side` pixels, each shown `delay` milliseconds:
    /// every frame one flat color, red rising with the frame.
    pub fn gif(side: u32, count: u32, delay: u32) -> Vec<u8> {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            let _ = encoder.set_repeat(Repeat::Infinite);
            for at in 0..count {
                let shade = (at * 255 / count.max(1)) as u8;
                let image = RgbaImage::from_pixel(side, side, Rgba([shade, 0, 255 - shade, 255]));
                let delay = image::Delay::from_numer_denom_ms(delay, 1);
                let _ = encoder.encode_frame(image::Frame::from_parts(image, 0, 0, delay));
            }
        }
        out
    }

    /// How many frames an animated GIF plays.
    pub fn frames(file: &[u8]) -> usize {
        use image::AnimationDecoder;
        image::codecs::gif::GifDecoder::new(std::io::Cursor::new(file))
            .map(|decoder| decoder.into_frames().count())
            .unwrap_or(0)
    }

    /// The side and format of an encoded picture file.
    pub fn read(bytes: &[u8]) -> Option<(RgbaImage, image::ImageFormat)> {
        let format = image::guess_format(bytes).ok()?;
        Some((image::load_from_memory(bytes).ok()?.into_rgba8(), format))
    }
}

#[cfg(test)]
mod tests {
    use super::samples::{halves, png};
    use super::*;
    use image::Rgba;

    fn opened(bytes: &[u8]) -> RgbaImage {
        image::load_from_memory(bytes)
            .expect("decodes")
            .into_rgba8()
    }

    #[test]
    fn openid_picture_is_always_a_static_png() {
        let encoded = encode(&png(&halves(120, 80)), None).unwrap();
        let still = &encoded.files()[1];
        let photo = profile_png(Some(still), "alice", false, None).unwrap();
        assert_eq!(image::guess_format(&photo).unwrap(), ImageFormat::Png);
        assert_eq!(opened(&photo), opened(still));
        assert!(profile_png(Some(&encoded.files()[0]), "alice", false, None).is_err());
        let solid = opened(&profile_png(None, "alice", true, Some("#102030")).unwrap());
        assert!(solid.pixels().all(|pixel| pixel.0 == [16, 32, 48, 255]));
        let avatar = opened(&profile_png(None, "alice", false, None).unwrap());
        assert_eq!(avatar.dimensions(), (128, 128));
        assert_eq!(imageops::flip_horizontal(&avatar), avatar);
        assert!(avatar.pixels().any(|p| p.0[3] == 255));
        assert!(avatar.pixels().any(|p| p.0[3] == 0));
    }

    #[test]
    fn an_upload_becomes_three_squares_of_the_fixed_sizes() {
        let out = encode(&png(&halves(300, 200)), None).expect("encodes");
        assert_eq!(out.mime(), Mime::Jpeg, "an opaque picture is a JPEG");
        for (file, side) in out.files().iter().zip(SIZES) {
            assert_eq!(
                image::guess_format(file).expect("format"),
                ImageFormat::Jpeg
            );
            assert_eq!(opened(file).dimensions(), (side, side));
        }
    }

    #[test]
    fn the_default_crop_is_the_centered_square_and_a_chosen_crop_is_kept() {
        let source = png(&halves(400, 200));
        let centered = opened(&encode(&source, None).expect("centered").files()[2]);
        let (left, right) = (centered.get_pixel(40, 256), centered.get_pixel(470, 256));
        assert!(
            left.0[0] > 200 && left.0[2] < 60,
            "red on the left: {left:?}"
        );
        assert!(
            right.0[2] > 200 && right.0[0] < 60,
            "blue on the right: {right:?}"
        );
        let chosen = Crop {
            x: 0,
            y: 0,
            size: 200,
        };
        let red = opened(&encode(&source, Some(chosen)).expect("chosen").files()[0]);
        assert!(
            red.pixels().all(|p| p.0[0] > 200 && p.0[2] < 60),
            "the left square is all red"
        );
    }

    #[test]
    fn transparency_keeps_a_png_and_nothing_of_the_source_file_stays() {
        let mut image = halves(64, 64);
        image.put_pixel(3, 3, Rgba([0, 0, 0, 0]));
        let mut source = png(&image);
        let marker = b"tEXtComment\0secret-location";
        let end = source.len() - 12;
        let mut chunk = (marker.len() as u32 - 4).to_be_bytes().to_vec();
        chunk.extend_from_slice(marker);
        chunk.extend_from_slice(&[0, 0, 0, 0]);
        source.splice(end..end, chunk);
        let out = encode(&source, None).expect("encodes");
        assert_eq!(out.mime(), Mime::Png);
        for file in out.files() {
            assert_eq!(image::guess_format(file).expect("format"), ImageFormat::Png);
            assert!(
                !file.windows(6).any(|w| w == b"secret"),
                "no text chunk of the source"
            );
        }
        assert!(opened(&out.files()[2]).pixels().any(|p| p.0[3] < 255));
    }

    #[test]
    fn what_is_not_an_image_too_large_or_cropped_outside_is_refused() {
        assert_eq!(encode(b"not an image", None), Err(Refused::NotImage));
        assert_eq!(encode(&[], None), Err(Refused::NotImage));
        let tiny = {
            let mut out = Vec::new();
            image::codecs::png::PngEncoder::new(&mut out)
                .write_image(&[0u8; 4], 1, 1, image::ExtendedColorType::Rgba8)
                .expect("png");
            out
        };
        assert_eq!(encode(&tiny, None), Err(Refused::Crop), "under MIN_CROP");
        let source = png(&halves(100, 50));
        for crop in [
            Crop {
                x: 60,
                y: 0,
                size: 50,
            },
            Crop {
                x: 0,
                y: 10,
                size: 50,
            },
            Crop {
                x: 0,
                y: 0,
                size: 8,
            },
            Crop {
                x: u32::MAX,
                y: 0,
                size: 50,
            },
        ] {
            assert_eq!(encode(&source, Some(crop)), Err(Refused::Crop), "{crop:?}");
        }
        let mut head = Vec::new();
        head.extend_from_slice(&20_000u32.to_be_bytes());
        head.extend_from_slice(&20_000u32.to_be_bytes());
        head.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut huge = PNG_HEAD.to_vec();
        let chunks: [(&[u8; 4], &[u8]); 3] = [(b"IHDR", &head), (b"IDAT", &[]), (b"IEND", &[])];
        for (kind, data) in chunks {
            huge.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let body = [kind.as_slice(), data].concat();
            huge.extend_from_slice(&body);
            huge.extend_from_slice(&crc32(&body).to_be_bytes());
        }
        assert_eq!(encode(&huge, None), Err(Refused::TooLarge));
    }

    const PNG_HEAD: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (!(crc & 1)).wrapping_add(1));
            }
        }
        !crc
    }

    #[test]
    fn the_sizes_and_bounds_are_the_shared_ones() {
        let shared: serde_json::Value =
            serde_json::from_str(include_str!("../../../assets/avatar_images.json"))
                .expect("avatar_images.json");
        assert_eq!(shared["sizes"], serde_json::json!(SIZES));
        assert_eq!(shared["max_pixels"], serde_json::json!(MAX_PIXELS));
        assert_eq!(shared["min_crop"], serde_json::json!(MIN_CROP));
        assert_eq!(
            shared["types"],
            serde_json::json!([Mime::Png.as_str(), Mime::Jpeg.as_str()])
        );
    }
}
