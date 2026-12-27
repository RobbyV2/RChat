use super::{MAX_SAMPLES, Metadata};

fn skip_tag(bytes: &[u8]) -> Option<&[u8]> {
    if !bytes.starts_with(b"ID3") {
        return Some(bytes);
    }
    let (header, rest) = bytes.split_at_checked(10)?;
    let flags = header[5];
    let reserved = match header[3] {
        2 => 0x3f,
        3 => 0x1f,
        4 => 0x0f,
        _ => return None,
    };
    if header[4] == 0xff || flags & reserved != 0 {
        return None;
    }
    // ID3v2 sizes are four sync-safe bytes, excluding the header and footer.
    let mut size = 0;
    for &byte in &header[6..] {
        if byte >= 128 {
            return None;
        }
        size = (size << 7) | usize::from(byte);
    }
    let rest = rest.get(size..)?;
    if flags & 0x10 != 0 {
        rest.strip_prefix(b"3DI")?.strip_prefix(&header[3..])
    } else {
        Some(rest)
    }
}

pub(super) fn inspect(bytes: &[u8]) -> Option<Metadata> {
    let mut bytes = skip_tag(bytes)?;
    let mut frames = 0;
    let mut sample_rate = 0;
    let mut samples = 0_i64;
    while !bytes.is_empty() {
        if bytes.len() == 128 && bytes.starts_with(b"TAG") {
            break;
        }
        let &[sync, flags, format, mode] = bytes.first_chunk::<4>()?;
        // Eleven sync bits, Layer III, no reserved emphasis.
        if sync != 0xff || flags & 0xe6 != 0xe2 || mode & 3 == 2 || frames == MAX_SAMPLES {
            return None;
        }
        let divisor = match (flags >> 3) & 3 {
            3 => 1, // MPEG-1
            2 => 2, // MPEG-2
            0 => 4, // MPEG-2.5
            _ => return None,
        };
        let rate = [44_100, 48_000, 32_000].get(usize::from(format >> 2 & 3))? / divisor;
        if sample_rate != 0 && sample_rate != rate {
            return None;
        }
        sample_rate = rate;
        // Free format needs a sync search. Accept only explicit frame lengths.
        let rates = if divisor == 1 {
            [
                32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ]
        } else {
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
        };
        let kbps = rates.get(usize::from((format >> 4).checked_sub(1)?))?;
        let count = if divisor == 1 { 1152 } else { 576 };
        let length = count * 125 * kbps / rate + usize::from(format >> 1 & 1);
        bytes = bytes.get(length..)?;
        frames += 1;
        samples += count as i64;
    }
    if frames < 3 {
        return None;
    }
    let ms = samples * 1000 / sample_rate as i64;
    Some(Metadata::audio("audio/mpeg", ms))
}
