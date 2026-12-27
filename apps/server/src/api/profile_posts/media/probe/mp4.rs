//! Self-contained, non-fragmented ISO base media files.

use std::ops::Range;

use super::{MAX_MS, MAX_SAMPLES, MAX_TRACKS, Metadata, dimensions};

fn uint(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn long(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

struct Atom<'a> {
    name: &'a [u8],
    body: &'a [u8],
    start: usize,
}

struct Boxes<'a>(Vec<Atom<'a>>);

impl<'a> Boxes<'a> {
    // Only descend into specific containers, each at a fixed depth. Never
    // scan the contents of mdat for strings that look like box names.
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        let mut atoms = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            if atoms.len() == 1024 {
                return None;
            }
            let name = rest.get(4..8)?;
            let (size, header) = match uint(rest, 0)? {
                0 if name == b"mdat" => (rest.len(), 8),
                1 => (usize::try_from(long(rest, 8)?).ok()?, 16),
                size => (size as usize, 8),
            };
            let (atom, tail) = rest.split_at_checked(size)?;
            let body = atom.get(header..)?;
            let start = bytes.len() - rest.len() + header;
            atoms.push(Atom { name, body, start });
            rest = tail;
        }
        Some(Self(atoms))
    }

    fn all(&self, name: &'static [u8; 4]) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.0
            .iter()
            .filter(move |a| a.name == name)
            .map(|a| a.body)
    }

    fn one(&self, name: &'static [u8; 4]) -> Option<&'a [u8]> {
        let mut found = self.all(name);
        let body = found.next()?;
        found.next().is_none().then_some(body)
    }

    fn children(&self, name: &'static [u8; 4]) -> Option<Self> {
        Self::parse(self.one(name)?)
    }
}

// mvhd and mdhd share their version-dependent time fields.
fn timing(bytes: &[u8], minimum: usize) -> Option<(u64, u64)> {
    let (scale, ticks) = match *bytes.first()? {
        0 if bytes.len() >= minimum => {
            let ticks = uint(bytes, 16)?;
            if ticks == u32::MAX {
                return None;
            }
            (uint(bytes, 12)?, u64::from(ticks))
        }
        1 if bytes.len() >= minimum + 12 => (uint(bytes, 20)?, long(bytes, 24)?),
        _ => return None,
    };
    (scale != 0 && ticks != 0 && ticks != u64::MAX).then_some((u64::from(scale), ticks))
}

fn records(bytes: &[u8], width: usize) -> Option<&[u8]> {
    let count = uint(bytes, 4)? as usize;
    let data = bytes.get(8..)?;
    (uint(bytes, 0)? == 0 && count > 0 && data.len() == width.checked_mul(count)?).then_some(data)
}

// Check every chunk against actual file offsets. The sample count limits
// all three loops, including the case of a constant sample size.
fn samples(stbl: &Boxes<'_>, media: &[Range<usize>], ticks: u64, budget: &mut usize) -> Option<()> {
    let sizes = stbl.one(b"stsz")?;
    let fixed = uint(sizes, 4)? as usize;
    let total = uint(sizes, 8)? as usize;
    *budget = budget.checked_sub(total)?;
    if total == 0
        || uint(sizes, 0)? != 0
        || sizes.len() != 12 + if fixed == 0 { 4 * total } else { 0 }
    {
        return None;
    }

    let mut remaining = total;
    let mut duration = 0u64;
    for pair in records(stbl.one(b"stts")?, 8)?.as_chunks::<8>().0 {
        let count = uint(pair, 0)?;
        if count == 0 {
            return None;
        }
        remaining = remaining.checked_sub(count as usize)?;
        duration = duration.checked_add(u64::from(count) * u64::from(uint(pair, 4)?))?;
    }
    if remaining != 0 || duration != ticks {
        return None;
    }

    let (offsets, width) = if stbl.all(b"co64").next().is_some() {
        if stbl.all(b"stco").next().is_some() {
            return None;
        }
        (stbl.one(b"co64")?, 8)
    } else {
        (stbl.one(b"stco")?, 4)
    };
    let mut runs = records(stbl.one(b"stsc")?, 12)?
        .as_chunks::<12>()
        .0
        .iter()
        .peekable();
    let mut per_chunk = 0;
    let mut sample = 0usize;
    for (index, chunk) in records(offsets, width)?.chunks_exact(width).enumerate() {
        if let Some(&run) = runs.peek() {
            let first = uint(run, 0)? as usize;
            if first <= index {
                return None;
            }
            if first == index + 1 {
                per_chunk = uint(run, 4)? as usize;
                if uint(run, 8)? != 1 {
                    return None;
                }
                runs.next();
            }
        }
        if per_chunk == 0 || per_chunk > total - sample {
            return None;
        }
        let start = if width == 4 {
            uint(chunk, 0)? as usize
        } else {
            usize::try_from(long(chunk, 0)?).ok()?
        };
        let mut end = start;
        for _ in 0..per_chunk {
            let size = if fixed == 0 {
                uint(sizes, 12 + 4 * sample)? as usize
            } else {
                fixed
            };
            if size == 0 {
                return None;
            }
            end = end.checked_add(size)?;
            sample += 1;
        }
        if !media.iter().any(|m| start >= m.start && end <= m.end) {
            return None;
        }
    }
    (sample == total && runs.next().is_none()).then_some(())
}

fn entry(bytes: &[u8]) -> Option<Atom<'_>> {
    if uint(bytes, 0)? != 0 || uint(bytes, 4)? != 1 {
        return None;
    }
    let mut entries = Boxes::parse(bytes.get(8..)?)?.0;
    if entries.len() != 1 {
        return None;
    }
    entries.pop()
}

fn video(entry: Atom<'_>, header: &[u8]) -> Option<(i64, i64)> {
    let data = entry.body;
    let encoded = uint(data, 24)?;
    dimensions(u64::from(encoded >> 16), u64::from(encoded & 0xffff))?;
    let (name, version, minimum) = match entry.name {
        b"avc1" | b"avc3" => (b"avcC", 1, 7),
        b"hvc1" | b"hev1" => (b"hvcC", 1, 23),
        b"av01" => (b"av1C", 0x81, 4),
        b"vp09" => (b"vpcC", 1, 12),
        _ => return None,
    };
    let config = Boxes::parse(data.get(78..)?)?.one(name)?;
    if config.len() < minimum || config[0] != version {
        return None;
    }
    // tkhd uses 16.16 display dimensions. Phone cameras commonly rotate
    // encoded landscape samples by a quarter turn using the track matrix.
    let matrix = match *header.first()? {
        0 => 40,
        1 => 52,
        _ => return None,
    };
    let (width, height) = dimensions(
        u64::from(uint(header, matrix + 36)? >> 16),
        u64::from(uint(header, matrix + 40)? >> 16),
    )?;
    if uint(header, matrix)? == 0
        && uint(header, matrix + 16)? == 0
        && uint(header, matrix + 4)? != 0
        && uint(header, matrix + 12)? != 0
    {
        Some((height, width))
    } else {
        Some((width, height))
    }
}

pub(super) fn inspect(bytes: &[u8]) -> Option<Metadata> {
    let file = Boxes::parse(bytes)?;
    let brand = file.one(b"ftyp")?;
    if brand.len() < 8
        || !brand.len().is_multiple_of(4)
        || !matches!(
            brand.get(..4)?,
            b"isom"
                | b"iso2"
                | b"iso3"
                | b"iso4"
                | b"iso5"
                | b"iso6"
                | b"iso7"
                | b"iso8"
                | b"iso9"
                | b"mp41"
                | b"mp42"
                | b"avc1"
                | b"M4V "
                | b"M4A "
        )
    {
        return None;
    }
    let media: Vec<_> = file
        .0
        .iter()
        .filter(|a| a.name == b"mdat" && !a.body.is_empty())
        .map(|a| a.start..a.start + a.body.len())
        .collect();
    let movie = file.children(b"moov")?;
    if media.is_empty()
        || media.len() > 16
        || file.all(b"moof").next().is_some()
        || movie.all(b"mvex").next().is_some()
        || !(1..=MAX_TRACKS).contains(&movie.all(b"trak").count())
    {
        return None;
    }
    let (scale, ticks) = timing(movie.one(b"mvhd")?, 100)?;
    let ms = i64::try_from(ticks.checked_mul(1000)? / scale).ok()?;
    let mut budget = MAX_SAMPLES;
    let mut picture = None;
    let mut longest = 0;
    for bytes in movie.all(b"trak") {
        let track = Boxes::parse(bytes)?;
        let stream = track.children(b"mdia")?;
        let handler = stream.one(b"hdlr")?.get(8..12)?;
        let info = stream.children(b"minf")?;
        // Only a single self-contained data reference. Never accept a
        // remote URL, an alias, or a sample description pointing elsewhere.
        let reference = entry(info.children(b"dinf")?.one(b"dref")?)?;
        if reference.name != b"url " || reference.body != [0, 0, 0, 1] {
            return None;
        }
        if matches!(handler, b"meta" | b"tmcd" | b"sbtl" | b"text") {
            continue;
        }
        let header = track.one(b"tkhd")?;
        let length = match *header.first()? {
            0 if header.len() >= 84 => u64::from(uint(header, 20)?),
            1 if header.len() >= 96 => long(header, 28)?,
            _ => return None,
        };
        let (rate, duration) = timing(stream.one(b"mdhd")?, 24)?;
        if length == 0 || duration.checked_mul(1000)? / rate > MAX_MS as u64 {
            return None;
        }
        longest = longest.max(length);
        let stbl = info.children(b"stbl")?;
        let description = entry(stbl.one(b"stsd")?)?;
        if description.body.get(6..8)? != [0, 1] {
            return None;
        }
        match handler {
            b"vide" => {
                let size = video(description, header)?;
                picture.get_or_insert(size);
            }
            b"soun" if description.name == b"mp4a" => {
                let config = Boxes::parse(description.body.get(28..)?)?;
                let descriptor = config.one(b"esds")?;
                if uint(description.body, 16)? >> 16 == 0
                    || descriptor.len() < 20
                    || !descriptor.starts_with(&[0, 0, 0, 0, 3])
                {
                    return None;
                }
            }
            _ => return None,
        }
        samples(&stbl, &media, duration, &mut budget)?;
    }
    // tkhd and mvhd share a clock. Allow one tick of rounding.
    if longest == 0 || longest.abs_diff(ticks) > 1 {
        return None;
    }
    Some(match picture {
        Some(size) => Metadata::video("video/mp4", size, ms),
        None => Metadata::audio("audio/mp4", ms),
    })
}
