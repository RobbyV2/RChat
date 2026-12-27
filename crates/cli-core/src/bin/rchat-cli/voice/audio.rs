//! One bounded capture queue and one playback queue. Muting drops the device
//! and its queue so no samples recorded before mute can be sent on resume.
use super::{Exit, Options, Result, display, json};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};

pub(super) const SAMPLES: usize = 960;
pub(super) type Frame = Box<[f32; SAMPLES]>;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;
#[cfg(any(target_os = "macos", windows))]
#[path = "cpal.rs"]
mod system;
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod system {
    use super::*;
    pub struct Stream;
    impl Stream {
        pub fn healthy(&mut self) -> bool {
            false
        }
    }
    pub fn list(_: bool) -> Vec<String> {
        Vec::new()
    }
    pub fn input(_: Option<&str>, _: SyncSender<Frame>) -> Option<Stream> {
        None
    }
    pub fn output(_: Option<&str>, _: Receiver<Frame>) -> Option<Stream> {
        None
    }
}

fn missing() -> Exit {
    eprintln!("No audio device here. Check voice devices and microphone permissions.\r");
    Exit::Disabled
}

pub(super) fn devices() -> Result<()> {
    let inputs = system::list(true);
    let outputs = system::list(false);
    if inputs.is_empty() && outputs.is_empty() {
        return Err(missing());
    }
    display(&json!({"inputs": inputs, "outputs": outputs}))
}

enum Microphone {
    Disabled,
    // None selects the system default, so it cannot mean capture is disabled.
    Device(Option<String>),
}

pub(super) struct Audio {
    input: Microphone,
    output: Option<String>,
    capture: Option<(system::Stream, Receiver<Frame>)>,
    playback: Option<(system::Stream, SyncSender<Frame>)>,
}

impl Audio {
    /// Validate device selection without opening a capture or playback stream.
    pub fn configured(options: &Options) -> Result<Self> {
        Self::select(options, system::list)
    }

    pub fn prepare(options: &Options) -> Result<Self> {
        let mut audio = Self::configured(options)?;
        audio.set(false, true)?;
        Ok(audio)
    }

    fn select(options: &Options, list: impl Fn(bool) -> Vec<String>) -> Result<Self> {
        let device = |input, selected: &Option<String>| {
            let devices = list(input);
            if devices.is_empty() || selected.as_ref().is_some_and(|s| !devices.contains(s)) {
                return Err(missing());
            }
            #[cfg(target_os = "linux")]
            if selected.is_none() && devices.iter().any(|s| s.starts_with("pulse:")) {
                return Ok(Some(
                    if input {
                        "pulse:@DEFAULT_SOURCE@"
                    } else {
                        "pulse:@DEFAULT_SINK@"
                    }
                    .to_string(),
                ));
            }
            Ok(selected.clone())
        };
        Ok(Self {
            input: if options.listen_only {
                Microphone::Disabled
            } else {
                Microphone::Device(device(true, &options.input)?)
            },
            output: device(false, &options.output_device)?,
            capture: None,
            playback: None,
        })
    }

    pub fn set(&mut self, mic: bool, sound: bool) -> Result<()> {
        if !mic {
            self.capture = None;
        }
        if !sound {
            self.playback = None;
        } else if self.playback.is_none() {
            let (tx, rx) = mpsc::sync_channel(3);
            let stream = system::output(self.output.as_deref(), rx).ok_or_else(missing)?;
            self.playback = Some((stream, tx));
        }
        if mic && self.capture.is_none() {
            let Microphone::Device(input) = &self.input else {
                return Err(Exit::Refused);
            };
            let (tx, rx) = mpsc::sync_channel(3);
            let stream = system::input(input.as_deref(), tx).ok_or_else(missing)?;
            self.capture = Some((stream, rx));
        }
        Ok(())
    }

    pub fn read(&mut self) -> Result<Option<Frame>> {
        if self.capture.as_mut().is_some_and(|(s, _)| !s.healthy())
            || self.playback.as_mut().is_some_and(|(s, _)| !s.healthy())
        {
            return Err(missing());
        }
        match self.capture.as_ref().map(|(_, rx)| rx.try_recv()) {
            Some(Ok(data)) => Ok(Some(data)),
            Some(Err(TryRecvError::Disconnected)) => Err(missing()),
            _ => Ok(None),
        }
    }

    pub fn play(&self, data: Frame) -> Result<()> {
        if let Some((_, tx)) = &self.playback
            && let Err(TrySendError::Disconnected(_)) = tx.try_send(data)
        {
            return Err(missing());
        }
        Ok(())
    }
}

#[test]
fn listen_only_never_enumerates_or_opens_a_microphone() {
    let options = Options {
        listen_only: true,
        output_device: Some("speakers".into()),
        ..Default::default()
    };
    let mut audio = Audio::select(&options, |input| {
        assert!(!input);
        vec!["speakers".into()]
    })
    .unwrap();
    assert!(matches!(audio.input, Microphone::Disabled));
    assert_eq!(audio.set(true, false), Err(Exit::Refused));
    assert!(audio.capture.is_none());
    assert!(audio.read().unwrap().is_none());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn alsa_null_mute_and_reopen_drop_capture_and_playback_queues() {
    // Never substitute the default microphone for the null PCM.
    if [true, false]
        .into_iter()
        .any(|input| !system::list(input).iter().any(|n| n == "alsa:null"))
    {
        return;
    }
    let options = Options {
        input: Some("alsa:null".into()),
        output_device: Some("alsa:null".into()),
        ..Default::default()
    };
    let mut audio = Audio::prepare(&options).unwrap();
    assert!(audio.capture.is_none());
    for _ in 0..2 {
        audio.set(true, true).unwrap();
        let started = std::time::Instant::now();
        loop {
            if let Some(frame) = audio.read().unwrap() {
                audio.play(frame).unwrap();
                break;
            }
            assert!(started.elapsed().as_secs() < 3);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        audio.set(false, false).unwrap();
        assert!(audio.capture.is_none() && audio.playback.is_none());
        assert!(audio.read().unwrap().is_none());
    }
}
