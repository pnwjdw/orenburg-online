use serde::Deserialize;
use std::{error::Error, f32::consts::TAU, fmt};

/// Physical surface under the foot at contact.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Surface {
    /// Paved roadway.
    Asphalt,
    /// A tile or stone paving slab.
    Tile,
    /// Packed soil.
    Dirt,
    /// Loose stones.
    Gravel,
    /// Vegetated ground.
    Grass,
    /// Loose dry sand.
    Sand,
    /// Soft, wet ground.
    Mud,
    /// A concrete floor or block.
    Concrete,
    /// A metal plate, stair, or grating.
    Metal,
    /// Snow cover.
    Snow,
    /// Exposed ice.
    Ice,
    /// Shallow water or a puddle with a firm bottom.
    Water,
}

const SURFACE_COUNT: usize = 12;
const FULL_SURFACE_SET: u16 = (1 << SURFACE_COUNT) - 1;

/// Movement that created the contact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// A normal single footfall.
    Step,
    /// A running or sprinting footfall.
    Run,
    /// Initial contact when placing weight on the ground after a fall.
    Landing,
}

/// Authored data or a contact could not be admitted to the sound generator.
#[derive(Debug)]
pub enum FootfallError {
    /// The RON document does not match the sound profile schema.
    Parse(ron::error::SpannedError),
    /// The bank lacks a valid, unique entry for every supported surface.
    Profile,
    /// A contact intensity, wetness, or output sample rate is outside its domain.
    Contact,
}

impl fmt::Display for FootfallError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(error) => write!(output, "Не удалось прочитать профили шагов: {error}"),
            Self::Profile => write!(output, "Неполный или неверный банк поверхностей шагов"),
            Self::Contact => write!(output, "Некорректная частота, сила или влажность шага"),
        }
    }
}

impl Error for FootfallError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Parse(error) => Some(error),
            Self::Profile | Self::Contact => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    surface: Surface,
    seconds: f32,
    strike_hz: f32,
    decay_per_second: f32,
    strike: f32,
    grit: f32,
    hiss: f32,
}

/// Validated footfall profiles, one for every supported surface.
pub struct FootfallBank([Profile; SURFACE_COUNT]);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    version: u32,
    profiles: Vec<Profile>,
}

impl FootfallBank {
    /// Load the complete v1 bank from a bounded RON definition.
    pub fn from_ron(source: &str) -> Result<Self, FootfallError> {
        if source.len() > 32 * 1024 {
            return Err(FootfallError::Profile);
        }
        let data: Definition = ron::from_str(source).map_err(FootfallError::Parse)?;
        if data.version != 1 || data.profiles.len() != SURFACE_COUNT {
            return Err(FootfallError::Profile);
        }
        let mut seen = 0;
        let mut profiles = [data.profiles[0]; SURFACE_COUNT];
        for profile in data.profiles {
            let index = profile.surface as usize;
            let bit = 1 << index;
            if seen & bit != 0
                || !(0.06..=0.42).contains(&profile.seconds)
                || !(35.0..=520.0).contains(&profile.strike_hz)
                || !(8.0..=105.0).contains(&profile.decay_per_second)
                || !unit(profile.strike)
                || !unit(profile.grit)
                || !unit(profile.hiss)
                || profile.strike + profile.grit + profile.hiss > 1.0
                || profile.strike + profile.grit + profile.hiss < 0.10
            {
                return Err(FootfallError::Profile);
            }
            seen |= bit;
            profiles[index] = profile;
        }
        if seen != FULL_SURFACE_SET {
            return Err(FootfallError::Profile);
        }
        Ok(Self(profiles))
    }

    /// Begin a new contact from the bank.
    ///
    /// Intensity and wetness are normalized. Use an event sequence derived seed
    /// for repeatable variation across different footfalls.
    pub fn start(
        &self,
        surface: Surface,
        action: Action,
        intensity: f32,
        wetness: f32,
        seed: u32,
        sample_rate: u32,
    ) -> Result<Footfall, FootfallError> {
        if !unit(intensity) || !unit(wetness) || !(16_000..=192_000).contains(&sample_rate) {
            return Err(FootfallError::Contact);
        }
        let profile = self.0[surface as usize];
        let gain = match action {
            Action::Step => 0.62,
            Action::Run => 0.88,
            Action::Landing => 1.0,
        } * intensity;
        let stretch = match action {
            Action::Step => 1.0,
            Action::Run => 0.91,
            Action::Landing => 1.26,
        };
        let seed = seed.max(1);
        let variation = ((seed.rotate_left(11) >> 8) as f32) / 16_777_215.0;
        let rate = sample_rate as f32;
        let length = (profile.seconds * stretch * rate).round() as u32;
        let frequency = profile.strike_hz * (0.92 + variation * 0.16) * (1.0 - wetness * 0.10);
        Ok(Footfall {
            gain,
            wetness,
            seed,
            length,
            frame: 0,
            sample_period: rate.recip(),
            phase: 0.0,
            phase_step: TAU * frequency / rate,
            grit_memory: 0.0,
            impulse: (-profile.decay_per_second / rate).exp(),
            envelope: 1.0,
            filter: 1.0 - (-TAU * 1350.0 / rate).exp(),
            profile,
        })
    }
}

/// One short foot contact, with fixed signal state and no heap allocation.
pub struct Footfall {
    gain: f32,
    wetness: f32,
    seed: u32,
    length: u32,
    frame: u32,
    sample_period: f32,
    phase: f32,
    phase_step: f32,
    grit_memory: f32,
    impulse: f32,
    envelope: f32,
    filter: f32,
    profile: Profile,
}

impl Footfall {
    /// Total sample count at the requested rate.
    pub fn len_samples(&self) -> u32 {
        self.length
    }

    /// True once all samples have been produced.
    pub fn finished(&self) -> bool {
        self.frame == self.length
    }

    /// Write as many mono samples as fit, up to the remaining contact length.
    /// Return the number written. The unused tail of the buffer is untouched.
    pub fn render(&mut self, output: &mut [f32]) -> usize {
        let count = output.len().min((self.length - self.frame) as usize);
        for sample in &mut output[..count] {
            let elapsed = self.frame as f32 * self.sample_period;
            let tail = (self.length - self.frame - 1) as f32 * self.sample_period;
            let onset = (elapsed * 900.0).min(1.0);
            let fade = (tail * 125.0).min(1.0);
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            let noise = (self.seed >> 8) as f32 * (2.0 / 16_777_215.0) - 1.0;
            self.grit_memory += self.filter * (noise - self.grit_memory);
            let air = 0.65 * (noise - self.grit_memory);
            let thump = self.phase.sin() * self.profile.strike;
            let grit = self.grit_memory * self.profile.grit * (1.0 - self.wetness * 0.22);
            let spray = air * (self.profile.hiss + self.wetness * 0.075);
            *sample = (thump + grit + spray) * self.gain * onset * fade * self.envelope;
            self.envelope *= self.impulse;
            self.phase = (self.phase + self.phase_step).rem_euclid(TAU);
            self.frame += 1;
        }
        count
    }
}

fn unit(value: f32) -> bool {
    (0.0..=1.0).contains(&value)
}
