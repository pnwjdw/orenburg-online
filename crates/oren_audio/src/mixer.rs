use crate::{Footfall, WeaponSound};

mod ambience;
mod engines;
mod feedback;
mod water;
pub use ambience::AmbienceFrame;
pub use engines::EngineSource;
pub use feedback::FeedbackCue;
pub use water::WaterCue;

const VOICES: usize = 24;
const BLOCK: usize = 256;

/// Gain controls are in linear units from zero to one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Bus {
    /// Footsteps and other short player effects.
    Effects,
    /// Engines and vehicle controls.
    Vehicles,
    /// Wind, weather, and nearby water.
    Ambience,
    /// Interface feedback.
    Interface,
}

/// Position and directional basis in world metres.
#[derive(Clone, Copy, Debug)]
pub struct Listener {
    /// Camera location.
    pub position: [f32; 3],
    /// World-space vector pointing to the listener's right ear, normalized.
    pub right: [f32; 3],
}

enum Source {
    Feedback(feedback::Voice),
    Footfall(Footfall),
    Water(water::Voice),
    Weapon(WeaponSound),
}

impl Source {
    fn render(&mut self, output: &mut [f32]) -> usize {
        match self {
            Self::Feedback(sound) => sound.render(output),
            Self::Footfall(sound) => sound.render(output),
            Self::Water(sound) => sound.render(output),
            Self::Weapon(sound) => sound.render(output),
        }
    }

    fn finished(&self) -> bool {
        match self {
            Self::Feedback(sound) => sound.finished(),
            Self::Footfall(sound) => sound.finished(),
            Self::Water(sound) => sound.finished(),
            Self::Weapon(sound) => sound.finished(),
        }
    }
}

struct Voice {
    sound: Source,
    position: [f32; 3],
    range: f32,
    bus: Bus,
    priority: u8,
}

/// Bounded stereo mixer for short contacts and continuous vehicle engines.
pub struct Mixer {
    voices: [Option<Voice>; VOICES],
    engines: engines::Engines,
    ambience: ambience::Ambience,
    immersion: water::Immersion,
    listener: Listener,
    master: f32,
    buses: [f32; 4],
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            voices: std::array::from_fn(|_| None),
            engines: engines::Engines::default(),
            ambience: ambience::Ambience::default(),
            immersion: water::Immersion::default(),
            listener: Listener {
                position: [0.0; 3],
                right: [1.0, 0.0, 0.0],
            },
            master: 1.0,
            buses: [1.0; 4],
        }
    }
}

impl Mixer {
    /// Use a new camera position and orientation, or preserve the previous valid state.
    pub fn update_listener(&mut self, listener: Listener) -> bool {
        let magnitude = dot(listener.right, listener.right);
        if !listener.position.into_iter().all(f32::is_finite)
            || !magnitude.is_finite()
            || (magnitude - 1.0).abs() > 0.02
        {
            return false;
        }
        self.listener = listener;
        true
    }

    /// Update the overall gain. Invalid input leaves the current level in effect.
    pub fn set_master_gain(&mut self, gain: f32) -> bool {
        if !(0.0..=1.0).contains(&gain) {
            return false;
        }
        self.master = gain;
        if gain == 0. {
            self.immersion.clear();
        }
        true
    }

    /// Update one mixer bus. Invalid input leaves the current level in effect.
    pub fn set_bus_gain(&mut self, bus: Bus, gain: f32) -> bool {
        if !(0.0..=1.0).contains(&gain) {
            return false;
        }
        if bus != Bus::Interface && gain == 0. && self.buses[bus as usize] != 0. {
            self.immersion.clear();
        }
        self.buses[bus as usize] = gain;
        true
    }

    /// Smoothly move world sound between air and water, leaving UI feedback dry.
    pub fn set_submersion(&mut self, amount: f32, rate: u32) -> bool {
        self.immersion.set(amount, rate)
    }

    /// Actual current blend and processed frames above 80% wet since device startup.
    pub fn immersion_sample(&self) -> (f32, u64) {
        (self.immersion.amount(), self.immersion.submerged_frames)
    }

    /// Play a short interface or world interaction in the shared voice pool.
    /// Intensity is linear in 0..=1. Menu and chat remain centred and dry.
    /// Invalid positions, sample rates or intensities leave the pool unchanged.
    pub fn play_feedback(
        &mut self,
        cue: FeedbackCue,
        position: [f32; 3],
        intensity: f32,
        seed: u32,
        rate: u32,
    ) -> bool {
        let Some(sound) = feedback::Voice::new(cue, intensity, seed, rate) else {
            return false;
        };
        let (bus, range, priority) = cue.routing();
        self.play_source(Source::Feedback(sound), position, range, bus, priority)
    }

    /// Emit one spatial splash or bubble in the existing effects voice pool.
    pub fn play_water(
        &mut self,
        cue: WaterCue,
        position: [f32; 3],
        force: f32,
        seed: u32,
        rate: u32,
    ) -> bool {
        let Some(sound) = water::Voice::new(cue, force, seed, rate) else {
            return false;
        };
        let priority = match cue {
            WaterCue::Bubbles => 2,
            WaterCue::Wade | WaterCue::Stroke | WaterCue::Pull => 4,
            _ => 7,
        };
        self.play_source(Source::Water(sound), position, 22., Bus::Effects, priority)
    }

    /// Register an original contact at a world point. A full pool gives a slot
    /// to a higher priority contact by replacing the lowest priority voice.
    pub fn play(
        &mut self,
        sound: Footfall,
        position: [f32; 3],
        range: f32,
        bus: Bus,
        priority: u8,
    ) -> bool {
        self.play_source(Source::Footfall(sound), position, range, bus, priority)
    }

    /// Register a weapon sound on the effects bus with the same voice policy.
    pub fn play_weapon(
        &mut self,
        sound: WeaponSound,
        position: [f32; 3],
        range: f32,
        priority: u8,
    ) -> bool {
        self.play_source(
            Source::Weapon(sound),
            position,
            range,
            Bus::Effects,
            priority,
        )
    }

    fn play_source(
        &mut self,
        sound: Source,
        position: [f32; 3],
        range: f32,
        bus: Bus,
        priority: u8,
    ) -> bool {
        if !position.into_iter().all(f32::is_finite) || !(1.0..=300.0).contains(&range) {
            return false;
        }
        let slot = self.voices.iter().position(Option::is_none).or_else(|| {
            self.voices
                .iter()
                .enumerate()
                .filter_map(|(index, voice)| {
                    voice
                        .as_ref()
                        .filter(|voice| voice.priority < priority)
                        .map(|voice| (index, voice.priority))
                })
                .min_by_key(|(_, priority)| *priority)
                .map(|(index, _)| index)
        });
        let Some(index) = slot else {
            return false;
        };
        self.voices[index] = Some(Voice {
            sound,
            position,
            range,
            bus,
            priority,
        });
        true
    }

    /// Apply one complete set of running engines. Missing IDs fade out.
    pub fn update_engines(&mut self, sources: &[EngineSource], rate: u32) -> bool {
        self.engines.update(sources, rate)
    }

    /// Smoothly transition to a measured outdoor environment.
    pub fn update_ambience(&mut self, frame: AmbienceFrame, rate: u32) -> bool {
        self.ambience.set(frame, rate)
    }

    /// Output complete stereo frames. Playback consumes all voices even if a
    /// bus is muted. This function allocates no memory.
    pub fn render(&mut self, output: &mut [[f32; 2]]) {
        let mut scratch = [0.0; BLOCK];
        for block in output.chunks_mut(BLOCK) {
            block.fill([0.0; 2]);
            let mut interface = [[0.; 2]; BLOCK];
            self.ambience
                .render(block, self.master * self.buses[Bus::Ambience as usize]);
            for voice in self.voices.iter_mut().flatten() {
                let [left, right] = if voice.bus == Bus::Interface {
                    [std::f32::consts::FRAC_1_SQRT_2; 2]
                } else {
                    spatial_gains(voice.position, self.listener, voice.range, 0.22)
                };
                let gain = self.master * self.buses[voice.bus as usize];
                let left = left * gain;
                let right = right * gain;
                let count = voice.sound.render(&mut scratch[..block.len()]);
                let target = if voice.bus == Bus::Interface {
                    &mut interface[..block.len()]
                } else {
                    &mut *block
                };
                for ([l, r], &sample) in target.iter_mut().zip(&scratch[..count]) {
                    *l += left * sample;
                    *r += right * sample;
                }
            }
            self.engines.render(
                block,
                &mut scratch[..block.len()],
                self.listener,
                self.master * self.buses[Bus::Vehicles as usize],
            );
            for slot in &mut self.voices {
                if slot.as_ref().is_some_and(|voice| voice.sound.finished()) {
                    *slot = None;
                }
            }
            self.immersion.process(block);
            for ([left, right], [ui_left, ui_right]) in block.iter_mut().zip(interface) {
                *left += ui_left;
                *right += ui_right;
                let peak = left.abs().max(right.abs()).max(1.0);
                *left /= peak;
                *right /= peak;
            }
        }
    }
}

fn spatial_gains(position: [f32; 3], listener: Listener, range: f32, rolloff: f32) -> [f32; 2] {
    let delta = std::array::from_fn(|axis| position[axis] - listener.position[axis]);
    let squared_distance = dot(delta, delta);
    let distance = squared_distance.sqrt();
    if distance >= range {
        return [0.0; 2];
    }
    let envelope = (1.0 - (distance / range).powi(2)).max(0.0);
    let gain = envelope / (1.0 + squared_distance * rolloff);
    let pan = if distance >= 0.001 {
        (dot(delta, listener.right) / distance).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    [
        gain * ((1.0 - pan) * 0.5).sqrt(),
        gain * ((1.0 + pan) * 0.5).sqrt(),
    ]
}

fn dot(left: [f32; 3], right: [f32; 3]) -> f32 {
    left.into_iter().zip(right).map(|(a, b)| a * b).sum()
}
