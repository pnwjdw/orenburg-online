//! Audio sources of a recording: the microphone and the sound Windows plays
//! (WASAPI loopback of the default output device), both captured with cpal and
//! resampled to 48 kHz stereo for the mixer.

use super::convert::{Resampler, Track};
use cpal::{
    SampleFormat, Stream,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Names of the microphones Windows reports.
pub fn microphones() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    let mut names: Vec<String> = devices
        .filter_map(|device| device.description().ok())
        .map(|description| description.name().to_owned())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Running capture streams; dropping it stops them.
pub struct Sources {
    _streams: Vec<Stream>,
    pub tracks: Vec<Arc<Mutex<Track>>>,
    pub warnings: Vec<String>,
}

fn start(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    volume: f32,
    paused: Arc<AtomicBool>,
) -> Result<(Stream, Arc<Mutex<Track>>), String> {
    let track = Arc::new(Mutex::new(Track {
        samples: Default::default(),
        volume,
    }));
    let channels = config.channels() as usize;
    let rate = config.sample_rate();
    let format = config.sample_format();
    let stream_config: cpal::StreamConfig = config.into();
    let sink = track.clone();
    let mut resampler = Resampler::new(rate, channels);
    let mut scratch = Vec::new();
    let mut deliver = move |input: &[f32]| {
        if paused.load(Ordering::Relaxed) {
            return;
        }
        scratch.clear();
        resampler.push(input, &mut scratch);
        if let Ok(mut track) = sink.lock() {
            track.samples.extend(scratch.iter().copied());
        }
    };
    let failed = |failure: cpal::StreamError| tracing::warn!("Захват звука: {failure}");
    let stream = match format {
        SampleFormat::F32 => device.build_input_stream(
            &stream_config,
            move |data: &[f32], _: &_| deliver(data),
            failed,
            None,
        ),
        SampleFormat::I16 => {
            let mut buffer = Vec::new();
            device.build_input_stream(
                &stream_config,
                move |data: &[i16], _: &_| {
                    buffer.clear();
                    buffer.extend(data.iter().map(|&s| s as f32 / 32_768.0));
                    deliver(&buffer);
                },
                failed,
                None,
            )
        }
        SampleFormat::I32 => {
            let mut buffer = Vec::new();
            device.build_input_stream(
                &stream_config,
                move |data: &[i32], _: &_| {
                    buffer.clear();
                    buffer.extend(data.iter().map(|&s| s as f32 / 2_147_483_648.0));
                    deliver(&buffer);
                },
                failed,
                None,
            )
        }
        other => return Err(format!("формат {other} не поддерживается")),
    }
    .map_err(|failure| failure.to_string())?;
    stream.play().map_err(|failure| failure.to_string())?;
    Ok((stream, track))
}

impl Sources {
    /// Start the enabled sources; a source that fails is reported, not fatal.
    pub fn start(settings: &super::settings::VideoSettings, paused: Arc<AtomicBool>) -> Self {
        let host = cpal::default_host();
        let mut sources = Sources {
            _streams: Vec::new(),
            tracks: Vec::new(),
            warnings: Vec::new(),
        };
        if settings.record_system {
            // An output device opened for input records what it plays (loopback).
            let result = host
                .default_output_device()
                .ok_or_else(|| "нет устройства вывода".to_owned())
                .and_then(|device| {
                    let config = device
                        .default_output_config()
                        .map_err(|failure| failure.to_string())?;
                    start(&device, config, settings.system_volume, paused.clone())
                });
            match result {
                Ok((stream, track)) => {
                    sources._streams.push(stream);
                    sources.tracks.push(track);
                }
                Err(failure) => sources.warnings.push(format!("Звук Windows: {failure}")),
            }
        }
        if settings.record_microphone {
            let wanted = settings.microphone.trim();
            let device = if wanted.is_empty() {
                host.default_input_device()
            } else {
                host.input_devices().ok().and_then(|mut devices| {
                    devices.find(|device| {
                        device
                            .description()
                            .is_ok_and(|description| description.name() == wanted)
                    })
                })
            };
            let result = device
                .ok_or_else(|| format!("микрофон «{wanted}» не найден"))
                .and_then(|device| {
                    let config = device
                        .default_input_config()
                        .map_err(|failure| failure.to_string())?;
                    start(&device, config, settings.microphone_volume, paused.clone())
                });
            match result {
                Ok((stream, track)) => {
                    sources._streams.push(stream);
                    sources.tracks.push(track);
                }
                Err(failure) => sources.warnings.push(format!("Микрофон: {failure}")),
            }
        }
        sources
    }
}
