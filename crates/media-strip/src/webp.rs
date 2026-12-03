//! WebP: the chunks of its RIFF container.

use crate::exif;

/// The chunks a decoder draws from: the picture, its alpha, the animation and the colour profile.
const DRAWN: [&[u8; 4]; 7] = [
    b"VP8 ", b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF", b"ICCP",
];
const EXIF_FLAG: u8 = 0x08;
const XMP_FLAG: u8 = 0x04;

/// A picture cut short keeps the start of a chunk that is drawn and loses the rest.
pub(crate) fn strip(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 12 || !data.starts_with(b"RIFF") || &data[8..12] != b"WEBP" {
        return None;
    }
    let word = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let end = data.len().min((word(4) as usize).saturating_add(8));
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..12]);
    let mut flags = None;
    let mut turned = None;
    let mut exif_read = false;
    let mut at = 12;
    while at + 8 <= end {
        let kind = &data[at..at + 4];
        let len = word(at + 4) as usize;
        let body = at + 8;
        let body_end = body.saturating_add(len);
        let whole = body_end <= end;
        let chunk_end = body_end.saturating_add(len & 1).min(end);
        if DRAWN.iter().any(|drawn| drawn[..] == *kind) {
            if kind == b"VP8X" && body < chunk_end {
                flags = Some(out.len() + 8);
            }
            out.extend_from_slice(&data[at..chunk_end]);
        } else if kind == b"EXIF" && whole && !exif_read {
            exif_read = true;
            turned = exif::turned(&data[body..body_end]);
        }
        if !whole {
            break;
        }
        at = chunk_end;
    }
    if let Some(flags) = flags {
        out[flags] &= !(EXIF_FLAG | XMP_FLAG);
        if let Some(turned) = turned {
            out[flags] |= EXIF_FLAG;
            if out.len() % 2 == 1 {
                out.push(0);
            }
            out.extend_from_slice(b"EXIF");
            out.extend_from_slice(&(turned.len() as u32).to_le_bytes());
            out.extend_from_slice(&turned);
        }
    }
    let size = u32::try_from(out.len() - 8).ok()?;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::exif::tests::camera;

    pub(crate) fn chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = kind.to_vec();
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    pub(crate) fn picture(parts: &[Vec<u8>]) -> Vec<u8> {
        let body = parts.concat();
        let mut out = b"RIFF".to_vec();
        out.extend(((body.len() + 4) as u32).to_le_bytes());
        out.extend(b"WEBP");
        out.extend(body);
        out
    }

    fn header(flags: u8) -> Vec<u8> {
        chunk(b"VP8X", &[flags, 0, 0, 0, 0, 0, 0, 0, 0, 0])
    }

    #[test]
    fn details_go_and_their_flags_with_them() {
        let drawn = [
            chunk(b"ICCP", b"profile"),
            chunk(b"ANIM", &[0; 6]),
            chunk(b"ANMF", b"frame one"),
            chunk(b"ALPH", b"alpha"),
            chunk(b"VP8 ", b"pixels!"),
        ];
        let data = picture(&[
            header(0x20 | 0x10 | EXIF_FLAG | XMP_FLAG | 0x02),
            drawn.concat(),
            chunk(b"EXIF", &camera(1, true)),
            chunk(b"XMP ", b"<x:xmpmeta>Owner Name</x:xmpmeta>"),
            chunk(b"prvt", b"private"),
        ]);
        let expected = picture(&[header(0x20 | 0x10 | 0x02), drawn.concat()]);
        let clean = strip(&data).unwrap();
        assert_eq!(clean, expected);
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn a_turned_picture_keeps_only_its_turn() {
        let mut prefixed = exif::PREFIX.to_vec();
        prefixed.extend(camera(5, false));
        for block in [camera(5, false), prefixed] {
            let data = picture(&[
                header(EXIF_FLAG | XMP_FLAG),
                chunk(b"VP8L", b"pixel"),
                chunk(b"EXIF", &block),
                chunk(b"XMP ", b"<x:xmpmeta/>"),
            ]);
            let expected = picture(&[
                header(EXIF_FLAG),
                chunk(b"VP8L", b"pixel"),
                chunk(b"EXIF", &exif::turned(&camera(5, false)).unwrap()),
            ]);
            let clean = strip(&data).unwrap();
            assert_eq!(clean, expected);
            assert_eq!(strip(&clean).unwrap(), clean);
        }
    }

    #[test]
    fn a_plain_picture_stays_and_one_cut_short_keeps_its_start() {
        let plain = picture(&[chunk(b"VP8 ", b"pixels")]);
        assert_eq!(strip(&plain).unwrap(), plain);
        let whole = picture(&[
            header(XMP_FLAG),
            chunk(b"XMP ", b"<x:xmpmeta/>"),
            chunk(b"VP8 ", b"pixels that go on"),
        ]);
        let cut = strip(&whole[..whole.len() - 5]).unwrap();
        let kept = [header(0), chunk(b"VP8 ", b"pixels that go on")].concat();
        assert_eq!(cut[12..], kept[..kept.len() - 5]);
        assert_eq!(cut[4..8], ((cut.len() - 8) as u32).to_le_bytes());
        assert_eq!(strip(b"RIFF\0\0\0\0WAVE"), None);
    }
}
