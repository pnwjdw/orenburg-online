//! Bounded stereo output owned by a dedicated CPAL device thread.

use cpal::{
    FromSample, SampleFormat, SizedSample, StreamError,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub(super) const BLOCK_FRAMES: usize = 256;
pub(super) type StereoBlock = [[f32; 2]; BLOCK_FRAMES];

const CAPACITY: usize = 8;
const PREFERRED_RATE: u32 = 48_000;
const STARTING: u32 = 0;
const UNAVAILABLE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Submit {
    Queued,
    Full,
    Silent,
}

/// This is the unique producer. The CPAL callback is the unique consumer.
pub(super) struct Output {
    pipe: Arc<Pipe>,
    write: usize,
    _stop: mpsc::SyncSender<()>,
}

impl Output {
    pub(super) fn start() -> Self {
        let trace =
            std::env::var_os("OREN_AUDIO_TRACE").as_deref() == Some(std::ffi::OsStr::new("1"));
        let (output, stop) = Self::endpoint_with_trace(trace);
        let pipe = Arc::clone(&output.pipe);
        if thread::Builder::new()
            .name("oren-audio-output".into())
            .spawn(move || own_stream(pipe, &stop))
            .is_err()
        {
            output.pipe.unavailable();
        }
        output
    }

    fn endpoint_with_trace(trace: bool) -> (Self, mpsc::Receiver<()>) {
        let (stop, receiver) = mpsc::sync_channel(0);
        (
            Self {
                pipe: Arc::new(Pipe::new(trace)),
                write: 0,
                _stop: stop,
            },
            receiver,
        )
    }

    /// The native mixer rate once the device is ready. A missing or lost
    /// device reports None.
    pub(super) fn sample_rate(&self) -> Option<u32> {
        self.pipe.sample_rate()
    }

    pub(super) fn observed_frames(&self) -> Option<(u64, u64)> {
        self.pipe.trace.then(|| {
            (
                self.pipe.callback_frames.load(Ordering::Relaxed),
                self.pipe.audible_frames.load(Ordering::Relaxed),
            )
        })
    }

    /// A live snapshot of the queued blocks, excluding the block playing now.
    pub(super) fn queued_blocks(&self) -> usize {
        if self.sample_rate().is_none() {
            return 0;
        }
        self.pipe
            .slots
            .iter()
            .filter(|slot| slot.ready.load(Ordering::Acquire))
            .count()
    }

    /// Render after acquiring space for one block. The closure runs exactly
    /// once for Queued and never runs for Full or Silent.
    pub(super) fn try_send_with(&mut self, fill: impl FnOnce(&mut StereoBlock)) -> Submit {
        if self.sample_rate().is_none() {
            return Submit::Silent;
        }
        let slot = &self.pipe.slots[self.write];
        if slot.ready.load(Ordering::Acquire) {
            return Submit::Full;
        }
        let mut block = [[0.0; 2]; BLOCK_FRAMES];
        fill(&mut block);
        // A device can disappear while the producer renders. The accepted
        // block still owns its slot. The stopped consumer discards the queue.
        for (dst, [left, right]) in slot.frames.iter().zip(block) {
            let bits = (u64::from(left.to_bits()) << 32) | u64::from(right.to_bits());
            dst.store(bits, Ordering::Relaxed);
        }
        slot.ready.store(true, Ordering::Release);
        self.write = (self.write + 1) % CAPACITY;
        Submit::Queued
    }
}

struct Slot {
    ready: AtomicBool,
    frames: [AtomicU64; BLOCK_FRAMES],
}

struct Pipe {
    rate: AtomicU32,
    slots: [Slot; CAPACITY],
    trace: bool,
    callback_frames: AtomicU64,
    audible_frames: AtomicU64,
}

impl Pipe {
    fn new(trace: bool) -> Self {
        Self {
            rate: AtomicU32::new(STARTING),
            trace,
            callback_frames: AtomicU64::new(0),
            audible_frames: AtomicU64::new(0),
            slots: std::array::from_fn(|_| Slot {
                ready: AtomicBool::new(false),
                frames: std::array::from_fn(|_| AtomicU64::new(0)),
            }),
        }
    }

    fn sample_rate(&self) -> Option<u32> {
        let rate = self.rate.load(Ordering::Acquire);
        supported_rate(rate).then_some(rate)
    }

    fn activate(&self, rate: u32) -> bool {
        self.rate
            .compare_exchange(STARTING, rate, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn unavailable(&self) {
        self.rate.store(UNAVAILABLE, Ordering::Release);
    }

    fn stream_error(&self, error: StreamError) {
        if !matches!(error, StreamError::BufferUnderrun) {
            self.unavailable();
        }
    }
}

fn supported_rate(rate: u32) -> bool {
    (16_000..=192_000).contains(&rate)
}

fn prefer_48khz(
    configurations: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
) -> Option<cpal::SupportedStreamConfig> {
    configurations
        .filter_map(|config| config.try_with_sample_rate(PREFERRED_RATE))
        .filter(usable_config)
        .max_by_key(|config| {
            let channels = config.channels();
            (
                channels == 2,
                channels > 1,
                config.sample_format() == SampleFormat::F32,
            )
        })
}

fn usable_config(config: &cpal::SupportedStreamConfig) -> bool {
    supported_rate(config.sample_rate())
        && (1..=32).contains(&config.channels())
        && !config.sample_format().is_dsd()
}

fn open_stream(pipe: &Arc<Pipe>) -> Option<(cpal::Stream, u32)> {
    let device = cpal::default_host().default_output_device()?;
    let native = device.default_output_config().ok().filter(usable_config);
    if native
        .as_ref()
        .is_some_and(|config| config.sample_rate() == PREFERRED_RATE)
    {
        return native.and_then(|config| open_config(&device, pipe, config));
    }
    let preferred = device
        .supported_output_configs()
        .ok()
        .and_then(prefer_48khz);
    preferred
        .and_then(|config| open_config(&device, pipe, config))
        .or_else(|| native.and_then(|config| open_config(&device, pipe, config)))
}

fn open_config(
    device: &cpal::Device,
    pipe: &Arc<Pipe>,
    supported: cpal::SupportedStreamConfig,
) -> Option<(cpal::Stream, u32)> {
    let rate = supported.sample_rate();
    let format = supported.sample_format();
    let config = supported.config();
    let consumer = Playback::new(Arc::clone(pipe), rate);
    let failure = Arc::clone(pipe);
    let stream = match format {
        SampleFormat::I8 => typed_stream::<i8>(device, &config, consumer, failure),
        SampleFormat::I16 => typed_stream::<i16>(device, &config, consumer, failure),
        SampleFormat::I24 => typed_stream::<cpal::I24>(device, &config, consumer, failure),
        SampleFormat::I32 => typed_stream::<i32>(device, &config, consumer, failure),
        SampleFormat::I64 => typed_stream::<i64>(device, &config, consumer, failure),
        SampleFormat::U8 => typed_stream::<u8>(device, &config, consumer, failure),
        SampleFormat::U16 => typed_stream::<u16>(device, &config, consumer, failure),
        SampleFormat::U24 => typed_stream::<cpal::U24>(device, &config, consumer, failure),
        SampleFormat::U32 => typed_stream::<u32>(device, &config, consumer, failure),
        SampleFormat::U64 => typed_stream::<u64>(device, &config, consumer, failure),
        SampleFormat::F32 => typed_stream::<f32>(device, &config, consumer, failure),
        SampleFormat::F64 => typed_stream::<f64>(device, &config, consumer, failure),
        _ => return None,
    }
    .ok()?;
    Some((stream, rate))
}

fn typed_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut playback: Playback,
    failure: Arc<Pipe>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let channels = usize::from(config.channels);
    device.build_output_stream(
        config,
        move |buffer: &mut [T], _| playback.write(buffer, channels),
        move |error| failure.stream_error(error),
        None,
    )
}

fn own_stream(pipe: Arc<Pipe>, stop: &mpsc::Receiver<()>) {
    let Some((stream, rate)) = open_stream(&pipe) else {
        pipe.unavailable();
        return;
    };
    if stream.play().is_err() || !pipe.activate(rate) {
        pipe.unavailable();
        return;
    }
    while pipe.sample_rate().is_some()
        && matches!(
            stop.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        )
    {}
    pipe.unavailable();
}

struct Playback {
    pipe: Arc<Pipe>,
    read: usize,
    block: StereoBlock,
    offset: usize,
    sounding: bool,
    last: [f32; 2],
    fade_from: [f32; 2],
    fade_left: usize,
    fade_frames: usize,
}

impl Playback {
    fn new(pipe: Arc<Pipe>, rate: u32) -> Self {
        Self {
            pipe,
            read: 0,
            block: [[0.0; 2]; BLOCK_FRAMES],
            offset: BLOCK_FRAMES,
            sounding: false,
            last: [0.0; 2],
            fade_from: [0.0; 2],
            fade_left: 0,
            fade_frames: (rate / 500).max(1) as usize,
        }
    }

    fn dequeue(&mut self) -> Option<[f32; 2]> {
        if self.pipe.sample_rate().is_none() {
            self.offset = BLOCK_FRAMES;
            return None;
        }
        if self.offset == BLOCK_FRAMES {
            let slot = &self.pipe.slots[self.read];
            if !slot.ready.load(Ordering::Acquire) {
                return None;
            }
            for (dst, src) in self.block.iter_mut().zip(&slot.frames) {
                let bits = src.load(Ordering::Relaxed);
                *dst = [
                    f32::from_bits((bits >> 32) as u32),
                    f32::from_bits(bits as u32),
                ];
            }
            slot.ready.store(false, Ordering::Release);
            self.read = (self.read + 1) % CAPACITY;
            self.offset = 0;
        }
        let frame = self.block[self.offset];
        self.offset += 1;
        Some(frame)
    }

    fn frame(&mut self) -> [f32; 2] {
        let sample = self.dequeue();
        if self.sounding != sample.is_some() {
            self.sounding = sample.is_some();
            self.fade_from = self.last;
            self.fade_left = self.fade_frames;
        }
        let target = sample.unwrap_or([0.0; 2]).map(|value| {
            if value.is_finite() {
                value.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        });
        self.fade_left = self.fade_left.saturating_sub(1);
        let remaining = self.fade_left as f32 / self.fade_frames as f32;
        self.last =
            std::array::from_fn(|i| target[i] * (1.0 - remaining) + self.fade_from[i] * remaining);
        self.last
    }

    fn write<T: SizedSample + FromSample<f32>>(&mut self, output: &mut [T], channels: usize) {
        let mut frames = output.chunks_exact_mut(channels);
        let callback_frames = frames.len() as u64;
        let mut audible_frames = 0;
        let trace = self.pipe.trace;
        for channels in &mut frames {
            let [left, right] = self.frame();
            if trace {
                audible_frames += u64::from(left.abs().max(right.abs()) > 0.0001);
            }
            if let [mono] = channels {
                *mono = T::from_sample((left + right) * 0.5);
            } else {
                channels[0] = T::from_sample(left);
                channels[1] = T::from_sample(right);
                channels[2..].fill(T::EQUILIBRIUM);
            }
        }
        frames.into_remainder().fill(T::EQUILIBRIUM);
        if trace {
            self.pipe
                .callback_frames
                .fetch_add(callback_frames, Ordering::Relaxed);
            self.pipe
                .audible_frames
                .fetch_add(audible_frames, Ordering::Relaxed);
        }
    }
}
