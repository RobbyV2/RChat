// The sound of a screen share, captured by the desktop app for webviews that cannot capture it
// themselves. On Windows it is everything the computer plays except this app and the processes it
// started, so the call never hears itself back. The page gets 16-bit stereo at 48 kHz,
// interleaved little-endian, 20 ms at a time.

use serde::Serialize;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
// Frames in one chunk sent to the page.
pub const CHUNK: usize = 960;

// What this computer can capture for a share.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct AudioApp {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Offer {
    // Everything it plays except this app.
    pub system: bool,
    pub apps: Option<Vec<AudioApp>>,
}

pub fn offer() -> Offer {
    #[cfg(windows)]
    return windows::offer();
    #[cfg(target_os = "linux")]
    return linux::offer();
    #[cfg(not(any(windows, target_os = "linux")))]
    Offer::default()
}

// Float samples in, chunks of 16-bit samples out.
#[derive(Default)]
pub struct Chunks {
    pending: Vec<i16>,
}

impl Chunks {
    fn take(&mut self, sample: i16, out: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        self.pending.push(sample);
        if self.pending.len() < CHUNK * CHANNELS {
            return true;
        }
        let bytes: Vec<u8> = self.pending.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.pending.clear();
        out(&bytes)
    }

    // Sends what `samples` complete; false once `out` wants no more.
    pub fn push(&mut self, samples: &[f32], out: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        samples.iter().all(|s| {
            let level = if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            self.take((level * f32::from(i16::MAX)).round() as i16, out)
        })
    }

    pub fn silence(&mut self, samples: usize, out: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        (0..samples).all(|_| self.take(0, out))
    }
}

// Where the chunks go; it returns false when the page is gone.
pub type Sink = Box<dyn FnMut(&[u8]) -> bool + Send>;

// A running capture; it ends when dropped.
pub struct Capture {
    #[cfg(windows)]
    _running: windows::Capture,
    #[cfg(target_os = "linux")]
    _running: linux::Capture,
}

impl Capture {
    // Ends the capture once its worker has stopped.
    pub fn stop(self) {}
}

pub fn start(app: Option<String>, send: Sink) -> Result<Capture, String> {
    #[cfg(windows)]
    if app.is_none() {
        return windows::start(send).map(|running| Capture { _running: running });
    }
    #[cfg(target_os = "linux")]
    if let Some(id) = app {
        return linux::start(&id, send).map(|running| Capture { _running: running });
    }
    let _ = (app, send);
    Err("Share audio isn't available for this source".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunks(input: &[&[f32]]) -> Vec<Vec<i16>> {
        let mut out = Vec::new();
        let mut chunks = Chunks::default();
        for samples in input {
            assert!(chunks.push(samples, &mut |bytes| {
                out.push(
                    bytes
                        .chunks(2)
                        .map(|b| i16::from_le_bytes([b[0], b[1]]))
                        .collect(),
                );
                true
            }));
        }
        out
    }

    #[test]
    fn samples_go_out_in_whole_chunks_of_16_bit_stereo() {
        let half = vec![0.5f32; CHUNK * CHANNELS / 2];
        assert!(chunks(&[&half]).is_empty());
        let got = chunks(&[&half, &half, &[1.0, -1.0]]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].len(), CHUNK * CHANNELS);
        assert_eq!(got[0][0], 16384);
    }

    #[test]
    fn loud_and_broken_samples_are_held_in_range() {
        let mut samples = vec![0.0f32; CHUNK * CHANNELS];
        samples[..4].copy_from_slice(&[2.0, -3.0, f32::NAN, f32::INFINITY]);
        let got = chunks(&[&samples]);
        assert_eq!(&got[0][..4], &[i16::MAX, -i16::MAX, 0, 0]);
    }

    #[test]
    fn silence_counts_as_samples_and_a_closed_page_stops_the_capture() {
        let mut chunks = Chunks::default();
        let mut sent = 0;
        assert!(chunks.silence(CHUNK * CHANNELS * 2, &mut |bytes| {
            assert!(bytes.iter().all(|b| *b == 0));
            sent += 1;
            true
        }));
        assert_eq!(sent, 2);
        assert!(!chunks.silence(CHUNK * CHANNELS, &mut |_| false));
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    #[test]
    fn other_systems_offer_nothing() {
        assert_eq!(offer(), Offer::default());
        assert!(start(None, Box::new(|_| true)).is_err());
    }
}
