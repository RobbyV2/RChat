//! JPEG: the segments before and between the scans.

use crate::exif;
use std::borrow::Cow;

const SOI: u8 = 0xD8;
const EOI: u8 = 0xD9;
const SOS: u8 = 0xDA;
const APP0: u8 = 0xE0;
const APP1: u8 = 0xE1;
const APP2: u8 = 0xE2;
const APP14: u8 = 0xEE;
const APP15: u8 = 0xEF;
const COM: u8 = 0xFE;

/// A marker with no length after it.
fn alone(marker: u8) -> bool {
    matches!(marker, 0x01 | 0xD0..=0xD7)
}

/// Whether a marker is one a decoder draws from: neither an application segment nor a comment.
fn drawn(marker: u8) -> bool {
    !matches!(marker, APP0..=APP15 | COM)
}

/// Whether a segment before the first scan stays: everything a decoder draws from, with the
/// JFIF header, the colour profile and the Adobe colour transform among the application
/// segments. The JFXX extension, which holds a thumbnail, goes.
fn stays(marker: u8, payload: &[u8]) -> bool {
    match marker {
        APP0 => payload.starts_with(JFIF),
        APP2 => payload.starts_with(b"ICC_PROFILE\0"),
        APP14 => payload.starts_with(b"Adobe"),
        marker => drawn(marker),
    }
}

const JFIF: &[u8] = b"JFIF\0";
/// The JFIF header up to its thumbnail: the name, the version and the pixel density.
const JFIF_FACTS: usize = 12;

/// A segment as it stays: the JFIF header without the thumbnail it may carry, every other one
/// as it is.
fn kept<'a>(part: &Segment<'a>) -> Cow<'a, [u8]> {
    if part.marker != APP0 || part.payload.len() <= JFIF_FACTS + 2 {
        return Cow::Borrowed(part.all);
    }
    let mut plain = vec![0xFF, APP0, 0, (2 + JFIF_FACTS + 2) as u8];
    plain.extend_from_slice(&part.payload[..JFIF_FACTS]);
    plain.extend_from_slice(&[0, 0]);
    Cow::Owned(plain)
}

struct Segment<'a> {
    marker: u8,
    all: &'a [u8],
    payload: &'a [u8],
}

/// The segment that starts at `at`: a marker, its length and that many bytes.
fn segment(data: &[u8], at: usize) -> Option<Segment<'_>> {
    let head = data.get(at..at.checked_add(4)?)?;
    let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
    if head[0] != 0xFF || len < 2 {
        return None;
    }
    let all = data.get(at..at + 2 + len)?;
    Some(Segment {
        marker: head[1],
        all,
        payload: &all[4..],
    })
}

/// Past the fill bytes that may come before a marker.
fn past_fill(data: &[u8], mut at: usize) -> usize {
    while data.get(at) == Some(&0xFF) && data.get(at + 1) == Some(&0xFF) {
        at += 1;
    }
    at
}

/// Copies the picture from its first scan at `at` to its end, without the application segments
/// and comments between scans. A picture cut short is copied as far as it goes; one with a
/// segment that does not read ends before that segment.
fn scans_into(out: &mut Vec<u8>, data: &[u8], mut at: usize) {
    let mut from = at;
    while let Some(found) = data[at..].iter().position(|&byte| byte == 0xFF) {
        at = past_fill(data, at + found);
        let Some(&marker) = data.get(at + 1) else {
            break;
        };
        if marker == 0x00 || alone(marker) {
            at += 2;
            continue;
        }
        if marker == EOI {
            out.extend_from_slice(&data[from..at + 2]);
            return;
        }
        let Some(part) = segment(data, at) else {
            // The file ends inside this segment, or the segment gives no length to go by.
            let unread = data
                .get(at + 2..at + 4)
                .is_some_and(|len| len < &[0, 2][..]);
            let end = if drawn(marker) && !unread {
                data.len()
            } else {
                at
            };
            out.extend_from_slice(&data[from..end]);
            return;
        };
        if !drawn(part.marker) {
            out.extend_from_slice(&data[from..at]);
            from = at + part.all.len();
        }
        at += part.all.len();
    }
    out.extend_from_slice(&data[from..]);
}

pub(crate) fn strip(data: &[u8]) -> Option<Vec<u8>> {
    if data.get(..2) != Some(&[0xFF, SOI]) {
        return None;
    }
    let mut header: Vec<Cow<[u8]>> = Vec::new();
    let mut after_jfif = 0;
    let mut turned = None;
    let mut exif_read = false;
    let mut at = 2;
    let scans = loop {
        at = past_fill(data, at);
        let marker = match data.get(at..at.checked_add(2)?)? {
            [0xFF, marker] => *marker,
            _ => return None,
        };
        if alone(marker) {
            at += 2;
            continue;
        }
        match marker {
            EOI => return None,
            SOS => {
                // The picture starts here: a first scan whose header does not read is none.
                segment(data, at)?;
                break at;
            }
            _ => {}
        }
        let part = segment(data, at)?;
        at += part.all.len();
        if part.marker == APP1 && part.payload.starts_with(exif::PREFIX) && !exif_read {
            exif_read = true;
            turned = exif::turned(part.payload);
        }
        if stays(part.marker, part.payload) {
            if part.marker == APP0 && after_jfif == header.len() {
                after_jfif += 1;
            }
            header.push(kept(&part));
        }
    };
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&[0xFF, SOI]);
    for part in &header[..after_jfif] {
        out.extend_from_slice(part);
    }
    if let Some(turned) = turned {
        let len = (2 + exif::PREFIX.len() + turned.len()) as u16;
        out.extend_from_slice(&[0xFF, APP1]);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(exif::PREFIX);
        out.extend_from_slice(&turned);
    }
    for part in &header[after_jfif..] {
        out.extend_from_slice(part);
    }
    scans_into(&mut out, data, scans);
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::exif::tests::camera;

    pub(crate) fn part(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, marker];
        out.extend(((payload.len() + 2) as u16).to_be_bytes());
        out.extend(payload);
        out
    }

    fn exif(turn: u16) -> Vec<u8> {
        let mut payload = exif::PREFIX.to_vec();
        payload.extend(camera(turn, true));
        part(APP1, &payload)
    }

    const JFIF: &[u8] = b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0";
    const ICC: &[u8] = b"ICC_PROFILE\0\x01\x01profile bytes";
    const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>Owner Name</x:xmpmeta>";
    const SCAN: &[u8] =
        b"\xFF\xDA\0\x08\x01\x01\0\0\x3F\0\x12\x34\xFF\0\x56\xFF\xD0\x78\xFF\xFF\xD1\x9A";

    /// A picture as a phone writes it, turned `turn`.
    pub(crate) fn photo(turn: u16) -> Vec<u8> {
        [
            vec![0xFF, SOI],
            part(APP0, JFIF),
            exif(turn),
            part(APP1, XMP),
            part(APP2, ICC),
            part(APP2, b"MPF\0second picture"),
            part(0xED, b"Photoshop 3.0\08BIM caption"),
            part(APP14, b"Adobe\0\x64\0\0\0\0\x01"),
            part(COM, b"made by hand"),
            part(0xDB, &[0; 65]),
            part(0xC0, &[8, 0, 1, 0, 1, 1, 1, 0x11, 0]),
            part(0xC4, &[0; 20]),
            SCAN.to_vec(),
            vec![0xFF, EOI],
            b"motion photo video".to_vec(),
        ]
        .concat()
    }

    fn holds(data: &[u8], word: &[u8]) -> bool {
        data.windows(word.len()).any(|w| w == word)
    }

    #[test]
    fn details_go_and_the_picture_stays() {
        let clean = strip(&photo(1)).unwrap();
        let expected = [
            vec![0xFF, SOI],
            part(APP0, JFIF),
            part(APP2, ICC),
            part(APP14, b"Adobe\0\x64\0\0\0\0\x01"),
            part(0xDB, &[0; 65]),
            part(0xC0, &[8, 0, 1, 0, 1, 1, 1, 0x11, 0]),
            part(0xC4, &[0; 20]),
            SCAN.to_vec(),
            vec![0xFF, EOI],
        ]
        .concat();
        assert_eq!(clean, expected);
        for word in [
            &b"Secret"[..],
            b"GPS",
            b"Owner",
            b"MPF",
            b"8BIM",
            b"hand",
            b"motion",
        ] {
            assert!(!holds(&clean, word));
        }
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn a_turned_picture_keeps_its_turn_after_the_jfif_header() {
        let clean = strip(&photo(6)).unwrap();
        let mut kept = exif::PREFIX.to_vec();
        kept.extend(exif::turned(&camera(6, true)).unwrap());
        let start = [vec![0xFF, SOI], part(APP0, JFIF), part(APP1, &kept)].concat();
        assert!(clean.starts_with(&start));
        assert!(!holds(&clean, b"Secret") && !holds(&clean, b"GPS"));
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn segments_between_scans_are_judged_too() {
        let data = [
            vec![0xFF, SOI],
            part(0xC2, &[8, 0, 1, 0, 1, 1, 1, 0x11, 0]),
            SCAN.to_vec(),
            part(COM, b"between scans"),
            part(0xC4, &[1; 20]),
            exif(3),
            SCAN.to_vec(),
            vec![0xFF, EOI],
        ]
        .concat();
        let expected = [
            vec![0xFF, SOI],
            part(0xC2, &[8, 0, 1, 0, 1, 1, 1, 0x11, 0]),
            SCAN.to_vec(),
            part(0xC4, &[1; 20]),
            SCAN.to_vec(),
            vec![0xFF, EOI],
        ]
        .concat();
        assert_eq!(strip(&data).unwrap(), expected);
    }

    #[test]
    fn thumbnails_go_with_the_details() {
        let thumbnail = [&JFIF[..12], &[1, 1, 0xAA, 0xBB, 0xCC][..]].concat();
        let data = [
            vec![0xFF, SOI],
            part(APP0, &thumbnail),
            part(APP0, b"JFXX\0\x13thumbnail of the uncropped shot"),
            part(0xDB, &[0; 65]),
            SCAN.to_vec(),
            part(APP0, &thumbnail),
            SCAN.to_vec(),
            vec![0xFF, EOI],
        ]
        .concat();
        let expected = [
            vec![0xFF, SOI],
            part(APP0, JFIF),
            part(0xDB, &[0; 65]),
            SCAN.to_vec(),
            SCAN.to_vec(),
            vec![0xFF, EOI],
        ]
        .concat();
        let clean = strip(&data).unwrap();
        assert_eq!(clean, expected);
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn a_segment_between_scans_that_does_not_read_ends_the_picture() {
        let start = [vec![0xFF, SOI], SCAN.to_vec()].concat();
        let rest = [part(COM, b"Owner Name"), SCAN.to_vec(), vec![0xFF, EOI]].concat();
        // A table with no length to go by: what follows it cannot be told apart.
        let unread = [start.clone(), b"\xFF\xC4\0\x01".to_vec(), rest.clone()].concat();
        assert_eq!(strip(&unread).unwrap(), start);
        // A table the file ends in is the picture cut short.
        let cut = [start.clone(), b"\xFF\xC4\0\x40half a table".to_vec()].concat();
        assert_eq!(strip(&cut).unwrap(), cut);
        let comment = [start.clone(), b"\xFF\xFE\0\x01".to_vec(), rest].concat();
        assert_eq!(strip(&comment).unwrap(), start);
        // The first scan itself does not read: there is no picture to keep.
        let none = [vec![0xFF, SOI], b"\xFF\xDA\0\x01".to_vec(), SCAN.to_vec()].concat();
        assert_eq!(strip(&none), None);
    }

    #[test]
    fn a_picture_cut_short_is_kept_as_far_as_it_goes() {
        let whole = photo(1);
        let end = whole.len() - b"motion photo video".len() - 2;
        let clean = strip(&whole[..end]).unwrap();
        assert!(clean.ends_with(&SCAN[4..]));
        assert!(!holds(&clean, b"Secret"));
        let mut cut = [vec![0xFF, SOI], SCAN.to_vec()].concat();
        cut.extend(b"\xFF\xFE\x00\x40half a comment");
        assert_eq!(
            strip(&cut).unwrap(),
            [vec![0xFF, SOI], SCAN.to_vec()].concat()
        );
    }

    #[test]
    fn a_file_without_a_readable_header_is_refused() {
        assert_eq!(strip(b"\xFF\xD8\xFF\xD9"), None);
        assert_eq!(strip(b"\xFF\xD8\xFF\xE1\xFF\xFFtoo short"), None);
        assert_eq!(strip(b"\xFF\xD8\xFF\xE1\x00\x01"), None);
        assert_eq!(strip(b"\xFF\xD8\x00\x00"), None);
        assert_eq!(strip(&[vec![0xFF, SOI], part(APP0, JFIF)].concat()), None);
    }
}
