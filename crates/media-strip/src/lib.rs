//! Photo details taken out of a file without touching its picture: what a camera, a phone or an
//! editor writes beside the pixels (the position, the device, times, comments, thumbnails). The
//! colour profile, the animation and the way the picture is turned stay, so the picture decodes
//! to the same pixels and shows the same way.

mod boxes;
mod exif;
mod gif;
mod heif;
mod jpeg;
mod jxl;
mod png;
mod webp;

/// The kinds of file that carry photo details, told from their first bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Jpeg,
    Png,
    Webp,
    Gif,
    /// HEIF, HEIC and AVIF.
    Heif,
    Jxl,
}

/// The bytes of the start of a file `Kind::of` reads at most.
pub const HEAD: usize = 4096;

impl Kind {
    /// The kind of the file that starts with `head`; none for every other file, which carries no
    /// details this crate knows.
    pub fn of(head: &[u8]) -> Option<Kind> {
        if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Some(Kind::Jpeg);
        }
        if head.starts_with(png::SIGNATURE) {
            return Some(Kind::Png);
        }
        if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
            return Some(Kind::Gif);
        }
        if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
            return Some(Kind::Webp);
        }
        if head.starts_with(jxl::CODESTREAM) || head.starts_with(jxl::CONTAINER) {
            return Some(Kind::Jxl);
        }
        heif::is_picture(head).then_some(Kind::Heif)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Jpeg => "jpeg",
            Kind::Png => "png",
            Kind::Webp => "webp",
            Kind::Gif => "gif",
            Kind::Heif => "heif",
            Kind::Jxl => "jxl",
        }
    }
}

/// A file of a kind that carries details whose structure does not read, so nothing can be told
/// apart in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Unreadable(pub Kind);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unreadable {} file", self.0.as_str())
    }
}

impl std::error::Error for Unreadable {}

/// The file without its photo details: `None` for a file of no kind that carries any, which
/// stays as it is.
///
/// - JPEG keeps the JFIF, colour profile and Adobe segments and drops every other application
///   segment and comment, and what follows the end of the picture.
/// - PNG keeps the chunks a decoder draws from and drops text, time and private chunks.
/// - WebP keeps the picture, alpha, animation and colour profile chunks.
/// - GIF keeps its frames and looping and drops comments and other application blocks.
/// - HEIF and AVIF lose their `Exif` and `mime` items; every other byte keeps its place.
/// - JPEG XL loses its `Exif`, `xml `, `jumb` and `jbrd` boxes.
///
/// A JPEG, PNG or WebP that EXIF says to turn keeps one EXIF block holding only that.
pub fn strip(data: &[u8]) -> Result<Option<Vec<u8>>, Unreadable> {
    let Some(kind) = Kind::of(&data[..data.len().min(HEAD)]) else {
        return Ok(None);
    };
    let clean = match kind {
        Kind::Jpeg => jpeg::strip(data),
        Kind::Png => png::strip(data),
        Kind::Webp => webp::strip(data),
        Kind::Gif => gif::strip(data),
        Kind::Heif => heif::strip(data),
        Kind::Jxl => jxl::strip(data),
    };
    clean.map(Some).ok_or(Unreadable(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_files_stay_as_they_are() {
        for data in [
            &b""[..],
            b"plain text",
            b"%PDF-1.7",
            b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom",
            b"RIFF\x04\x00\x00\x00WAVE",
            b"\xFF\xD8",
        ] {
            assert_eq!(Kind::of(data), None);
            assert_eq!(strip(data), Ok(None));
        }
    }

    #[test]
    fn kinds_are_told_from_the_first_bytes() {
        let cases: [(&[u8], Kind); 8] = [
            (b"\xFF\xD8\xFF\xE0", Kind::Jpeg),
            (b"\x89PNG\r\n\x1a\n", Kind::Png),
            (b"GIF89a", Kind::Gif),
            (b"RIFF\x00\x00\x00\x00WEBPVP8 ", Kind::Webp),
            (b"\xFF\x0A", Kind::Jxl),
            (b"\x00\x00\x00\x0CJXL \r\n\x87\n", Kind::Jxl),
            (
                b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic",
                Kind::Heif,
            ),
            (
                b"\x00\x00\x00\x1Cftypavif\x00\x00\x00\x00avifmif1miaf",
                Kind::Heif,
            ),
        ];
        for (head, kind) in cases {
            assert_eq!(Kind::of(head), Some(kind), "{kind:?}");
        }
    }
}
