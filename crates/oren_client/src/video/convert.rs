//! Pure parts of the video recorder: file naming, frame sizes, colour
//! conversion and audio resampling/mixing. Everything here is platform
//! independent and covered by unit tests.

use super::settings::{Quality, Resolution};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

pub use oren_media::{AUDIO_RATE, Stamp};
/// Shortest recording that is kept.
pub const MINIMUM_SECONDS: f64 = 1.0;

/// `Оренбург Онлайн 2026-11-17 19-05-03.mp4` (colons are not allowed on Windows).
pub fn file_name(title: &str, stamp: Stamp) -> String {
    format!(
        "{title} {:04}-{:02}-{:02} {:02}-{:02}-{:02}.mp4",
        stamp.year, stamp.month, stamp.day, stamp.hour, stamp.minute, stamp.second
    )
}

/// `name` in `folder`, with ` (2)`, ` (3)`… appended when the file exists.
pub fn unique_path(folder: &Path, name: &str) -> PathBuf {
    let first = folder.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "mp4"));
    (2..10_000)
        .map(|index| folder.join(format!("{stem} ({index}).{extension}")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

/// Encoded frame size: the window size or a fixed height with the window's
/// aspect ratio; always even (4:2:0 chroma) and at least 64×64.
pub fn output_size(window: (u32, u32), resolution: Resolution) -> (u32, u32) {
    let even = |value: f64| ((value / 2.0).round() as u32 * 2).max(64);
    let (width, height) = (window.0.max(1) as f64, window.1.max(1) as f64);
    match resolution.height() {
        None => (even(width), even(height)),
        Some(target) => {
            let target = target as f64;
            (even(width * target / height), even(target))
        }
    }
}

/// Target video bitrate in bits per second.
pub fn bitrate(size: (u32, u32), fps: u32, quality: Quality) -> u32 {
    let pixels = size.0 as f64 * size.1 as f64 * fps as f64;
    (pixels * quality.bits_per_pixel()).clamp(500_000.0, 80_000_000.0) as u32
}

/// Placement of a source frame inside the output frame (letterboxed).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fit {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

fn fit(source: (u32, u32), target: (u32, u32)) -> Fit {
    let scale = (target.0 as f64 / source.0 as f64).min(target.1 as f64 / source.1 as f64);
    let width = ((source.0 as f64 * scale).round() as u32).clamp(1, target.0);
    let height = ((source.1 as f64 * scale).round() as u32).clamp(1, target.1);
    Fit {
        x: (target.0 - width) / 2,
        y: (target.1 - height) / 2,
        width,
        height,
    }
}

/// Byte order of captured pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelOrder {
    Rgba,
    Bgra,
}

/// Convert a captured 8-bit frame to NV12 (BT.709, limited range) of
/// `target` size, scaling bilinearly and letterboxing with black.
pub fn to_nv12(
    pixels: &[u8],
    source: (u32, u32),
    order: PixelOrder,
    target: (u32, u32),
    out: &mut Vec<u8>,
) -> bool {
    let (sw, sh) = (source.0 as usize, source.1 as usize);
    let (tw, th) = (target.0 as usize, target.1 as usize);
    if sw == 0 || sh == 0 || pixels.len() < sw * sh * 4 || tw % 2 != 0 || th % 2 != 0 {
        return false;
    }
    let (r, b) = match order {
        PixelOrder::Rgba => (0, 2),
        PixelOrder::Bgra => (2, 0),
    };
    // Scaled RGB of the whole output frame (black outside the picture).
    let place = fit(source, target);
    let mut rgb = vec![0.0f32; tw * th * 3];
    let same = place.width as usize == sw && place.height as usize == sh;
    for y in 0..place.height as usize {
        let row = (place.y as usize + y) * tw;
        for x in 0..place.width as usize {
            let at = (row + place.x as usize + x) * 3;
            if same {
                let p = (y * sw + x) * 4;
                rgb[at] = pixels[p + r] as f32;
                rgb[at + 1] = pixels[p + 1] as f32;
                rgb[at + 2] = pixels[p + b] as f32;
                continue;
            }
            let fx = ((x as f32 + 0.5) * sw as f32 / place.width as f32 - 0.5).max(0.0);
            let fy = ((y as f32 + 0.5) * sh as f32 / place.height as f32 - 0.5).max(0.0);
            let (x0, y0) = ((fx as usize).min(sw - 1), (fy as usize).min(sh - 1));
            let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            for (channel, offset) in [r, 1, b].into_iter().enumerate() {
                let sample = |sx: usize, sy: usize| pixels[(sy * sw + sx) * 4 + offset] as f32;
                let top = sample(x0, y0) * (1.0 - tx) + sample(x1, y0) * tx;
                let bottom = sample(x0, y1) * (1.0 - tx) + sample(x1, y1) * tx;
                rgb[at + channel] = top * (1.0 - ty) + bottom * ty;
            }
        }
    }
    out.clear();
    out.resize(tw * th * 3 / 2, 0);
    let luma = |c: &[f32]| 16.0 + 0.1826 * c[0] + 0.6142 * c[1] + 0.0620 * c[2];
    for (index, value) in out[..tw * th].iter_mut().enumerate() {
        *value = luma(&rgb[index * 3..index * 3 + 3])
            .round()
            .clamp(16.0, 235.0) as u8;
    }
    let chroma = &mut out[tw * th..];
    for y in 0..th / 2 {
        for x in 0..tw / 2 {
            let mut sum = [0.0f32; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let at = ((y * 2 + dy) * tw + x * 2 + dx) * 3;
                for channel in 0..3 {
                    sum[channel] += rgb[at + channel] * 0.25;
                }
            }
            let cb = 128.0 - 0.1006 * sum[0] - 0.3386 * sum[1] + 0.4392 * sum[2];
            let cr = 128.0 + 0.4392 * sum[0] - 0.3989 * sum[1] - 0.0403 * sum[2];
            let at = (y * tw / 2 + x) * 2;
            chroma[at] = cb.round().clamp(16.0, 240.0) as u8;
            chroma[at + 1] = cr.round().clamp(16.0, 240.0) as u8;
        }
    }
    true
}

/// Linear resampler of interleaved input with any channel count to
/// interleaved stereo at [`AUDIO_RATE`].
#[derive(Debug, Clone)]
pub struct Resampler {
    step: f64,
    channels: usize,
    position: f64,
    last: [f32; 2],
}

impl Resampler {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            step: rate.max(1) as f64 / AUDIO_RATE as f64,
            channels: channels.max(1),
            position: 0.0,
            last: [0.0; 2],
        }
    }

    fn frame(&self, input: &[f32], index: isize) -> [f32; 2] {
        if index < 0 {
            return self.last;
        }
        let at = index as usize * self.channels;
        if self.channels == 1 {
            [input[at]; 2]
        } else {
            [input[at], input[at + 1]]
        }
    }

    /// Append the resampled stereo samples of `input` to `out`.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let frames = input.len() / self.channels;
        if frames == 0 {
            return;
        }
        while self.position + 1.0 <= frames as f64 {
            let index = self.position.floor() as isize;
            let a = self.frame(input, index);
            let b = if index + 1 < frames as isize {
                self.frame(input, index + 1)
            } else {
                a
            };
            let t = (self.position - index as f64) as f32;
            out.push(a[0] + (b[0] - a[0]) * t);
            out.push(a[1] + (b[1] - a[1]) * t);
            self.position += self.step;
        }
        self.position -= frames as f64;
        self.last = self.frame(input, frames as isize - 1);
    }
}

/// One audio source waiting to be mixed: interleaved stereo at [`AUDIO_RATE`].
#[derive(Debug, Default)]
pub struct Track {
    pub samples: VecDeque<f32>,
    pub volume: f32,
}

/// Most audio a source may run ahead of the recording clock before its oldest
/// samples are dropped (keeps sources in sync with the picture).
const MAX_AHEAD_FRAMES: usize = AUDIO_RATE as usize / 4;

/// Mix `frames` stereo frames from all tracks into 16-bit PCM. Missing input is
/// silence (loopback capture delivers nothing while nothing plays).
pub fn mix(tracks: &mut [&mut Track], frames: usize) -> Vec<i16> {
    let mut sum = vec![0.0f32; frames * 2];
    for track in tracks.iter_mut() {
        let available = track.samples.len().min(frames * 2);
        for (value, sample) in sum.iter_mut().zip(track.samples.drain(..available)) {
            *value += sample * track.volume;
        }
        let excess = track.samples.len().saturating_sub(MAX_AHEAD_FRAMES * 2);
        track.samples.drain(..excess - excess % 2);
    }
    sum.into_iter()
        .map(|value| (value.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16)
        .collect()
}
