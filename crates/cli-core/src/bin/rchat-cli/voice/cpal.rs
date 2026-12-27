//! CoreAudio and WASAPI. Request 48 kHz, downmix capture and duplicate
//! mono playback across the device's output channels.
use super::{Frame, Receiver, SAMPLES, SyncSender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Stream {
    _stream: cpal::Stream,
    failed: Arc<AtomicBool>,
}

impl Stream {
    pub fn healthy(&mut self) -> bool {
        !self.failed.load(Ordering::Relaxed)
    }
}
use cpal::{
    Device, FromSample, Sample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

pub(super) fn list(input: bool) -> Vec<String> {
    let host = cpal::default_host();
    let found = if input {
        host.input_devices()
    } else {
        host.output_devices()
    };
    found
        .into_iter()
        .flatten()
        .filter_map(|d| d.name().ok())
        .collect()
}

fn select(input: bool, name: Option<&str>) -> Option<(Device, SupportedStreamConfig)> {
    let host = cpal::default_host();
    let device = if let Some(name) = name {
        let mut devices = if input {
            host.input_devices().ok()?
        } else {
            host.output_devices().ok()?
        };
        devices.find(|d| d.name().as_deref().ok() == Some(name))?
    } else if input {
        host.default_input_device()?
    } else {
        host.default_output_device()?
    };
    let configs: Vec<_> = if input {
        device.supported_input_configs().ok()?.collect()
    } else {
        device.supported_output_configs().ok()?.collect()
    };
    let config = configs
        .into_iter()
        .filter(|c| {
            matches!(
                c.sample_format(),
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
        })
        .find_map(|c| c.try_with_sample_rate(cpal::SampleRate(48000)))?;
    Some((device, config))
}

fn record<T: SizedSample>(d: &Device, c: &StreamConfig, tx: SyncSender<Frame>) -> Option<Stream>
where
    f32: FromSample<T>,
{
    let mut frame = Box::new([0.; SAMPLES]);
    let mut n = 0;
    let channels = c.channels as usize;
    let failed = Arc::new(AtomicBool::new(false));
    let errors = failed.clone();
    let stream = d
        .build_input_stream(
            c,
            move |data: &[T], _| {
                for sample in data.chunks_exact(channels) {
                    frame[n] =
                        sample.iter().map(|&x| f32::from_sample(x)).sum::<f32>() / channels as f32;
                    n += 1;
                    if n == SAMPLES {
                        let _ = tx.try_send(frame.clone());
                        n = 0;
                    }
                }
            },
            move |_| errors.store(true, Ordering::Relaxed),
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some(Stream {
        _stream: stream,
        failed,
    })
}

fn play<T: SizedSample + FromSample<f32>>(
    d: &Device,
    c: &StreamConfig,
    rx: Receiver<Frame>,
) -> Option<Stream> {
    let mut frame = Box::new([0.; SAMPLES]);
    let mut n = SAMPLES;
    let channels = c.channels as usize;
    let failed = Arc::new(AtomicBool::new(false));
    let errors = failed.clone();
    let stream = d
        .build_output_stream(
            c,
            move |data: &mut [T], _| {
                for sample in data.chunks_exact_mut(channels) {
                    if n == SAMPLES {
                        if let Ok(next) = rx.try_recv() {
                            frame = next;
                            n = 0;
                        } else {
                            sample.fill(T::EQUILIBRIUM);
                            continue;
                        }
                    }
                    sample.fill(T::from_sample(frame[n]));
                    n += 1;
                }
            },
            move |_| errors.store(true, Ordering::Relaxed),
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some(Stream {
        _stream: stream,
        failed,
    })
}

pub(super) fn input(selected: Option<&str>, tx: SyncSender<Frame>) -> Option<Stream> {
    let (d, c) = select(true, selected)?;
    match c.sample_format() {
        SampleFormat::F32 => record::<f32>(&d, &c.config(), tx),
        SampleFormat::I16 => record::<i16>(&d, &c.config(), tx),
        SampleFormat::U16 => record::<u16>(&d, &c.config(), tx),
        _ => None,
    }
}

pub(super) fn output(selected: Option<&str>, rx: Receiver<Frame>) -> Option<Stream> {
    let (d, c) = select(false, selected)?;
    match c.sample_format() {
        SampleFormat::F32 => play::<f32>(&d, &c.config(), rx),
        SampleFormat::I16 => play::<i16>(&d, &c.config(), rx),
        SampleFormat::U16 => play::<u16>(&d, &c.config(), rx),
        _ => None,
    }
}
