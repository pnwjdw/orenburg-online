//! Original short cues for the UI, locomotion and street objects. Each voice
//! keeps a small noise filter and a clock. No sample files or callback allocations.

use super::Bus;
use std::f32::consts::TAU;

/// One confirmed menu, chat, movement or world interaction.
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
#[repr(u8)]
pub enum FeedbackCue {
    /// A menu control changed state.
    Menu,
    /// Incoming chat notification.
    Chat,
    /// Push-off at the beginning of a jump.
    Jump,
    /// Hands grip and lift a cardboard box.
    LiftBox,
    /// A box meets a supporting surface.
    PlaceBox,
    /// Fabric and a travelling bag's zip pull.
    Bag,
    /// A canister shifts and its contents slosh.
    Can,
    /// Weight settles onto a seat.
    Sit,
    /// Weight leaves the seat.
    Stand,
    /// The latch releases and the gate swings open.
    GateOpen,
    /// The gate settles against its stop and latches.
    GateClose,
    /// A lightweight fixture breaks on impact.
    Break,
}

impl FeedbackCue {
    /// Bus, audible radius in metres and priority within the shared short voice pool.
    pub(super) fn routing(self) -> (Bus, f32, u8) {
        match self {
            Self::Menu => (Bus::Interface, 1., 10),
            Self::Chat => (Bus::Interface, 1., 11),
            Self::Jump => (Bus::Effects, 13., 6),
            Self::LiftBox => (Bus::Effects, 10., 7),
            Self::PlaceBox => (Bus::Effects, 15., 7),
            Self::Bag => (Bus::Effects, 9., 5),
            Self::Can => (Bus::Effects, 14., 7),
            Self::Sit | Self::Stand => (Bus::Effects, 11., 6),
            Self::GateOpen | Self::GateClose => (Bus::Effects, 24., 8),
            Self::Break => (Bus::Effects, 32., 9),
        }
    }

    fn duration(self) -> f32 {
        match self {
            Self::Menu => 0.064,
            Self::Chat => 0.23,
            Self::Jump => 0.31,
            Self::LiftBox => 0.365,
            Self::PlaceBox => 0.32,
            Self::Bag => 0.47,
            Self::Can => 0.57,
            Self::Sit => 0.50,
            Self::Stand => 0.425,
            Self::GateOpen => 0.72,
            Self::GateClose => 0.68,
            Self::Break => 0.64,
        }
    }
}

pub(super) struct Voice {
    cue: FeedbackCue,
    age: u32,
    length: u32,
    dt: f32,
    gain: f32,
    pitch: f32,
    seed: u32,
    memory: [f32; 3],
    poles: [f32; 3],
    noise_gain: f32,
}

impl Voice {
    pub(super) fn new(cue: FeedbackCue, intensity: f32, seed: u32, rate: u32) -> Option<Self> {
        if !(8_000..=384_000).contains(&rate) || !(0.0..=1.0).contains(&intensity) {
            return None;
        }
        let dt = 1. / rate as f32;
        // Mix even adjacent input seeds. The UI pitches stay fixed.
        let seed = seed
            .wrapping_mul(0x9e37_79b9)
            .wrapping_add(0x68bc_21eb)
            .max(1);
        let pitch = if matches!(cue, FeedbackCue::Menu | FeedbackCue::Chat) {
            1.
        } else {
            0.965 + 0.07 * ((seed >> 16) as f32 / 65535.)
        };
        Some(Self {
            cue,
            age: 0,
            length: (cue.duration() * rate as f32).round() as u32,
            dt,
            gain: intensity,
            pitch,
            seed,
            memory: [0.; 3],
            poles: [160., 900., 3500.].map(|hz| 1. - (-TAU * hz * dt).exp()),
            noise_gain: (rate as f32 / 48_000.).sqrt(),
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
            let white = ((self.seed >> 8) as f32 / 8_388_608. - 1.) * self.noise_gain;
            for (s, k) in self.memory.iter_mut().zip(self.poles) {
                *s += k * (white - *s);
            }
            let [low, mid, high] = self.memory;
            let excitation = Excitation {
                time: self.age as f32 * self.dt,
                pitch: self.pitch,
                body: mid - low,
                brush: high - mid,
            };
            let fade = ((self.length - self.age - 1) as f32 * self.dt * 125.).min(1.);
            *sample = excitation.sample(self.cue) * fade * self.gain;
            self.age += 1;
        }
        n
    }
}

struct Excitation {
    time: f32,
    pitch: f32,
    body: f32,
    brush: f32,
}

/// A finite transient. The attack and the decay are both measured in seconds.
fn burst(t: f32, attack: f32, decay: f32) -> f32 {
    if !(0.0..attack + decay).contains(&t) {
        0.
    } else if t < attack {
        t / attack
    } else {
        let remaining = 1. - (t - attack) / decay;
        remaining * remaining
    }
}

impl Excitation {
    /// A short damped resonance excited at a contact.
    fn ring(&self, start: f32, hz: f32, decay: f32) -> f32 {
        let age = self.time - start;
        if !(0.0..decay + 0.002).contains(&age) {
            return 0.;
        }
        burst(age, 0.002, decay) * (TAU * hz * self.pitch * age).sin()
    }

    fn sample(&self, cue: FeedbackCue) -> f32 {
        let t = self.time;
        let b = self.body;
        let s = self.brush;
        match cue {
            FeedbackCue::Menu => {
                // Button travel, then a smaller mechanical rebound.
                0.095 * self.ring(0., 1260., 0.035)
                    + 0.06 * self.ring(0.012, 865., 0.041)
                    + 0.15 * s * burst(t, 0.001, 0.018)
            }
            FeedbackCue::Chat => {
                // A short, consonant upward interval leaves speech intelligible.
                0.104 * self.ring(0., 740., 0.12)
                    + 0.082 * self.ring(0.060, 988., 0.16)
                    + 0.016 * self.ring(0.060, 1976., 0.07)
            }
            FeedbackCue::Jump => {
                // Shoe flex and a cloth rush after push-off.
                0.21 * self.ring(0., 107., 0.10)
                    + (0.28 * b + 0.16 * s) * burst(t, 0.004, 0.096)
                    + (0.35 * b + 0.10 * s) * burst(t - 0.017, 0.085, 0.20)
            }
            FeedbackCue::LiftBox => {
                // Stiff paper crinkles under each palm, then the base slides free.
                (0.32 * s + 0.20 * b)
                    * (burst(t, 0.009, 0.12) + 0.73 * burst(t - 0.105, 0.017, 0.13))
                    + 0.11 * self.ring(0.025, 178., 0.115)
                    + (0.28 * b + 0.12 * s) * burst(t - 0.16, 0.065, 0.13)
            }
            FeedbackCue::PlaceBox => {
                // Low hollow wall and a delayed flap striking the lid.
                0.30 * self.ring(0., 96., 0.235)
                    + 0.13 * self.ring(0., 182., 0.16)
                    + (0.25 * b + 0.16 * s) * burst(t, 0.0015, 0.102)
                    + 0.079 * self.ring(0.076, 273., 0.17)
                    + 0.17 * s * burst(t - 0.074, 0.003, 0.154)
            }
            FeedbackCue::Bag => {
                let seams = 0.84 + 0.16 * (TAU * t * (64. - 33. * t)).sin();
                (0.46 * b + 0.32 * s)
                    * seams
                    * (burst(t, 0.052, 0.25) + 0.69 * burst(t - 0.158, 0.082, 0.22))
                    + 0.057 * self.ring(0.113, 1684., 0.076)
                    + 0.042 * self.ring(0.169, 2140., 0.059)
            }
            FeedbackCue::Can => {
                let slosh = burst(t - 0.028, 0.079, 0.26) + 0.68 * burst(t - 0.23, 0.07, 0.25);
                (0.38 * b + 0.11 * s) * slosh
                    + 0.12 * self.ring(0., 478., 0.27)
                    + 0.072 * self.ring(0., 1145., 0.16)
                    + 0.081 * self.ring(0.19, 478., 0.20)
                    + 0.088 * self.ring(0.075, 133., 0.21)
            }
            FeedbackCue::Sit => {
                let wood = (TAU * self.pitch * t * (288. - 155. * t)).sin();
                (0.31 * b + 0.14 * s) * burst(t, 0.092, 0.22)
                    + 0.19 * self.ring(0.095, 103., 0.24)
                    + (0.068 * wood + 0.08 * b) * burst(t - 0.10, 0.081, 0.31)
            }
            FeedbackCue::Stand => {
                let unload = (TAU * self.pitch * t * (167. + 193. * t)).sin();
                (0.067 * unload + 0.13 * b) * burst(t, 0.038, 0.23)
                    + (0.24 * s + 0.20 * b) * burst(t - 0.042, 0.085, 0.29)
            }
            FeedbackCue::GateOpen => self.gate(true),
            FeedbackCue::GateClose => self.gate(false),
            FeedbackCue::Break => {
                // Initial fracture, two lighter contacts and a scattering tail.
                (0.40 * b + 0.58 * s) * burst(t, 0.001, 0.136)
                    + 0.24 * self.ring(0., 142., 0.155)
                    + 0.14 * self.ring(0.012, 393., 0.20)
                    + (0.19 * b + 0.29 * s) * burst(t - 0.067, 0.002, 0.24)
                    + 0.082 * self.ring(0.175, 837., 0.24)
                    + 0.055 * self.ring(0.31, 1363., 0.19)
                    + 0.18 * s * burst(t - 0.18, 0.023, 0.43)
            }
        }
    }

    fn gate(&self, opening: bool) -> f32 {
        let t = self.time;
        let (start, hz, slope, stop) = if opening {
            (0.068, 320., 170., 0.)
        } else {
            (0., 512., -202., 0.384)
        };
        let age = (t - start).max(0.);
        // The hinge sticks and releases during the sweep. Integrating a linear
        // change in pitch gives the quadratic phase term.
        let wobble = (TAU * 9. * age).sin();
        let phase = TAU * self.pitch * age * (hz + slope * age) + 1.2 * wobble;
        let motion = if opening {
            burst(age, 0.108, 0.53)
        } else {
            burst(age, 0.078, 0.32)
        };
        let hinge = motion
            * (0.78 + 0.22 * wobble)
            * (0.081 * phase.sin() + 0.034 * (phase * 2.013).sin() + 0.15 * self.body);
        let latch = 0.15 * self.ring(stop, 821., 0.14)
            + 0.081 * self.ring(stop + 0.024, 1298., 0.11)
            + 0.29 * self.brush * burst(t - stop, 0.001, 0.082);
        let frame = if opening {
            0.085 * self.ring(0.044, 202., 0.16)
        } else {
            0.28 * self.ring(stop, 124., 0.277) + 0.123 * self.ring(stop, 282., 0.24)
        };
        hinge + latch + frame
    }
}
