//! Original procedural splashes and a rate-independent submerged listener.
use std::f32::consts::TAU;

/// One physical transition or motion of an actor in water.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaterCue {
    /// First contact at the bank.
    Enter,
    /// Last wet step on leaving the water.
    Exit,
    /// Shallow-water footstep.
    Wade,
    /// Hand pulling through the surface.
    Stroke,
    /// Breaking the surface on descent.
    Dive,
    /// Emerging through the water.
    Surface,
    /// Pull below the waterline.
    Pull,
    /// Small group of exhaled bubbles.
    Bubbles,
}

pub(super) struct Voice {
    seed: u32,
    age: u32,
    length: u32,
    dt: f32,
    gain: f32,
    high: f32,
    low: f32,
    outer: f32,
    inner: f32,
    tone: f32,
    phase: f32,
    air: f32,
    wash: f32,
}

impl Voice {
    pub(super) fn new(cue: WaterCue, force: f32, seed: u32, rate: u32) -> Option<Self> {
        if !(8000..=384_000).contains(&rate) || !(0.0..=1.0).contains(&force) {
            return None;
        }
        // Length, noise band, bubble pitch, wash and air-pocket energy.
        let (seconds, hz, tone, wash, air) = match cue {
            WaterCue::Enter => (0.62, 3400., 195., 0.46, 0.12),
            WaterCue::Exit => (0.48, 4200., 440., 0.24, 0.045),
            WaterCue::Wade => (0.23, 3100., 260., 0.31, 0.08),
            WaterCue::Stroke => (0.40, 1900., 320., 0.42, 0.10),
            WaterCue::Dive => (0.72, 1150., 145., 0.57, 0.18),
            WaterCue::Surface => (0.57, 3600., 395., 0.38, 0.12),
            WaterCue::Pull => (0.46, 610., 130., 0.41, 0.095),
            WaterCue::Bubbles => (0.63, 850., 275., 0.07, 0.115),
        };
        let dt = 1. / rate as f32;
        let pole = |hz: f32| 1. - (-TAU * hz * dt).exp();
        let pitch = 0.88 + 0.24 * ((seed >> 8) & 255) as f32 / 255.;
        Some(Self {
            seed: seed | 1,
            age: 0,
            length: (seconds * rate as f32) as u32,
            dt,
            gain: force,
            high: 0.,
            low: 0.,
            outer: pole(hz),
            inner: pole(115.),
            tone: tone * pitch,
            phase: 0.,
            air,
            wash,
        })
    }
    pub(super) fn finished(&self) -> bool {
        self.age >= self.length
    }

    pub(super) fn render(&mut self, buffer: &mut [f32]) -> usize {
        let n = buffer.len().min((self.length - self.age) as usize);
        for sample in &mut buffer[..n] {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            let noise = (self.seed >> 8) as f32 / 8_388_608. - 1.;
            self.high += self.outer * (noise - self.high);
            self.low += self.inner * (self.high - self.low);
            let u = self.age as f32 / self.length as f32;
            let t = self.age as f32 * self.dt;
            // Each shrinking pocket rises in pitch. Leave a quiet tail
            // between bursts rather than sustaining a whistle.
            let bubble = (u * 4.6 + 0.12 * u * u).fract();
            let pitch = self.tone * (0.78 + 0.76 * bubble + 0.12 * (37. * t).sin());
            self.phase = (self.phase + pitch * self.dt).fract();
            let ring = (TAU * self.phase).sin() * (bubble * 10.).min(1.) * (1. - bubble).powi(4);
            let surge = 0.73 + 0.27 * (39. * t + u).cos();
            let attack = (t * 90.).min(1.);
            *sample = self.gain
                * attack
                * (1. - u).powi(2)
                * (self.wash * (self.high - self.low) * surge + self.air * ring);
            self.age += 1;
        }
        n
    }
}

#[derive(Default)]
pub(super) struct Immersion {
    target: f32,
    blend: f32,
    transition: f32,
    pole: f32,
    state: [[f32; 2]; 2],
    pub(super) submerged_frames: u64,
}
impl Immersion {
    pub(super) fn amount(&self) -> f32 {
        self.blend
    }
    pub(super) fn set(&mut self, amount: f32, rate: u32) -> bool {
        if !(0.0..=1.0).contains(&amount) || !(8000..=384_000).contains(&rate) {
            return false;
        }
        self.target = amount;
        self.transition = 1. - (-1. / (rate as f32 * 0.042)).exp();
        self.pole = 1. - (-TAU * 820. / rate as f32).exp();
        true
    }
    pub(super) fn clear(&mut self) {
        self.state = Default::default();
    }
    pub(super) fn process(&mut self, block: &mut [[f32; 2]]) {
        if self.target == 0. && self.blend == 0. {
            return;
        }
        for frame in block {
            self.blend += (self.target - self.blend) * self.transition;
            if self.blend > 0.8 {
                self.submerged_frames = self.submerged_frames.saturating_add(1);
            }
            if self.target == 0. && self.blend < 0.00001 {
                self.blend = 0.;
                self.clear();
                break;
            }
            for (sample, [first, second]) in frame.iter_mut().zip(&mut self.state) {
                *first += self.pole * (*sample - *first);
                *second += self.pole * (*first - *second);
                *sample += self.blend * (*second * 0.69 - *sample);
            }
        }
    }
}
