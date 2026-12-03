//! PNG: chunks.

use crate::exif;

pub(crate) const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The chunks beside the critical ones that a decoder draws from: transparency, colour, the
/// shape of a pixel and the animation.
const DRAWN: [&[u8; 4]; 14] = [
    b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP", b"mDCV", b"cLLI", b"sBIT", b"bKGD",
    b"pHYs", b"acTL", b"fcTL", b"fdAT",
];

fn stays(kind: &[u8]) -> bool {
    kind[0].is_ascii_uppercase() || DRAWN.iter().any(|drawn| drawn[..] == *kind)
}

fn crc(kind: &[u8], body: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in kind.iter().chain(body) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn chunk_into(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out.extend_from_slice(&crc(kind, body).to_be_bytes());
}

/// A picture cut short keeps the start of a chunk that stays and loses what follows the last
/// whole chunk otherwise.
pub(crate) fn strip(data: &[u8]) -> Option<Vec<u8>> {
    let mut rest = data.strip_prefix(SIGNATURE)?;
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(SIGNATURE);
    let mut exif_read = false;
    while let Some(head) = rest.get(..8) {
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let kind = &head[4..8];
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        let whole = len.checked_add(12).and_then(|end| rest.get(..end));
        if stays(kind) {
            out.extend_from_slice(whole.unwrap_or(rest));
        } else if kind == b"eXIf" && !exif_read {
            exif_read = true;
            if let Some(turned) = whole.and_then(|chunk| exif::turned(&chunk[8..8 + len])) {
                chunk_into(&mut out, b"eXIf", &turned);
            }
        }
        match whole {
            Some(chunk) if kind != b"IEND" => rest = &rest[chunk.len()..],
            _ => break,
        }
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::exif::tests::camera;

    pub(crate) fn chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        chunk_into(&mut out, kind, body);
        out
    }

    fn picture(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = SIGNATURE.to_vec();
        for part in parts {
            out.extend(part);
        }
        out
    }

    #[test]
    fn the_checksum_is_the_one_png_uses() {
        assert_eq!(crc(b"IEND", b""), 0xAE42_6082);
    }

    #[test]
    fn text_time_and_private_chunks_go() {
        let ihdr = chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
        let drawn = [
            chunk(b"iCCP", b"profile\0\0bytes"),
            chunk(b"gAMA", &[0, 0, 0xB1, 0x8F]),
            chunk(b"pHYs", &[0, 0, 0x0B, 0x13, 0, 0, 0x0B, 0x13, 1]),
            chunk(b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0]),
            chunk(b"fcTL", &[0; 26]),
        ];
        let data = picture(&[
            ihdr.clone(),
            chunk(b"tEXt", b"Author\0Owner Name"),
            drawn.concat(),
            chunk(b"eXIf", &camera(1, false)),
            chunk(b"zTXt", b"Comment\0\0compressed"),
            chunk(b"iTXt", b"XML:com.adobe.xmp\0\0\0\0\0<x:xmpmeta/>"),
            chunk(b"tIME", &[7, 0xEA, 12, 3, 15, 0, 0]),
            chunk(b"prVt", b"private"),
            chunk(b"IDAT", b"pixels"),
            chunk(b"fdAT", b"\0\0\0\x01more pixels"),
            chunk(b"IEND", b""),
            b"after the end".to_vec(),
        ]);
        let expected = picture(&[
            ihdr,
            drawn.concat(),
            chunk(b"IDAT", b"pixels"),
            chunk(b"fdAT", b"\0\0\0\x01more pixels"),
            chunk(b"IEND", b""),
        ]);
        let clean = strip(&data).unwrap();
        assert_eq!(clean, expected);
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn a_turned_picture_keeps_only_its_turn() {
        let ihdr = chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
        let data = picture(&[
            ihdr.clone(),
            chunk(b"eXIf", &camera(8, true)),
            chunk(b"eXIf", &camera(3, true)),
            chunk(b"IDAT", b"pixels"),
            chunk(b"IEND", b""),
        ]);
        let expected = picture(&[
            ihdr,
            chunk(b"eXIf", &exif::turned(&camera(8, true)).unwrap()),
            chunk(b"IDAT", b"pixels"),
            chunk(b"IEND", b""),
        ]);
        let clean = strip(&data).unwrap();
        assert_eq!(clean, expected);
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn a_picture_cut_short_keeps_what_is_drawn() {
        let ihdr = chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
        let idat = chunk(b"IDAT", b"pixels that go on");
        let text = chunk(b"tEXt", b"Author\0Owner Name");
        let cut_pixels = picture(&[ihdr.clone(), text.clone(), idat[..idat.len() - 6].to_vec()]);
        assert_eq!(
            strip(&cut_pixels).unwrap(),
            picture(&[ihdr.clone(), idat[..idat.len() - 6].to_vec()])
        );
        let cut_text = picture(&[ihdr.clone(), idat.clone(), text[..text.len() - 6].to_vec()]);
        assert_eq!(
            strip(&cut_text).unwrap(),
            picture(&[ihdr.clone(), idat.clone()])
        );
        let cut_head = picture(&[ihdr.clone(), idat.clone(), vec![0, 0, 0]]);
        assert_eq!(strip(&cut_head).unwrap(), picture(&[ihdr, idat]));
    }

    #[test]
    fn a_chunk_with_no_name_is_refused() {
        let mut data = SIGNATURE.to_vec();
        data.extend(b"\0\0\0\0\x01\x02\x03\x04\0\0\0\0");
        assert_eq!(strip(&data), None);
        assert_eq!(strip(b"not a picture"), None);
    }
}
