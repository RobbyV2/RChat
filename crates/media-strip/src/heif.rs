//! HEIF, HEIC and AVIF: the items of the `meta` box. An item of details leaves the lists that
//! name and place it and its bytes turn to zeros; every box and every other byte keeps its
//! place, so no offset in the file changes. A property the item was given stays listed for it.
//! A `uuid` box beside the `meta` box, where an editor or a camera writes its own details,
//! turns into free space the same way, and so do the `udta` and `meta` boxes of a picture
//! sequence's `moov` box and of its tracks.

use crate::boxes::{Span, boxed, spans, uint};
use std::collections::HashSet;
use std::ops::Range;

/// The brands of still pictures and picture sequences.
const BRANDS: [&[u8; 4]; 12] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"hevm", b"hevs", b"mif1", b"msf1",
    b"avif", b"avis",
];

/// Whether the file that starts with `head` says it is one of these pictures.
pub(crate) fn is_picture(head: &[u8]) -> bool {
    if head.get(4..8) != Some(b"ftyp") {
        return false;
    }
    let size = uint(head, 0, 4).map_or(0, |size| size as usize);
    let brands = head.get(8..size.min(head.len())).unwrap_or_default();
    // The major brand, its version, then the compatible brands.
    let (brands, _) = brands.as_chunks::<4>();
    brands
        .iter()
        .enumerate()
        .any(|(at, brand)| at != 1 && BRANDS.contains(&brand))
}

/// What leaves the file: the ids of the items of details, and where their bytes and the bytes of
/// the items that stay are, in the file and in the `idat` box.
#[derive(Default)]
struct Gone {
    items: HashSet<u32>,
    file: Vec<Range<usize>>,
    idat: Vec<Range<usize>>,
    kept_file: Vec<Range<usize>>,
    kept_idat: Vec<Range<usize>>,
}

/// The entries of an `iinf` box.
fn entries(data: &[u8], iinf: &Span) -> Option<Vec<Span>> {
    let count_size = match *data.get(iinf.body)? {
        0 => 2,
        _ => 4,
    };
    spans(data, iinf.body + 4 + count_size, iinf.end)
}

/// The id of the item an `infe` entry names, when it is an item of details. Entries of the
/// first two versions name no kind and stay.
fn detail(data: &[u8], infe: &Span) -> Option<Option<u32>> {
    let id_size = match *data.get(infe.body)? {
        2 => 2,
        3 => 4,
        _ => return Some(None),
    };
    let id = uint(data, infe.body + 4, id_size)? as u32;
    let kind_at = infe.body + 4 + id_size + 2;
    let kind = data.get(kind_at..kind_at + 4)?;
    Some(matches!(kind, b"Exif" | b"mime").then_some(id))
}

fn iinf(data: &[u8], part: &Span) -> Option<Vec<u8>> {
    let wide = *data.get(part.body)? != 0;
    let mut kept = Vec::new();
    let mut count = 0u32;
    for entry in entries(data, part)? {
        if &entry.kind == b"infe" && detail(data, &entry)?.is_some() {
            continue;
        }
        kept.extend_from_slice(&data[entry.start..entry.end]);
        count += 1;
    }
    let mut body = data.get(part.body..part.body + 4)?.to_vec();
    match wide {
        true => body.extend_from_slice(&count.to_be_bytes()),
        false => body.extend_from_slice(&u16::try_from(count).ok()?.to_be_bytes()),
    }
    body.extend_from_slice(&kept);
    Some(body)
}

fn iloc(data: &[u8], part: &Span, gone: &mut Gone) -> Option<Vec<u8>> {
    let version = *data.get(part.body)?;
    let sizes = uint(data, part.body + 4, 2)? as usize;
    let (offset_size, length_size) = (sizes >> 12, (sizes >> 8) & 15);
    let base_size = (sizes >> 4) & 15;
    let index_size = match version {
        0 => 0,
        _ => sizes & 15,
    };
    let known = [offset_size, length_size, base_size, index_size]
        .iter()
        .all(|size| matches!(size, 0 | 4 | 8));
    if version > 2 || !known {
        return None;
    }
    let (count_size, id_size) = match version {
        2 => (4, 4),
        _ => (2, 2),
    };
    let count = uint(data, part.body + 6, count_size)?;
    let mut at = part.body + 6 + count_size;
    let mut kept = Vec::new();
    let mut kept_count = 0u32;
    let mut runs = 0usize;
    for _ in 0..count {
        let start = at;
        let id = uint(data, at, id_size)? as u32;
        at += id_size;
        let method = match version {
            0 => 0,
            _ => {
                at += 2;
                uint(data, at - 2, 2)? & 15
            }
        };
        let elsewhere = uint(data, at, 2)? != 0;
        let base = usize::try_from(uint(data, at + 2, base_size)?).ok()?;
        let extents = usize::try_from(uint(data, at + 2 + base_size, 2)?).ok()?;
        at += 4 + base_size;
        // Every run of bytes is written out in the list: a list that names more of them than
        // it has room for, or runs of no size, does not read.
        let each = index_size + offset_size + length_size;
        let listed = extents.checked_mul(each)?;
        if (each == 0 && extents > 1) || at.checked_add(listed)? > part.end {
            return None;
        }
        runs += extents;
        if runs > MOST_KEPT_RUNS {
            return None;
        }
        let mut ranges = Vec::with_capacity(extents);
        for _ in 0..extents {
            at += index_size;
            let offset = usize::try_from(uint(data, at, offset_size)?).ok()?;
            let length = usize::try_from(uint(data, at + offset_size, length_size)?).ok()?;
            at += offset_size + length_size;
            let from = base.checked_add(offset)?;
            ranges.push(match length {
                // No length: the item is all of what it points into.
                0 => 0..usize::MAX,
                length => from..from.checked_add(length)?,
            });
        }
        if at > part.end {
            return None;
        }
        if !gone.items.contains(&id) {
            kept.extend_from_slice(&data[start..at]);
            kept_count += 1;
            match (method, elsewhere) {
                (0, false) => gone.kept_file.extend(ranges),
                (1, _) => gone.kept_idat.extend(ranges),
                _ => {}
            }
            continue;
        }
        if elsewhere || ranges.is_empty() || ranges.iter().any(|range| range.end == usize::MAX) {
            return None;
        }
        match method {
            0 => gone.file.extend(ranges),
            1 => gone.idat.extend(ranges),
            _ => return None,
        }
    }
    let mut body = data.get(part.body..part.body + 6)?.to_vec();
    match count_size {
        4 => body.extend_from_slice(&kept_count.to_be_bytes()),
        _ => body.extend_from_slice(&u16::try_from(kept_count).ok()?.to_be_bytes()),
    }
    body.extend_from_slice(&kept);
    Some(body)
}

fn iref(data: &[u8], part: &Span, gone: &Gone) -> Option<Vec<u8>> {
    let id_size = match *data.get(part.body)? {
        0 => 2,
        _ => 4,
    };
    let mut body = data.get(part.body..part.body + 4)?.to_vec();
    for reference in spans(data, part.body + 4, part.end)? {
        let from = uint(data, reference.body, id_size)? as u32;
        let count = uint(data, reference.body + id_size, 2)? as usize;
        let ids = reference.body + id_size + 2;
        if ids + count * id_size > reference.end {
            return None;
        }
        if gone.items.contains(&from) {
            continue;
        }
        let mut to = Vec::new();
        for at in (0..count).map(|i| ids + i * id_size) {
            if !gone.items.contains(&(uint(data, at, id_size)? as u32)) {
                to.extend_from_slice(&data[at..at + id_size]);
            }
        }
        if to.is_empty() {
            continue;
        }
        let mut inner = data[reference.body..reference.body + id_size].to_vec();
        inner.extend_from_slice(&((to.len() / id_size) as u16).to_be_bytes());
        inner.extend_from_slice(&to);
        body.extend_from_slice(&boxed(&reference.kind, &inner)?);
    }
    Some(body)
}

/// Writes `body` as the box `part` was, with a `free` box after it for the room it gave up.
fn replace(out: &mut [u8], part: &Span, body: &[u8]) -> Option<()> {
    let made = boxed(&part.kind, body)?;
    let room = &mut out[part.start..part.end];
    let spare = room.len().checked_sub(made.len())?;
    room[..made.len()].copy_from_slice(&made);
    match spare {
        0 => {}
        1..=7 => return None,
        spare => {
            let free = &mut room[made.len()..];
            free.fill(0);
            free[..4].copy_from_slice(&u32::try_from(spare).ok()?.to_be_bytes());
            free[4..8].copy_from_slice(b"free");
        }
    }
    Some(())
}

/// Turns the box `part` into free space of its size.
fn freed(out: &mut [u8], part: &Span) {
    out[part.start + 4..part.start + 8].copy_from_slice(b"free");
    out[part.body..part.end].fill(0);
}

/// The most items of details, and the most runs of their bytes, a file is read with: a camera
/// or an editor writes a few.
const MOST_DETAILS: usize = 256;
const MOST_RUNS: usize = 4096;
/// The most runs of bytes the items of a file are read with, the picture's among them: a
/// picture cut into tiles has some hundreds.
const MOST_KEPT_RUNS: usize = 65_536;

/// Ranges in the order of their starts, each with how far the ranges up to it reach, so one
/// search tells whether a range meets any of them.
struct Ordered {
    starts: Vec<usize>,
    reach: Vec<usize>,
}

impl Ordered {
    fn of(mut ranges: Vec<Range<usize>>) -> Ordered {
        ranges.sort_unstable_by_key(|range| range.start);
        let mut far = 0;
        let reach = ranges
            .iter()
            .map(|range| {
                far = far.max(range.end);
                far
            })
            .collect();
        Ordered {
            starts: ranges.iter().map(|range| range.start).collect(),
            reach,
        }
    }

    /// Whether `range` shares a byte with one of the ranges.
    fn meets(&self, range: &Range<usize>) -> bool {
        let before = self.starts.partition_point(|&start| start < range.end);
        before > 0 && self.reach[before - 1] > range.start
    }

    /// Whether one of the ranges, none of which overlap, holds all of `range`.
    fn holds(&self, range: &Range<usize>) -> bool {
        let before = self.starts.partition_point(|&start| start <= range.start);
        before > 0 && range.end <= self.reach[before - 1]
    }
}

pub(crate) fn strip(data: &[u8]) -> Option<Vec<u8>> {
    let top = spans(data, 0, data.len())?;
    let mut out = data.to_vec();
    for part in &top {
        match &part.kind {
            b"uuid" => freed(&mut out, part),
            b"moov" => {
                for inner in spans(data, part.body, part.end)? {
                    match &inner.kind {
                        b"udta" | b"meta" => freed(&mut out, &inner),
                        b"trak" => {
                            for of_track in spans(data, inner.body, inner.end)? {
                                if matches!(&of_track.kind, b"udta" | b"meta") {
                                    freed(&mut out, &of_track);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let Some(meta) = top.iter().find(|part| &part.kind == b"meta") else {
        return Some(out);
    };
    let parts = spans(data, meta.body.checked_add(4)?, meta.end)?;
    let mut gone = Gone::default();
    for part in parts.iter().filter(|part| &part.kind == b"iinf") {
        for entry in entries(data, part)? {
            if &entry.kind == b"infe" {
                gone.items.extend(detail(data, &entry)?);
            }
        }
    }
    if gone.items.is_empty() {
        return Some(out);
    }
    if gone.items.len() > MOST_DETAILS {
        return None;
    }
    // The locations first: they say which bytes go, wherever the other lists are.
    for part in parts.iter().filter(|part| &part.kind == b"iloc") {
        let body = iloc(data, part, &mut gone)?;
        replace(&mut out, part, &body)?;
    }
    if gone.file.len() + gone.idat.len() > MOST_RUNS {
        return None;
    }
    // The details of a file are apart from each other: runs that add up to more than the file
    // name the same bytes again and again.
    let going = gone
        .file
        .iter()
        .chain(&gone.idat)
        .fold(0usize, |sum, run| sum.saturating_add(run.len()));
    if going > data.len() {
        return None;
    }
    for part in &parts {
        let body = match &part.kind {
            b"iinf" => iinf(data, part)?,
            b"iref" => iref(data, part, &gone)?,
            _ => continue,
        };
        replace(&mut out, part, &body)?;
    }
    let idat = parts.iter().find(|part| &part.kind == b"idat");
    let kept_idat = Ordered::of(std::mem::take(&mut gone.kept_idat));
    for range in &gone.idat {
        let idat = idat?;
        if kept_idat.meets(range) {
            return None;
        }
        let end = idat
            .body
            .checked_add(range.end)
            .filter(|&end| end <= idat.end)?;
        out[idat.body + range.start..end].fill(0);
    }
    // Where the bytes of items are: the `mdat` boxes of the file and the `idat` box.
    let stores = top
        .iter()
        .filter(|part| &part.kind == b"mdat")
        .chain(idat)
        .map(|part| part.body..part.end)
        .collect();
    let stores = Ordered::of(stores);
    let kept_file = Ordered::of(std::mem::take(&mut gone.kept_file));
    for range in &gone.file {
        if !stores.holds(range) || kept_file.meets(range) {
            return None;
        }
        out[range.clone()].fill(0);
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn full(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
        boxed(kind, &[&[version, 0, 0, 0][..], body].concat()).unwrap()
    }

    fn infe(id: u16, kind: &[u8; 4]) -> Vec<u8> {
        let mut body = id.to_be_bytes().to_vec();
        body.extend([0, 0]);
        body.extend(kind);
        body.extend(b"\0");
        full(b"infe", 2, &body)
    }

    /// One `iloc` entry of version 1: an item with one extent.
    fn located(id: u16, method: u16, offset: u32, length: u32) -> Vec<u8> {
        let mut out = id.to_be_bytes().to_vec();
        out.extend(method.to_be_bytes());
        out.extend([0, 0]);
        out.extend(1u16.to_be_bytes());
        out.extend(offset.to_be_bytes());
        out.extend(length.to_be_bytes());
        out
    }

    fn reference(kind: &[u8; 4], from: u16, to: &[u16]) -> Vec<u8> {
        let mut body = from.to_be_bytes().to_vec();
        body.extend((to.len() as u16).to_be_bytes());
        for id in to {
            body.extend(id.to_be_bytes());
        }
        boxed(kind, &body).unwrap()
    }

    const FTYP: &[u8] = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic";
    const PIXELS: &[u8] = b"coded picture bytes";
    const EXIF: &[u8] = b"\0\0\0\0MM\0*GPS 59.3293 SecretCam";
    const XMP: &[u8] = b"<x:xmpmeta>Owner Name</x:xmpmeta>";

    /// A picture (item 1) with an EXIF item (2) in the file and an XMP item (3), in the `idat`
    /// box when `inside`.
    pub(crate) fn photo(inside: bool) -> Vec<u8> {
        let build = |pixels_at: u32, exif_at: u32, xmp_at: u32| {
            let iinf = full(
                b"iinf",
                0,
                &[
                    3u16.to_be_bytes().to_vec(),
                    infe(1, b"hvc1"),
                    infe(2, b"Exif"),
                    infe(3, b"mime"),
                ]
                .concat(),
            );
            let iloc = full(
                b"iloc",
                1,
                &[
                    vec![0x44, 0x00],
                    3u16.to_be_bytes().to_vec(),
                    located(1, 0, pixels_at, PIXELS.len() as u32),
                    located(2, 0, exif_at, EXIF.len() as u32),
                    located(3, u16::from(inside), xmp_at, XMP.len() as u32),
                ]
                .concat(),
            );
            let iref = full(
                b"iref",
                0,
                &[
                    reference(b"cdsc", 2, &[1]),
                    reference(b"cdsc", 3, &[1]),
                    reference(b"thmb", 1, &[1]),
                ]
                .concat(),
            );
            let ipma = full(
                b"ipma",
                0,
                &[
                    2u32.to_be_bytes().to_vec(),
                    vec![0, 1, 1, 0x81],
                    vec![0, 3, 1, 0x02],
                ]
                .concat(),
            );
            let iprp = boxed(
                b"iprp",
                &[boxed(b"ipco", b"\0\0\0\x09irot\x01").unwrap(), ipma].concat(),
            )
            .unwrap();
            let pitm = full(b"pitm", 0, &1u16.to_be_bytes());
            let idat = boxed(b"idat", if inside { XMP } else { b"" }).unwrap();
            let meta = full(b"meta", 0, &[pitm, iloc, iinf, iref, iprp, idat].concat());
            let stored = [PIXELS, EXIF, if inside { b"" } else { XMP }].concat();
            (meta, boxed(b"mdat", &stored).unwrap())
        };
        let (meta, _) = build(0, 0, 0);
        let pixels_at = (FTYP.len() + meta.len() + 8) as u32;
        let exif_at = pixels_at + PIXELS.len() as u32;
        let xmp_at = if inside {
            0
        } else {
            exif_at + EXIF.len() as u32
        };
        let (meta, mdat) = build(pixels_at, exif_at, xmp_at);
        [FTYP, &meta, &mdat].concat()
    }

    fn holds(data: &[u8], word: &[u8]) -> bool {
        data.windows(word.len()).any(|w| w == word)
    }

    fn kinds(data: &[u8], at: usize, end: usize) -> Vec<String> {
        spans(data, at, end)
            .unwrap()
            .iter()
            .map(|s| String::from_utf8_lossy(&s.kind).into_owned())
            .collect()
    }

    #[test]
    fn the_brand_says_whether_it_is_a_picture() {
        assert!(is_picture(FTYP));
        assert!(is_picture(b"\0\0\0\x1Cftypavif\0\0\0\0avifmif1miaf"));
        assert!(is_picture(b"\0\0\0\x18ftypisom\0\0\0\0isomavif"));
        assert!(!is_picture(b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom"));
        assert!(!is_picture(b"\0\0\0\x18ftypisomheicisommp42"));
        assert!(!is_picture(b"\0\0\0\x18moov"));
        assert!(!is_picture(b""));
    }

    #[test]
    fn items_of_details_go_and_nothing_moves() {
        for inside in [false, true] {
            let data = photo(inside);
            let clean = strip(&data).unwrap();
            assert_eq!(clean.len(), data.len());
            for word in [&b"GPS"[..], b"Secret", b"Owner", b"Exif", b"mime"] {
                assert!(holds(&data, word) && !holds(&clean, word), "{inside}");
            }
            let pixels = data
                .windows(PIXELS.len())
                .position(|w| w == PIXELS)
                .unwrap();
            assert_eq!(&clean[pixels..pixels + PIXELS.len()], PIXELS);
            let top = spans(&clean, 0, clean.len()).unwrap();
            let meta = &top[1];
            assert_eq!(
                kinds(&clean, meta.body + 4, meta.end),
                [
                    "pitm", "iloc", "free", "iinf", "free", "iref", "free", "iprp", "idat"
                ]
            );
            let before = spans(&data, meta.body + 4, meta.end).unwrap();
            let after = spans(&clean, meta.body + 4, meta.end).unwrap();
            for part in &before {
                assert!(
                    after
                        .iter()
                        .any(|a| a.kind == part.kind && a.start == part.start)
                );
            }
            let part = |kind: &[u8; 4]| after.iter().find(|a| &a.kind == kind).unwrap();
            let iinf = part(b"iinf");
            assert_eq!(uint(&clean, iinf.body + 4, 2), Some(1));
            assert_eq!(kinds(&clean, iinf.body + 6, iinf.end), ["infe"]);
            let iloc = part(b"iloc");
            assert_eq!(uint(&clean, iloc.body + 6, 2), Some(1));
            assert_eq!(uint(&clean, iloc.body + 8, 2), Some(1));
            let iref = part(b"iref");
            assert_eq!(kinds(&clean, iref.body + 4, iref.end), ["thmb"]);
            assert_eq!(strip(&clean).unwrap(), clean);
        }
    }

    #[test]
    fn a_box_of_private_details_turns_into_free_space() {
        let private = boxed(b"uuid", b"0123456789abcdef<x:xmpmeta>Owner Name").unwrap();
        let mdat = boxed(b"mdat", PIXELS).unwrap();
        let data = [FTYP, &private, &mdat].concat();
        let clean = strip(&data).unwrap();
        assert_eq!(clean.len(), data.len());
        assert!(!holds(&clean, b"Owner") && !holds(&clean, b"uuid"));
        assert_eq!(kinds(&clean, 0, clean.len()), ["ftyp", "free", "mdat"]);
        assert_eq!(clean[data.len() - mdat.len()..], mdat);
        assert_eq!(strip(&clean).unwrap(), clean);
    }

    #[test]
    fn the_details_of_a_picture_sequence_turn_into_free_space() {
        let track = boxed(
            b"trak",
            &[
                boxed(b"tkhd", &[0; 12]).unwrap(),
                boxed(b"udta", b"track name Owner Name").unwrap(),
                boxed(b"meta", b"\0\0\0\0track details SecretCam").unwrap(),
                boxed(b"mdia", b"coded frames").unwrap(),
            ]
            .concat(),
        )
        .unwrap();
        let moov = boxed(
            b"moov",
            &[
                boxed(b"mvhd", &[0; 12]).unwrap(),
                boxed(b"udta", b"\xA9xyz+59.3293+018.0686/").unwrap(),
                boxed(b"meta", b"\0\0\0\0movie details Owner Name").unwrap(),
                track,
            ]
            .concat(),
        )
        .unwrap();
        let data = [
            &b"\0\0\0\x18ftypmsf1\0\0\0\0msf1hevc"[..],
            &moov,
            &boxed(b"mdat", PIXELS).unwrap(),
        ]
        .concat();
        let clean = strip(&data).unwrap();
        assert_eq!(clean.len(), data.len());
        for word in [&b"Owner"[..], b"Secret", b"59.3293", b"udta"] {
            assert!(holds(&data, word) && !holds(&clean, word));
        }
        assert!(holds(&clean, b"coded frames") && holds(&clean, PIXELS));
        let top = spans(&clean, 0, clean.len()).unwrap();
        assert_eq!(
            kinds(&clean, top[1].body, top[1].end),
            ["mvhd", "free", "free", "trak"]
        );
        let track = &spans(&clean, top[1].body, top[1].end).unwrap()[3];
        assert_eq!(
            kinds(&clean, track.body, track.end),
            ["tkhd", "free", "free", "mdia"]
        );
        assert_eq!(strip(&clean).unwrap(), clean);
        // A box of the sequence whose size does not read: nothing in it can be told apart.
        let cut = [&data[..32], &[0xFF; 4][..], &data[36..]].concat();
        assert_eq!(strip(&cut), None);
    }

    #[test]
    fn a_list_that_names_runs_it_has_no_room_for_is_refused() {
        let iinf = full(
            b"iinf",
            0,
            &[1u16.to_be_bytes().to_vec(), infe(2, b"Exif")].concat(),
        );
        // One item with 65535 runs of no size: nothing in the list writes them out.
        let sizeless = [
            vec![0x00, 0x00],
            1u16.to_be_bytes().to_vec(),
            2u16.to_be_bytes().to_vec(),
            vec![0, 0, 0, 0],
            u16::MAX.to_be_bytes().to_vec(),
        ]
        .concat();
        // One item that says it has more runs than the list holds.
        let short = [
            vec![0x44, 0x00],
            1u16.to_be_bytes().to_vec(),
            2u16.to_be_bytes().to_vec(),
            vec![0, 0, 0, 0],
            9u16.to_be_bytes().to_vec(),
            vec![0; 8],
        ]
        .concat();
        for body in [sizeless, short] {
            let meta = full(
                b"meta",
                0,
                &[iinf.clone(), full(b"iloc", 1, &body)].concat(),
            );
            let data = [FTYP, &meta, &boxed(b"mdat", PIXELS).unwrap()[..]].concat();
            assert_eq!(strip(&data), None);
        }
    }

    #[test]
    fn details_that_name_the_same_bytes_many_times_are_refused() {
        let data = photo(false);
        let exif_len = (EXIF.len() as u32).to_be_bytes();
        let at = data
            .windows(4)
            .rposition(|w| w == exif_len)
            .expect("the length of the EXIF item");
        // The EXIF item now claims a run as long as the whole file.
        let mut wide = data.clone();
        wide[at..at + 4].copy_from_slice(&(data.len() as u32 + 1).to_be_bytes());
        assert_eq!(strip(&wide), None);
    }

    #[test]
    fn a_picture_without_details_stays_as_it_is() {
        let plain = strip(&photo(false)).unwrap();
        assert_eq!(strip(&plain).unwrap(), plain);
        let bare = [FTYP, &boxed(b"mdat", PIXELS).unwrap()[..]].concat();
        assert_eq!(strip(&bare).unwrap(), bare);
    }

    #[test]
    fn details_that_share_bytes_with_the_picture_are_refused() {
        let data = photo(false);
        let exif_at = data.windows(EXIF.len()).position(|w| w == EXIF).unwrap() as u32;
        let at = data
            .windows(4)
            .position(|w| w == exif_at.to_be_bytes())
            .unwrap();
        let mut shared = data.clone();
        shared[at..at + 4].copy_from_slice(&(exif_at - 4).to_be_bytes());
        assert_eq!(strip(&shared), None);
        let mut outside = data.clone();
        outside[at..at + 4].copy_from_slice(&4u32.to_be_bytes());
        assert_eq!(strip(&outside), None);
        assert_eq!(strip(&data[..data.len() - 3]), None);
    }
}
