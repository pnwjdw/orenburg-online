//! Original synthesized weapon sounds: shots per class, empty trigger, reload,
//! surface impacts and ricochets. Rendering allocates nothing.

/// What happened, as far as the sound is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponCue {
    /// A punch landing or swinging.
    Punch,
    /// Pistol shot.
    Pistol,
    /// Heavy pistol shot.
    HeavyPistol,
    /// Compact automatic shot.
    Compact,
    /// Shotgun shot.
    Shotgun,
    /// Rifle shot.
    Rifle,
    /// Scoped rifle shot.
    Scoped,
    /// Dry click on an empty magazine.
    Empty,
    /// Magazine out and in.
    Reload,
    /// Bullet into concrete, brick, asphalt or plaster.
    ImpactHard,
    /// Bullet into metal or a car body.
    ImpactMetal,
    /// Bullet into soil, grass, gravel or snow.
    ImpactSoft,
    /// Bullet through glass.
    ImpactGlass,
    /// Bullet into wood or plastic.
    ImpactWood,
    /// Bullet into water.
    ImpactWater,
    /// Bullet into a body.
    ImpactFlesh,
    /// A bullet glancing off.
    Ricochet,
    /// A brass casing landing on a hard surface.
    Casing,
    /// A plastic shotgun shell landing.
    Shell,
    /// A far shot: low, muffled, long tail.
    DistantShot,
    /// A bullet passing close to the listener.
    Whiz,
    /// Interface confirmation of a hit.
    HitMarker,
    /// Interface confirmation of a head hit.
    HeadMarker,
    /// Drawing or switching a weapon.
    Draw,
    /// Shotgun pump after a shot.
    Pump,
    /// Scoped rifle bolt after a shot.
    Bolt,
    /// Magazine out.
    MagOut,
    /// Magazine in.
    MagIn,
    /// A punch through the air.
    Swing,
    /// A shot's reflection from nearby walls: dull, delayed, decaying.
    Echo,
    /// A hard vehicle impact: crunching metal.
    Crash,
    /// A light vehicle impact or scrape.
    Scrape,
    /// Breaking glass.
    GlassShatter,
    /// Air leaving a punctured tyre.
    TireHiss,
    /// A detached part hitting the asphalt.
    PartDrop,
    /// Turn-signal relay closing (lamp on).
    RelayOn,
    /// Turn-signal relay opening (lamp off).
    RelayOff,
    /// One honk of a two-tone car horn.
    Horn,
    /// A wiper blade sweeping the glass.
    Wiper,
}

impl WeaponCue {
    /// Every cue, for completeness tests.
    pub const ALL: [Self; 39] = [
        Self::Punch,
        Self::Pistol,
        Self::HeavyPistol,
        Self::Compact,
        Self::Shotgun,
        Self::Rifle,
        Self::Scoped,
        Self::Empty,
        Self::Reload,
        Self::ImpactHard,
        Self::ImpactMetal,
        Self::ImpactSoft,
        Self::ImpactGlass,
        Self::ImpactWood,
        Self::ImpactWater,
        Self::ImpactFlesh,
        Self::Ricochet,
        Self::Casing,
        Self::Shell,
        Self::DistantShot,
        Self::Whiz,
        Self::HitMarker,
        Self::HeadMarker,
        Self::Draw,
        Self::Pump,
        Self::Bolt,
        Self::MagOut,
        Self::MagIn,
        Self::Swing,
        Self::Echo,
        Self::Crash,
        Self::Scrape,
        Self::GlassShatter,
        Self::TireHiss,
        Self::PartDrop,
        Self::RelayOn,
        Self::RelayOff,
        Self::Horn,
        Self::Wiper,
    ];
}

#[derive(Clone, Copy, Debug)]
struct Recipe {
    seconds: f32,
    gain: f32,
    /// Noise low-pass coefficient (0..1, higher is brighter).
    brightness: f32,
    crack_decay: f32,
    thump_hz: f32,
    thump_decay: f32,
    thump_gain: f32,
    tail_decay: f32,
    tail_gain: f32,
    tone_from: f32,
    tone_to: f32,
    tone_decay: f32,
    tone_gain: f32,
    /// Second click time for mechanical sounds, seconds (0 = none).
    second_click: f32,
    /// Mix of the tone toward a square wave (0 = sine), for horns.
    tone_square: f32,
    /// Second tone at this ratio of the first (0 = none), for two-tone horns.
    tone_ratio: f32,
}

const fn recipe(cue: WeaponCue) -> Recipe {
    let base = Recipe {
        seconds: 0.3,
        gain: 0.8,
        brightness: 0.5,
        crack_decay: 0.02,
        thump_hz: 120.0,
        thump_decay: 0.03,
        thump_gain: 0.5,
        tail_decay: 0.0,
        tail_gain: 0.0,
        tone_from: 0.0,
        tone_to: 0.0,
        tone_decay: 0.1,
        tone_gain: 0.0,
        second_click: 0.0,
        tone_square: 0.0,
        tone_ratio: 0.0,
    };
    match cue {
        WeaponCue::RelayOn => Recipe {
            seconds: 0.05,
            gain: 0.35,
            brightness: 0.9,
            crack_decay: 0.002,
            thump_hz: 1_900.0,
            thump_decay: 0.004,
            thump_gain: 0.6,
            ..base
        },
        WeaponCue::RelayOff => Recipe {
            seconds: 0.05,
            gain: 0.25,
            brightness: 0.8,
            crack_decay: 0.002,
            thump_hz: 1_400.0,
            thump_decay: 0.003,
            thump_gain: 0.5,
            ..base
        },
        WeaponCue::Wiper => Recipe {
            seconds: 0.45,
            gain: 0.18,
            brightness: 0.35,
            crack_decay: 0.25,
            thump_hz: 60.0,
            thump_decay: 0.05,
            thump_gain: 0.15,
            ..base
        },
        WeaponCue::Horn => Recipe {
            seconds: 0.6,
            gain: 0.7,
            brightness: 0.2,
            crack_decay: 0.001,
            thump_gain: 0.0,
            tone_from: 410.0,
            tone_to: 405.0,
            tone_decay: 30.0,
            tone_gain: 0.45,
            tone_square: 0.55,
            tone_ratio: 1.26,
            ..base
        },
        WeaponCue::Punch => Recipe {
            seconds: 0.14,
            gain: 0.55,
            brightness: 0.2,
            thump_hz: 90.0,
            thump_gain: 0.8,
            ..base
        },
        WeaponCue::Pistol => Recipe {
            seconds: 0.5,
            gain: 0.95,
            brightness: 0.55,
            crack_decay: 0.018,
            thump_hz: 140.0,
            thump_gain: 0.6,
            tail_decay: 0.12,
            tail_gain: 0.16,
            ..base
        },
        WeaponCue::HeavyPistol => Recipe {
            seconds: 0.75,
            gain: 1.0,
            brightness: 0.45,
            crack_decay: 0.03,
            thump_hz: 95.0,
            thump_decay: 0.05,
            thump_gain: 0.9,
            tail_decay: 0.2,
            tail_gain: 0.2,
            ..base
        },
        WeaponCue::Compact => Recipe {
            seconds: 0.38,
            gain: 0.85,
            brightness: 0.6,
            crack_decay: 0.014,
            thump_hz: 160.0,
            thump_decay: 0.025,
            tail_decay: 0.09,
            tail_gain: 0.12,
            ..base
        },
        WeaponCue::Shotgun => Recipe {
            seconds: 0.95,
            gain: 1.0,
            brightness: 0.35,
            crack_decay: 0.045,
            thump_hz: 70.0,
            thump_decay: 0.08,
            thump_gain: 1.0,
            tail_decay: 0.3,
            tail_gain: 0.25,
            ..base
        },
        WeaponCue::Rifle => Recipe {
            seconds: 0.65,
            gain: 1.0,
            brightness: 0.7,
            crack_decay: 0.02,
            thump_hz: 120.0,
            thump_decay: 0.035,
            thump_gain: 0.7,
            tail_decay: 0.18,
            tail_gain: 0.2,
            ..base
        },
        WeaponCue::Scoped => Recipe {
            seconds: 1.15,
            gain: 1.0,
            brightness: 0.65,
            crack_decay: 0.03,
            thump_hz: 85.0,
            thump_decay: 0.06,
            thump_gain: 0.95,
            tail_decay: 0.4,
            tail_gain: 0.25,
            ..base
        },
        WeaponCue::Empty => Recipe {
            seconds: 0.05,
            gain: 0.4,
            brightness: 0.95,
            crack_decay: 0.004,
            thump_gain: 0.0,
            ..base
        },
        WeaponCue::Reload => Recipe {
            seconds: 0.32,
            gain: 0.45,
            brightness: 0.9,
            crack_decay: 0.006,
            thump_hz: 300.0,
            thump_decay: 0.01,
            thump_gain: 0.2,
            second_click: 0.2,
            ..base
        },
        WeaponCue::ImpactHard => Recipe {
            seconds: 0.16,
            gain: 0.6,
            brightness: 0.4,
            crack_decay: 0.012,
            thump_hz: 200.0,
            thump_decay: 0.02,
            thump_gain: 0.3,
            ..base
        },
        WeaponCue::ImpactMetal => Recipe {
            seconds: 0.4,
            gain: 0.6,
            brightness: 0.75,
            crack_decay: 0.006,
            thump_gain: 0.1,
            tone_from: 1800.0,
            tone_to: 1750.0,
            tone_decay: 0.12,
            tone_gain: 0.35,
            ..base
        },
        WeaponCue::ImpactSoft => Recipe {
            seconds: 0.13,
            gain: 0.45,
            brightness: 0.15,
            crack_decay: 0.015,
            thump_hz: 80.0,
            thump_gain: 0.4,
            ..base
        },
        WeaponCue::ImpactGlass => Recipe {
            seconds: 0.3,
            gain: 0.55,
            brightness: 0.92,
            crack_decay: 0.03,
            thump_gain: 0.0,
            tone_from: 3200.0,
            tone_to: 3000.0,
            tone_decay: 0.05,
            tone_gain: 0.25,
            ..base
        },
        WeaponCue::ImpactWood => Recipe {
            seconds: 0.15,
            gain: 0.55,
            brightness: 0.3,
            crack_decay: 0.01,
            thump_hz: 260.0,
            thump_decay: 0.025,
            thump_gain: 0.5,
            ..base
        },
        WeaponCue::ImpactWater => Recipe {
            seconds: 0.32,
            gain: 0.45,
            brightness: 0.2,
            crack_decay: 0.06,
            thump_hz: 60.0,
            thump_gain: 0.3,
            ..base
        },
        WeaponCue::ImpactFlesh => Recipe {
            seconds: 0.14,
            gain: 0.5,
            brightness: 0.15,
            crack_decay: 0.01,
            thump_hz: 110.0,
            thump_decay: 0.04,
            thump_gain: 0.7,
            ..base
        },
        WeaponCue::Casing => Recipe {
            seconds: 0.18,
            gain: 0.25,
            brightness: 0.9,
            crack_decay: 0.003,
            thump_gain: 0.0,
            tone_from: 5200.0,
            tone_to: 5100.0,
            tone_decay: 0.05,
            tone_gain: 0.3,
            second_click: 0.07,
            ..base
        },
        WeaponCue::Shell => Recipe {
            seconds: 0.12,
            gain: 0.25,
            brightness: 0.35,
            crack_decay: 0.006,
            thump_hz: 420.0,
            thump_decay: 0.01,
            thump_gain: 0.3,
            second_click: 0.05,
            ..base
        },
        WeaponCue::DistantShot => Recipe {
            seconds: 1.2,
            gain: 0.7,
            brightness: 0.08,
            crack_decay: 0.05,
            thump_hz: 60.0,
            thump_decay: 0.15,
            thump_gain: 0.9,
            tail_decay: 0.5,
            tail_gain: 0.3,
            ..base
        },
        WeaponCue::Whiz => Recipe {
            seconds: 0.25,
            gain: 0.5,
            brightness: 0.7,
            crack_decay: 0.002,
            thump_gain: 0.0,
            tone_from: 3800.0,
            tone_to: 1500.0,
            tone_decay: 0.1,
            tone_gain: 0.4,
            ..base
        },
        WeaponCue::HitMarker => Recipe {
            seconds: 0.06,
            gain: 0.35,
            brightness: 0.9,
            crack_decay: 0.002,
            thump_gain: 0.0,
            tone_from: 2400.0,
            tone_to: 2400.0,
            tone_decay: 0.03,
            tone_gain: 0.4,
            ..base
        },
        WeaponCue::HeadMarker => Recipe {
            seconds: 0.1,
            gain: 0.4,
            brightness: 0.9,
            crack_decay: 0.002,
            thump_gain: 0.0,
            tone_from: 3600.0,
            tone_to: 3600.0,
            tone_decay: 0.05,
            tone_gain: 0.45,
            second_click: 0.04,
            ..base
        },
        WeaponCue::Draw => Recipe {
            seconds: 0.25,
            gain: 0.3,
            brightness: 0.3,
            crack_decay: 0.02,
            thump_gain: 0.0,
            second_click: 0.12,
            ..base
        },
        WeaponCue::Pump => Recipe {
            seconds: 0.3,
            gain: 0.5,
            brightness: 0.7,
            crack_decay: 0.008,
            thump_hz: 180.0,
            thump_decay: 0.015,
            thump_gain: 0.3,
            second_click: 0.15,
            ..base
        },
        WeaponCue::Bolt => Recipe {
            seconds: 0.45,
            gain: 0.45,
            brightness: 0.8,
            crack_decay: 0.006,
            thump_hz: 220.0,
            thump_decay: 0.01,
            thump_gain: 0.2,
            second_click: 0.25,
            ..base
        },
        WeaponCue::MagOut => Recipe {
            seconds: 0.12,
            gain: 0.4,
            brightness: 0.85,
            crack_decay: 0.005,
            thump_hz: 260.0,
            thump_decay: 0.01,
            thump_gain: 0.3,
            ..base
        },
        WeaponCue::MagIn => Recipe {
            seconds: 0.15,
            gain: 0.45,
            brightness: 0.9,
            crack_decay: 0.004,
            thump_hz: 300.0,
            thump_decay: 0.012,
            thump_gain: 0.4,
            second_click: 0.06,
            ..base
        },
        WeaponCue::Swing => Recipe {
            seconds: 0.18,
            gain: 0.3,
            brightness: 0.25,
            crack_decay: 0.06,
            thump_gain: 0.0,
            ..base
        },
        WeaponCue::Crash => Recipe {
            seconds: 0.9,
            gain: 1.0,
            brightness: 0.45,
            crack_decay: 0.09,
            thump_hz: 55.0,
            thump_decay: 0.12,
            thump_gain: 1.0,
            tail_decay: 0.3,
            tail_gain: 0.35,
            tone_from: 900.0,
            tone_to: 600.0,
            tone_decay: 0.2,
            tone_gain: 0.15,
            second_click: 0.07,
            ..base
        },
        WeaponCue::Scrape => Recipe {
            seconds: 0.45,
            gain: 0.6,
            brightness: 0.6,
            crack_decay: 0.12,
            thump_hz: 90.0,
            thump_decay: 0.05,
            thump_gain: 0.4,
            tone_from: 1400.0,
            tone_to: 1100.0,
            tone_decay: 0.15,
            tone_gain: 0.12,
            ..base
        },
        WeaponCue::GlassShatter => Recipe {
            seconds: 0.7,
            gain: 0.7,
            brightness: 0.95,
            crack_decay: 0.06,
            thump_gain: 0.0,
            tail_decay: 0.25,
            tail_gain: 0.3,
            tone_from: 4200.0,
            tone_to: 2800.0,
            tone_decay: 0.12,
            tone_gain: 0.25,
            second_click: 0.09,
            ..base
        },
        WeaponCue::TireHiss => Recipe {
            seconds: 1.2,
            gain: 0.45,
            brightness: 0.85,
            crack_decay: 0.5,
            thump_gain: 0.0,
            ..base
        },
        WeaponCue::PartDrop => Recipe {
            seconds: 0.5,
            gain: 0.6,
            brightness: 0.55,
            crack_decay: 0.02,
            thump_hz: 140.0,
            thump_decay: 0.04,
            thump_gain: 0.5,
            tone_from: 1250.0,
            tone_to: 1180.0,
            tone_decay: 0.14,
            tone_gain: 0.25,
            second_click: 0.18,
            ..base
        },
        WeaponCue::Echo => Recipe {
            seconds: 0.9,
            gain: 0.35,
            brightness: 0.12,
            crack_decay: 0.04,
            thump_hz: 70.0,
            thump_decay: 0.09,
            thump_gain: 0.35,
            tail_decay: 0.35,
            tail_gain: 0.3,
            ..base
        },
        WeaponCue::Ricochet => Recipe {
            seconds: 0.4,
            gain: 0.5,
            brightness: 0.6,
            crack_decay: 0.004,
            thump_gain: 0.0,
            tone_from: 2600.0,
            tone_to: 900.0,
            tone_decay: 0.18,
            tone_gain: 0.4,
            ..base
        },
    }
}

/// One playing weapon sound.
#[derive(Clone, Debug)]
pub struct WeaponSound {
    recipe: Recipe,
    rate: f32,
    frame: u32,
    length: u32,
    seed: u32,
    crack: f32,
    tail: f32,
    tone_phase: f32,
    second_phase: f32,
}

impl WeaponSound {
    /// Start a sound at `rate` samples per second. `seed` varies each shot.
    pub fn start(cue: WeaponCue, seed: u32, rate: u32) -> Option<Self> {
        if !(8_000..=192_000).contains(&rate) {
            return None;
        }
        let mut recipe = recipe(cue);
        // Each shot differs by up to ±3% in pitch, brightness and decay (§M7.4).
        let variation = |salt: u32| {
            let mixed = (seed ^ salt).wrapping_mul(0x9e37_79b9).rotate_left(13);
            1.0 + ((mixed % 6_001) as f32 / 6_000.0 - 0.5) * 0.06
        };
        recipe.thump_hz *= variation(0x51);
        recipe.tone_from *= variation(0x52);
        recipe.tone_to *= variation(0x52);
        recipe.brightness = (recipe.brightness * variation(0x53)).min(0.99);
        recipe.crack_decay *= variation(0x54);
        let rate = rate as f32;
        Some(Self {
            recipe,
            rate,
            frame: 0,
            length: (recipe.seconds * rate) as u32,
            seed: seed | 1,
            crack: 0.0,
            tail: 0.0,
            tone_phase: 0.0,
            second_phase: 0.0,
        })
    }

    /// True once every sample has been produced.
    pub fn finished(&self) -> bool {
        self.frame >= self.length
    }

    fn noise(&mut self) -> f32 {
        // xorshift32
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// Write the next samples, returning how many were produced.
    pub fn render(&mut self, output: &mut [f32]) -> usize {
        let r = self.recipe;
        let mut count = 0;
        for sample in output.iter_mut() {
            if self.finished() {
                break;
            }
            let t = self.frame as f32 / self.rate;
            let n = self.noise();
            self.crack += (n - self.crack) * r.brightness;
            self.tail += (n - self.tail) * (r.brightness * 0.25);
            let click_at = |start: f32| {
                let local = t - start;
                if local >= 0.0 {
                    (-local / r.crack_decay.max(1e-4)).exp()
                } else {
                    0.0
                }
            };
            let crack = self.crack
                * (click_at(0.0)
                    + if r.second_click > 0.0 {
                        click_at(r.second_click)
                    } else {
                        0.0
                    });
            let thump = (std::f32::consts::TAU * r.thump_hz * t).sin()
                * (-t / r.thump_decay.max(1e-4)).exp()
                * r.thump_gain;
            let tail = if r.tail_gain > 0.0 {
                self.tail * (-t / r.tail_decay.max(1e-4)).exp() * r.tail_gain
            } else {
                0.0
            };
            let tone = if r.tone_gain > 0.0 {
                let progress = (t / r.seconds.max(1e-3)).min(1.0);
                let frequency = r.tone_from + (r.tone_to - r.tone_from) * progress;
                self.tone_phase = (self.tone_phase + std::f32::consts::TAU * frequency / self.rate)
                    % std::f32::consts::TAU;
                let shape = |phase: f32| {
                    let sine = phase.sin();
                    sine + (sine.signum() * 0.7 - sine) * r.tone_square
                };
                let mut wave = shape(self.tone_phase);
                if r.tone_ratio > 0.0 {
                    self.second_phase = (self.second_phase
                        + std::f32::consts::TAU * frequency * r.tone_ratio / self.rate)
                        % std::f32::consts::TAU;
                    wave = (wave + shape(self.second_phase)) * 0.6;
                }
                // A 15 ms attack keeps sustained tones from clicking.
                let attack = (t / 0.015).min(1.0);
                wave * attack * (-t / r.tone_decay.max(1e-4)).exp() * r.tone_gain
            } else {
                0.0
            };
            // Short fade-out removes the cut at the end.
            let remaining = (self.length - self.frame) as f32 / self.rate;
            let fade = (remaining / 0.01).min(1.0);
            *sample = ((crack + thump + tail + tone) * r.gain * fade).clamp(-1.0, 1.0);
            self.frame += 1;
            count += 1;
        }
        count
    }
}
