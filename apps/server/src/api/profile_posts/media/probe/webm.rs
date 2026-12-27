use super::{MAX_MS, MAX_SAMPLES, MAX_TRACKS, Metadata, dimensions};

const SEGMENT: u64 = 0x1853_8067;
const INFO: u64 = 0x1549_a966;
const TRACKS: u64 = 0x1654_ae6b;
const CLUSTER: u64 = 0x1f43_b675;

fn uint(bytes: &[u8]) -> Option<u64> {
    if !(1..=8).contains(&bytes.len()) {
        return None;
    }
    Some(bytes.iter().fold(0, |n, &byte| n << 8 | u64::from(byte)))
}

// EBML IDs retain the length marker, sizes and block track numbers omit it.
fn vint(bytes: &mut &[u8], id: bool) -> Option<u64> {
    let length = bytes.first()?.leading_zeros() as usize + 1;
    if length > if id { 4 } else { 8 } {
        return None;
    }
    let (head, tail) = bytes.split_at_checked(length)?;
    *bytes = tail;
    let value = uint(head)?;
    if id {
        return Some(value);
    }
    let mask = (1u64 << (7 * length)) - 1;
    Some(if value & mask == mask {
        u64::MAX
    } else {
        value & mask
    })
}

fn take<'a>(bytes: &mut &'a [u8], size: u64) -> Option<&'a [u8]> {
    let (body, tail) = bytes.split_at_checked(usize::try_from(size).ok()?)?;
    *bytes = tail;
    Some(body)
}

fn element<'a>(bytes: &mut &'a [u8]) -> Option<(u64, &'a [u8])> {
    let id = vint(bytes, true)?;
    let size = vint(bytes, false)?;
    Some((id, take(bytes, size)?))
}

// Metadata containers have a small, fixed set of relevant scalar fields.
// Reject ambiguous duplicates and cap the number of skipped children too.
fn fields<const N: usize>(mut bytes: &[u8], ids: [u64; N]) -> Option<[Option<&[u8]>; N]> {
    let mut result = [None; N];
    for _ in 0..128 {
        if bytes.is_empty() {
            return Some(result);
        }
        let (id, body) = element(&mut bytes)?;
        if let Some(index) = ids.iter().position(|&k| k == id)
            && result[index].replace(body).is_some()
        {
            return None;
        }
    }
    None
}

struct Track {
    number: u64,
    picture: Option<(i64, i64)>,
    default_ns: u64,
    seen: bool,
}

fn track(bytes: &[u8]) -> Option<Track> {
    let [
        number,
        kind,
        codec,
        private,
        video,
        audio,
        duration,
        encodings,
    ] = fields(
        bytes,
        [0xd7, 0x83, 0x86, 0x63a2, 0xe0, 0xe1, 0x23e383, 0x6d80],
    )?;
    let number = uint(number?)?;
    if !(1..(1 << 56) - 1).contains(&number) || encodings.is_some() {
        return None;
    }
    let picture = match (uint(kind?)?, codec?) {
        (1, b"V_VP8" | b"V_VP9" | b"V_AV1") if audio.is_none() => {
            let [width, height] = fields(video?, [0xb0, 0xba])?;
            Some(dimensions(uint(width?)?, uint(height?)?)?)
        }
        (2, b"A_OPUS" | b"A_VORBIS") if video.is_none() => {
            let [channels] = fields(audio?, [0x9f])?;
            if let Some(channels) = channels
                && !(1..=255).contains(&uint(channels)?)
            {
                return None;
            }
            let data = private?;
            let valid = match codec? {
                b"A_OPUS" => data.len() >= 19 && data.starts_with(b"OpusHead") && data[9] != 0,
                // Two Xiph lengths precede the 30-byte identification header.
                b"A_VORBIS" => {
                    let sizes = data.strip_prefix(&[2, 30])?;
                    let end = sizes.iter().take(4096).position(|&byte| byte != 255)?;
                    let packet = sizes.get(end + 1..)?;
                    packet.len() >= 30 && packet.starts_with(b"\x01vorbis")
                }
                _ => false,
            };
            if !valid {
                return None;
            }
            None
        }
        _ => return None,
    };
    let default_ns = match duration {
        Some(bytes) => uint(bytes)?,
        None => 0,
    };
    Some(Track {
        number,
        picture,
        default_ns,
        seen: false,
    })
}

fn tracks(mut bytes: &[u8]) -> Option<Vec<Track>> {
    let mut result = Vec::<Track>::new();
    for _ in 0..64 {
        if bytes.is_empty() {
            return (!result.is_empty()).then_some(result);
        }
        let (id, body) = element(&mut bytes)?;
        if id == 0xae {
            let entry = track(body)?;
            if result.len() == MAX_TRACKS || result.iter().any(|t| t.number == entry.number) {
                return None;
            }
            result.push(entry);
        }
    }
    None
}

struct Timeline {
    scale: u64,
    declared_ns: Option<u64>,
    end_ns: u64,
}

impl Timeline {
    fn read(bytes: &[u8]) -> Option<Self> {
        let [scale, duration] = fields(bytes, [0x2ad7b1, 0x4489])?;
        let scale = match scale {
            Some(data) => uint(data)?,
            None => 1_000_000,
        };
        if scale == 0 {
            return None;
        }
        let declared_ns = if let Some(data) = duration {
            let ticks = match data.len() {
                4 => f64::from(f32::from_be_bytes(data.try_into().ok()?)),
                8 => f64::from_be_bytes(data.try_into().ok()?),
                _ => return None,
            };
            let ns = ticks * scale as f64;
            if !(1.0..=MAX_MS as f64 * 1e6).contains(&ns) {
                return None;
            }
            Some(ns.round() as u64)
        } else {
            None
        };
        Some(Self {
            scale,
            declared_ns,
            end_ns: 0,
        })
    }

    fn block(
        &mut self,
        tracks: &mut [Track],
        base: u64,
        mut data: &[u8],
        duration: Option<&[u8]>,
    ) -> Option<()> {
        let number = vint(&mut data, false)?;
        let track = tracks.iter_mut().find(|t| t.number == number)?;
        // Relative signed timestamp, flags and one nonempty, unlaced frame.
        if data.len() < 4 || data[2] & 0x76 != 0 {
            return None;
        }
        let offset = i16::from_be_bytes(*data.first_chunk()?);
        let start = base
            .checked_add_signed(i64::from(offset))?
            .checked_mul(self.scale)?;
        if self.declared_ns.is_some_and(|ns| start > ns) {
            return None;
        }
        let length = match duration {
            Some(bytes) => uint(bytes)?.checked_mul(self.scale)?,
            None => track.default_ns,
        };
        self.end_ns = self.end_ns.max(start.checked_add(length)?);
        if self.end_ns > MAX_MS as u64 * 1_000_000 {
            return None;
        }
        track.seen = true;
        Some(())
    }

    fn cluster(
        &mut self,
        bytes: &mut &[u8],
        tracks: &mut [Track],
        budget: &mut usize,
    ) -> Option<()> {
        let mut time = None;
        let mut seen = false;
        while !bytes.is_empty() {
            *budget = budget.checked_sub(1)?;
            let mut rest = *bytes;
            let id = vint(&mut rest, true)?;
            // A live recorder can leave a cluster's length unknown. Stop at
            // the next segment-level element, only at a child boundary.
            if matches!(
                id,
                CLUSTER | INFO | TRACKS | 0x1c53_bb6b | 0x114d_9b74 | 0x1254_c367
            ) {
                break;
            }
            let size = vint(&mut rest, false)?;
            let data = take(&mut rest, size)?;
            *bytes = rest;
            match id {
                0xe7 if time.is_none() => time = Some(uint(data)?),
                0xe7 => return None,
                0xa3 => {
                    self.block(tracks, time?, data, None)?;
                    seen = true;
                }
                0xa0 => {
                    let [block, duration] = fields(data, [0xa1, 0x9b])?;
                    self.block(tracks, time?, block?, duration)?;
                    seen = true;
                }
                _ => (),
            }
        }
        seen.then_some(())
    }
}

pub(super) fn inspect(mut bytes: &[u8]) -> Option<Metadata> {
    let (0x1a45_dfa3, header) = element(&mut bytes)? else {
        return None;
    };
    if fields(header, [0x4282])?[0]? != b"webm" || vint(&mut bytes, true)? != SEGMENT {
        return None;
    }
    let size = vint(&mut bytes, false)?;
    if size != u64::MAX && size != bytes.len() as u64 {
        return None;
    }
    let mut timeline = None;
    let mut entries = None;
    let mut budget = MAX_SAMPLES;
    while !bytes.is_empty() {
        budget = budget.checked_sub(1)?;
        let id = vint(&mut bytes, true)?;
        let size = vint(&mut bytes, false)?;
        if id == CLUSTER && size == u64::MAX {
            let time: &mut Timeline = timeline.as_mut()?;
            time.cluster(&mut bytes, entries.as_deref_mut()?, &mut budget)?;
            continue;
        }
        let mut body = take(&mut bytes, size)?;
        match id {
            INFO if timeline.is_none() => timeline = Some(Timeline::read(body)?),
            TRACKS if entries.is_none() => entries = Some(tracks(body)?),
            INFO | TRACKS | SEGMENT => return None,
            CLUSTER => {
                timeline
                    .as_mut()?
                    .cluster(&mut body, entries.as_deref_mut()?, &mut budget)?;
                if !body.is_empty() {
                    return None;
                }
            }
            _ => (),
        }
    }
    let time = timeline?;
    let entries = entries?;
    if entries.iter().any(|t| !t.seen) {
        return None;
    }
    // Without a segment duration use the last timestamp plus its known
    // block or default duration. Never infer a duration from file size.
    let ms = (time.declared_ns.unwrap_or(time.end_ns) / 1_000_000) as i64;
    match entries.iter().find_map(|t| t.picture) {
        Some(size) => Some(Metadata::video("video/webm", size, ms)),
        None => Some(Metadata::audio("audio/webm", ms)),
    }
}
