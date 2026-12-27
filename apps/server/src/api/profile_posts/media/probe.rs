//! Inspect the complete upload, without trusting its name or declared MIME.
//! Validate container structure and sample boundaries without decoding frames.

mod mp3;
mod mp4;
mod webm;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Metadata {
    pub kind: &'static str,
    pub mime: &'static str,
    pub width: i64,
    pub height: i64,
    pub duration_ms: i64,
}

// Bound the work even for tiny frames, large tables and empty elements.
const MAX_SAMPLES: usize = 1_000_000;
const MAX_TRACKS: usize = 16;
const MAX_MS: i64 = 86_400_000;

fn dimensions(width: u64, height: u64) -> Option<(i64, i64)> {
    ((1..=8192).contains(&width) && (1..=8192).contains(&height) && width * height <= 40_000_000)
        .then_some((width as i64, height as i64))
}

impl Metadata {
    fn audio(mime: &'static str, duration_ms: i64) -> Self {
        Self {
            kind: "audio",
            mime,
            width: 0,
            height: 0,
            duration_ms,
        }
    }

    fn video(mime: &'static str, (width, height): (i64, i64), duration_ms: i64) -> Self {
        Self {
            kind: "video",
            mime,
            width,
            height,
            duration_ms,
        }
    }
}

pub(super) fn inspect(bytes: &[u8]) -> Option<Metadata> {
    // The caller applies the actual site and account limits before reading.
    if bytes.len() > super::attachment::STREAM_MAX {
        return None;
    }
    let metadata = if bytes.get(4..8) == Some(b"ftyp") {
        mp4::inspect(bytes)?
    } else if bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        webm::inspect(bytes)?
    } else if bytes.starts_with(b"ID3") || bytes.first() == Some(&0xff) {
        mp3::inspect(bytes)?
    } else {
        return None;
    };
    (1..=MAX_MS)
        .contains(&metadata.duration_ms)
        .then_some(metadata)
}

#[cfg(test)]
mod tests;
