//! JPEG XL: the boxes of its container. A bare codestream carries no details.

use crate::boxes::spans;

pub(crate) const CODESTREAM: &[u8] = b"\xFF\x0A";
pub(crate) const CONTAINER: &[u8] = b"\0\0\0\x0CJXL \r\n\x87\n";
/// A box whose body is another box, compressed: its first four bytes name that box.
const COMPRESSED: &[u8; 4] = b"brob";
/// What a JPEG the picture was made from held beside its pixels.
const JPEG_REST: &[u8; 4] = b"jbrd";

fn details(kind: &[u8]) -> bool {
    matches!(kind, b"Exif" | b"xml " | b"jumb")
}

pub(crate) fn strip(data: &[u8]) -> Option<Vec<u8>> {
    if data.starts_with(CODESTREAM) {
        return Some(data.to_vec());
    }
    let mut out = Vec::with_capacity(data.len());
    for part in spans(data, 0, data.len())? {
        let gone = match &part.kind {
            JPEG_REST => true,
            COMPRESSED => data[part.body..part.end].get(..4).is_some_and(details),
            kind => details(kind),
        };
        if !gone {
            out.extend_from_slice(&data[part.start..part.end]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boxes::boxed;

    #[test]
    fn details_go_plain_and_compressed() {
        let kept = [
            CONTAINER.to_vec(),
            boxed(b"ftyp", b"jxl \0\0\0\0jxl ").unwrap(),
            boxed(b"jxll", &[10]).unwrap(),
            boxed(b"jxlc", b"\xFF\x0Acodestream").unwrap(),
        ];
        let data = [
            kept[..2].concat(),
            boxed(b"Exif", b"\0\0\0\0GPS 59.3293").unwrap(),
            boxed(b"brob", b"xml compressed").unwrap(),
            boxed(b"brob", b"Exifcompressed").unwrap(),
            boxed(b"jumb", b"provenance").unwrap(),
            boxed(b"jbrd", b"rebuild").unwrap(),
            kept[2..].concat(),
        ]
        .concat();
        let clean = strip(&data).unwrap();
        assert_eq!(clean, kept.concat());
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn a_codestream_stays_and_a_cut_container_is_refused() {
        assert_eq!(strip(b"\xFF\x0Acodestream").unwrap(), b"\xFF\x0Acodestream");
        let data = [
            CONTAINER,
            &boxed(b"jxlc", b"\xFF\x0Acodestream").unwrap()[..],
        ]
        .concat();
        assert_eq!(strip(&data[..data.len() - 2]), None);
    }
}
