//! Store plain WebVTT cues only. Styling, markup, external URLs in cue
//! settings and scriptable metadata never reach a player's `<track>` surface.
use crate::api::ApiError;

fn time(raw: &str) -> Option<i64> {
    let (hms, fraction) = raw.split_once('.')?;
    let two = |v: &str| v.len() == 2 && v.as_bytes().iter().all(u8::is_ascii_digit);
    let (hm, s) = hms.rsplit_once(':')?;
    let (h, m) = hm.split_once(':').unwrap_or(("00", hm));
    if !two(m)
        || !two(s)
        || !(2..=5).contains(&h.len())
        || fraction.len() != 3
        || !h
            .bytes()
            .chain(fraction.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let m = m.parse::<i64>().ok()?;
    let s = s.parse::<i64>().ok()?;
    if m >= 60 || s >= 60 {
        return None;
    }
    Some(((h.parse::<i64>().ok()? * 60 + m) * 60 + s) * 1000 + fraction.parse::<i64>().ok()?)
}

pub(super) fn parse(raw: &str, duration_ms: i64) -> Result<String, ApiError> {
    let bad = || {
        ApiError::invalid(
            "Use a plain WebVTT caption file with valid, ordered cues up to 64 KiB",
            "media_captions",
        )
    };
    if raw.len() > 65536
        || raw
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
    {
        return Err(bad());
    }
    // WebVTT allows a single leading byte order mark.
    let normalized = raw
        .strip_prefix(|c: char| u32::from(c) == 0xfeff)
        .unwrap_or(raw)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut parts = normalized.trim().split("\n\n");
    if parts.next() != Some("WEBVTT") {
        return Err(bad());
    }
    let mut result = String::from("WEBVTT\n");
    let mut last = 0;
    let mut count = 0;
    for block in parts.map(str::trim).filter(|s| !s.is_empty()) {
        count += 1;
        let mut lines = block.lines();
        let mut timing = lines.next().ok_or_else(bad)?;
        if timing.bytes().all(|c| c.is_ascii_digit()) {
            timing = lines.next().ok_or_else(bad)?;
        }
        let (start, end) = timing.split_once(" --> ").ok_or_else(bad)?;
        let (a, b) = (time(start).ok_or_else(bad)?, time(end).ok_or_else(bad)?);
        if count > 2048 || a < last || b <= a || b > duration_ms.saturating_add(1000) {
            return Err(bad());
        }
        last = a;
        result.push('\n');
        result.push_str(timing);
        result.push('\n');
        let mut text = false;
        for line in lines {
            if line.contains(['<', '>']) || line.trim().is_empty() {
                return Err(bad());
            }
            text = true;
            result.push_str(line);
            result.push('\n');
        }
        if !text {
            return Err(bad());
        }
    }
    if count == 0 || result.len() > 65536 {
        return Err(bad());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plain_cues_are_bounded_normalized_and_in_time_order() {
        assert_eq!(
            parse(
                "\u{feff}WEBVTT\r\n\r\n1\r\n00:00.000 --> 00:02.000\r\nWelcome",
                2000
            )
            .unwrap(),
            "WEBVTT\n\n00:00.000 --> 00:02.000\nWelcome\n"
        );
        for bad in [
            "00:00.000 --> 00:01.000\n<b>text</b>",
            "00:00.000 --> 00:00.000\ntext",
            "00:00.000 --> 00:10.000\ntext",
            "STYLE\n::cue{}",
            "00:00.000 --> 00:00.100\n",
        ] {
            assert!(parse(&format!("WEBVTT\n\n{bad}"), 2000).is_err());
        }
    }
}
